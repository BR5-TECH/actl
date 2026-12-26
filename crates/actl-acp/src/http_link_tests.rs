//! The client side of streamable HTTP against a server that the test controls.

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::{Arc, Mutex};

use actl_core::jsonrpc::{request, response};
use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde_json::json;
use tokio::sync::Semaphore;

use super::*;

/// What the server saw: a POST with its session header, or a new stream.
#[derive(Debug, PartialEq)]
enum Seen {
    Post { session: Option<String>, body: Value },
    Stream(String),
}

struct Server {
    seen: mpsc::UnboundedSender<Seen>,
    /// The sender of each open stream. A removed sender ends its stream.
    streams: Mutex<HashMap<String, mpsc::UnboundedSender<String>>>,
    /// Each POST after `initialize` needs one permit to get its answer.
    posts: Semaphore,
}

struct Fixture {
    server: Arc<Server>,
    seen: mpsc::UnboundedReceiver<Seen>,
    link: Duplex,
}

fn session_of(headers: &HeaderMap) -> Option<String> {
    headers.get(SESSION_ID).map(|v| v.to_str().unwrap().to_owned())
}

async fn on_post(
    State(server): State<Arc<Server>>,
    headers: HeaderMap,
    axum::Json(body): axum::Json<Value>,
) -> Response {
    if body["method"] == "initialize" {
        let answer = response(&body["id"], json!({}));
        return ([(CONNECTION_ID, "c")], axum::Json(answer)).into_response();
    }
    let seen = Seen::Post { session: session_of(&headers), body: body.clone() };
    server.seen.send(seen).unwrap();
    server.posts.acquire().await.unwrap().forget();
    if body["method"] == "refused" {
        let answer = actl_core::jsonrpc::error(&body["id"], -32601, "no");
        return (StatusCode::BAD_REQUEST, axum::Json(answer)).into_response();
    }
    if body["method"] == "broken" {
        return StatusCode::BAD_REQUEST.into_response();
    }
    StatusCode::ACCEPTED.into_response()
}

async fn on_get(State(server): State<Arc<Server>>, headers: HeaderMap) -> Response {
    let key = session_of(&headers).unwrap_or_default();
    let (tx, rx) = mpsc::unbounded_channel::<String>();
    server.streams.lock().unwrap().insert(key.clone(), tx);
    server.seen.send(Seen::Stream(key)).unwrap();
    let events = futures_util::stream::unfold(rx, |mut rx| async move {
        let text = rx.recv().await?;
        Some((Ok::<_, Infallible>(Event::default().data(text)), rx))
    });
    Sse::new(events).into_response()
}

