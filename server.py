"""AIStream: Zero-extra-dependency LAN Android live camera + instant capture server.

Uses only Python stdlib (asyncio, ssl, hashlib, json, etc.) + pre-installed `cryptography`
for auto-generating the local HTTPS certificate with LAN IP SANs.
"""

from __future__ import annotations

import argparse
import asyncio
import base64
import datetime
import hashlib
import ipaddress
import json
import mimetypes
import os
import re
import shutil
import socket
import ssl
import struct
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Any
from urllib.parse import parse_qs, unquote, urlparse

BASE_DIR = Path(__file__).resolve().parent
if str(BASE_DIR) not in sys.path:
    sys.path.insert(0, str(BASE_DIR))

import qr_svg
STATIC_DIR = BASE_DIR / "static"
CAPTURES_DIR = BASE_DIR / "captures"
CERTS_DIR = BASE_DIR / "certs"
CHAT_LOG_FILE = CAPTURES_DIR / ".chat.jsonl"

CAPTURES_DIR.mkdir(parents=True, exist_ok=True)
CERTS_DIR.mkdir(parents=True, exist_ok=True)

DEFAULT_PROMPT_TEMPLATE = "请分析这个小车运行画面/视频中的现象，并结合代码给出调试建议：{path}"
WS_MAGIC = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"

EXTRA_MIMES = {
    ".html": "text/html; charset=utf-8",
    ".css": "text/css; charset=utf-8",
    ".js": "application/javascript; charset=utf-8",
    ".json": "application/json; charset=utf-8",
    ".svg": "image/svg+xml",
    ".png": "image/png",
    ".jpg": "image/jpeg",
    ".jpeg": "image/jpeg",
    ".webp": "image/webp",
    ".gif": "image/gif",
    ".webm": "video/webm",
    ".mp4": "video/mp4",
    ".mov": "video/quicktime",
    ".mkv": "video/x-matroska",
}


class WSClient:
    """Minimal RFC 6455 WebSocket connection wrapper over asyncio StreamWriter."""

    def __init__(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter, role: str) -> None:
        self.reader = reader
        self.writer = writer
        self.role = role
        self._lock = asyncio.Lock()
        self.closed = False

    async def send_frame(self, opcode: int, payload: bytes) -> None:
        if self.closed:
            return
        async with self._lock:
            header = bytearray([0x80 | opcode])
            length = len(payload)
            if length < 126:
                header.append(length)
            elif length < 65536:
                header.append(126)
                header.extend(struct.pack("!H", length))
            else:
                header.append(127)
                header.extend(struct.pack("!Q", length))
            self.writer.write(bytes(header) + payload)
            await self.writer.drain()

    async def send_json(self, obj: dict[str, Any]) -> None:
        data = json.dumps(obj, ensure_ascii=False).encode("utf-8")
        await self.send_frame(0x1, data)

    async def recv_text(self) -> str | None:
        fragments: list[bytes] = []
        while True:
            head = await self.reader.readexactly(2)
            fin = (head[0] & 0x80) != 0
            opcode = head[0] & 0x0F
            masked = (head[1] & 0x80) != 0
            length = head[1] & 0x7F

            if length == 126:
                length = struct.unpack("!H", await self.reader.readexactly(2))[0]
            elif length == 127:
                length = struct.unpack("!Q", await self.reader.readexactly(8))[0]

            mask_key = await self.reader.readexactly(4) if masked else b""
            payload = await self.reader.readexactly(length) if length > 0 else b""
            if masked and length > 0:
                payload = bytes(b ^ mask_key[i & 3] for i, b in enumerate(payload))

            if opcode == 0x8:  # Close
                self.closed = True
                try:
                    await self.send_frame(0x8, b"")
                except Exception:
                    pass
                return None
            if opcode == 0x9:  # Ping -> Pong
                await self.send_frame(0xA, payload)
                continue
            if opcode == 0xA:  # Pong
                continue
            if opcode in (0x1, 0x2, 0x0):
                fragments.append(payload)
                if fin:
                    return b"".join(fragments).decode("utf-8", errors="replace")


class AppState:
    def __init__(self) -> None:
        self.pc_clients: set[WSClient] = set()
        self.phone_clients: set[WSClient] = set()
        self.scheme: str = "https"
        self.port: int = 8443
        self.host_ip: str = "127.0.0.1"
        self.candidate_ips: list[str] = []
        self.ip_labels: dict[str, str] = {}
        self.auto_copy: bool = True
        self.copy_mode: str = "prompt"  # "path" or "prompt"
        self.prompt_template: str = DEFAULT_PROMPT_TEMPLATE
        self.chat_messages: list[dict[str, Any]] = []
        self.chat_seq: int = 0


