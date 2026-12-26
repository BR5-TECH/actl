//! Checks of the remote transports, with exact HTTP requests.

use actl_core::http::{EVENT_STREAM, HttpClient, JSON};
use actl_core::jsonrpc::{INVALID_REQUEST, request};
use actl_core::{CheckContext, Error, FrameKind, Result, Target, Trace, Transport, Verdict};
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use reqwest::{Method, Response, StatusCode, Version};
use serde_json::{Value, json};

use crate::client::dialect;
use crate::http_link::{CONNECTION_ID, SESSION_ID};

const UNKNOWN: &str = "actl-unknown";

struct Http<'a> {
    context: &'a CheckContext<'a>,
    client: HttpClient,
    url: String,
}

impl<'a> Http<'a> {
    fn new(context: &'a CheckContext<'a>) -> Result<Self> {
        let client = HttpClient::new(context.target, Trace::default(), false)?;
        Ok(Self { context, client, url: context.target.as_url()?.to_owned() })
    }

    async fn post(&self, body: &Value, headers: &[(&str, &str)]) -> Result<Response> {
        self.context.limit(self.client.post(&self.url, body, JSON, headers)).await
    }

    async fn send(&self, request: reqwest::RequestBuilder) -> Result<Response> {
        self.context.limit(self.client.send(request)).await
    }

    /// Sends initialize and returns the id of the connection.
    async fn connect(&self) -> Result<String> {
        let params = dialect(self.context.version.id).initialize(self.context.options);
        let response = self.post(&request(&json!(1), "initialize", &params), &[]).await?;
        let id = response.headers().get(CONNECTION_ID).and_then(|v| v.to_str().ok());
        id.map(str::to_owned).ok_or_else(|| {
            Error::protocol("no_connection_id", format!("initialize gave no {CONNECTION_ID}"))
        })
    }

    fn get(&self) -> reqwest::RequestBuilder {
        self.client.request(Method::GET, &self.url)
    }

    async fn delete(&self, id: &str) -> Result<Response> {
        let request = self.client.request(Method::DELETE, &self.url).header(CONNECTION_ID, id);
        self.send(request).await
    }
}

fn status_is(response: &Response, wanted: StatusCode) -> Verdict {
    let status = response.status();
    if status == wanted {
        Verdict::Pass
    } else {
        Verdict::fail(format!("the status is {}, not {}", status.as_u16(), wanted.as_u16()))
    }
}

fn done(result: Result<Verdict>) -> Verdict {
    result.unwrap_or_else(Verdict::from)
}

/// A request that a correct server refuses before it reaches the agent.
fn harmless() -> Value {
    request(&json!(2), "_actl/unknown", &json!({}))
}

pub async fn token_is_needed(context: &CheckContext<'_>) -> Verdict {
    if context.target.bearer.is_none() {
        return Verdict::skip("the target has no token");
    }
    let target = Target { bearer: None, ..context.target.clone() };
    let result = match context.transport {
        Transport::WebSocket => {
            let connect = actl_core::websocket::connect(&target, Trace::default());
            context.limit(connect).await.map(|_| ())
        }
        _ => {
            let work = async {
                let client = HttpClient::new(&target, Trace::default(), false)?;
                let params = dialect(context.version.id).initialize(context.options);
                let body = request(&json!(1), "initialize", &params);
                let response = client.post(target.as_url()?, &body, JSON, &[]).await?;
                let status = response.status();
                if status.is_success() {
                    return Ok(());
                }
                Err(actl_core::http::status_error(status, ""))
            };
            context.limit(work).await
        }
    };
    match result {
        Err(error) if error.code == "rejected" => Verdict::Pass,
        Err(error) => Verdict::from(error),
        Ok(()) => Verdict::fail("the agent took a request with no token"),
    }
}

pub async fn upgrade_names_the_connection(context: &CheckContext<'_>) -> Verdict {
    let connect = actl_core::websocket::connect(context.target, Trace::default());
    match context.limit(connect).await {
        Ok((_, headers)) if headers.contains_key(CONNECTION_ID) => Verdict::Pass,
        Ok(_) => Verdict::fail(format!("the answer has no {CONNECTION_ID} header")),
        Err(error) => Verdict::from(error),
    }
}

/// Reads the statuses of the shared session. The first POST is initialize.
pub async fn posts_are_accepted(context: &CheckContext<'_>) -> Verdict {
    let frames = &context.probe().await.frames;
    let lines = frames.iter().filter_map(|f| match &f.kind {
        FrameKind::Http { line } if line.contains("(POST ") => Some(line),
        _ => None,
    });
    match lines.skip(1).find(|line| !line.starts_with("202 ")) {
        Some(line) => Verdict::fail_with("the status of a POST is not 202", json!(line)),
        None => Verdict::Pass,
    }
}

pub async fn content_type_is_checked(context: &CheckContext<'_>) -> Verdict {
    let work = async {
        let http = Http::new(context)?;
        let id = http.connect().await?;
        let request = http
            .client
            .request(Method::POST, &http.url)
            .header(CONTENT_TYPE, "text/plain")
            .header(CONNECTION_ID, &id)
            .body(harmless().to_string());
        let verdict = status_is(&http.send(request).await?, StatusCode::UNSUPPORTED_MEDIA_TYPE);
        http.delete(&id).await?;
        Ok(verdict)
    };
    done(work.await)
}

