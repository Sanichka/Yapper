//! Headless and background LAN server: REST actions, WebSocket events and embedded UI.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::http::{header, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use kittentts_rs::text::TtsSettings;
use serde::Deserialize;
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tower_http::cors::CorsLayer;
use tower_http::services::{ServeDir, ServeFile};

use crate::config;
use crate::core::{AppConfigUpdate, AppStateDto, Core, ServerEvent};

include!(concat!(env!("OUT_DIR"), "/embedded_ui.rs"));

#[derive(Debug)]
struct ApiError(StatusCode, String);

impl ApiError {
    fn bad(message: impl Into<String>) -> Self {
        Self(StatusCode::BAD_REQUEST, message.into())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

type ApiResult<T = Json<AppStateDto>> = Result<T, ApiError>;

/// Detects the machine's actual local network IPv4 address using a UDP socket
/// connect to `8.8.8.8:80` (no packets are sent on the wire).
pub fn detect_lan_ip() -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("8.8.8.8:80").ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_unspecified() => Some(ip),
        _ => None,
    }
}

/// Returns the clickable LAN URL for the given port (e.g. `http://192.168.1.105:8787`).
pub fn lan_url(port: u16) -> String {
    match detect_lan_ip() {
        Some(ip) => format!("http://{ip}:{port}"),
        None => format!("http://127.0.0.1:{port}"),
    }
}

pub fn router(core: Arc<Core>) -> Router {
    let api = Router::new()
        .route("/state", get(get_state))
        .route("/connect", post(connect))
        .route("/disconnect", post(disconnect))
        .route("/settings", post(update_settings))
        .route("/config", post(update_app_config))
        .route("/speak", post(speak))
        .route("/queue/skip", post(skip))
        .route("/queue/clear", post(clear))
        .route("/queue/pause", post(pause))
        .route("/ack", post(ack))
        .route("/models", get(get_models))
        .route("/models/download", post(download_model))
        .route("/models/switch", post(switch_model))
        .route("/models/delete", post(delete_model));

    let mut router = Router::new()
        .nest("/api", api)
        .route("/ws", get(ws_upgrade))
        .with_state(core);

    if let Some(dir) = config::override_ui_dir() {
        tracing::info!(ui = %dir.display(), "serving UI from override directory");
        router = router.fallback_service(
            ServeDir::new(&dir).not_found_service(ServeFile::new(dir.join("index.html"))),
        );
    } else {
        tracing::info!(
            assets = EMBEDDED_UI_FILES.len(),
            "serving embedded UI from binary"
        );
        router = router.fallback(serve_embedded_ui);
    }

    router.layer(CorsLayer::permissive())
}

async fn serve_embedded_ui(uri: Uri) -> Response {
    let raw_path = uri.path().trim_start_matches('/');
    let rel = if raw_path.is_empty() {
        "index.html"
    } else {
        raw_path
    };

    if let Some((_, mime, bytes)) = EMBEDDED_UI_FILES
        .iter()
        .find(|(path, _, _)| *path == rel)
        .copied()
    {
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, mime)
            .body(Body::from(bytes))
            .unwrap();
    }

    // SPA fallback to embedded index.html
    if let Some((_, mime, bytes)) = EMBEDDED_UI_FILES
        .iter()
        .find(|(path, _, _)| *path == "index.html")
        .copied()
    {
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, mime)
            .body(Body::from(bytes))
            .unwrap();
    }

    Response::builder()
        .status(StatusCode::NOT_FOUND)
        .body(Body::from("UI asset not found"))
        .unwrap()
}

async fn get_state(State(core): State<Arc<Core>>) -> Json<AppStateDto> {
    Json(core.state())
}

#[derive(Debug, Deserialize)]
struct ConnectRequest {
    username: String,
}

async fn connect(State(core): State<Arc<Core>>, Json(request): Json<ConnectRequest>) -> ApiResult {
    core.connect(&request.username)
        .await
        .map_err(ApiError::bad)?;
    Ok(Json(core.state()))
}

