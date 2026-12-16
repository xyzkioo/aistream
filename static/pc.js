(() => {
  const remoteVideo = document.getElementById("remoteVideo");
  const stagePlaceholder = document.getElementById("stagePlaceholder");
  const wsPill = document.getElementById("wsPill");
  const phonePill = document.getElementById("phonePill");
  const streamPill = document.getElementById("streamPill");
  const recPill = document.getElementById("recPill");

  const btnReplay = document.getElementById("btnReplay");
  const btnRecord = document.getElementById("btnRecord");
  const btnSnapshot = document.getElementById("btnSnapshot");
  const btnRotate = document.getElementById("btnRotate");
  const btnFullscreen = document.getElementById("btnFullscreen");
  const btnReconnect = document.getElementById("btnReconnect");
  const btnOpenFolder = document.getElementById("btnOpenFolder");

  const qrImg = document.getElementById("qrImg");
  const ipSelect = document.getElementById("ipSelect");
  const phoneUrlBox = document.getElementById("phoneUrlBox");
  const schemeTag = document.getElementById("schemeTag");

  const chkAutoCopy = document.getElementById("chkAutoCopy");
  const promptTemplate = document.getElementById("promptTemplate");
  const pcChatList = document.getElementById("pcChatList");
  const pcChatInput = document.getElementById("pcChatInput");
  const btnPcSendChat = document.getElementById("btnPcSendChat");
  const btnClearChat = document.getElementById("btnClearChat");
  const captureList = document.getElementById("captureList");
  const captureCount = document.getElementById("captureCount");
  const toastEl = document.getElementById("toast");

  let ws = null;
  let pc = null;
  let remoteStream = null;
  let rotationDeg = 0;
  let appInfo = null;

  // Manual recorder state
  let manualRecorder = null;
  let manualChunks = [];
  let recTimerId = null;
  let recStartTime = 0;

  // Dual-staggered rolling replay buffer (always keeps 6~12s of valid playable video)
  const ROLLING_HALF_MS = 6000;
  let rollingRecorders = [];
  let rollingIntervalId = null;

  let toastTimer = null;
  function showToast(msg, duration = 2800) {
    toastEl.textContent = msg;
    toastEl.classList.add("show");
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => toastEl.classList.remove("show"), duration);
  }

  // Live WebRTC stats polling (resolution, fps, bitrate, codec)
  let statsTimerId = null;
  let lastBytesReceived = 0;
  let lastStatsTs = 0;

  function startStatsPolling() {
    stopStatsPolling();
    lastBytesReceived = 0;
    lastStatsTs = 0;
    statsTimerId = setInterval(async () => {
      if (!pc || !remoteStream) return;
      try {
        const stats = await pc.getStats();
        let codecName = "";
        const codecs = new Map();
        stats.forEach((r) => {
          if (r.type === "codec") codecs.set(r.id, (r.mimeType || "").replace("video/", "").toUpperCase());
        });
        stats.forEach((r) => {
          if (r.type === "inbound-rtp" && r.kind === "video") {
            const w = r.frameWidth || remoteVideo.videoWidth || 0;
            const h = r.frameHeight || remoteVideo.videoHeight || 0;
            const fps = Math.round(r.framesPerSecond || 0);
            codecName = codecs.get(r.codecId) || "";
            let mbpsStr = "";
            if (lastStatsTs > 0 && r.timestamp > lastStatsTs) {
              const dtSec = (r.timestamp - lastStatsTs) / 1000;
              const dBytes = (r.bytesReceived || 0) - lastBytesReceived;
              if (dtSec > 0 && dBytes >= 0) {
                mbpsStr = ` · ${((dBytes * 8) / dtSec / 1_000_000).toFixed(1)} Mbps`;
              }
            }
            lastBytesReceived = r.bytesReceived || 0;
            lastStatsTs = r.timestamp;
            if (w && h) {
              streamPill.textContent = `${w}×${h} · ${fps}fps${codecName ? " · " + codecName : ""}${mbpsStr}`;
            }
          }
        });
      } catch {}
    }, 1500);
  }

  function stopStatsPolling() {
    clearInterval(statsTimerId);
    statsTimerId = null;
  }

  function pickMimeType() {
    const candidates = [
      "video/webm;codecs=h264",
      "video/webm;codecs=vp9",
      "video/webm;codecs=vp8",
      "video/webm",
      "video/mp4",
    ];
    for (const m of candidates) {
      if (window.MediaRecorder && MediaRecorder.isTypeSupported(m)) return m;
    }
    return "";
  }

  function formatSize(bytes) {
    if (bytes < 1024) return `${bytes} B`;
    if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
    return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
  }

  function setStreamControlsEnabled(enabled) {
    btnReplay.disabled = !enabled;
    btnRecord.disabled = !enabled;
    btnSnapshot.disabled = !enabled;
  }

  // --- Rolling 10s Replay Buffer ---
  function startOneRollingRecorder() {
    if (!remoteStream) return null;
    const mimeType = pickMimeType();
    const opts = mimeType
      ? { mimeType, videoBitsPerSecond: 8_000_000 }
      : { videoBitsPerSecond: 8_000_000 };
    const rec = new MediaRecorder(remoteStream, opts);
    const entry = { rec, chunks: [], startedAt: Date.now(), saveOnStop: false };
    rec.ondataavailable = (e) => {
      if (e.data && e.data.size > 0) entry.chunks.push(e.data);
    };
    rec.onstop = async () => {
      if (entry.saveOnStop && entry.chunks.length > 0) {
        const blob = new Blob(entry.chunks, { type: mimeType || "video/webm" });
        const ext = (mimeType || "").includes("mp4") ? "mp4" : "webm";
        await uploadBlob(blob, `replay10s.${ext}`, "replay10s");
      }
      entry.chunks = [];
    };
    rec.start(1000);
    return entry;
  }

  function startRollingBuffer() {
    stopRollingBuffer();
    if (!remoteStream || !window.MediaRecorder) return;
    const first = startOneRollingRecorder();
    if (first) rollingRecorders.push(first);

    rollingIntervalId = setInterval(() => {
      if (!remoteStream) return;
      const next = startOneRollingRecorder();
      if (next) rollingRecorders.push(next);
      // Keep at most 2 active recorders; discard oldest once a 3rd starts
      while (rollingRecorders.length > 2) {
        const old = rollingRecorders.shift();
        if (old && old.rec.state === "recording") {
          old.saveOnStop = false;
          old.rec.stop();
        }
      }
    }, ROLLING_HALF_MS);
  }

  function stopRollingBuffer() {
    clearInterval(rollingIntervalId);
    rollingIntervalId = null;
    for (const entry of rollingRecorders) {
      if (entry.rec.state === "recording") {
        entry.saveOnStop = false;
        entry.rec.stop();
      }
    }
    rollingRecorders = [];
  }

  async function triggerSaveReplay10s() {
    if (!remoteStream || rollingRecorders.length === 0) {
      showToast("当前没有活跃视频流，无法回溯保存");
      return;
    }
    // Pick the oldest active recorder (has 6~12s of continuous valid frames)
    const oldest = rollingRecorders.shift();
    if (oldest && oldest.rec.state === "recording") {
      oldest.saveOnStop = true;
      oldest.rec.stop();
      showToast("正在保存过去 ~10 秒视频...");
      // Immediately start a fresh replacement recorder
      const fresh = startOneRollingRecorder();
      if (fresh) rollingRecorders.push(fresh);
    }
  }

  // --- Manual Recording ---
  function toggleManualRecord() {
    if (!remoteStream) return;
    if (manualRecorder && manualRecorder.state === "recording") {
      manualRecorder.stop();
      btnRecord.innerHTML = '⏺ 开始录制 <span class="kbd">R</span>';
      btnRecord.classList.remove("btn-danger");
      recPill.style.display = "none";
      recPill.classList.remove("recording");
      clearInterval(recTimerId);
      return;
    }

    const mimeType = pickMimeType();
    manualChunks = [];
    const opts = mimeType
      ? { mimeType, videoBitsPerSecond: 8_000_000 }
      : { videoBitsPerSecond: 8_000_000 };
    manualRecorder = new MediaRecorder(remoteStream, opts);
    manualRecorder.ondataavailable = (e) => {
      if (e.data && e.data.size > 0) manualChunks.push(e.data);
    };
    manualRecorder.onstop = async () => {
      if (manualChunks.length > 0) {
        const blob = new Blob(manualChunks, { type: mimeType || "video/webm" });
        const ext = (mimeType || "").includes("mp4") ? "mp4" : "webm";
        await uploadBlob(blob, `record.${ext}`, "record");
      }
      manualChunks = [];
    };
    manualRecorder.start(500);
    recStartTime = Date.now();
    btnRecord.innerHTML = '⏹ 停止录制 <span class="kbd">R</span>';
    btnRecord.classList.add("btn-danger");
    recPill.style.display = "inline-flex";
    recPill.classList.add("recording");
    recTimerId = setInterval(() => {
      const sec = Math.floor((Date.now() - recStartTime) / 1000);
      const mm = String(Math.floor(sec / 60)).padStart(2, "0");
      const ss = String(sec % 60).padStart(2, "0");
      recPill.textContent = `录制中 ${mm}:${ss}`;
    }, 300);
  }

  // --- Snapshot (ask phone for native uncompressed HD frame first; fallback to PC video canvas) ---
  async function takeSnapshot() {
    if (ws && ws.readyState === WebSocket.OPEN && remoteStream) {
      ws.send(JSON.stringify({ type: "request-hd-snapshot" }));
      showToast("📸 正在向手机请求原画高清截帧...");
      return;
    }
    if (!remoteStream || remoteVideo.videoWidth === 0) {
      showToast("画面尚未就绪");
      return;
    }
    const vw = remoteVideo.videoWidth;
    const vh = remoteVideo.videoHeight;
    const swap = rotationDeg % 180 !== 0;
    const canvas = document.createElement("canvas");
    canvas.width = swap ? vh : vw;
    canvas.height = swap ? vw : vh;
    const ctx = canvas.getContext("2d");
    ctx.translate(canvas.width / 2, canvas.height / 2);
    ctx.rotate((rotationDeg * Math.PI) / 180);
    ctx.drawImage(remoteVideo, -vw / 2, -vh / 2, vw, vh);

    canvas.toBlob(
      async (blob) => {
        if (!blob) return;
        await uploadBlob(blob, "snapshot.jpg", "snapshot");
      },
      "image/jpeg",
      0.95
    );
  }

  async function uploadBlob(blob, filename, kind) {
    const qs = new URLSearchParams({ filename, kind });
    try {
      const res = await fetch(`/api/upload?${qs.toString()}`, {
        method: "POST",
        headers: { "Content-Type": blob.type || "application/octet-stream" },
        body: blob,
      });
      const item = await res.json();
      if (!res.ok) throw new Error(item.error || `HTTP ${res.status}`);
      if (item.copied) {
        showToast(`✅ 已保存 ${item.name} 并自动复制，直接 Ctrl+V 发给 AI！`, 3500);
      } else {
        showToast(`✅ 已保存 ${item.name}`);
      }
    } catch (err) {
      showToast(`保存失败: ${err.message}`);
    }
  }

  // --- WebRTC Receiver ---
  function resetPeerConnection() {
    stopRollingBuffer();
    stopStatsPolling();
    if (pc) {
      try { pc.close(); } catch {}
      pc = null;
    }
    remoteStream = null;
    remoteVideo.srcObject = null;
    stagePlaceholder.classList.remove("hidden");
    streamPill.textContent = "无视频流";
    streamPill.classList.remove("online");
    setStreamControlsEnabled(false);
  }

  function createPeerConnection() {
    resetPeerConnection();
    pc = new RTCPeerConnection({ iceServers: [] });

    pc.onicecandidate = (e) => {
      if (e.candidate && ws && ws.readyState === WebSocket.OPEN) {
        ws.send(JSON.stringify({ type: "ice", candidate: e.candidate }));
      }
    };

    pc.ontrack = (e) => {
      remoteStream = e.streams[0];
      remoteVideo.srcObject = remoteStream;
      stagePlaceholder.classList.add("hidden");
      streamPill.textContent = "直播中 (测速中...)";
      streamPill.classList.add("online");
      setStreamControlsEnabled(true);
      startRollingBuffer();
      startStatsPolling();
    };

    pc.onconnectionstatechange = () => {
      if (!pc) return;
      if (["disconnected", "failed", "closed"].includes(pc.connectionState)) {
        streamPill.textContent = "流已断开";
        streamPill.classList.remove("online");
        setStreamControlsEnabled(false);
        stopRollingBuffer();
        stopStatsPolling();
      }
    };
  }

  function connectWS() {
    const proto = location.protocol === "https:" ? "wss" : "ws";
    ws = new WebSocket(`${proto}://${location.host}/ws/pc`);

    ws.onopen = () => {
      wsPill.textContent = "信令已连接";
      wsPill.classList.add("online");
      ws.send(JSON.stringify({ type: "request-offer" }));
    };

    ws.onclose = () => {
      wsPill.textContent = "信令断开，重连中...";
      wsPill.classList.remove("online");
      setTimeout(connectWS, 1500);
    };

    ws.onmessage = async (ev) => {
      const msg = JSON.parse(ev.data);

      if (msg.type === "status") {
        if (msg.phone_count > 0) {
          phonePill.textContent = `手机已连接 (${msg.phone_count})`;
          phonePill.classList.add("online");
        } else {
          phonePill.textContent = "等待安卓手机扫码...";
          phonePill.classList.remove("online");
        }
      } else if (msg.type === "phone-ready") {
        ws.send(JSON.stringify({ type: "request-offer" }));
      } else if (msg.type === "offer") {
        createPeerConnection();
        await pc.setRemoteDescription(new RTCSessionDescription(msg.sdp));
        const answer = await pc.createAnswer();
        await pc.setLocalDescription(answer);
        ws.send(JSON.stringify({ type: "answer", sdp: pc.localDescription }));
      } else if (msg.type === "ice" && pc && msg.candidate) {
        try {
          await pc.addIceCandidate(new RTCIceCandidate(msg.candidate));
        } catch {}
      } else if (msg.type === "phone-stopped" || msg.type === "peer-disconnected") {
        resetPeerConnection();
      } else if (msg.type === "remote-cmd") {
        if (msg.action === "snapshot") await takeSnapshot();
        else if (msg.action === "replay10s") await triggerSaveReplay10s();
        else if (msg.action === "toggle-record") toggleManualRecord();
      } else if (msg.type === "capture-added") {
        await refreshCaptures();
        if (msg.item && msg.item.copied) {
          showToast(`📥 收到 ${msg.item.name}（已自动复制，直接 Ctrl+V 给 AI）`, 3600);
        }
      } else if (msg.type === "capture-deleted") {
        await refreshCaptures();
      } else if (msg.type === "chat-message" && msg.message) {
        appendPcChatBubble(msg.message);
      } else if (msg.type === "chat-cleared") {
        pcChatList.innerHTML = "";
      }
    };
  }

  function appendPcChatBubble(msg) {
    const div = document.createElement("div");
    const cls = ["ai", "phone", "pc", "capture"].includes(msg.sender) ? msg.sender : "capture";
    div.className = `chat-bubble ${cls}`;
    const who =
      msg.sender === "ai"
        ? "🤖 AI 指挥"
        : msg.sender === "phone"
        ? "📱 手机"
        : msg.sender === "pc"
        ? "💻 电脑"
        : "🎬 系统";
    div.innerHTML = `<div class="chat-meta">${who} · ${msg.time || ""}</div><div></div>`;
    div.lastElementChild.textContent = msg.text || "";
    pcChatList.appendChild(div);
    pcChatList.scrollTop = pcChatList.scrollHeight;
  }

  async function loadPcChat() {
    try {
      const res = await fetch("/api/chat");
      const data = await res.json();
      pcChatList.innerHTML = "";
      for (const m of data.messages || []) appendPcChatBubble(m);
    } catch {}
  }

  async function sendPcChat() {
    const text = (pcChatInput.value || "").trim();
    if (!text) return;
    pcChatInput.value = "";
    await fetch("/api/chat", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ sender: "pc", text, speak: false }),
    });
  }

  // --- Info, Settings & Captures ---
  async function loadInfo() {
    const res = await fetch("/api/info");
    appInfo = await res.json();
    schemeTag.textContent = appInfo.scheme.toUpperCase();
    chkAutoCopy.checked = appInfo.auto_copy;
    promptTemplate.value = appInfo.prompt_template;
    const radio = document.querySelector(`input[name="copyMode"][value="${appInfo.copy_mode}"]`);
    if (radio) radio.checked = true;

    ipSelect.innerHTML = "";
    const labels = appInfo.ip_labels || {};
    for (const ip of appInfo.candidate_ips) {
      const opt = document.createElement("option");
      opt.value = ip;
      opt.textContent = labels[ip] ? `${ip} (${labels[ip]})` : ip;
      if (ip === appInfo.host_ip) opt.selected = true;
      ipSelect.appendChild(opt);
    }
    updateQrDisplay(appInfo.host_ip);
  }

  function updateQrDisplay(ip) {
    const url = `${appInfo.scheme}://${ip}:${appInfo.port}/phone`;
    phoneUrlBox.textContent = url;
    qrImg.src = `/api/qr?ip=${encodeURIComponent(ip)}&t=${Date.now()}`;
  }

  async function saveSettings() {
    const copyMode = document.querySelector('input[name="copyMode"]:checked')?.value || "prompt";
    await fetch("/api/settings", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        auto_copy: chkAutoCopy.checked,
        copy_mode: copyMode,
        prompt_template: promptTemplate.value,
        host_ip: ipSelect.value,
      }),
    });
  }

  async function copyText(text, label) {
    try {
      await fetch("/api/copy", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ text }),
      });
    } catch {
      if (navigator.clipboard) await navigator.clipboard.writeText(text);
    }
    showToast(`📋 已复制${label}，切到对话框 Ctrl+V 即可`);
  }

  async function refreshCaptures() {
    const res = await fetch("/api/captures");
    const data = await res.json();
    const list = data.captures || [];
    captureCount.textContent = String(list.length);
    captureList.innerHTML = "";

    if (list.length === 0) {
      captureList.innerHTML = `<div style="color:var(--muted);font-size:13px;text-align:center;padding:20px 0;">暂无捕获文件，点击左侧截帧/录制或在手机上传视频</div>`;
      return;
    }

    for (const item of list) {
      const div = document.createElement("div");
      div.className = "capture-item";

      let previewHtml = "";
      if (item.media_type === "image") {
        previewHtml = `<img class="capture-preview" src="${item.url}" loading="lazy" alt="${item.name}" />`;
      } else if (item.media_type === "video") {
        previewHtml = `<video class="capture-preview" src="${item.url}" controls preload="metadata"></video>`;
      }

      div.innerHTML = `
        <div class="capture-head">
          <div class="capture-name" title="${item.abs_path}">${item.name}</div>
          <div class="capture-meta">${formatSize(item.size)}</div>
        </div>
        ${previewHtml}
        <div class="capture-actions">
          <button class="btn-sm btn-success" data-act="copy-prompt">📋 复制 AI 提示词</button>
          <button class="btn-sm" data-act="copy-path">路径</button>
          <button class="btn-sm" data-act="delete" style="margin-left:auto;color:#fca5a5;">删除</button>
        </div>
      `;

      div.querySelector('[data-act="copy-prompt"]').onclick = () => {
        const tpl = promptTemplate.value || "{path}";
        copyText(tpl.replace("{path}", item.abs_path), " AI 提示词");
      };
      div.querySelector('[data-act="copy-path"]').onclick = () => {
        copyText(item.abs_path, "文件路径");
      };
      div.querySelector('[data-act="delete"]').onclick = async () => {
        await fetch(`/api/captures/${encodeURIComponent(item.name)}`, { method: "DELETE" });
      };

      captureList.appendChild(div);
    }
  }

  // --- Bind UI events ---
  btnReplay.onclick = triggerSaveReplay10s;
  btnRecord.onclick = toggleManualRecord;
  btnSnapshot.onclick = takeSnapshot;
  btnRotate.onclick = () => {
    rotationDeg = (rotationDeg + 90) % 360;
    remoteVideo.style.transform = `rotate(${rotationDeg}deg)`;
  };
  btnFullscreen.onclick = () => {
    const stage = document.getElementById("videoStage");
    if (!document.fullscreenElement) stage.requestFullscreen?.();
    else document.exitFullscreen?.();
  };
  btnReconnect.onclick = () => {
    if (ws && ws.readyState === WebSocket.OPEN) {
      ws.send(JSON.stringify({ type: "request-offer" }));
      showToast("已向手机重新请求画面");
    }
  };
  btnOpenFolder.onclick = () => fetch("/api/open-folder", { method: "POST" });

  ipSelect.onchange = () => {
    updateQrDisplay(ipSelect.value);
    saveSettings();
  };
  chkAutoCopy.onchange = saveSettings;
  promptTemplate.onchange = saveSettings;
  document.querySelectorAll('input[name="copyMode"]').forEach((r) => {
    r.onchange = saveSettings;
  });

  // Keyboard shortcuts (ignore when typing in textarea/input)
  window.addEventListener("keydown", (e) => {
    if (["INPUT", "TEXTAREA", "SELECT"].includes(document.activeElement?.tagName)) return;
    if (e.key === "b" || e.key === "B") triggerSaveReplay10s();
    else if (e.key === "r" || e.key === "R") toggleManualRecord();
    else if (e.key === "s" || e.key === "S") takeSnapshot();
  });

  btnPcSendChat.onclick = sendPcChat;
  pcChatInput.addEventListener("keydown", (e) => {
    if (e.key === "Enter") sendPcChat();
  });
  btnClearChat.onclick = () => fetch("/api/chat", { method: "DELETE" });

  loadInfo();
  loadPcChat();
  refreshCaptures();
  connectWS();
})();