pub async fn accept_is_checked(context: &CheckContext<'_>) -> Verdict {
    let work = async {
        let http = Http::new(context)?;
        let id = http.connect().await?;
        let request = http.get().header(ACCEPT, JSON).header(CONNECTION_ID, &id);
        let verdict = status_is(&http.send(request).await?, StatusCode::NOT_ACCEPTABLE);
        http.delete(&id).await?;
        Ok(verdict)
    };
    done(work.await)
}

pub async fn connection_is_checked(context: &CheckContext<'_>) -> Verdict {
    let work = async {
        let http = Http::new(context)?;
        let missing = http.post(&harmless(), &[]).await?;
        if let failed @ Verdict::Fail { .. } = status_is(&missing, StatusCode::BAD_REQUEST) {
            return Ok(failed);
        }
        let unknown = http.post(&harmless(), &[(CONNECTION_ID, UNKNOWN)]).await?;
        Ok(status_is(&unknown, StatusCode::NOT_FOUND))
    };
    done(work.await)
}

pub async fn session_stream_is_checked(context: &CheckContext<'_>) -> Verdict {
    let work = async {
        let http = Http::new(context)?;
        let id = http.connect().await?;
        let request = http
            .get()
            .header(ACCEPT, EVENT_STREAM)
            .header(CONNECTION_ID, &id)
            .header(SESSION_ID, UNKNOWN);
        let verdict = status_is(&http.send(request).await?, StatusCode::NOT_FOUND);
        http.delete(&id).await?;
        Ok(verdict)
    };
    done(work.await)
}

pub async fn session_header_is_needed(context: &CheckContext<'_>) -> Verdict {
    let work = async {
        let http = Http::new(context)?;
        let id = http.connect().await?;
        // The session does not exist, so no agent starts to work on this prompt.
        let params = json!({ "sessionId": UNKNOWN, "prompt": [{ "type": "text", "text": "x" }] });
        let body = request(&json!(2), "session/prompt", &params);
        let response = http.post(&body, &[(CONNECTION_ID, &id)]).await?;
        let verdict = status_is(&response, StatusCode::BAD_REQUEST);
        http.delete(&id).await?;
        Ok(verdict)
    };
    done(work.await)
}

pub async fn batch_is_refused(context: &CheckContext<'_>) -> Verdict {
    let work = async {
        let http = Http::new(context)?;
        let id = http.connect().await?;
        let batch = Value::from(vec![harmless(), harmless()]);
        let response = http.post(&batch, &[(CONNECTION_ID, &id)]).await?;
        let verdict = match status_is(&response, StatusCode::BAD_REQUEST) {
            Verdict::Pass => {
                let body = http.client.json(response).await.unwrap_or_default();
                let ok = body["error"]["code"] == INVALID_REQUEST && body["id"].is_null();
                Verdict::of(ok, "the body must be the error -32600 with a null id", &body)
            }
            failed => failed,
        };
        http.delete(&id).await?;
        Ok(verdict)
    };
    done(work.await)
}

pub async fn delete_ends_the_connection(context: &CheckContext<'_>) -> Verdict {
    let work = async {
        let http = Http::new(context)?;
        let id = http.connect().await?;
        let deleted = http.delete(&id).await?;
        if let failed @ Verdict::Fail { .. } = status_is(&deleted, StatusCode::ACCEPTED) {
            return Ok(failed);
        }
        let after = http.post(&harmless(), &[(CONNECTION_ID, &id)]).await?;
        Ok(match status_is(&after, StatusCode::NOT_FOUND) {
            Verdict::Fail { why, seen } => {
                Verdict::Fail { why: format!("for a deleted connection, {why}"), seen }
            }
            verdict => verdict,
        })
    };
    done(work.await)
}

/// A server with TLS selects HTTP/2 in the handshake. Without TLS, the client
/// must start with it.
pub async fn http2_works(context: &CheckContext<'_>) -> Verdict {
    let work = async {
        let url = context.target.as_url()?;
        let mut builder = reqwest::Client::builder();
        if url.starts_with("http://") {
            builder = builder.http2_prior_knowledge();
        }
        let client = builder.build().map_err(|e| actl_core::http::lost(&e))?;
        let mut post = client.post(url).header(CONTENT_TYPE, JSON).body(harmless().to_string());
        if let Some(token) = &context.target.bearer {
            post = post.bearer_auth(token.expose());
        }
        let work = async { post.send().await.map_err(|e| actl_core::http::lost(&e)) };
        let response = match context.limit(work).await {
            Ok(response) => response,
            Err(error) => {
                return Ok(Verdict::fail(format!("HTTP/2 does not work: {}", error.message)));
            }
        };
        let refused = response.status() == StatusCode::HTTP_VERSION_NOT_SUPPORTED;
        Ok(if response.version() == Version::HTTP_2 && !refused {
            Verdict::Pass
        } else {
            Verdict::fail(format!("the server answered with {:?}", response.version()))
        })
    };
    done(work.await)
}