async fn disconnect(State(core): State<Arc<Core>>) -> ApiResult {
    core.disconnect();
    Ok(Json(core.state()))
}

async fn update_settings(
    State(core): State<Arc<Core>>,
    Json(settings): Json<TtsSettings>,
) -> ApiResult {
    core.update_settings(settings).map_err(ApiError::bad)?;
    Ok(Json(core.state()))
}

async fn update_app_config(
    State(core): State<Arc<Core>>,
    Json(config): Json<AppConfigUpdate>,
) -> ApiResult {
    core.update_app_config(config).map_err(ApiError::bad)?;
    Ok(Json(core.state()))
}

#[derive(Debug, Deserialize)]
struct SpeakRequest {
    text: String,
}

async fn speak(State(core): State<Arc<Core>>, Json(request): Json<SpeakRequest>) -> ApiResult {
    core.speak(&request.text).map_err(ApiError::bad)?;
    Ok(Json(core.state()))
}

async fn skip(State(core): State<Arc<Core>>) -> Json<AppStateDto> {
    core.skip();
    Json(core.state())
}

async fn clear(State(core): State<Arc<Core>>) -> Json<AppStateDto> {
    core.clear_queue();
    Json(core.state())
}

#[derive(Debug, Deserialize)]
struct PauseRequest {
    paused: bool,
}

async fn pause(
    State(core): State<Arc<Core>>,
    Json(request): Json<PauseRequest>,
) -> Json<AppStateDto> {
    core.set_paused(request.paused);
    Json(core.state())
}

#[derive(Debug, Deserialize)]
struct AckRequest {
    seq: u64,
}

async fn ack(State(core): State<Arc<Core>>, Json(request): Json<AckRequest>) -> StatusCode {
    core.ack(request.seq);
    StatusCode::NO_CONTENT
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModelActionRequest {
    model_id: String,
}

async fn get_models(State(core): State<Arc<Core>>) -> Json<Vec<crate::models::ModelDto>> {
    Json(core.get_models())
}

async fn download_model(
    State(core): State<Arc<Core>>,
    Json(request): Json<ModelActionRequest>,
) -> ApiResult {
    core.download_model(request.model_id)
        .await
        .map_err(ApiError::bad)?;
    Ok(Json(core.state()))
}

async fn switch_model(
    State(core): State<Arc<Core>>,
    Json(request): Json<ModelActionRequest>,
) -> ApiResult {
    core.switch_model(&request.model_id)
        .map_err(ApiError::bad)?;
    Ok(Json(core.state()))
}

async fn delete_model(
    State(core): State<Arc<Core>>,
    Json(request): Json<ModelActionRequest>,
) -> ApiResult {
    core.delete_model(&request.model_id)
        .map_err(ApiError::bad)?;
    Ok(Json(core.state()))
}

async fn ws_upgrade(ws: WebSocketUpgrade, State(core): State<Arc<Core>>) -> impl IntoResponse {
    ws.on_upgrade(move |socket| websocket_loop(socket, core))
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum ClientMessage {
    Ack { seq: u64 },
}

async fn websocket_loop(mut socket: WebSocket, core: Arc<Core>) {
    let mut events = core.subscribe();
    let initial = ServerEvent::State {
        state: core.state(),
    };
    if send_event(&mut socket, &initial).await.is_err() {
        return;
    }

    loop {
        tokio::select! {
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        if let Ok(ClientMessage::Ack { seq }) =
                            serde_json::from_str::<ClientMessage>(&text)
                        {
                            core.ack(seq);
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Err(_)) => break,
                    _ => {}
                }
            }
            event = events.recv() => {
                match event {
                    Ok(event) => {
                        if send_event(&mut socket, &event).await.is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }
}

async fn send_event(socket: &mut WebSocket, event: &ServerEvent) -> Result<(), ()> {
    let text = serde_json::to_string(event).map_err(|_| ())?;
    socket
        .send(Message::Text(text.into()))
        .await
        .map_err(|_| ())
}

/// Spawns the background LAN HTTP/WebSocket server for the Desktop app.
pub fn spawn_background_server(core: Arc<Core>, port: u16, cancel: Arc<Notify>) {
    tokio::spawn(async move {
        let addr = SocketAddr::from(([0, 0, 0, 0], port));
        let listener = match TcpListener::bind(addr).await {
            Ok(listener) => listener,
            Err(error) => {
                tracing::warn!("Could not bind background LAN server on {addr}: {error}");
                return;
            }
        };
        let url = lan_url(port);
        println!("Yapper is serving the UI and API on http://localhost:{port}");
        println!("On your LAN, open {url}");
        tracing::info!(lan_url = %url, "LAN Web Server started");

        let app = router(core);
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                cancel.notified().await;
            })
            .await;
    });
}

pub fn main() {
    let config_path = config::default_config_path();
    let core = match Core::new(config_path, None, true) {
        Ok(core) => core,
        Err(error) => {
            eprintln!("Yapper could not start: {error}");
            std::process::exit(1);
        }
    };

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("Yapper could not start its runtime: {error}");
            std::process::exit(1);
        }
    };

    runtime.block_on(async move {
        let synth = core.clone();
        tokio::spawn(async move { synth.run_synth_loop().await });

        if core.auto_connect() {
            let username = core.username();
            if !username.is_empty() {
                let core = core.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
                    if let Err(error) = core.connect(&username).await {
                        core.log("error", error);
                    }
                });
            }
        }

        let port = cli_port().unwrap_or_else(|| core.server_port());
        let bind = std::env::var("YAPPER_BIND").unwrap_or_else(|_| format!("0.0.0.0:{port}"));
        let addr: SocketAddr = bind.parse().unwrap_or_else(|_| {
            eprintln!("invalid YAPPER_BIND `{bind}`; using 127.0.0.1:{port}");
            SocketAddr::from(([127, 0, 0, 1], port))
        });

        let listener = match TcpListener::bind(addr).await {
            Ok(listener) => listener,
            Err(error) => {
                eprintln!("could not bind {addr}: {error}");
                std::process::exit(1);
            }
        };

        let url = lan_url(port);
        println!("Yapper is serving the UI and API on http://localhost:{port}");
        println!("On your LAN, open {url}");
        println!("Model: {}", core.state().engine.model);

        if let Err(error) = axum::serve(listener, router(core)).await {
            eprintln!("server stopped: {error}");
        }
    });
}