state = AppState()


def load_chat_history() -> None:
    if not CHAT_LOG_FILE.exists():
        return
    msgs: list[dict[str, Any]] = []
    try:
        for line in CHAT_LOG_FILE.read_text(encoding="utf-8").splitlines():
            line = line.strip()
            if not line:
                continue
            obj = json.loads(line)
            if isinstance(obj, dict):
                msgs.append(obj)
    except Exception:
        return
    state.chat_messages = msgs[-100:]
    state.chat_seq = max((int(m.get("id", 0)) for m in state.chat_messages), default=0)


async def append_chat_message(
    sender: str,
    text: str,
    speak: bool = False,
    media_name: str = "",
    media_url: str = "",
) -> dict[str, Any]:
    state.chat_seq += 1
    now = datetime.datetime.now()
    msg: dict[str, Any] = {
        "id": state.chat_seq,
        "ts": int(now.timestamp()),
        "time": now.strftime("%H:%M:%S"),
        "sender": sender,
        "text": text.strip(),
        "speak": bool(speak),
        "media_name": media_name,
        "media_url": media_url,
    }
    state.chat_messages.append(msg)
    if len(state.chat_messages) > 100:
        state.chat_messages = state.chat_messages[-100:]
    try:
        with CHAT_LOG_FILE.open("a", encoding="utf-8") as f:
            f.write(json.dumps(msg, ensure_ascii=False) + "\n")
    except Exception:
        pass
    event = {"type": "chat-message", "message": msg}
    await broadcast_json(state.pc_clients, event)
    await broadcast_json(state.phone_clients, event)
    return msg


def _parse_windows_ipconfig() -> list[tuple[str, str]]:
    """Fast (<50ms) parser returning [(adapter_name, ipv4), ...] on Windows."""
    if sys.platform != "win32":
        return []
    try:
        raw = subprocess.check_output(["ipconfig"], timeout=3)
        # Try GBK (Chinese Windows default) then UTF-8
        try:
            text = raw.decode("gbk")
        except UnicodeDecodeError:
            text = raw.decode("utf-8", errors="ignore")
    except Exception:
        return []

    results: list[tuple[str, str]] = []
    current_adapter = ""
    for line in text.splitlines():
        if line and not line[0].isspace() and line.rstrip().endswith(":"):
            header = line.rstrip()[:-1].strip()
            # Strip Chinese/English prefix like "无线局域网适配器 WLAN" -> "WLAN"
            header = re.sub(r"^(无线局域网适配器|以太网适配器|未知适配器|隧道适配器|Wireless LAN adapter|Ethernet adapter|Unknown adapter)\s+", "", header, flags=re.I)
            current_adapter = header
        elif current_adapter and ("IPv4" in line or "IP Address" in line):
            m = re.search(r"(\d{1,3}(?:\.\d{1,3}){3})", line)
            if m:
                ip = m.group(1)
                if not ip.startswith("127.") and not ip.startswith("169.254."):
                    results.append((current_adapter, ip))
    return results


def get_lan_ips() -> tuple[str, list[str], dict[str, str]]:
    labels: dict[str, str] = {}
    candidates: list[str] = []

    for adapter, ip in _parse_windows_ipconfig():
        if ip not in candidates:
            candidates.append(ip)
            labels[ip] = adapter

    # Fallback / non-Windows discovery
    try:
        hostname = socket.gethostname()
        for info in socket.getaddrinfo(hostname, None, socket.AF_INET):
            ip = info[4][0]
            if not ip.startswith("127.") and not ip.startswith("169.254.") and ip not in candidates:
                candidates.append(ip)
    except OSError:
        pass

    virtual_keywords = ("vmware", "vmnet", "virtualbox", "vbox", "meta", "clash", "mihomo", "wintun", "tun", "tap", "wsl", "vethernet", "hyper-v", "zerotier", "tailscale", "vpn")

    def ip_priority(ip: str) -> tuple[int, str]:
        name = labels.get(ip, "").lower()
        is_virtual = any(k in name for k in virtual_keywords) or ip.startswith("198.18.") or ip.startswith("2.0.0.")
        if is_virtual:
            return (9, ip)
        if any(k in name for k in ("wlan", "wi-fi", "wifi", "无线")):
            return (0, ip)
        if ip.startswith("192.168.137."):  # Windows hotspot / ICS
            return (2, ip)
        if any(k in name for k in ("ethernet", "以太网")):
            return (1, ip)
        if ip.startswith(("192.168.", "10.", "172.")):
            return (3, ip)
        return (5, ip)

    candidates.sort(key=ip_priority)
    best = candidates[0] if candidates else "127.0.0.1"
    if best not in candidates:
        candidates.insert(0, best)
    return best, candidates, labels


