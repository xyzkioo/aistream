use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use anyhow::Result;
use axum::extract::{DefaultBodyLimit, Path as AxumPath, Query, Request, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use axum_server::tls_rustls::RustlsConfig;
use rust_embed::Embed;
use serde::Deserialize;
use serde_json::{json, Value};
use tower::ServiceExt;
use tower_http::services::ServeFile;
use tracing::{debug, error, info, warn};

use crate::qr;
use crate::state::{AppState, WsRole};
use crate::sys::{clean_abs_path, copy_to_clipboard, open_target};
use crate::tls::DynamicCertResolver;
use crate::upload::handle_upload;
use crate::ws::{ws_pc, ws_phone};

#[derive(Embed)]
#[folder = "static/"]
struct StaticAssets;

pub struct ServeOptions {
    pub port: u16,
    pub host_ip: Option<String>,
    pub http: bool,
    pub open_browser: bool,
    pub data_dir: PathBuf,
    pub static_dir: Option<PathBuf>,
    pub log_to_file: bool,
}

#[derive(Debug, Deserialize)]
struct QrQuery {
    ip: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WaitQuery {
    after_chat_id: Option<u64>,
    after_capture_seq: Option<u64>,
    timeout: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct ChatPostBody {
    text: Option<String>,
    sender: Option<String>,
    speak: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct SettingsPostBody {
    auto_copy: Option<bool>,
    copy_mode: Option<String>,
    prompt_template: Option<String>,
    host_ip: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CopyPostBody {
    text: Option<String>,
}

pub async fn run_server(opts: ServeOptions) -> Result<()> {
    let scheme = if opts.http { "http" } else { "https" }.to_owned();

    let (best_ip, candidates, _) = crate::net_ip::get_lan_ips();
    let initial_host_ip = opts
        .host_ip
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&best_ip)
        .to_owned();

    let cert_resolver = if !opts.http {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let mut init_ips = candidates;
        init_ips.push(initial_host_ip);
        let resolver = Arc::new(DynamicCertResolver::new(
            opts.data_dir.join("certs"),
            &init_ips,
        )?);
        Some(resolver)
    } else {
        None
    };

    let state = AppState::new(
        scheme,
        opts.port,
        opts.host_ip,
        opts.data_dir.clone(),
        opts.static_dir,
        cert_resolver.clone(),
    )?;

    let app = build_router(state.clone());
    let addr = SocketAddr::from(([0, 0, 0, 0], opts.port));
    let handle = axum_server::Handle::new();
    let shutdown_handle = handle.clone();

    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            info!("收到 Ctrl+C 信号，正在优雅关闭服务...");
            println!("\nAIStream 已停止。");
            shutdown_handle.graceful_shutdown(Some(std::time::Duration::from_secs(2)));
        }
    });

    let logs_dir = opts.log_to_file.then(|| opts.data_dir.join("logs"));
    print_terminal_banner(&state, logs_dir.as_deref());
    let net = state.network_snapshot();
    info!(
        scheme = %state.scheme,
        port = state.port,
        host_ip = %net.host_ip,
        captures_dir = %clean_abs_path(&state.captures_dir),
        "AIStream 服务监听已就绪"
    );

    if opts.open_browser {
        let url = format!("{}://127.0.0.1:{}/", state.scheme, state.port);
        let _ = open_target(&url);
    }

    if let Some(resolver) = cert_resolver {
        let tls_cfg = resolver.build_server_config()?;
        let rustls_config = RustlsConfig::from_config(tls_cfg);
        axum_server::bind_rustls(addr, rustls_config)
            .handle(handle)
            .serve(app.into_make_service())
            .await?;
    } else {
        axum_server::bind(addr)
            .handle(handle)
            .serve(app.into_make_service())
            .await?;
    }

    Ok(())
}

pub fn build_router(state: Arc<AppState>) -> Router {
    let upload_route = Router::new()
        .route("/api/upload", post(handle_upload))
        .layer(DefaultBodyLimit::disable());

    Router::new()
        .route("/", get(serve_pc_page))
        .route("/phone", get(serve_phone_page))
        .route("/static/{*path}", get(serve_static_asset))
        .route("/captures/{name}", get(serve_capture_file))
        .route("/ws/pc", get(ws_pc))
        .route("/ws/phone", get(ws_phone))
        .route("/api/info", get(api_info))
        .route("/api/qr", get(api_qr))
        .route("/api/captures", get(api_captures))
        .route("/api/captures/{name}", delete(api_delete_capture))
        .route("/api/chat", get(api_get_chat).post(api_post_chat).delete(api_delete_chat))
        .route("/api/settings", post(api_settings))
        .route("/api/copy", post(api_copy))
        .route("/api/open-folder", post(api_open_folder))
        .route("/api/events/wait", get(api_wait_events))
        .merge(upload_route)
        .layer(middleware::from_fn(http_access_log))
        .with_state(state)
}

async fn http_access_log(req: Request, next: Next) -> Response {
    let method = req.method().clone();
    let path = req.uri().path().to_owned();
    let started = Instant::now();
    let resp = next.run(req).await;

    if path.starts_with("/ws/") || path == "/api/events/wait" {
        return resp;
    }

    let status = resp.status().as_u16();
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
    if status >= 500 {
        error!(%method, %path, status, elapsed_ms = format_args!("{elapsed_ms:.1}"), "HTTP 请求失败");
    } else if status >= 400 {
        warn!(%method, %path, status, elapsed_ms = format_args!("{elapsed_ms:.1}"), "HTTP 客户端错误");
    } else if path.starts_with("/static/") || path == "/api/qr" {
        debug!(%method, %path, status, elapsed_ms = format_args!("{elapsed_ms:.1}"), "静态/资源请求");
    } else {
        info!(%method, %path, status, elapsed_ms = format_args!("{elapsed_ms:.1}"), "HTTP 请求完成");
    }
    resp
}

async fn serve_pc_page(State(state): State<Arc<AppState>>) -> Response {
    serve_embedded_or_override(&state, "pc.html").await
}

async fn serve_phone_page(State(state): State<Arc<AppState>>) -> Response {
    serve_embedded_or_override(&state, "phone.html").await
}

async fn serve_static_asset(
    State(state): State<Arc<AppState>>,
    AxumPath(path): AxumPath<String>,
) -> Response {
    let cleaned = path.trim_start_matches('/');
    if cleaned.contains("..") || cleaned.contains('\\') {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    serve_embedded_or_override(&state, cleaned).await
}

async fn serve_embedded_or_override(state: &AppState, rel_path: &str) -> Response {
    let mime = guess_mime(rel_path);

    if let Some(dir) = &state.static_dir_override {
        let candidate = dir.join(rel_path);
        if let (Ok(base_canon), Ok(target_canon)) =
            (std::fs::canonicalize(dir), std::fs::canonicalize(&candidate))
        {
            if target_canon.starts_with(&base_canon) && target_canon.is_file() {
                if let Ok(bytes) = tokio::fs::read(&target_canon).await {
                    return static_bytes_response(bytes, &mime);
                }
            }
        }
        return (StatusCode::NOT_FOUND, "Not Found").into_response();
    }

    match StaticAssets::get(rel_path) {
        Some(content) => static_bytes_response(content.data.into_owned(), &mime),
        None => (StatusCode::NOT_FOUND, "Not Found").into_response(),
    }
}

fn static_bytes_response(bytes: Vec<u8>, mime: &str) -> Response {
    let mut resp = Response::new(axum::body::Body::from(bytes));
    *resp.status_mut() = StatusCode::OK;
    if let Ok(v) = HeaderValue::from_str(mime) {
        resp.headers_mut().insert(CONTENT_TYPE, v);
    }
    resp.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

async fn serve_capture_file(
    State(state): State<Arc<AppState>>,
    AxumPath(name): AxumPath<String>,
    req: Request,
) -> Response {
    let Some(base_name) = Path::new(&name).file_name().and_then(|n| n.to_str()) else {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    };
    if base_name != name || base_name.starts_with('.') {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    let target = state.captures_dir.join(base_name);
    if !target.is_file() {
        return (StatusCode::NOT_FOUND, "Not Found").into_response();
    }

    match ServeFile::new(&target).oneshot(req).await {
        Ok(mut resp) => {
            resp.headers_mut()
                .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
            resp.into_response()
        }
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "Failed to read file").into_response(),
    }
}

async fn api_info(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(state.info_json().await)
}

async fn api_qr(State(state): State<Arc<AppState>>, Query(query): Query<QrQuery>) -> Response {
    let ip = query
        .ip
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| state.network_snapshot().host_ip);
    let url = format!("{}://{}:{}/phone", state.scheme, ip, state.port);
    match qr::render_svg(&url) {
        Ok(svg) => static_bytes_response(svg.into_bytes(), "image/svg+xml; charset=utf-8"),
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response(),
    }
}

async fn api_captures(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({ "captures": state.list_captures(60) }))
}

async fn api_delete_capture(
    State(state): State<Arc<AppState>>,
    AxumPath(name): AxumPath<String>,
) -> (StatusCode, Json<Value>) {
    let Some(base_name) = Path::new(&name).file_name().and_then(|n| n.to_str()) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Invalid filename" })),
        );
    };
    let target = state.captures_dir.join(base_name);
    if !target.is_file() {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "Not found" })),
        );
    }
    if let Err(err) = tokio::fs::remove_file(&target).await {
        error!(file = %base_name, error = %err, "删除捕获文件失败");
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        );
    }
    info!(file = %base_name, "已删除捕获文件");
    state.broadcast_to(
        WsRole::Pc,
        &json!({ "type": "capture-deleted", "name": base_name }),
    );
    (
        StatusCode::OK,
        Json(json!({ "ok": true, "name": base_name })),
    )
}

