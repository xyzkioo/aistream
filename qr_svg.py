"""Minimal zero-dependency ISO/IEC 18004 QR Code generator (Byte mode, ECC L, V1-V5)."""

from __future__ import annotations

# (version, size, total_codewords, data_codewords, ec_codewords, align_center)
_VERSION_SPECS = [
    (1, 21, 26, 19, 7, None),
    (2, 25, 44, 34, 10, 18),
    (3, 29, 70, 55, 15, 22),
    (4, 33, 100, 80, 20, 26),
    (5, 37, 134, 108, 26, 30),
]

# GF(256) with primitive polynomial 0x11D
_GF_EXP = [0] * 512
_GF_LOG = [0] * 256
_x = 1
for _i in range(255):
    _GF_EXP[_i] = _x
    _GF_LOG[_x] = _i
    _x <<= 1
    if _x & 0x100:
        _x ^= 0x11D
for _i in range(255, 512):
    _GF_EXP[_i] = _GF_EXP[_i - 255]


def _gf_mul(a: int, b: int) -> int:
    if a == 0 or b == 0:
        return 0
    return _GF_EXP[_GF_LOG[a] + _GF_LOG[b]]


def _rs_generator_poly(degree: int) -> list[int]:
    poly = [1]
    for i in range(degree):
        root = _GF_EXP[i]
        nxt = [0] * (len(poly) + 1)
        for j, coeff in enumerate(poly):
            nxt[j] ^= coeff
            nxt[j + 1] ^= _gf_mul(coeff, root)
        poly = nxt
    return poly


def _rs_remainder(data: list[int], ec_len: int) -> list[int]:
    gen = _rs_generator_poly(ec_len)
    rem = list(data) + [0] * ec_len
    for i in range(len(data)):
        factor = rem[i]
        if factor != 0:
            for j in range(1, len(gen)):
                rem[i + j] ^= _gf_mul(gen[j], factor)
    return rem[len(data) :]


def _format_bits(mask: int) -> int:
    # ECC level L = 0b01
    data = (0b01 << 3) | mask
    rem = data << 10
    for bit in range(14, 9, -1):
        if rem & (1 << bit):
            rem ^= 0x537 << (bit - 10)
    return ((data << 10) | rem) ^ 0x5412


def _make_function_matrix(size: int, align_center: int | None) -> tuple[list[list[int]], list[list[bool]]]:
    grid = [[0] * size for _ in range(size)]
    is_func = [[False] * size for _ in range(size)]

    def set_func(r: int, c: int, val: int) -> None:
        if 0 <= r < size and 0 <= c < size:
            grid[r][c] = val
            is_func[r][c] = True

    def place_finder(top: int, left: int) -> None:
        for dr in range(-1, 8):
            for dc in range(-1, 8):
                r, c = top + dr, left + dc
                if not (0 <= r < size and 0 <= c < size):
                    continue
                if dr in (-1, 7) or dc in (-1, 7):
                    val = 0
                elif dr in (0, 6) or dc in (0, 6) or (2 <= dr <= 4 and 2 <= dc <= 4):
                    val = 1
                else:
                    val = 0
                set_func(r, c, val)

    place_finder(0, 0)
    place_finder(0, size - 7)
    place_finder(size - 7, 0)

    # Timing patterns
    for i in range(8, size - 8):
        bit = 1 if i % 2 == 0 else 0
        set_func(6, i, bit)
        set_func(i, 6, bit)

    # Alignment pattern (only 1 at (center, center) for V2-V5)
    if align_center is not None:
        for dr in range(-2, 3):
            for dc in range(-2, 3):
                val = 1 if (max(abs(dr), abs(dc)) in (0, 2)) else 0
                set_func(align_center + dr, align_center + dc, val)

    # Dark module
    set_func(size - 8, 8, 1)

    # Reserve format info areas
    for i in range(9):
        if not is_func[8][i]:
            set_func(8, i, 0)
        if not is_func[i][8]:
            set_func(i, 8, 0)
    for i in range(8):
        set_func(8, size - 1 - i, 0)
    for i in range(7):
        set_func(size - 1 - i, 8, 0)

    return grid, is_func


def _write_format(grid: list[list[int]], mask: int) -> None:
    size = len(grid)
    fmt = _format_bits(mask)

    # Bit 14 is MSB, placed first
    bits = [(fmt >> i) & 1 for i in range(14, -1, -1)]

    # Top-left around finder
    tl_coords = [
        (8, 0), (8, 1), (8, 2), (8, 3), (8, 4), (8, 5), (8, 7), (8, 8),
        (7, 8), (5, 8), (4, 8), (3, 8), (2, 8), (1, 8), (0, 8),
    ]
    for (r, c), b in zip(tl_coords, bits):
        grid[r][c] = b

    # Bottom-left (bits 0..6 from bottom upward) and top-right (bits 7..14 from left to right)
    for i in range(7):
        grid[size - 1 - i][8] = bits[i]
    for i in range(8):
        grid[8][size - 8 + i] = bits[7 + i]


