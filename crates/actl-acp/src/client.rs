//! The client side of one ACP connection.

use std::path::PathBuf;

use actl_core::duplex::{CLOSE_GRACE, Duplex};
use actl_core::jsonrpc::{self, METHOD_NOT_FOUND, Message, RpcClient};
use actl_core::{
    Agent, Answer, AnswerPolicy, ClientOptions, Error, Event, Outcome, QuestionKind, Result,
    TurnControl, VersionInfo, async_trait,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::dialect::{Dialect, PromptAnswer, STOP_REASONS, TurnState, options};
use crate::host::Host;
use crate::v1::V1;
use crate::v2::V2;

/// The error code of a prompt that was cancelled before the agent took it.
const REQUEST_CANCELLED: i64 = -32800;
const UNSUPPORTED_VERSION: i64 = -32022;

pub fn dialect(version: &str) -> Box<dyn Dialect> {
    if version == "2" { Box::new(V2) } else { Box::new(V1) }
}

pub struct AcpAgent {
    rpc: RpcClient,
    dialect: Box<dyn Dialect>,
    version: &'static str,
    about: Value,
    session: Option<String>,
    cwd: PathBuf,
    settings: Vec<(String, String)>,
    host: Host,
}

impl AcpAgent {
    pub async fn start(
        link: Duplex,
        version: &'static VersionInfo,
        options: &ClientOptions,
    ) -> Result<Self> {
        let cwd = std::path::absolute(&options.cwd).map_err(|e| {
            Error::usage("bad_cwd", format!("{} is not a folder: {e}", options.cwd.display()))
        })?;
        let mut agent = Self {
            rpc: RpcClient::new(link),
            dialect: dialect(version.id),
            version: version.id,
            about: Value::Null,
            session: None,
            host: if version.id == "1" {
                Host::new(cwd.clone(), options)
            } else {
                // Only version 1 has these services.
                Host::new(cwd.clone(), &ClientOptions::default())
            },
            cwd,
            settings: options.settings.clone(),
        };
        let params = agent.dialect.initialize(options);
        agent.about = agent.ask("initialize", &params).await.map_err(|error| {
            // An agent with only newer versions names them in its error.
            let supported = error.data.as_ref().map(|data| data["supported"].to_string());
            match supported.filter(|_| error.rpc_code == Some(UNSUPPORTED_VERSION)) {
                Some(list) => error.hint(format!("The agent has {list}. Use --protocol-version.")),
                None => error,
            }
        })?;
        let got = &agent.about["protocolVersion"];
        if got.as_u64() != Some(agent.dialect.number()) {
            return Err(Error::protocol(
                "version_refused",
                format!("the agent selected version {got}, not {}", version.id),
            )
            .hint(format!("Use --protocol-version {got} to test that version.")));
        }
        Ok(agent)
    }

    /// The next message. Text that is no JSON on stdio is a warning, because one
    /// log line of an agent must not hide the rest of its behaviour.
    async fn next(&mut self, on_event: &mut (dyn FnMut(Event) + Send)) -> Result<Message> {
        loop {
            match self.rpc.next().await {
                Err(e) if matches!(e.code, "not_json" | "bad_message") => {
                    on_event(Event::Warning { code: e.code, message: e.message });
                }
                other => return other,
            }
        }
    }

    /// Sends a request outside a turn and waits for its result.
    async fn ask(&mut self, method: &str, params: &Value) -> Result<Value> {
        let sent = self.rpc.request(method, params)?;
        let deny = AnswerPolicy::default();
        loop {
            match self.next(&mut |_| {}).await? {
                Message::Response { id, result } if id == sent => {
                    return result.map_err(|e| Error::rpc(method, &e));
                }
                Message::Request { id, method, params } => {
                    let mut ignore = |_| {};
                    let mut control = TurnControl {
                        on_event: &mut ignore,
                        answers: &deny,
                        cancel: CancellationToken::new(),
                    };
                    self.serve(&id, &method, &params, &mut control)?;
                }
                _ => {}
            }
        }
    }

    /// Answers a request of the agent.
    fn serve(
        &mut self,
        id: &Value,
        method: &str,
        params: &Value,
        control: &mut TurnControl<'_>,
    ) -> Result<()> {
        if method != "session/request_permission" {
            if self.host.serve(id, method, params, self.rpc.link.sender()?) {
                return Ok(());
            }
            control.emit(Event::warning(
                "request_refused",
                format!("the agent asked for {method}, which actl did not offer"),
            ));
            let message = format!("{method} is not available");
            return self.rpc.send(&jsonrpc::error(id, METHOD_NOT_FOUND, &message));
        }
        let options = options(params);
        // After a cancel, each request must get this answer.
        let answer = if control.cancel.is_cancelled() {
            Answer::Cancel
        } else {
            control.answers.answer(&options)
        };
        let (outcome, shown) = match answer {
            Answer::Option(option) => {
                (json!({ "outcome": "selected", "optionId": option.clone() }), option)
            }
            Answer::Cancel => (json!({ "outcome": "cancelled" }), "cancelled".to_owned()),
        };
        control.emit(Event::Question {
            id: id.to_string(),
            kind: QuestionKind::Permission,
            text: self.dialect.question(params),
            options,
            answer: Some(shown),
        });
        self.rpc.send(&jsonrpc::response(id, json!({ "outcome": outcome })))
    }

    fn known_options(&self, opened: &Value) -> Value {
        opened["configOptions"].clone()
    }
}

fn warn_of_reason(reason: Option<&str>, control: &mut TurnControl<'_>) {
    if let Some(reason) = reason.filter(|r| !STOP_REASONS.contains(r)) {
        let why = format!("the stop reason {reason:?} is not known. actl reads it as completed");
        control.emit(Event::warning("unknown_stop_reason", why));
    }
}

/// The text of an error, with its data. Many agents put the real reason there.
pub fn failure(error: &Value) -> String {
    let message = error["message"].as_str().unwrap_or("no message");
    match error.get("data").filter(|data| !data.is_null()) {
        Some(Value::String(data)) => format!("{message}: {data}"),
        Some(data) => format!("{message}: {data}"),
        None => message.to_owned(),
    }
}

#[async_trait]
impl Agent for AcpAgent {
    fn version(&self) -> &str {
        self.version
    }

    fn about(&self) -> &Value {
        &self.about
    }

    async fn open(&mut self, session: Option<&str>) -> Result<()> {
        let (opened, id) = match session {
            Some(id) => {
                let (method, params) = self.dialect.continue_session(&self.about, id, &self.cwd)?;
                (self.ask(method, &params).await?, id.to_owned())
            }
            None => {
                let opened = self.ask("session/new", &self.dialect.new_session(&self.cwd)).await?;
                let id = opened["sessionId"].as_str().map(str::to_owned).ok_or_else(|| {
                    Error::protocol("no_session_id", "session/new gave no `sessionId`")
                        .data(opened.clone())
                })?;
                (opened, id)
            }
        };
        self.session = Some(id.clone());
        let known = self.known_options(&opened);
        for (name, value) in std::mem::take(&mut self.settings) {
            let params = self.dialect.set_option(&id, &name, &value, &known);
            self.ask("session/set_config_option", &params).await?;
        }
        Ok(())
    }

    fn session(&self) -> Option<String> {
        self.session.clone()
    }

    async fn prompt(&mut self, text: &str, control: &mut TurnControl<'_>) -> Result<()> {
        let session = self
            .session
            .clone()
            .ok_or_else(|| Error::usage("no_session", "open a session before the prompt"))?;
        let params = json!({ "sessionId": session, "prompt": [{ "type": "text", "text": text }] });
        let sent = self.rpc.request("session/prompt", &params)?;
        control.emit(Event::Started);
        let mut state = TurnState::default();
        let mut cancel_sent = false;
        let mut accepted = false;
        let mut end = None;
        let cancel = control.cancel.clone();
        loop {
            if accepted && let Some(end) = end.take() {
                if !state.active {
                    control.emit(Event::warning(
                        "no_running_state",
                        "the agent became idle and never said that it works",
                    ));
                }
                control.emit(end);
                return Ok(());
            }
            let message = tokio::select! {
                message = self.next(control.on_event) => message?,
                () = cancel.cancelled(), if !cancel_sent => {
                    cancel_sent = true;
                    let params = json!({ "sessionId": session });
                    self.rpc.send(&jsonrpc::notification("session/cancel", &params))?;
                    continue;
                }
            };
            match message {
                Message::Response { id, result: Ok(result) } if id == sent => {
                    match self.dialect.prompt_answer(&result) {
                        PromptAnswer::Ended(outcome, detail) => {
                            warn_of_reason(result["stopReason"].as_str(), control);
                            control.emit(Event::ended(outcome, detail));
                            return Ok(());
                        }
                        PromptAnswer::Accepted => accepted = true,
                    }
                }
                Message::Response { id, result: Err(error) } if id == sent => {
                    let outcome = if error["code"] == REQUEST_CANCELLED {
                        Outcome::Cancelled
                    } else {
                        Outcome::Failed
                    };
                    let detail = failure(&error);
                    control.emit(Event::ended(outcome, Some(detail)));
                    return Ok(());
                }
                Message::Request { id, method, params } => {
                    self.serve(&id, &method, &params, control)?;
                }
                Message::Notification { method, params } if method == "session/update" => {
                    if params["sessionId"] != session.as_str() {
                        // Another session, for example one of a sub-agent.
                        continue;
                    }
                    if params["update"]["state"] == "idle" {
                        warn_of_reason(params["update"]["stopReason"].as_str(), control);
                    }
                    for event in self.dialect.update(&params["update"], &mut state) {
                        match event {
                            // Before the agent takes the prompt or says that it
                            // works, an end belongs to something older.
                            Event::Ended { .. } if accepted || state.active => end = Some(event),
                            Event::Ended { .. } => {}
                            event => {
                                control.emit(event);
                            }
                        }
                    }
                }
                Message::Response { id, result } => {
                    let error = result.err().map(|e| format!(": {e}")).unwrap_or_default();
                    control.emit(Event::warning(
                        "unknown_answer",
                        format!("the agent answered the id {id}, which is not open{error}"),
                    ));
                }
                Message::Notification { .. } => {}
            }
        }
    }

    async fn call(&mut self, method: &str, mut params: Value) -> Result<Value> {
        let needs_session = method.starts_with("session/")
            && !matches!(
                method,
                "session/new" | "session/load" | "session/resume" | "session/list"
            );
        if needs_session && let Some(session) = &self.session {
            if params.is_null() {
                params = json!({});
            }
            if let Some(map) = params.as_object_mut() {
                map.entry("sessionId").or_insert_with(|| json!(session));
            }
        }
        self.ask(method, &params).await
    }

    async fn close(&mut self) -> Result<()> {
        if let Some(session) = self.session.take()
            && self.dialect.can_close(&self.about)
        {
            // An agent that ended already closed the session, and one that does
            // not answer must not keep its process.
            let params = json!({ "sessionId": session });
            let ask = self.ask("session/close", &params);
            let _ = tokio::time::timeout(CLOSE_GRACE, ask).await;
        }
        self.host.stop();
        self.rpc.link.close().await;
        Ok(())
    }
}

#[cfg(test)]
#[path = "client_tests.rs"]
mod tests;