async fn api_get_chat(State(state): State<Arc<AppState>>) -> Json<Value> {
    let messages = state.chat_messages().await;
    Json(json!({ "messages": messages }))
}

async fn api_delete_chat(State(state): State<Arc<AppState>>) -> Json<Value> {
    state.clear_chat().await;
    info!("已清空对话历史");
    Json(json!({ "ok": true }))
}

async fn api_post_chat(
    State(state): State<Arc<AppState>>,
    Json(body): Json<ChatPostBody>,
) -> (StatusCode, Json<Value>) {
    let text = body.text.unwrap_or_default().trim().to_owned();
    if text.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Missing text" })),
        );
    }
    let sender = body
        .sender
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "ai".to_owned());
    let speak = body.speak.unwrap_or(sender == "ai");
    let msg = state.append_chat_message(&sender, &text, speak, "", "").await;
    (
        StatusCode::OK,
        Json(serde_json::to_value(msg).unwrap_or_else(|_| json!({}))),
    )
}

async fn api_settings(
    State(state): State<Arc<AppState>>,
    Json(body): Json<SettingsPostBody>,
) -> Json<Value> {
    state.update_settings(
        body.auto_copy,
        body.copy_mode,
        body.prompt_template,
        body.host_ip,
    );
    Json(state.info_json().await)
}