def _mask_cond(mask: int, r: int, c: int) -> bool:
    if mask == 0:
        return (r + c) % 2 == 0
    if mask == 1:
        return r % 2 == 0
    if mask == 2:
        return c % 3 == 0
    if mask == 3:
        return (r + c) % 3 == 0
    if mask == 4:
        return ((r // 2) + (c // 3)) % 2 == 0
    if mask == 5:
        return ((r * c) % 2) + ((r * c) % 3) == 0
    if mask == 6:
        return (((r * c) % 2) + ((r * c) % 3)) % 2 == 0
    return (((r + c) % 2) + ((r * c) % 3)) % 2 == 0


def _penalty(grid: list[list[int]]) -> int:
    size = len(grid)
    score = 0
    # Rule 1: runs of >= 5 same-color modules
    for r in range(size):
        run = 1
        for c in range(1, size):
            if grid[r][c] == grid[r][c - 1]:
                run += 1
            else:
                if run >= 5:
                    score += run - 2
                run = 1
        if run >= 5:
            score += run - 2
    for c in range(size):
        run = 1
        for r in range(1, size):
            if grid[r][c] == grid[r - 1][c]:
                run += 1
            else:
                if run >= 5:
                    score += run - 2
                run = 1
        if run >= 5:
            score += run - 2
    # Rule 2: 2x2 blocks
    for r in range(size - 1):
        for c in range(size - 1):
            v = grid[r][c]
            if v == grid[r][c + 1] == grid[r + 1][c] == grid[r + 1][c + 1]:
                score += 3
    # Rule 4: dark ratio balance
    dark = sum(sum(row) for row in grid)
    total = size * size
    k = abs(dark * 20 - total * 10) // total
    score += k * 10
    return score


def encode_qr(text: str) -> list[list[int]]:
    """Return a 2D matrix of 0/1 representing a valid QR code for `text`."""
    raw = text.encode("utf-8")
    # Byte mode overhead: 4 bits mode + 8 bits length = 12 bits -> needs <= data_cw - 2 bytes
    spec = None
    for s in _VERSION_SPECS:
        if len(raw) <= s[3] - 2:
            spec = s
            break
    if spec is None:
        raise ValueError(f"Text too long for V1-V5 QR encoder ({len(raw)} bytes)")

    _, size, _, data_cw, ec_cw, align_center = spec

    # Build bit stream: Byte mode (0100) + 8-bit length + data bytes + terminator
    bits: list[int] = []

    def push_bits(val: int, length: int) -> None:
        for i in range(length - 1, -1, -1):
            bits.append((val >> i) & 1)

    push_bits(0b0100, 4)
    push_bits(len(raw), 8)
    for b in raw:
        push_bits(b, 8)

    capacity_bits = data_cw * 8
    term_len = min(4, capacity_bits - len(bits))
    push_bits(0, term_len)
    while len(bits) % 8 != 0:
        bits.append(0)

    data_bytes = [0] * (len(bits) // 8)
    for i in range(len(data_bytes)):
        val = 0
        for j in range(8):
            val = (val << 1) | bits[i * 8 + j]
        data_bytes[i] = val

    pad_cycle = (0xEC, 0x11)
    idx = 0
    while len(data_bytes) < data_cw:
        data_bytes.append(pad_cycle[idx % 2])
        idx += 1

    ec_bytes = _rs_remainder(data_bytes, ec_cw)
    all_bytes = data_bytes + ec_bytes
    all_bits = [(b >> i) & 1 for b in all_bytes for i in range(7, -1, -1)]

    base_grid, is_func = _make_function_matrix(size, align_center)

    # Place data bits in standard right-to-left zig-zag columns (skipping col 6)
    bit_idx = 0
    col = size - 1
    upward = True
    while col > 0:
        if col == 6:
            col -= 1
        row_range = range(size - 1, -1, -1) if upward else range(size)
        for r in row_range:
            for dc in (0, -1):
                c = col + dc
                if not is_func[r][c]:
                    base_grid[r][c] = all_bits[bit_idx] if bit_idx < len(all_bits) else 0
                    bit_idx += 1
        col -= 2
        upward = not upward

    # Pick lowest-penalty mask (0..7)
    best_grid: list[list[int]] | None = None
    best_score = 10**9
    for mask in range(8):
        cand = [row[:] for row in base_grid]
        for r in range(size):
            for c in range(size):
                if not is_func[r][c] and _mask_cond(mask, r, c):
                    cand[r][c] ^= 1
        _write_format(cand, mask)
        sc = _penalty(cand)
        if sc < best_score:
            best_score = sc
            best_grid = cand

    assert best_grid is not None
    return best_grid


def render_svg(text: str, border: int = 2, fg: str = "#0f172a", bg: str = "#ffffff") -> str:
    matrix = encode_qr(text)
    n = len(matrix)
    total = n + border * 2
    rects = []
    for r, row in enumerate(matrix):
        for c, v in enumerate(row):
            if v:
                rects.append(f'<rect x="{c + border}" y="{r + border}" width="1" height="1"/>')
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {total} {total}" '
        f'shape-rendering="crispEdges">'
        f'<rect width="{total}" height="{total}" fill="{bg}"/>'
        f'<g fill="{fg}">{"".join(rects)}</g>'
        f"</svg>"
    )


def render_terminal_ascii(text: str, border: int = 1) -> str:
    """Compact Unicode half-block QR code for terminal display."""
    matrix = encode_qr(text)
    n = len(matrix)
    padded: list[list[int]] = []
    for _ in range(border):
        padded.append([0] * (n + border * 2))
    for row in matrix:
        padded.append([0] * border + row + [0] * border)
    for _ in range(border):
        padded.append([0] * (n + border * 2))

    # Invert for dark terminal background (white quiet zone, dark modules)
    lines: list[str] = []
    h = len(padded)
    for r in range(0, h, 2):
        top = padded[r]
        bot = padded[r + 1] if r + 1 < h else [0] * len(top)
        chars = []
        for t, b in zip(top, bot):
            # 0 = white background (filled in dark terminal), 1 = black module (empty)
            if t == 0 and b == 0:
                chars.append("█")
            elif t == 0 and b == 1:
                chars.append("▀")
            elif t == 1 and b == 0:
                chars.append("▄")
            else:
                chars.append(" ")
        lines.append("".join(chars))
    return "\n".join(lines)
