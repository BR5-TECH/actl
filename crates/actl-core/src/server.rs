//! Serves a mock agent on a loopback port.

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::http::header::AUTHORIZATION;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use crate::error::{Error, Result};
use crate::protocol::{MockOptions, Protocol, Transport};
use crate::target::Secret;

/// A running mock. It stops when it is dropped.
pub struct MockServer {
    /// `http://127.0.0.1:<port>`
    pub base: String,
    path: &'static str,
    task: JoinHandle<()>,
}

impl MockServer {
    /// Starts the mock of `protocol` on `address`, for example `127.0.0.1:0`.
    pub async fn start(
        protocol: &dyn Protocol,
        options: MockOptions,
        address: &str,
    ) -> Result<Self> {
        let cannot =
            |e| Error::transport("cannot_listen", format!("cannot listen on {address}: {e}"));
        let listener = TcpListener::bind(address).await.map_err(cannot)?;
        let base = format!("http://{}", listener.local_addr().map_err(cannot)?);
        let app = protocol.mock_app(options, &base)?;
        let task = tokio::spawn(async move {
            // The server runs until the task is aborted.
            let _ = axum::serve(listener, app).await;
        });
        Ok(Self { base, path: protocol.mock_path(), task })
    }

    /// The URL that a client uses on `transport`.
    pub fn url(&self, transport: Transport) -> String {
        let base = match transport {
            Transport::WebSocket => self.base.replacen("http", "ws", 1),
            _ => self.base.clone(),
        };
        base + self.path
    }

    /// Waits until the server ends, which is never in normal use.
    pub async fn wait(&mut self) {
        let _ = (&mut self.task).await;
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Refuses each request without the bearer token, where the mock has one.
pub fn guard(app: Router, bearer: Option<Secret>) -> Router {
    async fn check(State(token): State<Secret>, request: Request, next: Next) -> Response {
        let expected = format!("Bearer {}", token.expose());
        let sent = request.headers().get(AUTHORIZATION).and_then(|v| v.to_str().ok());
        if sent == Some(&expected) {
            return next.run(request).await;
        }
        (StatusCode::UNAUTHORIZED, Body::empty()).into_response()
    }
    match bearer {
        Some(token) => app.layer(axum::middleware::from_fn_with_state(token, check)),
        None => app,
    }
}
