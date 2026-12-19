use std::fs;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::time::{Duration, UNIX_EPOCH};

use anyhow::{anyhow, Context, Result};
use serde_json::{json, Value};

use crate::sys::clean_abs_path;

const SKILL_TEMPLATE: &str = include_str!("../skill/aistream-director/SKILL.md");

fn build_client(timeout_secs: u64) -> Result<reqwest::Client> {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder()
        .danger_accept_invalid_certs(true)
        .timeout(Duration::from_secs(timeout_secs))
        .no_proxy()
        .build()
        .context("failed to build HTTP client")
}

async fn api_request(
    port: u16,
    method: reqwest::Method,
    path: &str,
    payload: Option<Value>,
    timeout_secs: u64,
) -> Result<(String, Value)> {
    let client = build_client(timeout_secs)?;
    let mut last_err: Option<anyhow::Error> = None;

    for scheme in ["https", "http"] {
        let url = format!("{scheme}://127.0.0.1:{port}{path}");
        let mut req = client.request(method.clone(), &url);
        if let Some(body) = &payload {
            req = req.json(body);
        }
        match req.send().await {
            Ok(resp) => {
                let status = resp.status();
                let val: Value = resp
                    .json()
                    .await
                    .with_context(|| format!("invalid JSON response from {url}"))?;
                if !status.is_success() {
                    return Err(anyhow!("HTTP {status} from {url}: {val}"));
                }
                return Ok((scheme.to_owned(), val));
            }
            Err(err) => {
                last_err = Some(err.into());
            }
        }
    }

    Err(anyhow!(
        "无法连接 AIStream 服务 (127.0.0.1:{port})，请确认 aistream 服务已启动: {}",
        last_err
            .map(|e| e.to_string())
            .unwrap_or_else(|| "unknown error".to_owned())
    ))
}

pub async fn cmd_status(port: u16) -> Result<()> {
    let (_, info) = api_request(port, reqwest::Method::GET, "/api/info", None, 5).await?;
    println!("{}", serde_json::to_string_pretty(&info)?);
    Ok(())
}

pub async fn cmd_say(port: u16, text_parts: Vec<String>, no_speak: bool) -> Result<()> {
    let text = text_parts.join(" ").trim().to_owned();
    if text.is_empty() {
        eprintln!("Error: message text is empty");
        std::process::exit(2);
    }
    let (_, msg) = api_request(
        port,
        reqwest::Method::POST,
        "/api/chat",
        Some(json!({
            "sender": "ai",
            "text": text,
            "speak": !no_speak,
        })),
        5,
    )
    .await?;
    println!("{}", serde_json::to_string(&msg)?);
    Ok(())
}

pub async fn cmd_wait(port: u16, timeout: f64) -> Result<()> {
    let (scheme, info) = api_request(port, reqwest::Method::GET, "/api/info", None, 5).await?;
    let chat_seq = info.get("chat_seq").and_then(Value::as_u64).unwrap_or(0);
    let capture_seq = info.get("capture_seq").and_then(Value::as_u64).unwrap_or(0);
    wait_on_server(&scheme, port, chat_seq, capture_seq, timeout).await
}

pub async fn cmd_say_wait(
    port: u16,
    text_parts: Vec<String>,
    no_speak: bool,
    timeout: f64,
) -> Result<()> {
    let text = text_parts.join(" ").trim().to_owned();
    if text.is_empty() {
        eprintln!("Error: message text is empty");
        std::process::exit(2);
    }

    // Snapshot cursors BEFORE pushing instruction to guarantee zero blind gap.
    // Because wait_for_event ignores sender=="ai", keeping after_chat_id at the
    // pre-send cursor guarantees even a phone reply racing with POST /api/chat is caught.
    let (scheme, info) = api_request(port, reqwest::Method::GET, "/api/info", None, 5).await?;
    let chat_seq = info.get("chat_seq").and_then(Value::as_u64).unwrap_or(0);
    let capture_seq = info.get("capture_seq").and_then(Value::as_u64).unwrap_or(0);

    let _ = api_request(
        port,
        reqwest::Method::POST,
        "/api/chat",
        Some(json!({
            "sender": "ai",
            "text": text,
            "speak": !no_speak,
        })),
        5,
    )
    .await?;

    wait_on_server(&scheme, port, chat_seq, capture_seq, timeout).await
}

async fn wait_on_server(
    scheme: &str,
    port: u16,
    after_chat_id: u64,
    after_capture_seq: u64,
    timeout: f64,
) -> Result<()> {
    let clamped = timeout.clamp(0.5, 86_400.0);
    let client = build_client((clamped as u64).saturating_add(15))?;
    let url = format!(
        "{scheme}://127.0.0.1:{port}/api/events/wait?after_chat_id={after_chat_id}&after_capture_seq={after_capture_seq}&timeout={clamped}"
    );

    let resp = client
        .get(&url)
        .send()
        .await
        .with_context(|| format!("等待事件时连接断开: {url}"))?;
    let val: Value = resp.json().await?;

    if val.get("event").and_then(Value::as_str) == Some("timeout") {
        eprintln!("{}", serde_json::to_string(&val)?);
        std::process::exit(1);
    }
    println!("{}", serde_json::to_string(&val)?);
    Ok(())
}

pub fn cmd_latest(data_dir: PathBuf, count: usize) -> Result<()> {
    let captures_dir = data_dir.join("captures");
    fs::create_dir_all(&captures_dir)?;
    let chat_log = captures_dir.join(".chat.jsonl");

    let mut files = Vec::new();
    for entry in fs::read_dir(&captures_dir)?.flatten() {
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
        files.push((
            modified,
            json!({
                "name": name,
                "path": clean_abs_path(&path),
                "size": meta.len(),
            }),
        ));
    }
    files.sort_by(|a, b| b.0.cmp(&a.0));
    let top_captures: Vec<Value> = files.into_iter().take(count).map(|(_, v)| v).collect();

    let mut recent_chat = Vec::new();
    if let Ok(file) = fs::File::open(&chat_log) {
        let lines: Vec<String> = BufReader::new(file)
            .lines()
            .map_while(Result::ok)
            .filter(|l| !l.trim().is_empty())
            .collect();
        let start = lines.len().saturating_sub(8);
        for line in &lines[start..] {
            if let Ok(obj) = serde_json::from_str::<Value>(line) {
                recent_chat.push(obj);
            }
        }
    }

    let out = json!({
        "captures": top_captures,
        "recent_chat": recent_chat,
    });
    println!("{}", serde_json::to_string_pretty(&out)?);
    Ok(())
}

pub fn cmd_install_skill(data_dir: PathBuf) -> Result<()> {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .ok_or_else(|| anyhow!("无法确定用户主目录 (USERPROFILE / HOME)"))?;

    let target_dir = home.join(".agents").join("skills").join("aistream-director");
    fs::create_dir_all(&target_dir)?;
    let target_file = target_dir.join("SKILL.md");

    let exe_path = std::env::current_exe()
        .map(|p| clean_abs_path(&p))
        .unwrap_or_else(|_| "aistream".to_owned());
    let dir_path = clean_abs_path(&data_dir);

    let rendered = SKILL_TEMPLATE
        .replace("<AISTREAM_EXE>", &exe_path)
        .replace("<AISTREAM_DIR>", &dir_path);

    fs::write(&target_file, rendered)?;
    println!("✅ 已安装全局 Skill: {}", clean_abs_path(&target_file));
    println!("   可执行文件: {exe_path}");
    println!("   数据目录  : {dir_path}");
    Ok(())
}
