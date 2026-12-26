//! One HTTP client for each connection, and its event streams.

use futures_util::StreamExt;
use futures_util::stream::BoxStream;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use reqwest::{Method, Response, StatusCode};
use serde_json::Value;

use crate::error::{Error, Kind, Result};
use crate::json;
use crate::sse::{SseEvent, SseParser};
use crate::target::Target;
use crate::trace::{Direction, Trace};

pub const JSON: &str = "application/json";
pub const EVENT_STREAM: &str = "text/event-stream";

/// The largest body that the client reads.
const MAX_BODY: usize = 64 * 1024 * 1024;

#[derive(Clone)]
pub struct HttpClient {
    client: reqwest::Client,
    pub trace: Trace,
}

impl HttpClient {
    /// `upgrade` keeps the client on HTTP/1.1, which a WebSocket handshake needs.
    pub fn new(target: &Target, trace: Trace, upgrade: bool) -> Result<Self> {
        let mut headers = HeaderMap::new();
        let mut add = |name: HeaderName, value: &str| {
            let mut value = HeaderValue::from_str(value).map_err(|_| {
                Error::usage("bad_header", format!("the value of the header `{name}` is not valid"))
            })?;
            value.set_sensitive(true);
            headers.insert(name, value);
            Ok::<_, Error>(())
        };
        if let Some(token) = &target.bearer {
            add(AUTHORIZATION, &format!("Bearer {}", token.expose()))?;
        }
        for (name, value) in &target.headers {
            let name = HeaderName::from_bytes(name.as_bytes())
                .map_err(|_| Error::usage("bad_header", format!("`{name}` is not a header")))?;
            add(name, value.expose())?;
        }
        // A redirect could send the headers of the user to another server.
        let mut builder = reqwest::Client::builder()
            .user_agent(concat!("actl/", env!("CARGO_PKG_VERSION")))
            .default_headers(headers)
            .cookie_store(true)
            .redirect(reqwest::redirect::Policy::none());
        if upgrade {
            builder = builder.http1_only();
        }
        let client = builder
            .build()
            .map_err(|e| Error::transport("http_client", format!("cannot make a client: {e}")))?;
        Ok(Self { client, trace })
    }

    pub fn request(&self, method: Method, url: &str) -> reqwest::RequestBuilder {
        self.client.request(method, url)
    }

    /// Sends a request and records its first line and its status.
    pub async fn send(&self, request: reqwest::RequestBuilder) -> Result<Response> {
        let request =
            request.build().map_err(|e| Error::usage("bad_url", format!("bad request: {e}")))?;
        let line = format!("{} {}", request.method(), request.url());
        self.trace.http(Direction::Send, &line);
        let response = self.client.execute(request).await.map_err(|e| lost(&e))?;
        let shown = response.headers().get(CONTENT_TYPE).and_then(|v| v.to_str().ok());
        let status = response.status();
        self.trace.http(
            Direction::Receive,
            format!("{} {} ({line})", status.as_u16(), shown.unwrap_or("no content type")),
        );
        Ok(response)
    }

    /// Posts `body` as JSON. `accept` names the answers that the client reads.
    pub async fn post(
        &self,
        url: &str,
        body: &Value,
        accept: &str,
        headers: &[(&str, &str)],
    ) -> Result<Response> {
        let mut request = self
            .request(Method::POST, url)
            .header(CONTENT_TYPE, JSON)
            .header(ACCEPT, accept)
            .body(body.to_string());
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        self.trace.message(Direction::Send, "http", &body.to_string());
        self.send(request).await
    }

    /// The error for a status that is not a success. The body of the agent is
    /// its detail, without the secrets of the user.
    pub fn refused(&self, status: StatusCode, body: &str) -> Error {
        status_error(status, &self.trace.mask(body))
    }

    /// Reads a body as text and records it.
    pub async fn text(&self, response: Response) -> Result<String> {
        let mut chunks = response.bytes_stream();
        let mut bytes = Vec::new();
        while let Some(chunk) = chunks.next().await {
            bytes.extend_from_slice(&chunk.map_err(|e| lost(&e))?);
            if bytes.len() > MAX_BODY {
                return Err(Error::protocol("message_too_large", "the body has no end"));
            }
        }
        let text = String::from_utf8_lossy(&bytes).into_owned();
        if !text.is_empty() {
            self.trace.message(Direction::Receive, "http", &text);
        }
        Ok(text)
    }

    /// Reads a body as JSON and records it.
    pub async fn json(&self, response: Response) -> Result<Value> {
        let text = self.text(response).await?;
        json::read(text.as_bytes()).map_err(|e| {
            Error::protocol("not_json", format!("the agent sent a body that is not JSON: {e}"))
        })
    }

