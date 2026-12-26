//! The remote transports of the mock on one path.

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use actl_core::duplex::{Duplex, Outgoing};
use actl_core::jsonrpc::{self, INVALID_REQUEST, PARSE_ERROR};
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::header::{ACCEPT, CONTENT_TYPE, SET_COOKIE};
use axum::http::{HeaderMap, StatusCode, Version};
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use futures_util::stream;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::task::AbortHandle;

use super::Shared;
use super::engine::Engine;
use crate::http_link::{CONNECTION_ID, SESSION_ID};

type Rejected = WebSocketUpgradeRejection;

struct App {
    shared: Arc<Shared>,
    connections: Mutex<HashMap<String, Arc<Connection>>>,
}

struct Connection {
    to_engine: Outgoing,
    /// The cookie that each later request must have.
    cookie: String,
    streams: Mutex<Streams>,
    engine: AbortHandle,
}

#[derive(Default)]
struct Streams {
    /// One queue for the connection, with the empty key, and one for each
    /// session. A message waits in its queue until the client opens the stream.
    queues: HashMap<String, Queue>,
    /// The session of each request of the client that is not answered.
    asked: HashMap<String, String>,
}

struct Queue {
    tx: mpsc::UnboundedSender<String>,
    rx: Option<mpsc::UnboundedReceiver<String>>,
}

impl Streams {
    fn queue(&mut self, key: &str) -> &mut Queue {
        self.queues.entry(key.to_owned()).or_insert_with(|| {
            let (tx, rx) = mpsc::unbounded_channel();
            Queue { tx, rx: Some(rx) }
        })
    }

    /// Puts a message of the engine on the correct stream.
    fn route(&mut self, text: String) {
        let message: Value = serde_json::from_str(&text).unwrap_or_default();
        let key = match message["params"]["sessionId"].as_str() {
            Some(session) => session.to_owned(),
            None if message["method"].is_null() => {
                if let Some(new) = message["result"]["sessionId"].as_str() {
                    self.queue(new);
                }
                self.asked.remove(&message["id"].to_string()).unwrap_or_default()
            }
            None => String::new(),
        };
        // A client that closed its stream reads no more messages.
        let _ = self.queue(&key).tx.send(text);
    }
}

impl App {
    fn connections(&self) -> MutexGuard<'_, HashMap<String, Arc<Connection>>> {
        self.connections.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn has_fault(&self, id: &str) -> bool {
        self.shared.has_fault(id)
    }

    /// The connection that a request names, or the status that refuses it.
    fn find(&self, headers: &HeaderMap) -> Result<Arc<Connection>, StatusCode> {
        let id = header(headers, CONNECTION_ID).ok_or(StatusCode::BAD_REQUEST)?;
        let found = self.connections().get(id).cloned().ok_or(StatusCode::NOT_FOUND)?;
        let cookies = headers.get("cookie").and_then(|v| v.to_str().ok()).unwrap_or_default();
        if cookies.contains(&found.cookie) { Ok(found) } else { Err(StatusCode::BAD_REQUEST) }
    }
}

