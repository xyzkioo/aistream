# AIStream 🎥🤖

> **零额外依赖 · 局域网安卓 1080p 实时推流 & 无损快传 · AI 现场导演调试工具**  
> Zero-dependency LAN Android camera streamer, 10-second replay clipper, and bidirectional AI Director for hardware & smart-car debugging.

[![Python](https://img.shields.io/badge/Python-3.10%2B-3776AB?logo=python&logoColor=white)](https://www.python.org/)
[![Dependencies](https://img.shields.io/badge/Extra%20Deps-Zero%20(stdlib%20%2B%20cryptography)-22c55e)](#环境要求)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](./LICENSE)

---

## 为什么做 AIStream？

在调试**智能小车、机器人、嵌入式硬件**时，很多实际运行现象（PID 震荡、循迹偏航、电机丢步、机构卡顿、屏幕显示异常）根本没法靠纯文字描述清楚。

传统流程非常痛苦：**手机拍视频 → 发微信文件传输助手 → 电脑下载另存 → 拖给 AI 看**，不仅慢、画质还被微信压缩，而且蹲在地上拍车时根本看不到电脑屏幕。

**AIStream** 一次性解决这些痛点：
- 安卓手机**免装 App**，扫码打开网页即刻把后置镜头以 **1080p 硬件 H.264 低延迟**推流到电脑。
- 支持**「保存过去 10 秒」环形回溯**、手动录制、手机本地**原画高清截帧**、原生相机/相册**无损快传**。
- 落盘后**自动把文件路径 / AI 提示词复制到 Windows 剪贴板**，或者通过 **AI 现场导演模式**自动唤醒 AI 编程助手，AI 直接把下一步拍摄视角推到你的手机屏幕上（带**闪烁高亮 + 震动 + 中文语音播报**）！

---

## 核心特性

- **🪶 零额外依赖安装**：纯 Python 标准库（`asyncio` + `ssl` + 自研 RFC 6455 WebSocket + 自研 ISO/IEC 18004 SVG/终端二维码）+ `cryptography`（自动生成含局域网 IP SAN 的本地 HTTPS 证书），无需安装 `fastapi`、`uvicorn`、`pillow`、`aiortc` 或 FFmpeg。
- **🎬 1080p 高清 & 原画截帧**：
  - 优先协商安卓硬件 H.264 编码，锁定 `maintain-resolution` 与局域网高码率（`5~10 Mbps`），防止 WebRTC 自动降分辨率糊屏。
  - 电脑端顶部实时显示实际分辨率、帧率、编码器和码率（如 `1080×1920 · 30fps · H264 · 6.2 Mbps`）。
  - **原画截帧**：无论在电脑还是手机点击「📸 截帧」，均直接从手机本地未压缩 1080p 相机流抓取 95% 画质原图直传。
- **⏪ 过去 10 秒高光回溯**：电脑端双缓冲交错录制，小车跑偏后再按一下快捷键 **`B`**（或手机点「⏪ 存10秒」），立刻导出完整可播放的过去 6~12 秒视频。
- **🤖 AI 现场导演模式（双向联动）**：
  - 手机页面顶部固定显示 **AI 指挥卡片**，收到新指令自动高亮闪烁 + 震动 + 中文 TTS 语音播报。
  - 手机自带 **💬 双向聊天框 + 4 个单手快捷回复按钮**（支持安卓输入法语音转文字）。
  - 配套 `director.py` CLI 支持 **`say-wait` 零空窗监听**——手机一截帧、一录视频或一回消息，立刻唤醒 AI 读取画面并结合项目代码分析。
- **🧩 跨工程全局 Skill**：附带开箱即用的 `skill/aistream-director/SKILL.md`，安装后在任意 STM32 / MSPM0 / 视觉 / 机器人项目目录里都能直接喊 AI 指挥拍摄并改代码。
- **🌐 智能识别真实物理网卡**：Windows 下自动解析 `ipconfig`，优先选中真实 `WLAN / Wi-Fi` 网卡，自动把 VMware、Clash/Meta、WSL、VirtualBox 等虚拟网卡排到后面，并支持下拉框一键切换与刷新自动更新 IP。

---

## 架构一览

```mermaid
flowchart LR
    Phone["📱 安卓手机浏览器<br/>(WebRTC 1080p H.264 / 原画截帧 / 语音指挥条)"]
    Server["🐍 server.py (纯 stdlib + cryptography)<br/>HTTPS · WebSocket 信令 · 原子流式落盘 · 剪贴板"]
    PC["💻 电脑控制台<br/>(实时预览 · 存10秒 · 录制 · 对话同步)"]
    AI["🤖 AI 编程助手 (任意代码仓库)<br/>director.py say-wait / read_file 直接看视频改代码"]

    Phone <-->|"P2P WebRTC 低延迟视频流"| PC
    Phone <-->|"WSS 信令 / 遥控 / 双向聊天 / 极速快传"| Server
    PC <-->|"WSS 信令 / 录像落盘 / 自动复制剪贴板"| Server
    AI <-->|"director.py say-wait & captures/"| Server
```

---

## 快速开始

### 环境要求
- **Python 3.10+**
- 仅需 `cryptography`（大多数 Conda/Python 环境已自带；如未安装执行 `pip install cryptography` 即可）
- 手机端：安卓 **Chrome / Edge / 系统浏览器**（与电脑连同一 Wi-Fi 或手机热点）

### 1. 克隆并启动
```powershell
git clone https://github.com/xyzkioo/aistream.git
cd aistream
python server.py
```
*(Windows 也可以直接双击 `start.bat`，会自动启动服务并打开电脑控制台 `https://127.0.0.1:8443/`。)*

### 2. 手机扫码连接
1. 电脑浏览器打开 `https://127.0.0.1:8443/`（首次自签名证书提示点 **高级 → 继续前往**）。
2. 安卓手机扫描控制台右上角或终端里的二维码（如用微信扫，请点右上角 **`...` → 在浏览器中打开**，不要停留在微信内置浏览器中）。
3. 手机首次访问同样点一次 **高级 → 继续前往**，点击 **「▶ 开始实时推流」** 即可。

### 3. 电脑端快捷键
| 快捷键 | 功能 |
| :--- | :--- |
| `B` | 保存过去 ~10 秒实时画面（环形回溯缓存） |
| `R` | 开始 / 停止手动录制 |
| `S` | 触发手机本地 1080p 原画高清截帧 |

---

## 对接 AI 助手（AI 现场导演模式）

### 安装跨工程全局 Skill
在项目目录中双击 **`install_skill.bat`**，会自动将 `skill/aistream-director/SKILL.md` 中的路径替换为你的本机实际目录，并复制到 `%USERPROFILE%\.agents\skills\aistream-director\SKILL.md`。

安装完成后，在**任意硬件/小车代码仓库**的 AI 对话中，直接说：
- *“启动 AIStream 指挥我拍小车”*
- *“看刚才拍的最新视频，分析一下过弯为什么抖动”*

### `director.py` 命令行速查
```powershell
# 查看服务状态、手机扫码地址与在线设备数
python director.py status

# 发送指令到手机屏幕（高亮 + 震动 + 中文语音播报），并零空窗等待下一次截帧/录像/回复
python director.py say-wait "请把镜头放低对准前轮，跑一次过弯后点【存10秒】"

# 仅发送指令到手机（不阻塞等待）
python director.py say "画面很清楚，可以停了，我现在开始调 PID 参数！"

# 查看最近捕获的媒体文件路径和聊天记录
python director.py latest
```

---

## 进阶：安卓 USB 有线零警告模式

如果手机插了 USB 数据线并已开启 USB 调试，可彻底绕过 Wi-Fi 波动与自签名证书弹窗：

```powershell
adb reverse tcp:8443 tcp:8443
python server.py --http
```

然后安卓 Chrome 直接打开 `http://localhost:8443/phone`，电脑打开 `http://127.0.0.1:8443/`。

---

## 目录结构

```text
aistream/
├── server.py                  # 零依赖 HTTPS + WebSocket + 流式上传 + 剪贴板服务
├── director.py                # AI 指挥与零空窗守望 CLI
├── qr_svg.py                  # 零依赖纯 Python ISO/IEC 18004 二维码生成
├── start.bat                  # Windows 一键启动脚本
├── install_skill.bat          # 一键安装跨工程全局 AI Skill
├── static/
│   ├── pc.html / pc.js        # 电脑调试控制台
│   ├── phone.html / phone.js  # 安卓推流、快传与 AI 指挥终端
│   └── style.css              # 暗色响应式界面样式
├── skill/
│   └── aistream-director/
│       └── SKILL.md           # 可移植 AI Agent Skill 模板
├── captures/                  # (git ignored) 自动保存的视频、截帧与聊天日志
└── certs/                     # (git ignored) 自动生成的本地 HTTPS 自签名证书
```

---

## 常见问题排查

1. **手机扫码打不开网页？**
   - 确认手机和电脑在**同一个局域网/热点**下。如果中途切换了 Wi-Fi/热点，按 `F5` 刷新电脑控制台即可自动刷新出新 IP 和新二维码。
   - 学校/公司公共 Wi-Fi 常开启 **AP 隔离**，建议改为手机开热点给电脑连，或使用 **USB `adb reverse`** 模式。
   - 不要留在微信内置浏览器里打开，请使用安卓自带浏览器 / Chrome / Edge。
   - 检查 Windows 防火墙是否放行了 `python.exe` 或 `8443` 端口。
2. **手机没有语音播报？**
   - 手机浏览器要求至少有一次点击交互才会解锁语音合成，点一下「开始实时推流」或右上角「🔊 语音」按钮即可。
3. **启动参数**
   ```powershell
   python server.py --port 9443 --host-ip 192.168.1.100
   ```

## License

[MIT](./LICENSE)
