(() => {
  const localVideo = document.getElementById("localVideo");
  const phonePlaceholder = document.getElementById("phonePlaceholder");
  const connPill = document.getElementById("connPill");
  const resSelect = document.getElementById("resSelect");

  const directorBanner = document.getElementById("directorBanner");
  const directorText = document.getElementById("directorText");
  const directorTime = document.getElementById("directorTime");
  const btnTtsToggle = document.getElementById("btnTtsToggle");
  const btnReplaySpeech = document.getElementById("btnReplaySpeech");
  const chatList = document.getElementById("chatList");
  const chatInput = document.getElementById("chatInput");
  const btnSendChat = document.getElementById("btnSendChat");

  const btnStartStream = document.getElementById("btnStartStream");
  const btnStopStream = document.getElementById("btnStopStream");
  const btnSwitchCam = document.getElementById("btnSwitchCam");
  const btnTorch = document.getElementById("btnTorch");

  const btnRemoteReplay = document.getElementById("btnRemoteReplay");
  const btnRemoteSnap = document.getElementById("btnRemoteSnap");
  const btnRemoteRec = document.getElementById("btnRemoteRec");

  const inputCameraVideo = document.getElementById("inputCameraVideo");
  const inputGallery = document.getElementById("inputGallery");
  const uploadStatus = document.getElementById("uploadStatus");
  const progressBar = document.getElementById("progressBar");
  const progressFill = document.getElementById("progressFill");
  const toastEl = document.getElementById("toast");

  let ws = null;
  let pc = null;
  let localStream = null;
  let facingMode = "environment";
  let torchOn = false;
  let pcCount = 0;
  let ttsEnabled = true;
  let latestAiText = "";
  let toastTimer = null;

  function showToast(msg, duration = 2600) {
    toastEl.textContent = msg;
    toastEl.classList.add("show");
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => toastEl.classList.remove("show"), duration);
  }

  function speakText(text) {
    if (!text || !("speechSynthesis" in window)) return;
    try {
      window.speechSynthesis.cancel();
      const u = new SpeechSynthesisUtterance(text);
      u.lang = "zh-CN";
      u.rate = 1.08;
      window.speechSynthesis.speak(u);
    } catch {}
  }

  function updateDirectorBanner(msg, announce = false) {
    latestAiText = msg.text || "";
    directorText.textContent = latestAiText || "等待 AI 指令…";
    directorTime.textContent = msg.time || "";
    if (announce) {
      directorBanner.classList.remove("flash");
      void directorBanner.offsetWidth;
      directorBanner.classList.add("flash");
      if (navigator.vibrate) {
        try { navigator.vibrate([120, 60, 120]); } catch {}
      }
      if (ttsEnabled && msg.speak !== false) {
        speakText(latestAiText);
      }
    }
  }

  function appendChatBubble(msg, announce = false) {
    if (msg.sender === "ai") {
      updateDirectorBanner(msg, announce);
    }
    const div = document.createElement("div");
    const cls = ["ai", "phone", "pc", "capture"].includes(msg.sender) ? msg.sender : "capture";
    div.className = `chat-bubble ${cls}`;
    const who =
      msg.sender === "ai"
        ? "🤖 AI 指挥"
        : msg.sender === "phone"
        ? "📱 我"
        : msg.sender === "pc"
        ? "💻 电脑"
        : "🎬 系统";
    div.innerHTML = `<div class="chat-meta">${who} · ${msg.time || ""}</div><div></div>`;
    div.lastElementChild.textContent = msg.text || "";
    chatList.appendChild(div);
    chatList.scrollTop = chatList.scrollHeight;
  }

  async function loadChatHistory() {
    try {
      const res = await fetch("/api/chat");
      const data = await res.json();
      chatList.innerHTML = "";
      let lastAi = null;
      for (const m of data.messages || []) {
        appendChatBubble(m, false);
        if (m.sender === "ai") lastAi = m;
      }
      if (lastAi) updateDirectorBanner(lastAi, false);
    } catch {}
  }

  async function sendPhoneMessage(text) {
    const clean = (text || "").trim();
    if (!clean) return;
    if (ws && ws.readyState === WebSocket.OPEN) {
      ws.send(JSON.stringify({ type: "chat-send", text: clean }));
    } else {
      await fetch("/api/chat", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ sender: "phone", text: clean, speak: false }),
      });
    }
  }

  function setStreamingUI(active) {
    btnStartStream.disabled = active;
    btnStopStream.disabled = !active;
    btnSwitchCam.disabled = !active;
    btnRemoteReplay.disabled = !active;
    btnRemoteSnap.disabled = !active;
    btnRemoteRec.disabled = !active;
    phonePlaceholder.classList.toggle("hidden", active);
    if (!active) {
      btnTorch.disabled = true;
      torchOn = false;
      btnTorch.textContent = "🔦 闪光灯: 关";
    }
  }

  function checkTorchSupport() {
    const track = localStream?.getVideoTracks?.()[0];
    if (!track || !track.getCapabilities) {
      btnTorch.disabled = true;
      return;
    }
    const caps = track.getCapabilities();
    btnTorch.disabled = !caps.torch;
  }

  async function startCamera() {
    if (!navigator.mediaDevices || !navigator.mediaDevices.getUserMedia) {
      showToast("浏览器禁止访问摄像头：请确认网址是 https:// 或 localhost", 4500);
      return false;
    }
    stopCameraOnly();
    const is1080 = resSelect.value === "1080";
    const constraints = {
      audio: false,
      video: {
        facingMode: { ideal: facingMode },
        width: { ideal: is1080 ? 1920 : 1280 },
        height: { ideal: is1080 ? 1080 : 720 },
        frameRate: { ideal: 30, max: 60 },
      },
    };
    try {
      localStream = await navigator.mediaDevices.getUserMedia(constraints);
      const vTrack = localStream.getVideoTracks()[0];
      if (vTrack && "contentHint" in vTrack) {
        vTrack.contentHint = "detail"; // Tell WebRTC never to downscale spatial detail
      }
      localVideo.srcObject = localStream;
      setStreamingUI(true);
      checkTorchSupport();
      if (vTrack && vTrack.getSettings) {
        const s = vTrack.getSettings();
        showToast(`📷 相机已开启: ${s.width || "?"}×${s.height || "?"} @ ${Math.round(s.frameRate || 30)}fps`);
      }
      return true;
    } catch (err) {
      showToast(`打开摄像头失败: ${err.message}`, 4000);
      return false;
    }
  }

  function stopCameraOnly() {
    if (localStream) {
      localStream.getTracks().forEach((t) => t.stop());
      localStream = null;
    }
    localVideo.srcObject = null;
  }

  function closePeer() {
    if (pc) {
      try { pc.close(); } catch {}
      pc = null;
    }
  }

  function boostSdpBitrate(sdp, startKbps = 4500, minKbps = 2500, maxKbps = 10000) {
    const lines = sdp.split("\r\n");
    const videoCodecPts = new Set();
    let inVideo = false;

    for (const line of lines) {
      if (line.startsWith("m=")) {
        inVideo = line.startsWith("m=video ");
      } else if (inVideo) {
        const m = line.match(/^a=rtpmap:(\d+)\s+(H264|VP8|VP9|AV1)\/90000/i);
        if (m) videoCodecPts.add(m[1]);
      }
    }

    const out = [];
    inVideo = false;
    const seenFmtpPts = new Set();
    for (const line of lines) {
      if (line.startsWith("m=")) {
        inVideo = line.startsWith("m=video ");
        out.push(line);
        if (inVideo) out.push(`b=AS:${maxKbps}`);
        continue;
      }
      if (inVideo) {
        const fm = line.match(/^a=fmtp:(\d+)\s+(.*)$/);
        if (fm && videoCodecPts.has(fm[1]) && !fm[2].includes("apt=")) {
          seenFmtpPts.add(fm[1]);
          if (!fm[2].includes("x-google-start-bitrate")) {
            out.push(`${line};x-google-min-bitrate=${minKbps};x-google-start-bitrate=${startKbps};x-google-max-bitrate=${maxKbps}`);
            continue;
          }
        }
      }
      out.push(line);
    }

    // Add fmtp for matched video codecs that had no existing fmtp line (e.g. VP8)
    const finalLines = [];
    inVideo = false;
    for (const line of out) {
      if (line.startsWith("m=")) inVideo = line.startsWith("m=video ");
      finalLines.push(line);
      if (inVideo) {
        const rm = line.match(/^a=rtpmap:(\d+)\s+(H264|VP8|VP9|AV1)\/90000/i);
        if (rm && !seenFmtpPts.has(rm[1])) {
          finalLines.push(`a=fmtp:${rm[1]} x-google-min-bitrate=${minKbps};x-google-start-bitrate=${startKbps};x-google-max-bitrate=${maxKbps}`);
          seenFmtpPts.add(rm[1]);
        }
      }
    }
    return finalLines.join("\r\n");
  }

  async function applySenderQualityParams() {
    if (!pc) return;
    const is1080 = resSelect.value === "1080";
    const maxBitrate = is1080 ? 8_000_000 : 4_000_000;
    for (const sender of pc.getSenders()) {
      if (sender.track && sender.track.kind === "video") {
        try {
          const params = sender.getParameters();
          params.degradationPreference = "maintain-resolution";
          if (!params.encodings || params.encodings.length === 0) {
            params.encodings = [{}];
          }
          params.encodings[0].maxBitrate = maxBitrate;
          params.encodings[0].scaleResolutionDownBy = 1.0;
          params.encodings[0].priority = "high";
          await sender.setParameters(params);
        } catch {}
      }
    }
  }

  async function sendOffer() {
    if (!localStream || !ws || ws.readyState !== WebSocket.OPEN) return;
    closePeer();

    pc = new RTCPeerConnection({ iceServers: [] });
    const is1080 = resSelect.value === "1080";

    localStream.getTracks().forEach((track) => {
      const sender = pc.addTrack(track, localStream);
      if (track.kind === "video") {
        // Prefer hardware H.264 on Android so CPU overuse does not downscale resolution
        try {
          const transceiver = pc.getTransceivers().find((t) => t.sender === sender);
          if (transceiver && transceiver.setCodecPreferences && RTCRtpSender.getCapabilities) {
            const codecs = RTCRtpSender.getCapabilities("video")?.codecs || [];
            const h264 = codecs.filter((c) => c.mimeType.toLowerCase() === "video/h264");
            const rest = codecs.filter((c) => c.mimeType.toLowerCase() !== "video/h264");
            if (h264.length > 0) {
              transceiver.setCodecPreferences([...h264, ...rest]);
            }
          }
        } catch {}
      }
    });

    pc.onicecandidate = (e) => {
      if (e.candidate && ws && ws.readyState === WebSocket.OPEN) {
        ws.send(JSON.stringify({ type: "ice", candidate: e.candidate }));
      }
    };

    const offer = await pc.createOffer();
    try {
      const boostedOffer = {
        type: offer.type,
        sdp: boostSdpBitrate(offer.sdp, is1080 ? 5000 : 3000, is1080 ? 2500 : 1500, is1080 ? 10000 : 5000),
      };
      await pc.setLocalDescription(boostedOffer);
    } catch {
      await pc.setLocalDescription(offer);
    }
    await applySenderQualityParams();
    ws.send(JSON.stringify({ type: "offer", sdp: pc.localDescription }));
  }

  async function startStreaming() {
    const ok = await startCamera();
    if (!ok) return;
    if (ws && ws.readyState === WebSocket.OPEN) {
      ws.send(JSON.stringify({ type: "phone-ready" }));
      await sendOffer();
      showToast("已开始向电脑实时推流");
    } else {
      showToast("摄像头已开，等待连上电脑...");
    }
  }

  function stopStreaming() {
    closePeer();
    stopCameraOnly();
    setStreamingUI(false);
    if (ws && ws.readyState === WebSocket.OPEN) {
      ws.send(JSON.stringify({ type: "phone-stopped" }));
    }
    showToast("已停止推流");
  }

  async function takeLocalSnapshotHD() {
    if (!localStream || localVideo.videoWidth === 0) {
      showToast("摄像头未就绪");
      return;
    }
    const w = localVideo.videoWidth;
    const h = localVideo.videoHeight;
    const canvas = document.createElement("canvas");
    canvas.width = w;
    canvas.height = h;
    canvas.getContext("2d").drawImage(localVideo, 0, 0, w, h);
    canvas.toBlob(
      async (blob) => {
        if (!blob) return;
        const qs = new URLSearchParams({ filename: `hd_${w}x${h}.jpg`, kind: "snapshot" });
        const res = await fetch(`/api/upload?${qs.toString()}`, {
          method: "POST",
          headers: { "Content-Type": "image/jpeg" },
          body: blob,
        });
        if (res.ok) {
          showToast(`📸 已直传原画截帧 (${w}×${h})`, 2600);
        }
      },
      "image/jpeg",
      0.95
    );
  }

  function connectWS() {
    const proto = location.protocol === "https:" ? "wss" : "ws";
    ws = new WebSocket(`${proto}://${location.host}/ws/phone`);

    ws.onopen = () => {
      connPill.textContent = "已连上电脑";
      connPill.classList.add("online");
      if (localStream) {
        ws.send(JSON.stringify({ type: "phone-ready" }));
        sendOffer();
      }
    };

    ws.onclose = () => {
      connPill.textContent = "重连电脑中...";
      connPill.classList.remove("online");
      setTimeout(connectWS, 1500);
    };

    ws.onmessage = async (ev) => {
      const msg = JSON.parse(ev.data);
      if (msg.type === "status") {
        pcCount = msg.pc_count || 0;
      } else if (msg.type === "request-offer") {
        if (localStream) await sendOffer();
      } else if (msg.type === "request-hd-snapshot") {
        if (localStream) await takeLocalSnapshotHD();
      } else if (msg.type === "answer" && pc) {
        await pc.setRemoteDescription(new RTCSessionDescription(msg.sdp));
        await applySenderQualityParams();
      } else if (msg.type === "ice" && pc && msg.candidate) {
        try {
          await pc.addIceCandidate(new RTCIceCandidate(msg.candidate));
        } catch {}
      } else if (msg.type === "capture-added" && msg.item) {
        showToast(`✅ 已保存 ${msg.item.name} 并通知 AI`, 2600);
      } else if (msg.type === "chat-message" && msg.message) {
        appendChatBubble(msg.message, true);
      } else if (msg.type === "chat-cleared") {
        chatList.innerHTML = "";
        directorText.textContent = "对话已清空，等待新指令…";
      }
    };
  }

  function sendRemoteCmd(action) {
    // Always grab full-res uncompressed native camera frame directly on phone for snapshots!
    if (action === "snapshot" && localStream) {
      takeLocalSnapshotHD();
      return;
    }
    if (!ws || ws.readyState !== WebSocket.OPEN) {
      showToast("未连上电脑");
      return;
    }
    if (pcCount === 0) {
      showToast("请先在电脑打开控制台页面，才能使用存10秒/录制", 3200);
      return;
    }
    ws.send(JSON.stringify({ type: "remote-cmd", action }));
  }

  // --- Quick File Upload with Progress ---
  function uploadSingleFile(file, kind) {
    return new Promise((resolve, reject) => {
      const qs = new URLSearchParams({ filename: file.name || "upload.bin", kind });
      const xhr = new XMLHttpRequest();
      xhr.open("POST", `/api/upload?${qs.toString()}`);
      xhr.setRequestHeader("Content-Type", file.type || "application/octet-stream");
      xhr.upload.onprogress = (e) => {
        if (e.lengthComputable) {
          const pct = Math.round((e.loaded / e.total) * 100);
          progressFill.style.width = `${pct}%`;
          uploadStatus.textContent = `正在上传 ${file.name} (${pct}%)...`;
        }
      };
      xhr.onload = () => {
        if (xhr.status >= 200 && xhr.status < 300) {
          resolve(JSON.parse(xhr.responseText));
        } else {
          reject(new Error(`HTTP ${xhr.status}`));
        }
      };
      xhr.onerror = () => reject(new Error("网络传输失败"));
      xhr.send(file);
    });
  }

  async function handleFileSelect(files, kind) {
    if (!files || files.length === 0) return;
    progressBar.classList.add("active");
    let count = 0;
    try {
      for (const file of files) {
        progressFill.style.width = "0%";
        await uploadSingleFile(file, kind);
        count++;
      }
      uploadStatus.textContent = `✅ 已秒传 ${count} 个文件到电脑并通知 AI！`;
      showToast(`✅ 上传成功 (${count}个)！`, 3000);
    } catch (err) {
      uploadStatus.textContent = `❌ 上传失败: ${err.message}`;
      showToast(`上传失败: ${err.message}`, 3500);
    } finally {
      setTimeout(() => {
        progressBar.classList.remove("active");
        progressFill.style.width = "0%";
      }, 1200);
    }
  }

  // --- Events ---
  btnTtsToggle.onclick = () => {
    ttsEnabled = !ttsEnabled;
    btnTtsToggle.textContent = ttsEnabled ? "🔊 语音: 开" : "🔇 语音: 关";
    if (ttsEnabled) speakText("语音播报已开启");
  };
  btnReplaySpeech.onclick = () => {
    if (latestAiText) speakText(latestAiText);
  };

  btnSendChat.onclick = async () => {
    const val = chatInput.value;
    chatInput.value = "";
    await sendPhoneMessage(val);
  };
  chatInput.addEventListener("keydown", async (e) => {
    if (e.key === "Enter") {
      const val = chatInput.value;
      chatInput.value = "";
      await sendPhoneMessage(val);
    }
  });
  document.querySelectorAll("[data-chip]").forEach((btn) => {
    btn.onclick = () => sendPhoneMessage(btn.getAttribute("data-chip"));
  });

  btnStartStream.onclick = startStreaming;
  btnStopStream.onclick = stopStreaming;

  btnSwitchCam.onclick = async () => {
    facingMode = facingMode === "environment" ? "user" : "environment";
    torchOn = false;
    btnTorch.textContent = "🔦 闪光灯: 关";
    await startStreaming();
  };

  resSelect.onchange = async () => {
    if (localStream) await startStreaming();
  };

  btnTorch.onclick = async () => {
    const track = localStream?.getVideoTracks?.()[0];
    if (!track) return;
    torchOn = !torchOn;
    try {
      await track.applyConstraints({ advanced: [{ torch: torchOn }] });
      btnTorch.textContent = torchOn ? "🔦 闪光灯: 开" : "🔦 闪光灯: 关";
    } catch {
      torchOn = false;
      showToast("当前镜头不支持闪光灯控制");
    }
  };

  btnRemoteReplay.onclick = () => sendRemoteCmd("replay10s");
  btnRemoteSnap.onclick = () => sendRemoteCmd("snapshot");
  btnRemoteRec.onclick = () => sendRemoteCmd("toggle-record");

  inputCameraVideo.onchange = () => {
    handleFileSelect(inputCameraVideo.files, "cam");
    inputCameraVideo.value = "";
  };
  inputGallery.onchange = () => {
    handleFileSelect(inputGallery.files, "upload");
    inputGallery.value = "";
  };

  loadChatHistory();
  connectWS();
})();
