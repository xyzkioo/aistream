use std::sync::Arc;
use std::time::Instant;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::IntoResponse;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tracing::{debug, info, warn};

use crate::state::{AppState, WsRole};

pub async fn ws_pc(ws: WebSocketUpgrade, State(state): State<Arc<AppState>>) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_socket(socket, state, WsRole::Pc))
}

pub async fn ws_phone(
    ws: WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_socket(socket, state, WsRole::Phone))
}

async fn handle_socket(socket: WebSocket, state: Arc<AppState>, role: WsRole) {
    let connected_at = Instant::now();
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (client_id, mut out_rx) = state.register_ws(role);

    let other_role = match role {
        WsRole::Pc => WsRole::Phone,
        WsRole::Phone => WsRole::Pc,
    };

    let (pc_count, phone_count) = state.client_counts();
    info!(
        role = role.as_str(),
        client_id,
        pc_count,
        phone_count,
        "WebSocket 客户端已连接"
    );
    state.broadcast_status();

    let send_task = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            if ws_tx.send(Message::Text(msg.into())).await.is_err() {
                break;
            }
        }
    });

    while let Some(frame_res) = ws_rx.next().await {
        let frame = match frame_res {
            Ok(f) => f,
            Err(err) => {
                debug!(role = role.as_str(), client_id, error = %err, "WebSocket 接收异常结束");
                break;
            }
        };
        match frame {
            Message::Text(text) => {
                let Ok(mut val) = serde_json::from_str::<Value>(&text) else {
                    warn!(role = role.as_str(), client_id, "忽略无法解析的 WebSocket JSON 消息");
                    continue;
                };
                if let Some(obj) = val.as_object_mut() {
                    let msg_type = obj
                        .get("type")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown")
                        .to_owned();
                    if msg_type == "chat-send" {
                        let txt = obj
                            .get("text")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .to_owned();
                        if !txt.is_empty() {
                            let speak = obj.get("speak").and_then(Value::as_bool).unwrap_or(false);
                            info!(role = role.as_str(), speak, text = %txt, "收到聊天消息");
                            state
                                .append_chat_message(role.as_str(), &txt, speak, "", "")
                                .await;
                        }
                        continue;
                    }
                    debug!(
                        from = role.as_str(),
                        to = other_role.as_str(),
                        msg_type = %msg_type,
                        "转发 WebSocket 信令"
                    );
                    obj.insert("_from".to_owned(), Value::String(role.as_str().to_owned()));
                    state.broadcast_to(other_role, &val);
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }

    send_task.abort();
    state.unregister_ws(role, client_id);
    let (pc_count, phone_count) = state.client_counts();
    info!(
        role = role.as_str(),
        client_id,
        duration_s = format_args!("{:.1}", connected_at.elapsed().as_secs_f64()),
        pc_count,
        phone_count,
        "WebSocket 客户端已断开"
    );
    state.broadcast_status();
    state.broadcast_to(
        other_role,
        &json!({
            "type": "peer-disconnected",
            "role": role.as_str(),
        }),
    );
}
