//! The client side of the streamable HTTP transport, as one duplex connection.
//!
//! Each message to the agent is a POST. The messages of the agent come on
//! long GET streams: one for the connection and one for each session.

use std::collections::{HashMap, HashSet, VecDeque};

use actl_core::duplex::Duplex;
use actl_core::http::{EVENT_STREAM, HttpClient, JSON};
use actl_core::{BoxFuture, Error, Result, Target, Trace};
use reqwest::Method;
use reqwest::header::ACCEPT;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::task::{AbortHandle, JoinSet};

pub const CONNECTION_ID: &str = "Acp-Connection-Id";
pub const SESSION_ID: &str = "Acp-Session-Id";

pub fn connect(target: &Target, trace: Trace) -> Result<Duplex> {
    let url = target.as_url()?.to_owned();
    let http = HttpClient::new(target, trace, false)?;
    let (tx, out) = mpsc::unbounded_channel();
    let (into, rx) = mpsc::unbounded_channel();
    let (events_tx, events) = mpsc::unbounded_channel();
    let link = Link {
        http,
        url,
        connection: None,
        into,
        events_tx,
        readers: JoinSet::new(),
        opening: Vec::new(),
        open: HashMap::new(),
        asked: HashMap::new(),
        waiting: VecDeque::new(),
        known: HashSet::new(),
        sessions: HashMap::new(),
        streams: 0,
    };
    let task = tokio::spawn(link.run(out, events));
    Ok(Duplex::new(tx, rx, task))
}

enum StreamEvent {
    Message { session: Option<String>, text: String },
    Ended { stream: u64, session: Option<String>, error: Option<Error> },
}

/// True for an error of JSON-RPC that names its request. The status of HTTP says
/// less than it.
fn is_refusal(answer: &str) -> bool {
    let answer: Value = serde_json::from_str(answer).unwrap_or_default();
    answer["error"]["code"].is_i64() && !answer["id"].is_null()
}

struct Request {
    session: String,
    closes: bool,
    /// True where the stream gave something after this request.
    heard: bool,
    /// True where the stream opened again for this request.
    reopened: bool,
}

/// One message for the agent, with its headers.
struct Outgoing {
    body: Value,
    connection: String,
    session: Option<String>,
}

struct SessionStream {
    number: u64,
    reader: AbortHandle,
}

struct Link {
    http: HttpClient,
    url: String,
    connection: Option<String>,
    into: mpsc::UnboundedSender<Result<String>>,
    events_tx: mpsc::UnboundedSender<StreamEvent>,
    readers: JoinSet<()>,
    /// The ids of the requests whose answer names a new session.
    opening: Vec<Value>,
    /// The requests of a session that have no answer yet.
    open: HashMap<String, Request>,
    /// The session of each request of the agent, for the header of the answer.
    asked: HashMap<String, String>,
    /// The messages that wait for the POST before them.
    waiting: VecDeque<Outgoing>,
    /// The sessions that had a stream and are not closed.
    known: HashSet<String>,
    /// The open stream of each session.
    sessions: HashMap<String, SessionStream>,
    /// Gives each stream its own number.
    streams: u64,
}

impl Link {
    async fn run(
        mut self,
        mut out: mpsc::UnboundedReceiver<String>,
        mut events: mpsc::UnboundedReceiver<StreamEvent>,
    ) {
        // One POST at a time keeps the messages in order. The streams are read
        // while it runs, so a slow answer does not hold what the agent sends.
        let mut posting: Option<BoxFuture<'static, Result<Option<String>>>> = None;
        let mut is_open = true;
        loop {
            if posting.is_none() {
                posting = self.waiting.pop_front().map(|next| self.post(next));
            }
            let current = async {
                match &mut posting {
                    Some(post) => post.await,
                    None => std::future::pending().await,
                }
            };
            let done = tokio::select! {
                result = current => {
                    posting = None;
                    result.map(|answer| self.refused(answer))
                }
                text = out.recv(), if is_open => match text {
                    Some(text) => self.prepare(&text).await,
                    None => {
                        is_open = false;
                        Ok(())
                    }
                },
                Some(event) = events.recv() => self.take(event, &mut events).await,
            };
            if let Err(error) = done {
                let _ = self.into.send(Err(error));
                break;
            }
            if !is_open && posting.is_none() && self.waiting.is_empty() {
                break;
            }
        }
        if let Some(id) = &self.connection {
            let request = self.http.request(Method::DELETE, &self.url).header(CONNECTION_ID, id);
            let _ = self.http.send(request).await;
        }
    }