async fn api_copy(Json(body): Json<CopyPostBody>) -> (StatusCode, Json<Value>) {
    let text = body.text.unwrap_or_default();
    if text.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Missing text" })),
        );
    }
    let text_clone = text.clone();
    let ok = tokio::task::spawn_blocking(move || copy_to_clipboard(&text_clone))
        .await
        .unwrap_or(false);
    (StatusCode::OK, Json(json!({ "ok": ok, "text": text })))
}

async fn api_open_folder(State(state): State<Arc<AppState>>) -> Json<Value> {
    let dir = clean_abs_path(&state.captures_dir);
    let ok = tokio::task::spawn_blocking(move || open_target(&dir))
        .await
        .unwrap_or(false);
    Json(json!({ "ok": ok }))
}

async fn api_wait_events(
    State(state): State<Arc<AppState>>,
    Query(query): Query<WaitQuery>,
) -> Json<Value> {
    let after_chat_id = query.after_chat_id.unwrap_or(0);
    let after_capture_seq = query.after_capture_seq.unwrap_or(0);
    let timeout = query.timeout.unwrap_or(3600.0);
    let event = state
        .wait_for_event(after_chat_id, after_capture_seq, timeout)
        .await;
    Json(event)
}

fn guess_mime(path: &str) -> String {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    match ext.as_str() {
        "html" => "text/html; charset=utf-8".to_owned(),
        "css" => "text/css; charset=utf-8".to_owned(),
        "js" => "application/javascript; charset=utf-8".to_owned(),
        "json" => "application/json; charset=utf-8".to_owned(),
        "svg" => "image/svg+xml; charset=utf-8".to_owned(),
        _ => mime_guess::from_path(path)
            .first_or_octet_stream()
            .essence_str()
            .to_owned(),
    }
}