def _find_openssl() -> str | None:
    found = shutil.which("openssl")
    if found:
        return found
    candidates = [
        r"C:\Program Files\Git\usr\bin\openssl.exe",
        r"C:\Program Files\Git\mingw64\bin\openssl.exe",
        r"C:\Program Files (x86)\Git\usr\bin\openssl.exe",
    ]
    for p in candidates:
        if os.path.isfile(p):
            return p
    return None


def _generate_cert_with_cryptography(cert_file: Path, key_file: Path, sorted_ips: list[str]) -> bool:
    try:
        from cryptography import x509
        from cryptography.hazmat.primitives import hashes, serialization
        from cryptography.hazmat.primitives.asymmetric import rsa
        from cryptography.x509.oid import NameOID
    except ImportError:
        return False

    key = rsa.generate_private_key(public_exponent=65537, key_size=2048)
    subject = issuer = x509.Name(
        [
            x509.NameAttribute(NameOID.COMMON_NAME, "AIStream Local"),
            x509.NameAttribute(NameOID.ORGANIZATION_NAME, "AIStream"),
        ]
    )
    san_entries: list[x509.GeneralName] = [
        x509.DNSName("localhost"),
        x509.IPAddress(ipaddress.ip_address("127.0.0.1")),
    ]
    for ip in sorted_ips:
        try:
            san_entries.append(x509.IPAddress(ipaddress.ip_address(ip)))
        except ValueError:
            pass

    now = datetime.datetime.now(datetime.timezone.utc)
    cert = (
        x509.CertificateBuilder()
        .subject_name(subject)
        .issuer_name(issuer)
        .public_key(key.public_key())
        .serial_number(x509.random_serial_number())
        .not_valid_before(now - datetime.timedelta(days=1))
        .not_valid_after(now + datetime.timedelta(days=365))
        .add_extension(x509.SubjectAlternativeName(san_entries), critical=False)
        .sign(key, hashes.SHA256())
    )

    key_file.write_bytes(
        key.private_bytes(
            encoding=serialization.Encoding.PEM,
            format=serialization.PrivateFormat.TraditionalOpenSSL,
            encryption_algorithm=serialization.NoEncryption(),
        )
    )
    cert_file.write_bytes(cert.public_bytes(serialization.Encoding.PEM))
    return True