    pub fn events(&self, response: Response) -> EventStream {
        EventStream {
            chunks: response.bytes_stream().map(|c| c.map(|b| b.to_vec())).boxed(),
            parser: SseParser::default(),
            ready: Vec::new().into_iter(),
            trace: self.trace.clone(),
        }
    }
}

fn status_error(status: StatusCode, body: &str) -> Error {
    let mut detail: String = body.chars().take(300).collect();
    if !detail.is_empty() {
        detail.insert_str(0, ": ");
    }
    let message = format!("the agent answered HTTP {}{detail}", status.as_u16());
    match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            Error::new(Kind::Agent, "rejected", message)
                .hint("Give a token with --bearer, --bearer-env or --connect-file.")
        }
        s if s.is_redirection() => Error::new(Kind::Agent, "redirect", message)
            .hint("actl does not follow a redirect. Use the final URL."),
        _ => Error::new(Kind::Agent, "http_status", message),
    }
}

pub fn content_type(response: &Response) -> String {
    let value = response.headers().get(CONTENT_TYPE).and_then(|v| v.to_str().ok());
    value.unwrap_or_default().split(';').next().unwrap_or_default().trim().to_ascii_lowercase()
}

/// Turns an error of the client into one that names the cause.
pub fn lost(error: &reqwest::Error) -> Error {
    let mut cause: &dyn std::error::Error = error;
    while let Some(next) = cause.source() {
        cause = next;
    }
    let cause = cause.to_string();
    if cause.contains("certificate") {
        return Error::transport("tls_untrusted", format!("the certificate is refused: {cause}"));
    }
    if error.is_connect() {
        return Error::transport("unreachable", format!("cannot reach the agent: {cause}"))
            .hint("Check that the agent runs and that the URL has the correct port.");
    }
    Error::transport("connection_lost", format!("the connection was lost: {cause}"))
}

/// The events of one response.
pub struct EventStream {
    chunks: BoxStream<'static, reqwest::Result<Vec<u8>>>,
    pub parser: SseParser,
    ready: std::vec::IntoIter<SseEvent>,
    trace: Trace,
}

impl EventStream {
    /// The next event, or `None` at a clean end of the stream.
    pub async fn next(&mut self) -> Result<Option<SseEvent>> {
        loop {
            if let Some(event) = self.ready.next() {
                self.trace.message(Direction::Receive, "http", &event.data);
                return Ok(Some(event));
            }
            match self.chunks.next().await {
                Some(Ok(bytes)) => self.ready = self.parser.push(&bytes)?.into_iter(),
                Some(Err(error)) => return Err(lost(&error)),
                None => return Ok(None),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::Router;
    use axum::http::header::LOCATION;
    use axum::routing::any;

    use super::*;
    use crate::target::Secret;

    async fn serve(app: Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await });
        format!("http://{address}/")
    }

    /// Another server would get the token and the headers of the user.
    #[tokio::test]
    async fn a_redirect_is_an_error_and_the_other_server_gets_nothing() {
        let visits = Arc::new(AtomicUsize::new(0));
        let count = visits.clone();
        let other = serve(Router::new().route(
            "/",
            any(move || async move { count.fetch_add(1, Ordering::SeqCst).to_string() }),
        ))
        .await;
        let answer = (StatusCode::TEMPORARY_REDIRECT, [(LOCATION, other)]);
        let url = serve(Router::new().route("/", any(|| async { answer }))).await;
        let mut target = Target::url(url.replace("http", "ws")).with_bearer("token");
        target.headers.push(("x-key".into(), Secret::new("key")));
        let http = HttpClient::new(&target, Trace::default(), false).unwrap();
        let response = http.post(&url, &Value::Null, JSON, &[]).await.unwrap();
        assert_eq!(http.refused(response.status(), "").code, "redirect");
        let socket = crate::websocket::connect(&target, Trace::default()).await;
        assert_eq!(socket.err().unwrap().code, "redirect");
        assert_eq!(visits.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn an_error_does_not_repeat_a_secret() {
        let trace = Trace::default();
        trace.hide(&Secret::new("s3cret"));
        let http = HttpClient::new(&Target::url("http://x"), trace, false).unwrap();
        for status in [StatusCode::UNAUTHORIZED, StatusCode::INTERNAL_SERVER_ERROR] {
            let error = http.refused(status, "bad token s3cret");
            assert!(error.message.ends_with("bad token ***"), "{}", error.message);
        }
    }
}