fn print_terminal_banner(state: &AppState, logs_dir: Option<&Path>) {
    let net = state.network_snapshot();
    let pc_url = format!("{}://127.0.0.1:{}/", state.scheme, state.port);
    let phone_url = format!("{}://{}:{}/phone", state.scheme, net.host_ip, state.port);

    println!("\n{}", "=".repeat(62));
    println!("  AIStream 已启动 — 安卓实时推流 / 快传 -> AI 调试助手 (Rust 单文件版)");
    println!("{}", "=".repeat(62));
    println!("  电脑控制台 : {pc_url}");
    println!("  手机扫码端 : {phone_url}");
    println!("  文件保存处 : {}", clean_abs_path(&state.captures_dir));
    if let Some(dir) = logs_dir {
        println!("  日志目录   : {}", clean_abs_path(dir));
    }
    if net.candidate_ips.len() > 1 {
        println!("  其他可选IP : {}", net.candidate_ips.join(", "));
    }
    println!("{}", "-".repeat(62));
    if let Ok(ascii_qr) = qr::render_terminal_ascii(&phone_url) {
        println!("{ascii_qr}");
    }
    println!("{}", "-".repeat(62));
    if state.scheme == "https" {
        println!("  提示: 手机首次扫码会提示证书不安全，点 [高级 -> 继续前往] 即可。");
        println!("  提示: 安卓插 USB 可用 adb reverse tcp:8443 tcp:8443 + --http 零警告直连。");
    }
    println!("{}\n", "=".repeat(62));
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{to_bytes, Body};
    use axum::http::Method;

    fn make_test_state(name: &str) -> (Arc<AppState>, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "aistream_test_{name}_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let state = AppState::new(
            "http".to_owned(),
            18443,
            Some("127.0.0.1".to_owned()),
            dir.clone(),
            None,
            None,
        )
        .unwrap();
        // Disable clipboard writes during unit tests
        state.update_settings(Some(false), None, None, None);
        (state, dir)
    }

    #[tokio::test]
    async fn embedded_pages_and_qr_work() {
        let (state, dir) = make_test_state("pages");
        let app = build_router(state);

        let resp = app
            .clone()
            .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        assert!(std::str::from_utf8(&body).unwrap().contains("AIStream"));

        let resp = app
            .clone()
            .oneshot(Request::builder().uri("/phone").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let resp = app
            .clone()
            .oneshot(Request::builder().uri("/static/pc.js").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let resp = app
            .clone()
            .oneshot(Request::builder().uri("/api/qr?ip=192.168.1.9").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let svg = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        assert!(std::str::from_utf8(&svg).unwrap().contains("<svg"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn upload_range_playback_and_zero_gap_wait_work() {
        let (state, dir) = make_test_state("upload_wait");
        let app = build_router(state.clone());

        // Start waiter BEFORE upload happens
        let waiter_state = state.clone();
        let waiter = tokio::spawn(async move { waiter_state.wait_for_event(0, 0, 5.0).await });
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;

        let payload = b"0123456789abcdef";
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/upload?filename=clip.webm&kind=replay10s")
                    .header(CONTENT_TYPE, "video/webm")
                    .body(Body::from(&payload[..]))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let uploaded: Value =
            serde_json::from_slice(&to_bytes(resp.into_body(), 65536).await.unwrap()).unwrap();
        let fname = uploaded["name"].as_str().unwrap().to_owned();
        assert_eq!(uploaded["size"].as_u64(), Some(16));

        // Waiter must wake up with capture event
        let ev = waiter.await.unwrap();
        assert_eq!(ev["event"].as_str(), Some("capture"));
        assert_eq!(ev["name"].as_str(), Some(fname.as_str()));

        // HTTP Range 206 Partial Content playback check
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/captures/{fname}"))
                    .header("range", "bytes=4-7")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
        let partial = to_bytes(resp.into_body(), 1024).await.unwrap();
        assert_eq!(&partial[..], b"4567");

        // Delete capture
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::DELETE)
                    .uri(format!("/api/captures/{fname}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        // Phone message wakes wait_for_event while AI message does not
        let chat_seq_before = state.info_json().await["chat_seq"].as_u64().unwrap();
        let cap_seq_before = state.info_json().await["capture_seq"].as_u64().unwrap();
        let _ = state.append_chat_message("ai", "拍前轮", true, "", "").await;
        let _ = state
            .append_chat_message("phone", "准备好了", false, "", "")
            .await;
        let msg_ev = state
            .wait_for_event(chat_seq_before, cap_seq_before, 1.0)
            .await;
        assert_eq!(msg_ev["event"].as_str(), Some("message"));
        assert_eq!(msg_ev["sender"].as_str(), Some("phone"));
        assert_eq!(msg_ev["text"].as_str(), Some("准备好了"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