fn cli_port() -> Option<u16> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--port" {
            return args.next().and_then(|value| value.parse().ok());
        }
        if let Some(value) = arg.strip_prefix("--port=") {
            return value.parse().ok();
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Request;
    use tower::ServiceExt;

    #[tokio::test]
    async fn embedded_ui_server_responds_200_ok_from_temp_dir() {
        let original_cwd = std::env::current_dir().unwrap();
        let empty_temp =
            std::env::temp_dir().join(format!("yapper-empty-cwd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&empty_temp);
        std::fs::create_dir_all(&empty_temp).unwrap();
        std::env::set_current_dir(&empty_temp).unwrap();

        let cfg_dir =
            std::env::temp_dir().join(format!("yapper-server-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&cfg_dir);
        let core = Core::new(
            cfg_dir.join("config.json"),
            Some(cfg_dir.join("missing-model")),
            true,
        )
        .unwrap();
        let app = router(core);

        let response = app
            .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let body_bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let body_str = String::from_utf8_lossy(&body_bytes);

        let _ = std::env::set_current_dir(&original_cwd);
        let _ = std::fs::remove_dir_all(&empty_temp);
        let _ = std::fs::remove_dir_all(&cfg_dir);

        println!(
            "[Embedded UI Server Test] status={} body_len={} lan_url={}",
            status,
            body_bytes.len(),
            lan_url(8787)
        );

        assert_eq!(status, StatusCode::OK);
        assert!(
            body_str.to_lowercase().contains("<!doctype html>") && body_str.contains("Yapper"),
            "Expected embedded index.html, got: {body_str}"
        );
    }
}