impl Fixture {
    /// Starts a server and opens a connection with the session `s`.
    async fn open(posts: usize) -> Self {
        let (tx, seen) = mpsc::unbounded_channel();
        let server =
            Arc::new(Server { seen: tx, streams: Mutex::default(), posts: Semaphore::new(posts) });
        let app = Router::new()
            .route("/acp", get(on_get).post(on_post).delete(|| async {}))
            .with_state(server.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/acp", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        let link = connect(&Target::url(url), Trace::default()).unwrap();
        let mut fixture = Self { server, seen, link };
        fixture.ask(1, "initialize", json!({}));
        fixture.receive().await;
        assert_eq!(fixture.next().await, Seen::Stream(String::new()));
        fixture.ask(2, "session/new", json!({}));
        fixture.next().await;
        fixture.say("", response(&json!(2), json!({ "sessionId": "s" })));
        fixture.receive().await;
        assert_eq!(fixture.next().await, Seen::Stream("s".into()));
        fixture
    }

    fn ask(&self, id: u64, method: &str, params: Value) {
        self.link.send(request(&json!(id), method, &params).to_string()).unwrap();
    }

    async fn next(&mut self) -> Seen {
        self.seen.recv().await.unwrap()
    }

    /// The method, or the id of an answer, and the session header of a POST.
    async fn post(&mut self) -> (String, Option<String>) {
        match self.next().await {
            Seen::Post { session, body } => {
                let name =
                    body["method"].as_str().map_or_else(|| body["id"].to_string(), Into::into);
                (name, session)
            }
            other => panic!("{other:?} is no POST"),
        }
    }

    /// Sends a message on the stream of a session.
    fn say(&self, stream: &str, message: Value) {
        self.server.streams.lock().unwrap()[stream].send(message.to_string()).unwrap();
    }

    fn end_stream(&self, stream: &str) {
        self.server.streams.lock().unwrap().remove(stream);
    }

    async fn receive(&mut self) -> Value {
        serde_json::from_str(&self.link.receive().await.unwrap().unwrap()).unwrap()
    }
}

const SESSION: &str = "s";
const MANY: usize = 100;

/// A server can end the stream after each turn. Its end and the next request can
/// cross on the way, so the client opens a new stream for the answer.
#[tokio::test]
async fn a_stream_that_ends_as_a_request_starts_opens_again() {
    let mut f = Fixture::open(MANY).await;
    f.ask(3, "session/prompt", json!({ "sessionId": SESSION }));
    f.post().await;
    f.end_stream(SESSION);
    assert_eq!(f.next().await, Seen::Stream(SESSION.into()));
    f.say(SESSION, response(&json!(3), json!({})));
    assert_eq!(f.receive().await["id"], 3);
}

#[tokio::test]
async fn an_answer_that_a_lost_stream_held_is_an_error() {
    // The stream ends in the middle of the answer, or for the second time.
    for was_heard in [true, false] {
        let mut f = Fixture::open(MANY).await;
        f.ask(3, "session/prompt", json!({ "sessionId": SESSION }));
        f.post().await;
        if was_heard {
            f.say(SESSION, json!({ "jsonrpc": "2.0", "method": "session/update" }));
            f.receive().await;
        } else {
            f.end_stream(SESSION);
            assert_eq!(f.next().await, Seen::Stream(SESSION.into()));
        }
        f.end_stream(SESSION);
        assert_eq!(f.link.receive().await.unwrap().unwrap_err().code, "stream_closed");
    }
}

#[tokio::test]
async fn a_closed_session_gets_a_new_stream_when_it_continues() {
    for (answer, opens) in [
        (response(&json!(3), json!({})), true),
        (actl_core::jsonrpc::error(&json!(3), -32603, "no"), false),
    ] {
        let mut f = Fixture::open(MANY).await;
        f.ask(3, "session/close", json!({ "sessionId": SESSION }));
        f.post().await;
        // The server leaves the old stream open.
        f.say(SESSION, answer);
        f.receive().await;
        f.ask(4, "session/resume", json!({ "sessionId": SESSION }));
        if opens {
            assert_eq!(f.next().await, Seen::Stream(SESSION.into()));
        }
        assert_eq!(f.post().await.0, "session/resume");
        f.say(SESSION, response(&json!(4), json!({})));
        assert_eq!(f.receive().await["id"], 4);
    }
}

/// The type of an id counts, and an answer goes to the session of its request.
#[tokio::test]
async fn each_answer_names_the_session_of_its_request() {
    let mut f = Fixture::open(MANY).await;
    f.ask(3, "session/load", json!({ "sessionId": "t" }));
    assert_eq!(f.next().await, Seen::Stream("t".into()));
    f.post().await;
    let ask = |id: Value, params: Value| request(&id, "ask", &params);
    f.say(SESSION, ask(json!(1), json!({ "sessionId": SESSION })));
    f.say("t", ask(json!("1"), json!({ "sessionId": "t" })));
    // This one names no session, so its stream does.
    f.say("t", ask(json!(2), json!({})));
    for _ in 0..3 {
        f.receive().await;
    }
    for (id, session) in [(json!(2), "t"), (json!("1"), "t"), (json!(1), SESSION)] {
        f.link.send(response(&id, json!({})).to_string()).unwrap();
        assert_eq!(f.post().await, (id.to_string(), Some(session.into())));
    }
}

#[tokio::test]
async fn a_slow_post_does_not_hold_the_messages_of_the_agent() {
    // One permit is for `session/new`, so the server holds the next POST.
    let mut f = Fixture::open(1).await;
    f.ask(3, "session/prompt", json!({ "sessionId": SESSION }));
    f.post().await;
    f.say(SESSION, json!({ "jsonrpc": "2.0", "method": "session/update" }));
    assert_eq!(f.receive().await["method"], "session/update");
}

/// A server can answer a request with an error status and an error of JSON-RPC.
#[tokio::test]
async fn an_error_in_the_answer_of_a_post_reaches_the_client() {
    let mut f = Fixture::open(MANY).await;
    f.ask(3, "refused", json!({}));
    assert_eq!(f.receive().await["error"]["code"], -32601);
    f.ask(4, "broken", json!({}));
    assert_eq!(f.link.receive().await.unwrap().unwrap_err().code, "http_status");
}
