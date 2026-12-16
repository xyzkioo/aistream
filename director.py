"""AIStream Director CLI — send live instructions to the Android phone and wait for captures/replies.

Zero external dependencies (Python stdlib only). Works from ANY workspace directory.
"""

from __future__ import annotations

import argparse
import json
import ssl
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any

BASE_DIR = Path(__file__).resolve().parent
CAPTURES_DIR = BASE_DIR / "captures"
CHAT_LOG_FILE = CAPTURES_DIR / ".chat.jsonl"


def _api_request(path: str, port: int, method: str = "GET", payload: dict[str, Any] | None = None) -> dict[str, Any]:
    ctx = ssl._create_unverified_context()
    data = json.dumps(payload, ensure_ascii=False).encode("utf-8") if payload is not None else None
    headers = {"Content-Type": "application/json; charset=utf-8"} if data is not None else {}

    last_err: Exception | None = None
    for scheme in ("https", "http"):
        url = f"{scheme}://127.0.0.1:{port}{path}"
        req = urllib.request.Request(url, data=data, method=method, headers=headers)
        try:
            with urllib.request.urlopen(req, context=ctx if scheme == "https" else None, timeout=5) as resp:
                return json.loads(resp.read().decode("utf-8"))
        except Exception as exc:
            last_err = exc
    raise RuntimeError(f"无法连接 AIStream 服务 (127.0.0.1:{port})，请确认 server.py 已启动: {last_err}")


def cmd_status(args: argparse.Namespace) -> None:
    info = _api_request("/api/info", args.port)
    print(json.dumps(info, ensure_ascii=False, indent=2))


def cmd_say(args: argparse.Namespace) -> None:
    text = " ".join(args.text).strip()
    if not text:
        print("Error: message text is empty", file=sys.stderr)
        sys.exit(2)
    msg = _api_request(
        "/api/chat",
        args.port,
        method="POST",
        payload={"sender": "ai", "text": text, "speak": not args.no_speak},
    )
    print(json.dumps(msg, ensure_ascii=False))


def cmd_latest(args: argparse.Namespace) -> None:
    CAPTURES_DIR.mkdir(parents=True, exist_ok=True)
    files = sorted(
        (p for p in CAPTURES_DIR.iterdir() if p.is_file() and not p.name.startswith(".") and not p.name.endswith(".tmp")),
        key=lambda p: p.stat().st_mtime,
        reverse=True,
    )[: args.count]
    recent_msgs: list[dict[str, Any]] = []
    if CHAT_LOG_FILE.exists():
        lines = [ln for ln in CHAT_LOG_FILE.read_text(encoding="utf-8").splitlines() if ln.strip()]
        for ln in lines[-8:]:
            try:
                recent_msgs.append(json.loads(ln))
            except Exception:
                pass
    out = {
        "captures": [
            {"name": p.name, "path": str(p.resolve()), "size": p.stat().st_size}
            for p in files
        ],
        "recent_chat": recent_msgs,
    }
    print(json.dumps(out, ensure_ascii=False, indent=2))


def _read_chat_lines() -> list[dict[str, Any]]:
    if not CHAT_LOG_FILE.exists():
        return []
    result: list[dict[str, Any]] = []
    try:
        for ln in CHAT_LOG_FILE.read_text(encoding="utf-8").splitlines():
            ln = ln.strip()
            if ln:
                result.append(json.loads(ln))
    except Exception:
        pass
    return result


def _snapshot_captures() -> set[str]:
    if not CAPTURES_DIR.exists():
        return set()
    return {
        p.name
        for p in CAPTURES_DIR.iterdir()
        if p.is_file() and not p.name.startswith(".") and not p.name.endswith(".tmp")
    }


def cmd_wait(args: argparse.Namespace) -> None:
    CAPTURES_DIR.mkdir(parents=True, exist_ok=True)
    known_files = _snapshot_captures()
    known_msgs = _read_chat_lines()
    last_chat_id = max((int(m.get("id", 0)) for m in known_msgs), default=0)
    _wait_loop(known_files, last_chat_id, args.timeout)


