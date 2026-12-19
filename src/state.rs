use std::collections::{HashMap, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::Local;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc, Mutex};
use tracing::{debug, warn};

use crate::net_ip::get_lan_ips;
use crate::sys::clean_abs_path;
use crate::tls::DynamicCertResolver;

pub const DEFAULT_PROMPT_TEMPLATE: &str =
    "请分析这个小车运行画面/视频中的现象，并结合代码给出调试建议：{path}";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WsRole {
    Pc,
    Phone,
}

impl WsRole {
    pub fn as_str(self) -> &'static str {
        match self {
            WsRole::Pc => "pc",
            WsRole::Phone => "phone",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: u64,
    pub ts: i64,
    pub time: String,
    pub sender: String,
    pub text: String,
    #[serde(default)]
    pub speak: bool,
    #[serde(default)]
    pub media_name: String,
    #[serde(default)]
    pub media_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaptureItem {
    pub name: String,
    pub url: String,
    pub abs_path: String,
    pub size: u64,
    pub mtime: i64,
    pub media_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copied: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copied_text: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CaptureRecord {
    pub seq: u64,
    pub name: String,
    pub path: String,
    pub size: u64,
}

#[derive(Debug, Clone)]
pub enum ServerEvent {
    Capture(CaptureRecord),
    Chat(ChatMessage),
}

#[derive(Debug, Clone)]
pub struct NetworkState {
    pub host_ip: String,
    pub candidate_ips: Vec<String>,
    pub ip_labels: HashMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct SettingsState {
    pub auto_copy: bool,
    pub copy_mode: String,
    pub prompt_template: String,
}

struct ChatStore {
    messages: Vec<ChatMessage>,
    seq: u64,
}

struct CaptureTracker {
    seq: u64,
    recent: VecDeque<CaptureRecord>,
}

pub struct AppState {
    pub scheme: String,
    pub port: u16,
    pub captures_dir: PathBuf,
    pub chat_log_file: PathBuf,
    pub static_dir_override: Option<PathBuf>,
    pub cert_resolver: Option<Arc<DynamicCertResolver>>,

    network: RwLock<NetworkState>,
    settings: RwLock<SettingsState>,
    chat: Mutex<ChatStore>,
    captures: RwLock<CaptureTracker>,

    next_client_id: AtomicU64,
    pc_clients: RwLock<HashMap<u64, mpsc::UnboundedSender<String>>>,
    phone_clients: RwLock<HashMap<u64, mpsc::UnboundedSender<String>>>,

    event_tx: broadcast::Sender<ServerEvent>,
}

impl AppState {
    pub fn new(
        scheme: String,
        port: u16,
        host_ip_override: Option<String>,
        data_dir: PathBuf,
        static_dir_override: Option<PathBuf>,
        cert_resolver: Option<Arc<DynamicCertResolver>>,
    ) -> anyhow::Result<Arc<Self>> {
        let captures_dir = data_dir.join("captures");
        fs::create_dir_all(&captures_dir)?;
        let chat_log_file = captures_dir.join(".chat.jsonl");

        let (best_ip, candidates, labels) = get_lan_ips();
        let host_ip = host_ip_override
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or(best_ip);

        let (loaded_msgs, loaded_seq) = load_chat_history(&chat_log_file);
        let (event_tx, _) = broadcast::channel(256);

        Ok(Arc::new(Self {
            scheme,
            port,
            captures_dir,
            chat_log_file,
            static_dir_override,
            cert_resolver,
            network: RwLock::new(NetworkState {
                host_ip,
                candidate_ips: candidates,
                ip_labels: labels,
            }),
            settings: RwLock::new(SettingsState {
                auto_copy: true,
                copy_mode: "prompt".to_owned(),
                prompt_template: DEFAULT_PROMPT_TEMPLATE.to_owned(),
            }),
            chat: Mutex::new(ChatStore {
                messages: loaded_msgs,
                seq: loaded_seq,
            }),
            captures: RwLock::new(CaptureTracker {
                seq: 0,
                recent: VecDeque::with_capacity(64),
            }),
            next_client_id: AtomicU64::new(1),
            pc_clients: RwLock::new(HashMap::new()),
            phone_clients: RwLock::new(HashMap::new()),
            event_tx,
        }))
    }

    pub fn network_snapshot(&self) -> NetworkState {
        self.network.read().expect("network lock poisoned").clone()
    }

    pub fn refresh_network_ips(&self, force_best: bool) -> NetworkState {
        let (best_ip, candidates, labels) = get_lan_ips();
        let snapshot = {
            let mut guard = self.network.write().expect("network lock poisoned");
            guard.candidate_ips = candidates;
            guard.ip_labels = labels;
            if force_best || !guard.candidate_ips.contains(&guard.host_ip) {
                guard.host_ip = best_ip;
            }
            guard.clone()
        };

        if let Some(resolver) = &self.cert_resolver {
            let mut all_ips = snapshot.candidate_ips.clone();
            all_ips.push(snapshot.host_ip.clone());
            if let Err(err) = resolver.ensure_ips(&all_ips) {
                warn!(error = %err, "更新 HTTPS SAN 证书失败");
            }
        }

        snapshot
    }

    pub fn update_settings(
        &self,
        auto_copy: Option<bool>,
        copy_mode: Option<String>,
        prompt_template: Option<String>,
        host_ip: Option<String>,
    ) {
        {
            let mut guard = self.settings.write().expect("settings lock poisoned");
            if let Some(v) = auto_copy {
                guard.auto_copy = v;
            }
            if let Some(mode) = copy_mode {
                if mode == "path" || mode == "prompt" {
                    guard.copy_mode = mode;
                }
            }
            if let Some(tpl) = prompt_template {
                guard.prompt_template = if tpl.is_empty() {
                    DEFAULT_PROMPT_TEMPLATE.to_owned()
                } else {
                    tpl
                };
            }
        }

        if let Some(ip) = host_ip {
            let trimmed = ip.trim();
            if !trimmed.is_empty() {
                {
                    let mut net = self.network.write().expect("network lock poisoned");
                    net.host_ip = trimmed.to_owned();
                }
                if let Some(resolver) = &self.cert_resolver {
                    if let Err(err) = resolver.ensure_ips(&[trimmed.to_owned()]) {
                        warn!(ip = %trimmed, error = %err, "切换 host_ip 后更新证书 SAN 失败");
                    }
                }
            }
        }
    }

    pub fn settings_snapshot(&self) -> SettingsState {
        self.settings.read().expect("settings lock poisoned").clone()
    }

    pub fn format_copy_text(&self, abs_path: &str) -> String {
        let settings = self.settings_snapshot();
        if settings.copy_mode == "prompt" {
            settings.prompt_template.replace("{path}", abs_path)
        } else {
            abs_path.to_owned()
        }
    }

    pub async fn info_json(&self) -> Value {
        let net = self.refresh_network_ips(false);
        let settings = self.settings_snapshot();
        let pc_count = self.pc_clients.read().expect("pc lock poisoned").len();
        let phone_count = self.phone_clients.read().expect("phone lock poisoned").len();
        let chat_seq = self.chat.lock().await.seq;
        let capture_seq = self.captures.read().expect("capture lock poisoned").seq;

        json!({
            "scheme": self.scheme,
            "port": self.port,
            "host_ip": net.host_ip,
            "candidate_ips": net.candidate_ips,
            "ip_labels": net.ip_labels,
            "phone_url": format!("{}://{}:{}/phone", self.scheme, net.host_ip, self.port),
            "captures_dir": clean_abs_path(&self.captures_dir),
            "auto_copy": settings.auto_copy,
            "copy_mode": settings.copy_mode,
            "prompt_template": settings.prompt_template,
            "pc_count": pc_count,
            "phone_count": phone_count,
            "chat_seq": chat_seq,
            "capture_seq": capture_seq,
        })
    }

    pub fn register_ws(&self, role: WsRole) -> (u64, mpsc::UnboundedReceiver<String>) {
        let id = self.next_client_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::unbounded_channel();
        let map = match role {
            WsRole::Pc => &self.pc_clients,
            WsRole::Phone => &self.phone_clients,
        };
        map.write().expect("ws lock poisoned").insert(id, tx);
        (id, rx)
    }

    pub fn unregister_ws(&self, role: WsRole, id: u64) {
        let map = match role {
            WsRole::Pc => &self.pc_clients,
            WsRole::Phone => &self.phone_clients,
        };
        map.write().expect("ws lock poisoned").remove(&id);
    }

    pub fn broadcast_to(&self, role: WsRole, payload: &Value) {
        let Ok(text) = serde_json::to_string(payload) else {
            return;
        };
        let map = match role {
            WsRole::Pc => &self.pc_clients,
            WsRole::Phone => &self.phone_clients,
        };
        let mut dead = Vec::new();
        {
            let guard = map.read().expect("ws lock poisoned");
            for (&id, tx) in guard.iter() {
                if tx.send(text.clone()).is_err() {
                    dead.push(id);
                }
            }
        }
        if !dead.is_empty() {
            let mut guard = map.write().expect("ws lock poisoned");
            for id in dead {
                guard.remove(&id);
            }
        }
    }

    pub fn broadcast_all(&self, payload: &Value) {
        self.broadcast_to(WsRole::Pc, payload);
        self.broadcast_to(WsRole::Phone, payload);
    }

    pub fn client_counts(&self) -> (usize, usize) {
        let pc_count = self.pc_clients.read().expect("pc lock poisoned").len();
        let phone_count = self.phone_clients.read().expect("phone lock poisoned").len();
        (pc_count, phone_count)
    }

    pub fn broadcast_status(&self) {
        let (pc_count, phone_count) = self.client_counts();
        let payload = json!({
            "type": "status",
            "pc_count": pc_count,
            "phone_count": phone_count,
        });
        self.broadcast_all(&payload);
    }

    pub async fn chat_messages(&self) -> Vec<ChatMessage> {
        self.chat.lock().await.messages.clone()
    }

    pub async fn clear_chat(&self) {
        {
            let mut guard = self.chat.lock().await;
            guard.messages.clear();
        }
        let _ = fs::remove_file(&self.chat_log_file);
        self.broadcast_all(&json!({ "type": "chat-cleared" }));
    }

    pub async fn append_chat_message(
        &self,
        sender: &str,
        text: &str,
        speak: bool,
        media_name: &str,
        media_url: &str,
    ) -> ChatMessage {
        let now = Local::now();
        let msg = {
            let mut guard = self.chat.lock().await;
            guard.seq += 1;
            let msg = ChatMessage {
                id: guard.seq,
                ts: now.timestamp(),
                time: now.format("%H:%M:%S").to_string(),
                sender: sender.to_owned(),
                text: text.trim().to_owned(),
                speak,
                media_name: media_name.to_owned(),
                media_url: media_url.to_owned(),
            };
            guard.messages.push(msg.clone());
            if guard.messages.len() > 100 {
                let drain = guard.messages.len() - 100;
                guard.messages.drain(0..drain);
            }
            match OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.chat_log_file)
            {
                Ok(mut file) => {
                    if let Ok(line) = serde_json::to_string(&msg) {
                        if let Err(err) = writeln!(file, "{line}") {
                            warn!(error = %err, "写入 .chat.jsonl 失败");
                        }
                    }
                }
                Err(err) => {
                    warn!(error = %err, "打开 .chat.jsonl 失败");
                }
            }
            msg
        };

        self.broadcast_all(&json!({
            "type": "chat-message",
            "message": msg,
        }));
        let _ = self.event_tx.send(ServerEvent::Chat(msg.clone()));
        msg
    }

    pub fn record_capture(&self, name: String, path: String, size: u64) -> CaptureRecord {
        let record = {
            let mut guard = self.captures.write().expect("capture lock poisoned");
            guard.seq += 1;
            let rec = CaptureRecord {
                seq: guard.seq,
                name,
                path,
                size,
            };
            if guard.recent.len() >= 64 {
                guard.recent.pop_front();
            }
            guard.recent.push_back(rec.clone());
            rec
        };
        let _ = self.event_tx.send(ServerEvent::Capture(record.clone()));
        record
    }

    pub fn list_captures(&self, limit: usize) -> Vec<CaptureItem> {
        let Ok(entries) = fs::read_dir(&self.captures_dir) else {
            return Vec::new();
        };
        let mut items: Vec<(SystemTime, CaptureItem)> = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name.starts_with('.') || name.ends_with(".tmp") {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let modified = meta.modified().unwrap_or(UNIX_EPOCH);
            let mtime = modified
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| format!(".{}", e.to_ascii_lowercase()))
                .unwrap_or_default();
            items.push((
                modified,
                CaptureItem {
                    name: name.to_owned(),
                    url: format!("/captures/{name}"),
                    abs_path: clean_abs_path(&path),
                    size: meta.len(),
                    mtime,
                    media_type: classify_media_type(&ext).to_owned(),
                    kind: None,
                    copied: None,
                    copied_text: None,
                },
            ));
        }

        items.sort_by(|a, b| b.0.cmp(&a.0));
        items.into_iter().take(limit).map(|(_, item)| item).collect()
    }

    /// Zero-blind-gap wait for the next capture or user (phone/pc) chat message.
    /// Subscribes to the event bus BEFORE checking buffered state to eliminate race windows.
    pub async fn wait_for_event(
        &self,
        after_chat_id: u64,
        after_capture_seq: u64,
        timeout_secs: f64,
    ) -> Value {
        debug!(after_chat_id, after_capture_seq, timeout_secs, "开始等待新事件");
        let mut rx = self.event_tx.subscribe();

        // 1. Check already-recorded captures newer than cursor
        if let Some(rec) = self
            .captures
            .read()
            .expect("capture lock poisoned")
            .recent
            .iter()
            .find(|r| r.seq > after_capture_seq)
            .cloned()
        {
            return format_capture_event(&rec);
        }

        // 2. Check already-recorded user chat messages newer than cursor
        if let Some(msg) = self
            .chat
            .lock()
            .await
            .messages
            .iter()
            .find(|m| m.id > after_chat_id && (m.sender == "phone" || m.sender == "pc"))
            .cloned()
        {
            return format_chat_event(&msg);
        }

        // 3. Block asynchronously until a matching event arrives or timeout elapses
        let dur = Duration::from_secs_f64(timeout_secs.clamp(0.1, 86_400.0));
        let deadline = tokio::time::Instant::now() + dur;

        loop {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return json!({ "event": "timeout" });
            }
            match tokio::time::timeout(deadline - now, rx.recv()).await {
                Ok(Ok(ServerEvent::Capture(rec))) if rec.seq > after_capture_seq => {
                    return format_capture_event(&rec);
                }
                Ok(Ok(ServerEvent::Chat(msg)))
                    if msg.id > after_chat_id && (msg.sender == "phone" || msg.sender == "pc") =>
                {
                    return format_chat_event(&msg);
                }
                Ok(Ok(_)) => continue,
                Ok(Err(broadcast::error::RecvError::Lagged(_))) => {
                    // Re-check buffered state after lag
                    if let Some(rec) = self
                        .captures
                        .read()
                        .expect("capture lock poisoned")
                        .recent
                        .iter()
                        .find(|r| r.seq > after_capture_seq)
                        .cloned()
                    {
                        return format_capture_event(&rec);
                    }
                    if let Some(msg) = self
                        .chat
                        .lock()
                        .await
                        .messages
                        .iter()
                        .find(|m| {
                            m.id > after_chat_id && (m.sender == "phone" || m.sender == "pc")
                        })
                        .cloned()
                    {
                        return format_chat_event(&msg);
                    }
                }
                Ok(Err(broadcast::error::RecvError::Closed)) => {
                    return json!({ "event": "timeout" });
                }
                Err(_) => return json!({ "event": "timeout" }),
            }
        }
    }
}

fn format_capture_event(rec: &CaptureRecord) -> Value {
    json!({
        "event": "capture",
        "name": rec.name,
        "path": rec.path,
        "size": rec.size,
    })
}

fn format_chat_event(msg: &ChatMessage) -> Value {
    json!({
        "event": "message",
        "sender": msg.sender,
        "text": msg.text,
        "time": msg.time,
        "id": msg.id,
    })
}

pub fn classify_media_type(ext: &str) -> &'static str {
    match ext {
        ".jpg" | ".jpeg" | ".png" | ".webp" | ".gif" => "image",
        ".mp4" | ".webm" | ".mov" | ".mkv" | ".avi" => "video",
        _ => "file",
    }
}

fn load_chat_history(path: &Path) -> (Vec<ChatMessage>, u64) {
    let Ok(file) = fs::File::open(path) else {
        return (Vec::new(), 0);
    };
    let reader = BufReader::new(file);
    let mut msgs = Vec::new();
    for line in reader.lines().map_while(Result::ok) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(msg) = serde_json::from_str::<ChatMessage>(trimmed) {
            msgs.push(msg);
        }
    }
    let keep = if msgs.len() > 100 {
        msgs.split_off(msgs.len() - 100)
    } else {
        msgs
    };
    let seq = keep.iter().map(|m| m.id).max().unwrap_or(0);
    (keep, seq)
}
