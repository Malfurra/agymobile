use super::{CreateSessionOptions, PtyError, PtyEvent, PtyManager, PtySession, SessionInfo};
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Path, Query, State,
    },
    http::StatusCode,
    response::Response,
    routing::{delete, get, post},
    Json, Router,
};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tokio::{sync::broadcast, time};

const WS_PING_INTERVAL_SECS: u64 = 25;
const DEFAULT_OUTPUT_TAIL_BYTES: usize = 16 * 1024;

#[derive(Default, Deserialize)]
pub struct WsPtyQuery {
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub cols: Option<u16>,
    #[serde(default)]
    pub rows: Option<u16>,
    #[serde(default = "default_true")]
    pub replay: bool,
    #[serde(default)]
    pub shell_mode: Option<String>,
}

#[derive(Deserialize)]
pub struct ResizePayload {
    pub cols: u16,
    pub rows: u16,
}

#[derive(Default, Deserialize)]
pub struct OutputQuery {
    #[serde(default)]
    pub max_bytes: Option<usize>,
    #[serde(default)]
    pub strip_ansi: bool,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum PtyClientControl {
    Resize { cols: u16, rows: u16 },
    Input { data: String },
    Signal { signal: String },
    Ping,
}

fn default_true() -> bool {
    true
}

pub fn router(manager: Arc<PtyManager>) -> Router {
    Router::new()
        .route("/api/pty/sessions", get(list_sessions).post(create_session))
        .route("/api/pty/sessions/:session_id", delete(close_session))
        .route("/api/pty/sessions/:session_id/resize", post(resize_session))
        .route("/api/pty/sessions/:session_id/output", get(get_session_output))
        .route("/ws/pty/:session_id", get(upgrade_pty_ws))
        .with_state(manager)
}

async fn list_sessions(State(manager): State<Arc<PtyManager>>) -> Json<Vec<SessionInfo>> {
    Json(manager.list_sessions().await)
}

async fn create_session(
    State(manager): State<Arc<PtyManager>>,
    payload: Option<Json<CreateSessionOptions>>,
) -> Result<(StatusCode, Json<SessionInfo>), PtyError> {
    let session = manager
        .create_session(payload.map(|p| p.0).unwrap_or_default())
        .await?;
    Ok((StatusCode::CREATED, Json(session.info())))
}

async fn resize_session(
    State(manager): State<Arc<PtyManager>>,
    Path(session_id): Path<String>,
    Json(payload): Json<ResizePayload>,
) -> Result<Json<Value>, PtyError> {
    let session = manager.get_session(&session_id).await?;
    let (cols, rows) = session.resize(payload.cols, payload.rows)?;
    Ok(Json(json!({ "session_id": session_id, "cols": cols, "rows": rows })))
}

async fn get_session_output(
    State(manager): State<Arc<PtyManager>>,
    Path(session_id): Path<String>,
    Query(query): Query<OutputQuery>,
) -> Result<Json<Value>, PtyError> {
    let session = manager.get_session(&session_id).await?;
    let max_bytes = query.max_bytes.unwrap_or(DEFAULT_OUTPUT_TAIL_BYTES);
    let output = session.recent_output(max_bytes, query.strip_ansi);
    let info = session.info();
    Ok(Json(json!({
        "session_id": session_id,
        "alive": info.alive,
        "exit_code": info.exit_code,
        "output": output
    })))
}

async fn close_session(
    State(manager): State<Arc<PtyManager>>,
    Path(session_id): Path<String>,
) -> Result<Json<Value>, PtyError> {
    manager.close_session(&session_id).await?;
    Ok(Json(json!({ "closed": true, "session_id": session_id })))
}

async fn upgrade_pty_ws(
    State(manager): State<Arc<PtyManager>>,
    Path(session_id): Path<String>,
    Query(query): Query<WsPtyQuery>,
    ws: WebSocketUpgrade,
) -> Result<Response, PtyError> {
    let session = manager
        .get_or_create_session(&session_id, query.cwd, query.cols, query.rows, query.shell_mode)
        .await?;
    Ok(ws.on_upgrade(move |socket| serve_pty_socket(socket, session, query.replay)))
}

async fn serve_pty_socket(socket: WebSocket, session: Arc<PtySession>, include_replay: bool) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (replay, mut rx, alive) = session.subscribe(include_replay);

    let ready = json!({
        "type": "ready",
        "session": session.info()
    });
    if ws_tx.send(Message::Text(ready.to_string())).await.is_err() {
        return;
    }

    if !replay.is_empty() && ws_tx.send(Message::Binary(replay)).await.is_err() {
        return;
    }

    if !alive {
        let info = session.info();
        let exit_msg = json!({
            "type": "exit",
            "session_id": info.session_id,
            "exit_code": info.exit_code
        });
        let _ = ws_tx.send(Message::Text(exit_msg.to_string())).await;
        let _ = ws_tx.send(Message::Close(None)).await;
        return;
    }

    let mut ping_interval = time::interval(Duration::from_secs(WS_PING_INTERVAL_SECS));
    ping_interval.tick().await;

    loop {
        tokio::select! {
            event = rx.recv() => {
                match event {
                    Ok(PtyEvent::Output(bytes)) => {
                        if ws_tx.send(Message::Binary(bytes.to_vec())).await.is_err() {
                            break;
                        }
                    }
                    Ok(PtyEvent::Exit(code)) => {
                        let exit_msg = json!({
                            "type": "exit",
                            "session_id": session.info().session_id,
                            "exit_code": code
                        });
                        let _ = ws_tx.send(Message::Text(exit_msg.to_string())).await;
                        let _ = ws_tx.send(Message::Close(None)).await;
                        break;
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            incoming = ws_rx.next() => {
                match incoming {
                    Some(Ok(Message::Binary(data))) => {
                        if session.write(data).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Text(text))) => {
                        if text.starts_with('{') {
                            if let Ok(ctrl) = serde_json::from_str::<PtyClientControl>(&text) {
                                match ctrl {
                                    PtyClientControl::Resize { cols, rows } => {
                                        let _ = session.resize(cols, rows);
                                    }
                                    PtyClientControl::Input { data } => {
                                        if session.write(data.into_bytes()).await.is_err() {
                                            break;
                                        }
                                    }
                                    PtyClientControl::Signal { signal } => {
                                        let _ = session.send_signal(&signal);
                                    }
                                    PtyClientControl::Ping => {
                                        if ws_tx.send(Message::Pong(Vec::new())).await.is_err() {
                                            break;
                                        }
                                    }
                                }
                                continue;
                            }
                        }
                        if session.write(text.into_bytes()).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        if ws_tx.send(Message::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                    _ => {}
                }
            }
            _ = ping_interval.tick() => {
                if ws_tx.send(Message::Ping(Vec::new())).await.is_err() {
                    break;
                }
            }
        }
    }
}