def cmd_say_wait(args: argparse.Namespace) -> None:
    """Send an AI instruction and immediately watch for the next capture/message with zero gap."""
    CAPTURES_DIR.mkdir(parents=True, exist_ok=True)
    known_files = _snapshot_captures()
    known_msgs = _read_chat_lines()
    last_chat_id = max((int(m.get("id", 0)) for m in known_msgs), default=0)

    text = " ".join(args.text).strip()
    if not text:
        print("Error: message text is empty", file=sys.stderr)
        sys.exit(2)
    msg = _api_request(
        "/api/chat",
        args.port,
        method="POST",
        payload={"sender": "ai", "text": text, "speak": not args.no_speak},
    )
    last_chat_id = max(last_chat_id, int(msg.get("id", 0)))
    _wait_loop(known_files, last_chat_id, args.timeout)


def _wait_loop(known_files: set[str], last_chat_id: int, timeout: float) -> None:
    deadline = time.monotonic() + timeout

    while time.monotonic() < deadline:
        # 1. Check for new completed capture file (atomic rename guarantees write completion)
        current_files = sorted(
            (
                p
                for p in CAPTURES_DIR.iterdir()
                if p.is_file() and not p.name.startswith(".") and not p.name.endswith(".tmp")
            ),
            key=lambda p: p.stat().st_mtime,
        )
        new_files = [p for p in current_files if p.name not in known_files]
        if new_files:
            target = new_files[-1]
            if target.stat().st_size > 0:
                print(
                    json.dumps(
                        {
                            "event": "capture",
                            "name": target.name,
                            "path": str(target.resolve()),
                            "size": target.stat().st_size,
                        },
                        ensure_ascii=False,
                    ),
                    flush=True,
                )
                sys.exit(0)

        # 2. Check for new user message sent from phone (or PC)
        msgs = _read_chat_lines()
        for m in msgs:
            mid = int(m.get("id", 0))
            if mid > last_chat_id and m.get("sender") in ("phone", "pc"):
                print(
                    json.dumps(
                        {
                            "event": "message",
                            "sender": m.get("sender"),
                            "text": m.get("text", ""),
                            "time": m.get("time", ""),
                            "id": mid,
                        },
                        ensure_ascii=False,
                    ),
                    flush=True,
                )
                sys.exit(0)

        time.sleep(0.2)

    print(json.dumps({"event": "timeout"}, ensure_ascii=False), file=sys.stderr, flush=True)
    sys.exit(1)


def main() -> None:
    if sys.platform == "win32":
        try:
            sys.stdout.reconfigure(encoding="utf-8")
            sys.stderr.reconfigure(encoding="utf-8")
        except Exception:
            pass

    parser = argparse.ArgumentParser(description="AIStream Director CLI")
    parser.add_argument("--port", type=int, default=8443, help="AIStream server port (default: 8443)")
    sub = parser.add_subparsers(dest="cmd", required=True)

    sub.add_parser("status", help="Check AIStream server & connection status")

    p_say = sub.add_parser("say", help="Send an AI direction/message to the phone screen")
    p_say.add_argument("text", nargs="+", help="Message text to display (and optionally speak) on phone")
    p_say.add_argument("--no-speak", action="store_true", help="Display without TTS voice announcement")

    p_wait = sub.add_parser("wait", help="Block until next capture file or phone reply arrives")
    p_wait.add_argument("--timeout", type=float, default=3600.0, help="Seconds to wait before timeout")

    p_sw = sub.add_parser("say-wait", help="Send AI instruction and immediately wait with zero gap")
    p_sw.add_argument("text", nargs="+", help="Message text to display/speak on phone")
    p_sw.add_argument("--no-speak", action="store_true", help="Display without TTS voice announcement")
    p_sw.add_argument("--timeout", type=float, default=3600.0, help="Seconds to wait before timeout")

    p_latest = sub.add_parser("latest", help="List latest captures and recent chat messages")
    p_latest.add_argument("--count", type=int, default=5, help="Number of recent captures to show")

    args = parser.parse_args()
    if args.cmd == "status":
        cmd_status(args)
    elif args.cmd == "say":
        cmd_say(args)
    elif args.cmd == "wait":
        cmd_wait(args)
    elif args.cmd == "say-wait":
        cmd_say_wait(args)
    elif args.cmd == "latest":
        cmd_latest(args)


if __name__ == "__main__":
    main()
