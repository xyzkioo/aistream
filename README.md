# AIStream 🎥🤖 (Rust 单文件版)

> **单文件 · 彻底零依赖 · 局域网安卓 1080p 实时推流 & 无损快传 · AI 现场导演调试工具**  
> Single-binary, zero-dependency LAN Android camera streamer, 10-second replay clipper, and bidirectional AI Director for hardware & smart-car debugging — powered by Rust.

[![Rust](https://img.shields.io/badge/Rust-2021-orange?logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![Dependencies](https://img.shields.io/badge/Runtime%20Deps-Zero%20(Single%20Binary)-22c55e)](#构建与运行)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](./LICENSE)

---

## 为什么做 AIStream？

在调试**智能小车、机器人、嵌入式硬件**时，很多实际运行现象（PID 震荡、循迹偏航、电机丢步、机构卡顿、屏幕显示异常）根本没法靠纯文字描述清楚。

传统流程非常痛苦：**手机拍视频 → 发微信文件传输助手 → 电脑下载另存 → 拖给 AI 看**，不仅慢、画质还被微信压缩，而且蹲在地上拍车时根本看不到电脑屏幕。

**AIStream** 一次性解决这些痛点：
- 安卓手机**免装 App**，扫码打开网页即刻把后置镜头以 **1080p 硬件 H.264 低延迟**推流到电脑。
- 支持**「保存过去 10 秒」环形回溯**、手动录制、手机本地**原画高清截帧**、原生相机/相册**无损快传**。
- 落盘后**毫秒级写入系统剪贴板**（文件路径 / AI 提示词），或者通过 **AI 现场导演模式**实时唤醒 AI 编程助手，AI 直接把下一步拍摄视角推到你的手机屏幕上（带**闪烁高亮 + 震动 + 中文语音播报**）！

---

## Rust 版核心特性

- **🦀 真正单文件零依赖**：后端（`axum` + `tokio` + `rustls` + `rcgen`）、命令行指挥端和全部前端静态页（`rust-embed`）全部静态编译进**单个 `aistream.exe` / `aistream`**，无需 Python、无需 `openssl`、无需 `cryptography`。
- **⚡ 原生系统能力，告别子进程开销**：
  - **动态 SAN 证书**：内存毫秒级生成 ECDSA P-256 自签名证书；切换 Wi-Fi / 手机热点后自动热更新证书 SAN，无需重启服务。
  - **原生网卡识别**：直接读取系统网卡列表，优先选中真实 `WLAN / Wi-Fi` 网卡，自动过滤 VMware、Clash/Meta、WSL、VirtualBox 等虚拟网卡。
  - **原生剪贴板**：通过 `arboard` 进程内毫秒级写入 Windows / macOS / Linux 剪贴板。
  - **结构化日志与按天轮转**：基于 `tracing` 输出带本地时间戳的分级日志到终端（`stderr`）与 `logs/aistream.YYYY-MM-DD.log`，不污染 CLI 的 JSON 标准输出。
  - **零轮询唤醒**：`aistream say-wait` 使用服务端异步事件广播长轮询（`/api/events/wait`），替代磁盘轮询，捕获落盘或手机回消息后 **< 1 ms** 唤醒 AI。
- **🎬 1080p 高清 & 原画截帧**：
  - 优先协商安卓硬件 H.264 编码，锁定 `maintain-resolution` 与局域网高码率（`5~10 Mbps`）。
  - 异步流式写盘 + 原子重命名 + 原生 HTTP `206 Partial Content` Range 视频拖动回放。
- **🤖 跨工程全局 Skill**：执行 `aistream install-skill` 即可自动安装全局 `aistream-director` Skill，在任意 STM32 / MSPM0 / 视觉 / 机器人项目目录里都能直接喊 AI 指挥拍摄并改代码。

---

## 架构一览

```mermaid
flowchart LR
    Phone["📱 安卓手机浏览器<br/>(WebRTC 1080p H.264 / 原画截帧 / 语音指挥条)"]
    Server["🦀 aistream (单文件 Rust)<br/>HTTPS · WSS 信令 · 异步流式落盘 · 动态 SAN · 原生剪贴板"]
    PC["💻 电脑控制台<br/>(实时预览 · 存10秒 · 录制 · 对话同步)"]
    AI["🤖 AI 编程助手 (任意代码仓库)<br/>aistream say-wait / read_file 直接看视频改代码"]

    Phone <-->|"P2P WebRTC 低延迟视频流"| PC
    Phone <-->|"WSS 信令 / 遥控 / 双向聊天 / 极速快传"| Server
    PC <-->|"WSS 信令 / 录像落盘 / 自动复制剪贴板"| Server
    AI <-->|"aistream say-wait (零轮询事件唤醒) & captures/"| Server
```

---

## 构建与运行

### 1. 编译单文件二进制

推荐使用 `rust_build` conda 环境（或系统已有的 `cargo`）：

```powershell
conda activate rust_build
cargo build --release
```

编译产物位于 `target\release\aistream.exe`（可复制到仓库根目录或任意目录单独分发使用）。

### 2. 启动服务

```powershell
# 直接启动服务（Windows 也可直接双击 aistream.exe）
.\aistream.exe

# 启动并自动打开电脑控制台浏览器
.\aistream.exe serve --open

# 自定义端口、局域网 IP 或调整日志级别（支持 trace/debug/info/warn/error，也可用 RUST_LOG）
.\aistream.exe serve --port 9443 --host-ip 192.168.1.100 --log-level debug

# 仅输出到终端，不写 logs/ 日志文件
.\aistream.exe serve --no-log-file
```

### 3. 手机扫码连接

1. 电脑浏览器打开 `https://127.0.0.1:8443/`（首次自签名证书提示点 **高级 → 继续前往**）。
2. 安卓手机扫描控制台右上角或终端里的二维码（如用微信扫，请点右上角 **`...` → 在浏览器中打开**）。
3. 手机首次访问同样点一次 **高级 → 继续前往**，点击 **「▶ 开始实时推流」** 即可。

### 4. 电脑端快捷键

| 快捷键 | 功能 |
| :--- | :--- |
| `B` | 保存过去 ~10 秒实时画面（环形回溯缓存） |
| `R` | 开始 / 停止手动录制 |
| `S` | 触发手机本地 1080p 原画高清截帧 |

---

## 对接 AI 助手（AI 现场导演模式）

### 一键安装跨工程全局 Skill

```powershell
.\aistream.exe install-skill
```

命令会自动把当前 `aistream.exe` 绝对路径写入 `%USERPROFILE%\.agents\skills\aistream-director\SKILL.md`（Linux/macOS 为 `~/.agents/skills/aistream-director/SKILL.md`）。

### Director CLI 速查

```powershell
# 查看服务状态、手机扫码地址与在线设备数
aistream status

# 发送指令到手机屏幕（高亮 + 震动 + 中文语音播报），并零空窗等待下一次截帧/录像/回复
aistream say-wait "请把镜头放低对准前轮，跑一次过弯后点【存10秒】"

# 仅发送指令到手机（不阻塞等待；加 --no-speak 静默显示）
aistream say "画面很清楚，可以停了，我现在开始调 PID 参数！"

# 仅等待下一次截帧或手机消息
aistream wait --timeout 3600

# 查看最近捕获的媒体文件路径和聊天记录
aistream latest
```

---

## 进阶：安卓 USB 有线零警告模式

如果手机插了 USB 数据线并已开启 USB 调试，可彻底绕过 Wi-Fi 波动与自签名证书弹窗：

```powershell
adb reverse tcp:8443 tcp:8443
aistream serve --http
```

然后安卓 Chrome 直接打开 `http://localhost:8443/phone`，电脑打开 `http://127.0.0.1:8443/`。

---

## 目录结构

```text
aistream/
├── Cargo.toml                 # Rust 工程配置与纯 Rust 依赖
├── src/
│   ├── main.rs                # 统一 CLI 入口（默认启动 serve）
│   ├── logging.rs             # tracing 分级日志与 logs/ 按天轮转异步写盘
│   ├── server.rs              # Axum HTTPS/HTTP 路由、内嵌静态资源、Range 回放
│   ├── ws.rs                  # /ws/pc 与 /ws/phone WebSocket 信令与聊天转发
│   ├── state.rs               # 全局状态、.chat.jsonl 持久化、零轮询事件总线
│   ├── upload.rs              # 异步流式上传、原子落盘与剪贴板联动
│   ├── tls.rs                 # rcgen + rustls 自签名证书与动态 SAN 热更新
│   ├── net_ip.rs              # 原生跨平台网卡枚举与物理网卡优先级排序
│   ├── qr.rs                  # SVG 与终端 Unicode 二维码生成
│   ├── cli.rs                 # status / say / wait / say-wait / latest / install-skill
│   └── sys.rs                 # 原生剪贴板、打开目录、跨平台路径解析
├── static/
│   ├── pc.html / pc.js        # 电脑调试控制台（编译期内嵌）
│   ├── phone.html / phone.js  # 安卓推流、快传与 AI 指挥终端（编译期内嵌）
│   └── style.css              # 暗色响应式界面样式
├── skill/
│   └── aistream-director/
│       └── SKILL.md           # 可移植 AI Agent Skill 模板（编译期内嵌）
├── captures/                  # (git ignored) 自动保存的视频、截帧与聊天日志
├── certs/                     # (git ignored) 自动生成的本地 HTTPS 自签名证书
└── logs/                      # (git ignored) 按天轮转的服务运行日志 (aistream.YYYY-MM-DD.log)
```

## License

[MIT](./LICENSE)