    /// Sends a message. Returns the answer where the server gives one at once,
    /// which it does for a request that it refuses.
    fn post(&self, message: Outgoing) -> BoxFuture<'static, Result<Option<String>>> {
        let (http, url) = (self.http.clone(), self.url.clone());
        Box::pin(async move {
            let mut headers = vec![(CONNECTION_ID, message.connection.as_str())];
            if let Some(session) = &message.session {
                headers.push((SESSION_ID, session));
            }
            let response = http.post(&url, &message.body, JSON, &headers).await?;
            let status = response.status();
            let answer = http.text(response).await?;
            if status.is_success() {
                return Ok(None);
            }
            if is_refusal(&answer) { Ok(Some(answer)) } else { Err(http.refused(status, &answer)) }
        })
    }

    /// Finds the session of a message, opens the stream that it needs, and puts
    /// it in the queue.
    async fn prepare(&mut self, text: &str) -> Result<()> {
        let body: Value = serde_json::from_str(text)
            .map_err(|_| Error::usage("not_json", "this transport sends only JSON"))?;
        let Some(connection) = self.connection.clone() else {
            return self.initialize(&body).await;
        };
        let method = body["method"].as_str().unwrap_or_default();
        let id = &body["id"];
        let session = match body["params"]["sessionId"].as_str() {
            Some(session) => Some(session.to_owned()),
            None if method.is_empty() => self.asked.remove(&id.to_string()),
            None => None,
        };
        if method == "session/new" {
            self.opening.push(id.clone());
        }
        if let Some(session) = &session
            && !method.is_empty()
            && !id.is_null()
        {
            // The history of a session comes on its stream, so the stream is
            // first. A stream that the server ended opens again.
            let loads = matches!(method, "session/load" | "session/resume");
            if loads || self.known.contains(session) {
                self.listen(Some(session.clone())).await?;
            }
            let closes = matches!(method, "session/close" | "session/delete");
            let session = session.clone();
            let request = Request { session, closes, heard: false, reopened: false };
            self.open.insert(id.to_string(), request);
        }
        self.waiting.push_back(Outgoing { body, connection, session });
        Ok(())
    }

    /// Gives the client the error of a request that the server refused at once.
    fn refused(&mut self, answer: Option<String>) {
        if let Some(answer) = answer {
            let message: Value = serde_json::from_str(&answer).unwrap_or_default();
            self.open.remove(&message["id"].to_string());
            let _ = self.into.send(Ok(answer));
        }
    }

    /// The first POST. Its answer holds the result and the id of the connection.
    async fn initialize(&mut self, body: &Value) -> Result<()> {
        let response = self.http.post(&self.url, body, JSON, &[]).await?;
        let status = response.status();
        let id = response.headers().get(CONNECTION_ID).and_then(|v| v.to_str().ok());
        let id = id.map(str::to_owned);
        let answer = self.http.text(response).await?;
        let is_refusal = is_refusal(&answer);
        if !status.is_success() && !is_refusal {
            return Err(self.http.refused(status, &answer));
        }
        if !is_refusal {
            self.connection = Some(id.ok_or_else(|| {
                Error::protocol(
                    "no_connection_id",
                    format!("the answer to initialize has no {CONNECTION_ID} header"),
                )
            })?);
            self.listen(None).await?;
        }
        let _ = self.into.send(Ok(answer));
        Ok(())
    }

    async fn take(
        &mut self,
        event: StreamEvent,
        more: &mut mpsc::UnboundedReceiver<StreamEvent>,
    ) -> Result<()> {
        match event {
            StreamEvent::Message { session, text } => {
                if let Some(session) = &session {
                    let mine = self.open.values_mut().filter(|r| r.session == *session);
                    mine.for_each(|request| request.heard = true);
                }
                if let Ok(message) = serde_json::from_str::<Value>(&text) {
                    self.look(&message, session).await?;
                }
                let _ = self.into.send(Ok(text));
                Ok(())
            }
            StreamEvent::Ended { error: Some(error), .. } => Err(error),
            // Without the stream of the connection, nothing more can come. What
            // is here already still counts.
            StreamEvent::Ended { session: None, .. } => {
                while let Ok(event) = more.try_recv() {
                    if let StreamEvent::Message { text, .. } = event {
                        let _ = self.into.send(Ok(text));
                    }
                }
                Err(Error::closed())
            }
            StreamEvent::Ended { session: Some(session), stream, .. } => {
                // A newer stream of the same session can be open already.
                if self.sessions.get(&session).is_none_or(|s| s.number != stream) {
                    return Ok(());
                }
                self.sessions.remove(&session);
                let mut waits = false;
                for request in self.open.values_mut() {
                    if request.session != session || request.closes {
                        continue;
                    }
                    // A server does not send again what a client missed, so the
                    // answer to this request is lost.
                    if request.heard || request.reopened {
                        return Err(Error::transport(
                            "stream_closed",
                            "the server ended the stream of the session before the answer",
                        ));
                    }
                    // Nothing came since the request, so the server ended the
                    // stream before it saw the request. The answer needs a new one.
                    request.reopened = true;
                    waits = true;
                }
                if waits { self.listen(Some(session)).await } else { Ok(()) }
            }
        }
    }

    /// Finds the sessions that a message opens, closes or belongs to. `from` is
    /// the session of the stream that carried it.
    async fn look(&mut self, message: &Value, from: Option<String>) -> Result<()> {
        let id = &message["id"];
        if message["method"].is_string() {
            let session = message["params"]["sessionId"].as_str().map(str::to_owned).or(from);
            if let Some(session) = session.filter(|_| !id.is_null()) {
                self.asked.insert(id.to_string(), session);
            }
            return Ok(());
        }
        if let Some(request) = self.open.remove(&id.to_string()) {
            // A server can leave the stream of a closed session open and send
            // nothing more on it. A later resume must open a new one.
            if request.closes && message["error"].is_null() {
                self.known.remove(&request.session);
                if let Some(stream) = self.sessions.remove(&request.session) {
                    stream.reader.abort();
                }
            }
        } else if let Some(place) = self.opening.iter().position(|o| o == id) {
            self.opening.remove(place);
            if let Some(session) = message["result"]["sessionId"].as_str() {
                self.listen(Some(session.to_owned())).await?;
            }
        }
        Ok(())
    }

    /// Opens a stream and waits for its first line, so no later message is lost.
    async fn listen(&mut self, session: Option<String>) -> Result<()> {
        if session.as_ref().is_some_and(|session| self.sessions.contains_key(session)) {
            return Ok(());
        }
        let connection = self.connection.as_deref().unwrap_or_default();
        let mut request = self
            .http
            .request(Method::GET, &self.url)
            .header(ACCEPT, EVENT_STREAM)
            .header(CONNECTION_ID, connection);
        if let Some(session) = &session {
            request = request.header(SESSION_ID, session);
        }
        let response = self.http.send(request).await?;
        if !response.status().is_success() {
            let status = response.status();
            let body = self.http.text(response).await?;
            return Err(self.http.refused(status, &body));
        }
        let mut events = self.http.events(response);
        let to = self.events_tx.clone();
        self.streams += 1;
        let stream = self.streams;
        let key = session.clone();
        let reader = self.readers.spawn(async move {
            let error = loop {
                match events.next().await {
                    Ok(Some(event)) => {
                        if to
                            .send(StreamEvent::Message {
                                session: session.clone(),
                                text: event.data,
                            })
                            .is_err()
                        {
                            return;
                        }
                    }
                    Ok(None) => break None,
                    Err(error) => break Some(error),
                }
            };
            let _ = to.send(StreamEvent::Ended { stream, session, error });
        });
        if let Some(session) = key {
            self.known.insert(session.clone());
            self.sessions.insert(session, SessionStream { number: stream, reader });
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "http_link_tests.rs"]
mod tests;