def _generate_cert_with_openssl(cert_file: Path, key_file: Path, sorted_ips: list[str]) -> bool:
    openssl_bin = _find_openssl()
    if not openssl_bin:
        return False

    san_items = ["DNS:localhost", "IP:127.0.0.1"]
    for ip in sorted_ips:
        try:
            ipaddress.ip_address(ip)
            san_items.append(f"IP:{ip}")
        except ValueError:
            pass

    cfg_text = (
        "[req]\n"
        "default_bits = 2048\n"
        "prompt = no\n"
        "default_md = sha256\n"
        "x509_extensions = v3_req\n"
        "distinguished_name = dn\n"
        "[dn]\n"
        "CN = AIStream Local\n"
        "O = AIStream\n"
        "[v3_req]\n"
        f"subjectAltName = {', '.join(san_items)}\n"
    )
    cfg_path: Path | None = None
    try:
        with tempfile.NamedTemporaryFile("w", suffix=".cnf", delete=False, encoding="utf-8") as tf:
            tf.write(cfg_text)
            cfg_path = Path(tf.name)
        subprocess.run(
            [
                openssl_bin,
                "req",
                "-x509",
                "-nodes",
                "-days",
                "365",
                "-newkey",
                "rsa:2048",
                "-keyout",
                str(key_file),
                "-out",
                str(cert_file),
                "-config",
                str(cfg_path),
            ],
            check=True,
            timeout=15,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        return cert_file.exists() and key_file.exists()
    except Exception:
        return False
    finally:
        if cfg_path and cfg_path.exists():
            cfg_path.unlink(missing_ok=True)


def ensure_self_signed_cert(ips: list[str]) -> tuple[Path, Path]:
    cert_file = CERTS_DIR / "cert.pem"
    key_file = CERTS_DIR / "key.pem"
    meta_file = CERTS_DIR / "ips.json"

    sorted_ips = sorted(set(ips))
    if cert_file.exists() and key_file.exists() and meta_file.exists():
        try:
            if json.loads(meta_file.read_text(encoding="utf-8")) == sorted_ips:
                return cert_file, key_file
        except Exception:
            pass

    if _generate_cert_with_cryptography(cert_file, key_file, sorted_ips) or _generate_cert_with_openssl(
        cert_file, key_file, sorted_ips
    ):
        meta_file.write_text(json.dumps(sorted_ips), encoding="utf-8")
        return cert_file, key_file

    # Fallback: reuse existing cert if present even if LAN IP changed
    if cert_file.exists() and key_file.exists():
        return cert_file, key_file

    raise RuntimeError(
        "无法生成本地 HTTPS 证书：未找到 cryptography 库或 openssl 命令。"
        "请安装 cryptography (pip install cryptography)，或使用 --http 模式配合 adb reverse 运行。"
    )


def copy_to_windows_clipboard(text: str) -> bool:
    if sys.platform != "win32":
        return False
    try:
        subprocess.run(
            [
                "powershell",
                "-NoProfile",
                "-Command",
                "[Console]::InputEncoding = [System.Text.Encoding]::UTF8; "
                "$inputText = [Console]::In.ReadToEnd(); "
                "Set-Clipboard -Value $inputText",
            ],
            input=text.encode("utf-8"),
            check=True,
            timeout=3,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        return True
    except Exception:
        return False


def format_copy_text(abs_path: str) -> str:
    if state.copy_mode == "prompt":
        return state.prompt_template.replace("{path}", abs_path)
    return abs_path


def sanitize_filename(name: str) -> str:
    name = Path(name).name
    name = re.sub(r"[^\w.\-]", "_", name)
    return name[:80] or "capture.bin"


def guess_mime(path: Path) -> str:
    ext = path.suffix.lower()
    if ext in EXTRA_MIMES:
        return EXTRA_MIMES[ext]
    guessed, _ = mimetypes.guess_type(str(path))
    return guessed or "application/octet-stream"


def list_captures() -> list[dict[str, Any]]:
    items: list[dict[str, Any]] = []
    for p in sorted(CAPTURES_DIR.iterdir(), key=lambda f: f.stat().st_mtime, reverse=True):
        if not p.is_file() or p.name.startswith("."):
            continue
        st = p.stat()
        ext = p.suffix.lower()
        media_type = (
            "image"
            if ext in {".jpg", ".jpeg", ".png", ".webp", ".gif"}
            else "video"
            if ext in {".mp4", ".webm", ".mov", ".mkv", ".avi"}
            else "file"
        )
        items.append(
            {
                "name": p.name,
                "url": f"/captures/{p.name}",
                "abs_path": str(p.resolve()),
                "size": st.st_size,
                "mtime": int(st.st_mtime),
                "media_type": media_type,
            }
        )
    return items[:60]


def refresh_network_ips(force_best: bool = False) -> None:
    best_ip, candidates, labels = get_lan_ips()
    state.candidate_ips = candidates
    state.ip_labels = labels
    if force_best or state.host_ip not in candidates:
        state.host_ip = best_ip


def get_info_dict() -> dict[str, Any]:
    refresh_network_ips(force_best=False)
    return {
        "scheme": state.scheme,
        "port": state.port,
        "host_ip": state.host_ip,
        "candidate_ips": state.candidate_ips,
        "ip_labels": state.ip_labels,
        "phone_url": f"{state.scheme}://{state.host_ip}:{state.port}/phone",
        "captures_dir": str(CAPTURES_DIR.resolve()),
        "auto_copy": state.auto_copy,
        "copy_mode": state.copy_mode,
        "prompt_template": state.prompt_template,
        "pc_count": len(state.pc_clients),
        "phone_count": len(state.phone_clients),
    }


async def broadcast_json(targets: set[WSClient], payload: dict[str, Any]) -> None:
    dead: list[WSClient] = []
    for client in list(targets):
        try:
            await client.send_json(payload)
        except Exception:
            dead.append(client)
    for client in dead:
        targets.discard(client)


async def broadcast_status() -> None:
    payload = {
        "type": "status",
        "pc_count": len(state.pc_clients),
        "phone_count": len(state.phone_clients),
    }
    await broadcast_json(state.pc_clients, payload)
    await broadcast_json(state.phone_clients, payload)


async def send_http_response(
    writer: asyncio.StreamWriter,
    status: str,
    content_type: str,
    body: bytes,
    extra_headers: dict[str, str] | None = None,
) -> None:
    lines = [
        f"HTTP/1.1 {status}",
        f"Content-Type: {content_type}",
        f"Content-Length: {len(body)}",
        "Cache-Control: no-store",
        "Connection: close",
    ]
    if extra_headers:
        for k, v in extra_headers.items():
            lines.append(f"{k}: {v}")
    head = ("\r\n".join(lines) + "\r\n\r\n").encode("utf-8")
    writer.write(head + body)
    await writer.drain()


async def send_json(writer: asyncio.StreamWriter, obj: Any, status: str = "200 OK") -> None:
    body = json.dumps(obj, ensure_ascii=False).encode("utf-8")
    await send_http_response(writer, status, "application/json; charset=utf-8", body)


async def send_file(
    writer: asyncio.StreamWriter,
    file_path: Path,
    range_header: str | None = None,
    head_only: bool = False,
) -> None:
    if not file_path.exists() or not file_path.is_file():
        await send_http_response(writer, "404 Not Found", "text/plain; charset=utf-8", b"Not Found")
        return

    file_size = file_path.stat().st_size
    mime = guess_mime(file_path)
    start = 0
    end = file_size - 1
    status = "200 OK"
    headers = ["Accept-Ranges: bytes"]

    if range_header and range_header.startswith("bytes=") and file_size > 0:
        spec = range_header[6:].split(",")[0].strip()
        if "-" in spec:
            s_part, e_part = spec.split("-", 1)
            try:
                if s_part:
                    start = int(s_part)
                    end = int(e_part) if e_part else file_size - 1
                elif e_part:
                    suffix = int(e_part)
                    start = max(0, file_size - suffix)
                    end = file_size - 1
                start = max(0, min(start, file_size - 1))
                end = max(start, min(end, file_size - 1))
                status = "206 Partial Content"
                headers.append(f"Content-Range: bytes {start}-{end}/{file_size}")
            except ValueError:
                pass

    length = max(0, end - start + 1) if file_size > 0 else 0
    resp_lines = [
        f"HTTP/1.1 {status}",
        f"Content-Type: {mime}",
        f"Content-Length: {length}",
        *headers,
        "Cache-Control: no-store",
        "Connection: close",
    ]
    writer.write(("\r\n".join(resp_lines) + "\r\n\r\n").encode("utf-8"))
    await writer.drain()

    if head_only or length == 0:
        return

    with file_path.open("rb") as f:
        f.seek(start)
        remaining = length
        while remaining > 0:
            chunk = f.read(min(256 * 1024, remaining))
            if not chunk:
                break
            writer.write(chunk)
            await writer.drain()
            remaining -= len(chunk)


async def handle_websocket(
    reader: asyncio.StreamReader,
    writer: asyncio.StreamWriter,
    headers: dict[str, str],
    role: str,
) -> None:
    key = headers.get("sec-websocket-key", "")
    if not key:
        await send_http_response(writer, "400 Bad Request", "text/plain", b"Missing WebSocket key")
        return

    accept = base64.b64encode(hashlib.sha1((key + WS_MAGIC).encode("ascii")).digest()).decode("ascii")
    resp = (
        "HTTP/1.1 101 Switching Protocols\r\n"
        "Upgrade: websocket\r\n"
        "Connection: Upgrade\r\n"
        f"Sec-WebSocket-Accept: {accept}\r\n\r\n"
    ).encode("ascii")
    writer.write(resp)
    await writer.drain()

    client = WSClient(reader, writer, role)
    my_set = state.pc_clients if role == "pc" else state.phone_clients
    other_set = state.phone_clients if role == "pc" else state.pc_clients
    my_set.add(client)
    await broadcast_status()

    try:
        while True:
            text = await client.recv_text()
            if text is None:
                break
            try:
                data = json.loads(text)
            except json.JSONDecodeError:
                continue
            if isinstance(data, dict):
                if data.get("type") == "chat-send":
                    txt = str(data.get("text", "")).strip()
                    if txt:
                        await append_chat_message(role, txt, speak=bool(data.get("speak", False)))
                    continue
                data["_from"] = role
                await broadcast_json(other_set, data)
    except (asyncio.IncompleteReadError, ConnectionError, OSError):
        pass
    finally:
        client.closed = True
        my_set.discard(client)
        await broadcast_status()
        await broadcast_json(other_set, {"type": "peer-disconnected", "role": role})


async def handle_upload(
    reader: asyncio.StreamReader,
    writer: asyncio.StreamWriter,
    headers: dict[str, str],
    query: dict[str, list[str]],
) -> None:
    try:
        content_length = int(headers.get("content-length", "0"))
    except ValueError:
        await send_json(writer, {"error": "Invalid Content-Length"}, status="400 Bad Request")
        return

    if content_length <= 0:
        await send_json(writer, {"error": "Empty upload"}, status="400 Bad Request")
        return

    raw_name = unquote((query.get("filename") or ["clip.webm"])[0])
    raw_kind = (query.get("kind") or ["upload"])[0]
    safe_name = sanitize_filename(raw_name)
    ext = Path(safe_name).suffix.lower()
    if not ext:
        ct = headers.get("content-type", "").lower()
        if "jpeg" in ct or "jpg" in ct:
            ext = ".jpg"
        elif "png" in ct:
            ext = ".png"
        elif "mp4" in ct:
            ext = ".mp4"
        elif "webm" in ct:
            ext = ".webm"
        else:
            ext = ".bin"

    ts = datetime.datetime.now().strftime("%Y%m%d_%H%M%S")
    safe_kind = re.sub(r"[^a-zA-Z0-9_-]", "", raw_kind)[:20] or "clip"
    filename = f"{ts}_{safe_kind}{ext}"
    dest = CAPTURES_DIR / filename

    # Handle unique filename collision within the same second
    counter = 1
    while dest.exists():
        filename = f"{ts}_{safe_kind}_{counter}{ext}"
        dest = CAPTURES_DIR / filename
        counter += 1

    tmp_dest = CAPTURES_DIR / f".{filename}.tmp"
    remaining = content_length
    written = 0
    try:
        with tmp_dest.open("wb") as out:
            while remaining > 0:
                chunk = await reader.read(min(256 * 1024, remaining))
                if not chunk:
                    break
                out.write(chunk)
                written += len(chunk)
                remaining -= len(chunk)
        tmp_dest.replace(dest)
    except Exception as exc:
        tmp_dest.unlink(missing_ok=True)
        if dest.exists():
            dest.unlink(missing_ok=True)
        await send_json(writer, {"error": str(exc)}, status="500 Internal Server Error")
        return

    abs_path = str(dest.resolve())
    copied = False
    copied_text = ""
    if state.auto_copy:
        copied_text = format_copy_text(abs_path)
        copied = await asyncio.to_thread(copy_to_windows_clipboard, copied_text)

    media_type = (
        "image"
        if ext in {".jpg", ".jpeg", ".png", ".webp", ".gif"}
        else "video"
        if ext in {".mp4", ".webm", ".mov", ".mkv", ".avi"}
        else "file"
    )
    item = {
        "name": filename,
        "url": f"/captures/{filename}",
        "abs_path": abs_path,
        "size": written,
        "mtime": int(dest.stat().st_mtime),
        "media_type": media_type,
        "kind": safe_kind,
        "copied": copied,
        "copied_text": copied_text,
    }

    await broadcast_json(state.pc_clients, {"type": "capture-added", "item": item})
    await broadcast_json(state.phone_clients, {"type": "capture-added", "item": item})
    await append_chat_message(
        "capture",
        f"已保存 {filename} ({written / 1024:.0f} KB)",
        media_name=filename,
        media_url=f"/captures/{filename}",
    )
    await send_json(writer, item)


async def handle_client(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
    try:
        raw_head = await asyncio.wait_for(reader.readuntil(b"\r\n\r\n"), timeout=15)
    except Exception:
        writer.close()
        return

    try:
        lines = raw_head.decode("iso-8859-1").split("\r\n")
        req_parts = lines[0].split(" ")
        if len(req_parts) < 2:
            writer.close()
            return
        method = req_parts[0].upper()
        parsed = urlparse(req_parts[1])
        path = unquote(parsed.path)
        query = parse_qs(parsed.query)

        headers: dict[str, str] = {}
        for line in lines[1:]:
            if ":" in line:
                k, v = line.split(":", 1)
                headers[k.strip().lower()] = v.strip()

        # WebSocket upgrade routes
        if headers.get("upgrade", "").lower() == "websocket":
            if path == "/ws/pc":
                await handle_websocket(reader, writer, headers, "pc")
                return
            if path == "/ws/phone":
                await handle_websocket(reader, writer, headers, "phone")
                return
            await send_http_response(writer, "404 Not Found", "text/plain", b"Unknown WS path")
            return

        # Pages
        if method in ("GET", "HEAD") and path == "/":
            await send_file(writer, STATIC_DIR / "pc.html", head_only=(method == "HEAD"))
            return
        if method in ("GET", "HEAD") and path == "/phone":
            await send_file(writer, STATIC_DIR / "phone.html", head_only=(method == "HEAD"))
            return

        # Static files
        if method in ("GET", "HEAD") and path.startswith("/static/"):
            rel = path[len("/static/") :]
            target = (STATIC_DIR / rel).resolve()
            if STATIC_DIR.resolve() not in target.parents:
                await send_http_response(writer, "403 Forbidden", "text/plain", b"Forbidden")
                return
            await send_file(writer, target, head_only=(method == "HEAD"))
            return

        # Captures playback/download (supports HTTP Range for smooth video seeking)
        if method in ("GET", "HEAD") and path.startswith("/captures/"):
            rel = path[len("/captures/") :]
            target = (CAPTURES_DIR / Path(rel).name).resolve()
            if CAPTURES_DIR.resolve() not in target.parents:
                await send_http_response(writer, "403 Forbidden", "text/plain", b"Forbidden")
                return
            await send_file(
                writer,
                target,
                range_header=headers.get("range"),
                head_only=(method == "HEAD"),
            )
            return

        # API routes
        if method == "GET" and path == "/api/info":
            await send_json(writer, get_info_dict())
            return

        if method == "GET" and path == "/api/qr":
            target_ip = (query.get("ip") or [state.host_ip])[0]
            url = f"{state.scheme}://{target_ip}:{state.port}/phone"
            svg = qr_svg.render_svg(url).encode("utf-8")
            await send_http_response(writer, "200 OK", "image/svg+xml; charset=utf-8", svg)
            return

        if method == "GET" and path == "/api/captures":
            await send_json(writer, {"captures": list_captures()})
            return

        if method == "GET" and path == "/api/chat":
            await send_json(writer, {"messages": state.chat_messages})
            return

        if method == "DELETE" and path == "/api/chat":
            state.chat_messages = []
            CHAT_LOG_FILE.unlink(missing_ok=True)
            await broadcast_json(state.pc_clients, {"type": "chat-cleared"})
            await broadcast_json(state.phone_clients, {"type": "chat-cleared"})
            await send_json(writer, {"ok": True})
            return

        if method == "POST" and path == "/api/upload":
            await handle_upload(reader, writer, headers, query)
            return

        if method == "POST" and path in ("/api/settings", "/api/copy", "/api/open-folder", "/api/chat"):
            length = int(headers.get("content-length", "0") or "0")
            body = await reader.readexactly(length) if length > 0 else b"{}"
            payload = json.loads(body.decode("utf-8")) if body else {}

            if path == "/api/chat":
                text = str(payload.get("text", "")).strip()
                if not text:
                    await send_json(writer, {"error": "Missing text"}, status="400 Bad Request")
                    return
                sender = str(payload.get("sender", "ai")).strip() or "ai"
                speak = bool(payload.get("speak", sender == "ai"))
                msg = await append_chat_message(sender, text, speak=speak)
                await send_json(writer, msg)
                return

            if path == "/api/settings":
                if "auto_copy" in payload:
                    state.auto_copy = bool(payload["auto_copy"])
                if "copy_mode" in payload and payload["copy_mode"] in {"path", "prompt"}:
                    state.copy_mode = payload["copy_mode"]
                if "prompt_template" in payload and isinstance(payload["prompt_template"], str):
                    state.prompt_template = payload["prompt_template"] or DEFAULT_PROMPT_TEMPLATE
                if "host_ip" in payload and isinstance(payload["host_ip"], str) and payload["host_ip"].strip():
                    state.host_ip = payload["host_ip"].strip()
                await send_json(writer, get_info_dict())
                return

            if path == "/api/copy":
                text = str(payload.get("text", ""))
                if not text:
                    await send_json(writer, {"error": "Missing text"}, status="400 Bad Request")
                    return
                ok = await asyncio.to_thread(copy_to_windows_clipboard, text)
                await send_json(writer, {"ok": ok, "text": text})
                return

            if path == "/api/open-folder":
                if sys.platform == "win32":
                    os.startfile(str(CAPTURES_DIR.resolve()))  # type: ignore[attr-defined]
                    await send_json(writer, {"ok": True})
                else:
                    await send_json(writer, {"ok": False})
                return

        if method == "DELETE" and path.startswith("/api/captures/"):
            fname = Path(path[len("/api/captures/") :]).name
            target = CAPTURES_DIR / fname
            if not target.exists() or not target.is_file():
                await send_json(writer, {"error": "Not found"}, status="404 Not Found")
                return
            target.unlink()
            await broadcast_json(state.pc_clients, {"type": "capture-deleted", "name": fname})
            await send_json(writer, {"ok": True, "name": fname})
            return

        await send_http_response(writer, "404 Not Found", "text/plain; charset=utf-8", b"Not Found")
    except (ConnectionError, OSError, asyncio.IncompleteReadError):
        pass
    except Exception as exc:
        try:
            await send_json(writer, {"error": str(exc)}, status="500 Internal Server Error")
        except Exception:
            pass
    finally:
        try:
            writer.close()
            await writer.wait_closed()
        except Exception:
            pass


def print_terminal_banner() -> None:
    pc_url = f"{state.scheme}://127.0.0.1:{state.port}/"
    phone_url = f"{state.scheme}://{state.host_ip}:{state.port}/phone"
    print("\n" + "=" * 62)
    print("  AIStream 已启动 — 安卓实时推流 / 快传 -> AI 调试助手 (零依赖版)")
    print("=" * 62)
    print(f"  电脑控制台 : {pc_url}")
    print(f"  手机扫码端 : {phone_url}")
    print(f"  文件保存处 : {CAPTURES_DIR.resolve()}")
    if len(state.candidate_ips) > 1:
        print(f"  其他可选IP : {', '.join(state.candidate_ips)}")
    print("-" * 62)
    try:
        print(qr_svg.render_terminal_ascii(phone_url))
    except Exception:
        pass
    print("-" * 62)
    if state.scheme == "https":
        print("  提示: 手机首次扫码会提示证书不安全，点 [高级 -> 继续前往] 即可。")
        print("  提示: 安卓插 USB 可用 adb reverse tcp:8443 tcp:8443 + --http 零警告直连。")
    print("=" * 62 + "\n", flush=True)


async def run_server(args: argparse.Namespace) -> None:
    loop = asyncio.get_running_loop()

    def _ignore_win_reset(loop_: asyncio.AbstractEventLoop, context: dict[str, Any]) -> None:
        exc = context.get("exception")
        if isinstance(exc, ConnectionResetError):
            return
        loop_.default_exception_handler(context)

    loop.set_exception_handler(_ignore_win_reset)

    ssl_ctx: ssl.SSLContext | None = None
    if not args.http:
        cert_file, key_file = ensure_self_signed_cert(state.candidate_ips + [state.host_ip])
        ssl_ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        ssl_ctx.load_cert_chain(certfile=str(cert_file), keyfile=str(key_file))

    server = await asyncio.start_server(handle_client, host="0.0.0.0", port=state.port, ssl=ssl_ctx)
    print_terminal_banner()
    async with server:
        await server.serve_forever()


def main() -> None:
    parser = argparse.ArgumentParser(description="AIStream local server (zero extra dependencies)")
    parser.add_argument("--port", type=int, default=8443, help="Listen port (default: 8443)")
    parser.add_argument("--host-ip", type=str, default="", help="Override LAN IP shown in QR code")
    parser.add_argument("--http", action="store_true", help="Run plain HTTP (for USB adb reverse)")
    args = parser.parse_args()

    best_ip, candidates, labels = get_lan_ips()
    state.host_ip = args.host_ip.strip() or best_ip
    state.candidate_ips = candidates
    state.ip_labels = labels
    state.port = args.port
    state.scheme = "http" if args.http else "https"
    load_chat_history()

    try:
        asyncio.run(run_server(args))
    except KeyboardInterrupt:
        print("\nAIStream 已停止。")


if __name__ == "__main__":
    main()
