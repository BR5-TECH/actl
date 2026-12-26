//! The client side of the streamable HTTP transport, as one duplex connection.
//!
//! Each message to the agent is a POST. The messages of the agent come on
//! long GET streams: one for the connection and one for each session.

use std::collections::HashMap;

use actl_core::duplex::Duplex;
use actl_core::http::{EVENT_STREAM, HttpClient, JSON, status_error};
use actl_core::{Error, Result, Target, Trace};
use reqwest::Method;
use reqwest::header::ACCEPT;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::task::JoinSet;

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
        asked: HashMap::new(),
        sessions: Vec::new(),
    };
    let task = tokio::spawn(link.run(out, events));
    Ok(Duplex::new(tx, rx, task))
}

enum StreamEvent {
    Message(String),
    Ended { session: Option<String>, error: Option<Error> },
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
    /// The session of each request of the agent, for the header of the answer.
    asked: HashMap<String, String>,
    sessions: Vec<String>,
}

impl Link {
    async fn run(
        mut self,
        mut out: mpsc::UnboundedReceiver<String>,
        mut events: mpsc::UnboundedReceiver<StreamEvent>,
    ) {
        loop {
            let done = tokio::select! {
                text = out.recv() => match text {
                    Some(text) => self.post(&text).await,
                    None => break,
                },
                Some(event) = events.recv() => self.take(event).await,
            };
            if let Err(error) = done {
                let _ = self.into.send(Err(error));
                break;
            }
        }
        if let Some(id) = &self.connection {
            let request = self.http.request(Method::DELETE, &self.url).header(CONNECTION_ID, id);
            let _ = self.http.send(request).await;
        }
    }

    async fn post(&mut self, text: &str) -> Result<()> {
        let body: Value = serde_json::from_str(text)
            .map_err(|_| Error::usage("not_json", "this transport sends only JSON"))?;
        let Some(connection) = self.connection.clone() else {
            return self.initialize(&body).await;
        };
        let method = body["method"].as_str().unwrap_or_default();
        let session = match body["params"]["sessionId"].as_str() {
            Some(session) => Some(session.to_owned()),
            None if method.is_empty() => self.asked.remove(&body["id"].to_string()),
            None => None,
        };
        if method == "session/new" {
            self.opening.push(body["id"].clone());
        }
        // The history of a session comes on its stream, so the stream is first.
        if let Some(session) = &session
            && matches!(method, "session/load" | "session/resume")
        {
            self.listen(Some(session.clone())).await?;
        }
        let mut headers = vec![(CONNECTION_ID, connection.as_str())];
        if let Some(session) = &session {
            headers.push((SESSION_ID, session));
        }
        let response = self.http.post(&self.url, &body, JSON, &headers).await?;
        let status = response.status();
        let answer = self.http.text(response).await?;
        if status.is_success() { Ok(()) } else { Err(status_error(status, &answer)) }
    }

    /// The first POST. Its answer holds the result and the id of the connection.
    async fn initialize(&mut self, body: &Value) -> Result<()> {
        let response = self.http.post(&self.url, body, JSON, &[]).await?;
        let status = response.status();
        let id = response.headers().get(CONNECTION_ID).and_then(|v| v.to_str().ok());
        let id = id.map(str::to_owned);
        let answer = self.http.text(response).await?;
        if !status.is_success() {
            return Err(status_error(status, &answer));
        }
        let refused = serde_json::from_str::<Value>(&answer).is_ok_and(|a| a["error"].is_object());
        if !refused {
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

    async fn take(&mut self, event: StreamEvent) -> Result<()> {
        match event {
            StreamEvent::Message(text) => {
                if let Ok(message) = serde_json::from_str::<Value>(&text) {
                    self.look(&message).await?;
                }
                let _ = self.into.send(Ok(text));
                Ok(())
            }
            StreamEvent::Ended { error: Some(error), .. } => Err(error),
            // The stream of a session ends when the session is closed. Without
            // the stream of the connection, nothing more can come.
            StreamEvent::Ended { session: None, .. } => Err(Error::closed()),
            StreamEvent::Ended { session: Some(session), .. } => {
                self.sessions.retain(|s| *s != session);
                Ok(())
            }
        }
    }

    /// Finds the sessions that a message opens or belongs to.
    async fn look(&mut self, message: &Value) -> Result<()> {
        let id = &message["id"];
        if message["method"].is_string() {
            if let Some(session) = message["params"]["sessionId"].as_str()
                && !id.is_null()
            {
                self.asked.insert(id.to_string(), session.to_owned());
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
        if let Some(session) = &session {
            if self.sessions.contains(session) {
                return Ok(());
            }
            self.sessions.push(session.clone());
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
            return Err(status_error(status, &body));
        }
        let mut events = self.http.events(response);
        let to = self.events_tx.clone();
        self.readers.spawn(async move {
            let error = loop {
                match events.next().await {
                    Ok(Some(event)) => {
                        if to.send(StreamEvent::Message(event.data)).is_err() {
                            return;
                        }
                    }
                    Ok(None) => break None,
                    Err(error) => break Some(error),
                }
            };
            let _ = to.send(StreamEvent::Ended { session, error });
        });
        Ok(())
    }
}
