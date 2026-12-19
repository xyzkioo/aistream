use std::path::Path;
use std::sync::Arc;
use std::time::{Instant, UNIX_EPOCH};

use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use chrono::Local;
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::fs;
use tokio::io::{AsyncWriteExt, BufWriter};
use tracing::{error, info, warn};

use crate::state::{classify_media_type, AppState, CaptureItem};
use crate::sys::{clean_abs_path, copy_to_clipboard};

#[derive(Debug, Deserialize)]
pub struct UploadQuery {
    pub filename: Option<String>,
    pub kind: Option<String>,
}

pub async fn handle_upload(
    State(state): State<Arc<AppState>>,
    Query(query): Query<UploadQuery>,
    headers: HeaderMap,
    body: Body,
) -> (StatusCode, Json<Value>) {
    let started = Instant::now();
    let raw_name = query.filename.as_deref().unwrap_or("clip.webm");
    let raw_kind = query.kind.as_deref().unwrap_or("upload");
    let safe_name = sanitize_filename(raw_name);

    let mut ext = Path::new(&safe_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{}", e.to_ascii_lowercase()))
        .unwrap_or_default();

    if ext.is_empty() {
        let ct = headers
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        ext = if ct.contains("jpeg") || ct.contains("jpg") {
            ".jpg".to_owned()
        } else if ct.contains("png") {
            ".png".to_owned()
        } else if ct.contains("mp4") {
            ".mp4".to_owned()
        } else if ct.contains("webm") {
            ".webm".to_owned()
        } else {
            ".bin".to_owned()
        };
    }

    let ts = Local::now().format("%Y%m%d_%H%M%S").to_string();
    let safe_kind = sanitize_kind(raw_kind);
    let mut filename = format!("{ts}_{safe_kind}{ext}");
    let mut dest = state.captures_dir.join(&filename);

    let mut counter: u32 = 1;
    while dest.exists() {
        filename = format!("{ts}_{safe_kind}_{counter}{ext}");
        dest = state.captures_dir.join(&filename);
        counter += 1;
    }

    let tmp_dest = state.captures_dir.join(format!(".{filename}.tmp"));
    let written = match stream_to_file(body, &tmp_dest).await {
        Ok(n) if n > 0 => n,
        Ok(_) => {
            let _ = fs::remove_file(&tmp_dest).await;
            warn!(filename = %raw_name, kind = %safe_kind, "拒绝空文件上传");
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "Empty upload" })),
            );
        }
        Err(err) => {
            let _ = fs::remove_file(&tmp_dest).await;
            error!(filename = %filename, kind = %safe_kind, error = %err, "流式写入上传文件失败");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": err.to_string() })),
            );
        }
    };

    if let Err(err) = fs::rename(&tmp_dest, &dest).await {
        let _ = fs::remove_file(&tmp_dest).await;
        error!(filename = %filename, error = %err, "上传文件原子重命名失败");
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        );
    }

    let abs_path = clean_abs_path(&dest);
    let mtime = fs::metadata(&dest)
        .await
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or_else(|| Local::now().timestamp());

    let settings = state.settings_snapshot();
    let (copied, copied_text) = if settings.auto_copy {
        let text = state.format_copy_text(&abs_path);
        let text_clone = text.clone();
        let ok = tokio::task::spawn_blocking(move || copy_to_clipboard(&text_clone))
            .await
            .unwrap_or(false);
        (ok, text)
    } else {
        (false, String::new())
    };

    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
    info!(
        file = %filename,
        kind = %safe_kind,
        size_kb = format_args!("{:.1}", written as f64 / 1024.0),
        elapsed_ms = format_args!("{elapsed_ms:.1}"),
        copied,
        "捕获文件已落盘"
    );

    let item = CaptureItem {
        name: filename.clone(),
        url: format!("/captures/{filename}"),
        abs_path: abs_path.clone(),
        size: written,
        mtime,
        media_type: classify_media_type(&ext).to_owned(),
        kind: Some(safe_kind),
        copied: Some(copied),
        copied_text: Some(copied_text),
    };

    state.record_capture(filename.clone(), abs_path, written);
    state.broadcast_all(&json!({
        "type": "capture-added",
        "item": item,
    }));
    state
        .append_chat_message(
            "capture",
            &format!("已保存 {filename} ({:.0} KB)", written as f64 / 1024.0),
            false,
            &filename,
            &format!("/captures/{filename}"),
        )
        .await;

    (
        StatusCode::OK,
        Json(serde_json::to_value(item).unwrap_or_else(|_| json!({}))),
    )
}

async fn stream_to_file(body: Body, tmp_dest: &Path) -> anyhow::Result<u64> {
    let file = fs::File::create(tmp_dest).await?;
    let mut writer = BufWriter::with_capacity(256 * 1024, file);
    let mut stream = body.into_data_stream();
    let mut written: u64 = 0;

    while let Some(chunk) = stream.next().await {
        let bytes = chunk?;
        writer.write_all(&bytes).await?;
        written += bytes.len() as u64;
    }
    writer.flush().await?;
    // Ensure underlying OS file handle is closed before atomic rename on Windows
    drop(writer);
    Ok(written)
}

fn sanitize_filename(raw: &str) -> String {
    let base = Path::new(raw)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("capture.bin");
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(80)
        .collect();
    if cleaned.is_empty() {
        "capture.bin".to_owned()
    } else {
        cleaned
    }
}

fn sanitize_kind(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(20)
        .collect();
    if cleaned.is_empty() {
        "clip".to_owned()
    } else {
        cleaned
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_paths_and_kinds() {
        assert_eq!(sanitize_filename("../../evil file!.mp4"), "evil_file_.mp4");
        assert_eq!(sanitize_kind("replay 10s!@#"), "replay10s");
        assert_eq!(sanitize_kind("!!!"), "clip");
    }
}