impl Connection {
    fn streams(&self) -> MutexGuard<'_, Streams> {
        self.streams.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

pub fn app(shared: Arc<Shared>) -> Router {
    let bearer = shared.options.bearer.clone().filter(|_| !shared.has_fault("no-auth"));
    let app = Arc::new(App { shared, connections: Mutex::default() });
    let routes = get(open).post(post).delete(close);
    actl_core::server::guard(Router::new().route("/acp", routes).with_state(app), bearer)
}

async fn open(
    State(app): State<Arc<App>>,
    upgrade: Result<WebSocketUpgrade, Rejected>,
    headers: HeaderMap,
) -> Response {
    let Ok(upgrade) = upgrade else { return stream(&app, &headers) };
    let shared = app.shared.clone();
    let mut response = upgrade.on_upgrade(|socket| serve_socket(shared, socket)).into_response();
    if !app.has_fault("no-connection-id") {
        let id = uuid::Uuid::new_v4().to_string();
        response.headers_mut().insert(CONNECTION_ID, id.parse().expect("an id is a valid header"));
    }
    response
}

async fn serve_socket(shared: Arc<Shared>, mut socket: WebSocket) {
    let (mut ours, engines) = Duplex::pair();
    let engine = tokio::spawn(Engine::new(shared, engines).run());
    loop {
        tokio::select! {
            text = ours.receive() => match text {
                Some(Ok(text)) => {
                    if socket.send(Message::text(text)).await.is_err() {
                        break;
                    }
                }
                _ => break,
            },
            frame = socket.recv() => match frame {
                Some(Ok(Message::Text(text))) => {
                    let _ = ours.send(text.to_string());
                }
                Some(Ok(Message::Close(_)) | Err(_)) | None => break,
                Some(Ok(_)) => {}
            },
        }
    }
    let _ = socket.send(Message::Close(None)).await;
    engine.abort();
}

/// Opens the stream of the connection or of one session.
fn stream(app: &App, headers: &HeaderMap) -> Response {
    let accept = header(headers, ACCEPT.as_str()).unwrap_or_default();
    if !accept.contains("text/event-stream") && !app.has_fault("any-accept") {
        return StatusCode::NOT_ACCEPTABLE.into_response();
    }
    let connection = match app.find(headers) {
        Ok(connection) => connection,
        Err(status) => return status.into_response(),
    };
    let key = header(headers, SESSION_ID).unwrap_or_default();
    let mut streams = connection.streams();
    let known = key.is_empty()
        || streams.queues.contains_key(key)
        || app.shared.sessions().contains_key(key);
    if !known && !app.has_fault("no-session-check") {
        return StatusCode::NOT_FOUND.into_response();
    }
    let queue = streams.queue(key);
    let rx = queue.rx.take().unwrap_or_else(|| {
        // A new stream for the same key takes the place of the old one.
        let (tx, rx) = mpsc::unbounded_channel();
        queue.tx = tx;
        rx
    });
    let events = stream::unfold(rx, |mut rx| async move {
        let text = rx.recv().await?;
        Some((Ok::<_, Infallible>(Event::default().data(text)), rx))
    });
    Sse::new(events).into_response()
}

async fn post(
    State(app): State<Arc<App>>,
    version: Version,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if version == Version::HTTP_2 && app.has_fault("http1") {
        return StatusCode::HTTP_VERSION_NOT_SUPPORTED.into_response();
    }
    let content = header(&headers, CONTENT_TYPE.as_str()).unwrap_or_default();
    if !content.starts_with("application/json") && !app.has_fault("any-content-type") {
        return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response();
    }
    let refuse = |code, text| {
        let body = jsonrpc::error(&Value::Null, code, text);
        (StatusCode::BAD_REQUEST, axum::Json(body)).into_response()
    };
    let Ok(message) = serde_json::from_slice::<Value>(&body) else {
        return refuse(PARSE_ERROR, "Parse error");
    };
    if message.is_array() && !app.has_fault("batch") {
        return refuse(INVALID_REQUEST, "a batch is not allowed");
    }
    let is_initialize = message["method"] == "initialize";
    if is_initialize && header(&headers, CONNECTION_ID).is_none() {
        return initialize(&app, message).await;
    }
    let accepted = if app.has_fault("post-200") { StatusCode::OK } else { StatusCode::ACCEPTED };
    let connection = match app.find(&headers) {
        Ok(connection) => connection,
        Err(StatusCode::BAD_REQUEST) if app.has_fault("no-connection-check") => {
            return accepted.into_response();
        }
        Err(status) => return status.into_response(),
    };
    let session = header(&headers, SESSION_ID);
    let method = message["method"].as_str().unwrap_or_default();
    let scoped = method.starts_with("session/")
        && !matches!(method, "session/new" | "session/list")
        && message["params"]["sessionId"].is_string();
    if scoped && session.is_none() && !app.has_fault("no-session-header") {
        return StatusCode::BAD_REQUEST.into_response();
    }
    // The stream of an unknown session cannot be open, so the refusal of such a
    // request goes to the stream of the connection.
    if let Some(session) = session
        && !method.is_empty()
        && !message["id"].is_null()
        && app.shared.sessions().contains_key(session)
    {
        connection.streams().asked.insert(message["id"].to_string(), session.to_owned());
    }
    let _ = connection.to_engine.send(message.to_string());
    accepted.into_response()
}

async fn initialize(app: &Arc<App>, message: Value) -> Response {
    let (mut ours, engines) = Duplex::pair();
    let shared = app.shared.clone();
    let engine = tokio::spawn(Engine::new(shared, engines).run()).abort_handle();
    let sent = ours.send(message.to_string());
    let (Ok(()), Some(Ok(answer))) = (sent, ours.receive().await) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let answer: Value = serde_json::from_str(&answer).unwrap_or_default();
    let id = uuid::Uuid::new_v4().to_string();
    let cookie = format!("actl_mock={}", uuid::Uuid::new_v4());
    let Ok(to_engine) = ours.sender() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let connection = Arc::new(Connection {
        to_engine,
        cookie: cookie.clone(),
        streams: Mutex::new(Streams::default()),
        engine,
    });
    connection.streams().queue("");
    app.connections().insert(id.clone(), connection.clone());
    let owner = app.clone();
    let own_id = id.clone();
    tokio::spawn(async move {
        // The end of the engine ends this task.
        while let Some(Ok(text)) = ours.receive().await {
            connection.streams().route(text);
        }
        // The engine ended, so each stream of the client ends too.
        connection.streams().queues.clear();
        owner.connections().remove(&own_id);
    });
    let headers = [(CONNECTION_ID, id), (SET_COOKIE.as_str(), format!("{cookie}; Path=/"))];
    (StatusCode::OK, headers, axum::Json(json!(answer))).into_response()
}

async fn close(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    let connection = match app.find(&headers) {
        Ok(connection) => connection,
        Err(status) => return status.into_response(),
    };
    if !app.has_fault("no-delete") {
        let id = header(&headers, CONNECTION_ID).unwrap_or_default();
        app.connections().remove(id);
        connection.streams().queues.clear();
        connection.engine.abort();
    }
    StatusCode::ACCEPTED.into_response()
}
