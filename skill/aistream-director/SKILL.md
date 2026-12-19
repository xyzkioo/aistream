---
name: aistream-director
description: >-
  Connect to the local AIStream Android camera server (<AISTREAM_DIR>) to inspect live smart-car/hardware
  videos and snapshots from any workspace, push real-time filming instructions (with voice + vibration)
  directly onto the user's Android phone screen, and auto-wake whenever a new clip or phone message arrives.
  Use when the user asks to look at the latest phone video/snapshot, start AIStream, watch/listen for new
  captures, or direct them while filming a robot/smart car/hardware run.
---

# AIStream Director Workflow

AIStream lives at `<AISTREAM_DIR>` as a single zero-dependency Rust binary (`<AISTREAM_EXE>`).
It lets you act as an interactive live director while the user films hardware on their Android phone without needing to look at the PC.

## Core CLI (`<AISTREAM_EXE>`)

All commands work from **any** workspace directory:

- **Check status / phone URL:**
  ```powershell
  & "<AISTREAM_EXE>" status
  ```
- **Push instruction AND immediately wait with zero blind gap (preferred during live sessions!):**
  ```powershell
  & "<AISTREAM_EXE>" say-wait "请把镜头放低对准前轮，跑一次过弯后点【存10秒】"
  ```
  Run with `IsDaemon: false` and `WaitMsBeforeAsync: 500`, then end your turn so the system wakes you automatically the moment a new file or phone message lands.
- **Push instruction only (when not waiting afterward):**
  ```powershell
  & "<AISTREAM_EXE>" say "可以停了，我现在开始修改 PID 参数！"
  ```
  *(Pass `--no-speak` to update the screen silently without TTS.)*
- **Wait only (if instruction was already sent):**
  ```powershell
  & "<AISTREAM_EXE>" wait
  ```
- **Inspect latest captures / recent chat (one-shot):**
  ```powershell
  & "<AISTREAM_EXE>" latest
  ```

## Interactive Direction Loop

1. **Ensure server is running:** Run `& "<AISTREAM_EXE>" status`. If unreachable, start `& "<AISTREAM_EXE>" serve` as a background daemon (`IsDaemon: true`), wait 1 second, then check `status` again and tell the user the `phone_url` / `https://127.0.0.1:8443/`.
2. **Direct the user on their phone & wait:** Send a concise, actionable instruction via `& "<AISTREAM_EXE>" say-wait "..."` specifying:
   - What camera angle/distance you need (e.g., top-down track view, close-up on wheels, LED/OLED screen)
   - When to start/stop the hardware run
   - Which button to tap (`📸 截帧` for native 1080p HD snapshots, `⏪ 存10秒` after an event, `⏺ 录/停` for longer runs)
3. **React when woken up:**
   - Output is JSON:
     - `{"event": "capture", "path": "...", "name": "..."}` → Immediately call `read_file` on `path` (`.webm`, `.mp4`, `.jpg`, `.png` are natively readable). Analyze the hardware behavior alongside the current workspace's code!
     - `{"event": "message", "sender": "phone", "text": "..."}` → Read the user's message from the phone.
   - Always push your concise conclusion + next instruction (or "可以停了，正在改代码") back to the phone with `say-wait "..."` (or `say "..."` when done), because the user may still be away from the PC!

## Notes
- Keep `say` / `say-wait` messages short and spoken-friendly (1–2 sentences) since the phone reads them aloud via Chinese TTS.
- Switching Wi-Fi/hotspot automatically refreshes the active `WLAN` IP and hot-updates the local HTTPS SAN certificate on the fly without restarting the server.
