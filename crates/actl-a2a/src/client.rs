//! The client side of one A2A agent.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use actl_core::http::HttpClient;
use actl_core::{
    Agent, ClientOptions, Error, Event, Kind, Outcome, QuestionKind, Result, Target, TurnControl,
    async_trait,
};
use serde_json::{Value, json};

use crate::card::{self, Selected};
use crate::channel::Channel;
use crate::codec::{Binding, Op, is_settled, is_terminal};

const POLL: Duration = Duration::from_millis(500);

pub struct A2aAgent {
    channel: Channel,
    card: Value,
    version: String,
    context: Option<String>,
    /// The task that waits for the next prompt.
    waiting: Option<String>,
}

impl A2aAgent {
    pub async fn connect(
        target: &Target,
        options: &ClientOptions,
        version: &str,
        trace: actl_core::Trace,
    ) -> Result<Self> {
        let http = HttpClient::new(target, trace, false)?;
        let card = card::read(&http, &card::card_url(target.as_url()?), version).await?;
        let Selected { interface, binding, codec } = card::select(&card, version, options)?;
        card::may_send_credentials(target, options, &interface.url)?;
        let version = codec.version().to_owned();
        let channel = Channel::new(http, interface, binding, codec);
        Ok(Self { channel, card, version, context: None, waiting: None })
    }

    fn streams(&self) -> bool {
        self.card["capabilities"]["streaming"] == true
    }

    /// Reads events to the end of the turn. Returns false where the stream
    /// closed before it.
    async fn follow(&self, op: Op, params: &Value, turn: &mut Turn<'_, '_>) -> Result<bool> {
        let mut stream = tokio::select! {
            stream = self.channel.stream(op, params) => stream?,
            () = turn.wants_cancel() => return Ok(turn.leave()),
        };
        loop {
            let event = tokio::select! {
                event = stream.next() => event?,
                () = turn.wants_cancel() => {
                    if turn.task.is_none() {
                        return Ok(turn.leave());
                    }
                    self.cancel(turn).await?;
                    continue;
                }
            };
            let Some(event) = event else { return Ok(false) };
            turn.take(&event);
            if turn.is_over() {
                return Ok(true);
            }
        }
    }

    async fn cancel(&self, turn: &mut Turn<'_, '_>) -> Result<()> {
        turn.cancel_sent = true;
        let task = turn.task.clone().unwrap_or_default();
        match self.channel.call(Op::CancelTask, &json!({ "id": task })).await {
            Ok(_) => Ok(()),
            Err(error) if error.kind == Kind::Agent => {
                turn.control.emit(Event::warning("cancel_refused", error.message));
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    /// Asks for the task until it settles, for an agent that sends no stream.
    async fn poll(&self, turn: &mut Turn<'_, '_>) -> Result<()> {
        while !turn.is_over() {
            let id = turn.task.clone().ok_or_else(|| {
                Error::protocol("no_task", "the agent named no task before the stream closed")
            })?;
            tokio::select! {
                () = tokio::time::sleep(POLL) => {}
                () = turn.wants_cancel() => self.cancel(turn).await?,
            }
            let task = self.channel.call(Op::GetTask, &json!({ "id": id })).await?;
            turn.take(&json!({ "task": task }));
        }
        Ok(())
    }
}

/// What one turn has given so far.
struct Turn<'a, 'c> {
    control: &'a mut TurnControl<'c>,
    task: Option<String>,
    context: Option<String>,
    state: Option<String>,
    /// The messages that a snapshot must not show again.
    shown: HashSet<String>,
    /// The text of each artifact, to see what a snapshot adds.
    artifacts: HashMap<String, String>,
    /// True where the client went away before the agent named a task.
    has_left: bool,
    is_message: bool,
    cancel_sent: bool,
    /// The text of the last status, for the reason of a failure.
    last_text: Option<String>,
    question: Option<Event>,
}

impl Turn<'_, '_> {
    /// Ends the turn where there is no task to cancel.
    fn leave(&mut self) -> bool {
        self.has_left = true;
        true
    }

    /// Waits for the cancel of the user, one time.
    fn wants_cancel(&self) -> impl Future<Output = ()> + Send + use<> {
        let token = (!self.cancel_sent).then(|| self.control.cancel.clone());
        async move {
            match token {
                Some(token) => token.cancelled().await,
                None => std::future::pending().await,
            }
        }
    }

    fn is_over(&self) -> bool {
        self.is_message || self.state.as_deref().is_some_and(is_settled)
    }

    /// Maps one stream event of version 1.0.
    fn take(&mut self, event: &Value) {
        let Some((name, body)) = event.as_object().and_then(|m| m.iter().next()) else {
            self.control.emit(Event::warning("empty_event", "the agent sent an empty event"));
            return;
        };
        let text = |name: &str| body[name].as_str().map(str::to_owned);
        if let Some(context) = text("contextId") {
            self.context = Some(context);
        }
        match name.as_str() {
            "message" => {
                self.say(body);
                self.is_message = true;
            }
            "task" => {
                self.task = text("id").or(self.task.take());
                let artifacts = body["artifacts"].as_array().cloned().unwrap_or_default();
                for artifact in artifacts {
                    let id = artifact["artifactId"].as_str().unwrap_or_default();
                    if self.artifacts.get(id) != Some(&parts_text(&artifact)) {
                        self.artifact(&artifact, false);
                    }
                }
                self.status(&body["status"]);
            }
            "statusUpdate" => {
                self.task = text("taskId").or(self.task.take());
                self.status(&body["status"]);
            }
            "artifactUpdate" => {
                self.task = text("taskId").or(self.task.take());
                self.artifact(&body["artifact"], body["append"] == true);
            }
            other => {
                self.control.emit(Event::Other { name: other.to_owned(), value: body.clone() });
            }
        }
    }

    fn status(&mut self, status: &Value) {
        let state = status["state"].as_str().unwrap_or_default();
        self.state = Some(state.to_owned());
        let message = &status["message"];
        if !message.is_object() {
            return;
        }
        let kind = match state {
            "TASK_STATE_INPUT_REQUIRED" => QuestionKind::Input,
            "TASK_STATE_AUTH_REQUIRED" => QuestionKind::Auth,
            // The reason of a failure is the detail of the end.
            "TASK_STATE_FAILED" | "TASK_STATE_REJECTED" => {
                self.last_text = Some(parts_text(message));
                return;
            }
            _ => return self.say(message),
        };
        self.question = Some(Event::Question {
            id: message["messageId"].as_str().unwrap_or_default().to_owned(),
            kind,
            text: parts_text(message),
            options: Vec::new(),
            answer: None,
        });
    }

    fn say(&mut self, message: &Value) {
        let text = parts_text(message);
        self.last_text = Some(text.clone());
        // Two messages with no id are still two messages.
        let id = message["messageId"].as_str().filter(|id| !id.is_empty());
        let id = id.map_or_else(|| format!("#{}", self.shown.len()), str::to_owned);
        if !text.is_empty() && self.shown.insert(id.clone()) {
            self.control.emit(Event::Text { id, delta: text });
        }
    }

    fn artifact(&mut self, artifact: &Value, append: bool) {
        let id = artifact["artifactId"].as_str().unwrap_or_default().to_owned();
        let text = parts_text(artifact);
        let known = self.artifacts.entry(id.clone()).or_default();
        if !append {
            known.clear();
        }
        known.push_str(&text);
        let parts = artifact["parts"].as_array().map(Vec::as_slice).unwrap_or_default();
        self.control.emit(Event::Artifact {
            id,
            name: artifact["name"].as_str().map(str::to_owned),
            append,
            text,
            data: parts.iter().find_map(|p| p.get("data")).cloned(),
        });
    }

    fn end(&mut self) {
        if self.has_left {
            let why = "the client left before the agent named a task".to_owned();
            self.control.emit(Event::ended(Outcome::Cancelled, Some(why)));
            return;
        }
        let state = self.state.clone().unwrap_or_default();
        let outcome = match state.as_str() {
            "TASK_STATE_FAILED" => Outcome::Failed,
            "TASK_STATE_CANCELED" => Outcome::Cancelled,
            "TASK_STATE_REJECTED" => Outcome::Refused,
            "TASK_STATE_INPUT_REQUIRED" | "TASK_STATE_AUTH_REQUIRED" => Outcome::NeedsInput,
            _ => Outcome::Completed,
        };
        if let Some(question) = self.question.take().filter(|_| outcome == Outcome::NeedsInput) {
            self.control.emit(question);
        }
        let reason = self
            .last_text
            .clone()
            .filter(|_| matches!(outcome, Outcome::Failed | Outcome::Refused));
        let detail = if self.is_message { "message".into() } else { state };
        self.control.emit(Event::ended(outcome, Some(reason.unwrap_or(detail))));
    }
}

fn parts_text(holder: &Value) -> String {
    let parts = holder["parts"].as_array().map(Vec::as_slice).unwrap_or_default();
    parts.iter().filter_map(|p| p["text"].as_str()).collect()
}

/// The parameters of a prompt, in the form of version 1.0.
pub fn message(text: &str, context: Option<&str>, task: Option<&str>) -> Value {
    let mut message = json!({
        "messageId": uuid::Uuid::new_v4().to_string(),
        "role": "ROLE_USER",
        "parts": [{ "text": text }],
    });
    if let Some(context) = context {
        message["contextId"] = json!(context);
    }
    if let Some(task) = task {
        message["taskId"] = json!(task);
    }
    json!({ "message": message })
}

#[async_trait]
impl Agent for A2aAgent {
    fn version(&self) -> &str {
        &self.version
    }

    fn about(&self) -> &Value {
        &self.card
    }

    fn address(&self) -> Option<String> {
        Some(format!("{} {}", self.channel.binding.as_str(), self.channel.interface.url))
    }

    /// The agent makes the id of a context, so there is nothing to open. A
    /// session is a context, with the task that waits after a `#`.
    async fn open(&mut self, session: Option<&str>) -> Result<()> {
        if let Some(session) = session {
            let (context, task) = match session.split_once('#') {
                Some((context, task)) => (context, Some(task.to_owned())),
                None => (session, None),
            };
            self.context = Some(context.to_owned());
            self.waiting = task;
        }
        Ok(())
    }

    fn session(&self) -> Option<String> {
        let context = self.context.clone()?;
        Some(match &self.waiting {
            Some(task) => format!("{context}#{task}"),
            None => context,
        })
    }

    async fn prompt(&mut self, text: &str, control: &mut TurnControl<'_>) -> Result<()> {
        let task = self.waiting.take();
        let params = message(text, self.context.as_deref(), task.as_deref());
        control.emit(Event::Started);
        let mut turn = Turn {
            control,
            task,
            context: None,
            state: None,
            shown: HashSet::new(),
            artifacts: HashMap::new(),
            has_left: false,
            is_message: false,
            cancel_sent: false,
            last_text: None,
            question: None,
        };
        let result = if self.streams() {
            match self.follow(Op::SendStreamingMessage, &params, &mut turn).await {
                Ok(true) => Ok(()),
                // A lost stream does not end the task, so the client asks for it.
                Ok(false) => {
                    turn.control.emit(Event::warning(
                        "stream_ended_early",
                        "the stream closed before the task settled",
                    ));
                    self.poll(&mut turn).await
                }
                Err(error) => Err(error),
            }
        } else {
            let sent = tokio::select! {
                sent = self.channel.call(Op::SendMessage, &params) => Some(sent),
                () = turn.wants_cancel() => None,
            };
            match sent {
                Some(Ok(result)) => {
                    turn.take(&result);
                    self.poll(&mut turn).await
                }
                Some(Err(error)) => Err(error),
                None => {
                    turn.leave();
                    Ok(())
                }
            }
        };
        match result {
            Ok(()) => turn.end(),
            // An error of the protocol is how this agent says that it failed.
            Err(error) if error.kind == Kind::Agent && error.rpc_code.is_some() => {
                turn.control.emit(Event::ended(Outcome::Failed, Some(error.message)));
            }
            Err(error) => return Err(error),
        }
        let settled = turn.state.as_deref().is_some_and(|s| !is_terminal(s) && is_settled(s));
        let (task, context) = (turn.task.take().filter(|_| settled), turn.context.take());
        self.waiting = task;
        if context.is_some() {
            self.context = context;
        }
        Ok(())
    }

    /// On JSON-RPC the method and the parameters go out as they are. On REST the
    /// method is a name of version 1.0.
    async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        if self.channel.binding == Binding::JsonRpc {
            return self.channel.raw(method, &params).await;
        }
        let op = Op::ALL.into_iter().find(|op| {
            crate::codec::codec("1.0").method(*op) == Some(method)
                || self.channel.codec.method(*op) == Some(method)
        });
        let op = op.ok_or_else(|| {
            Error::usage("unknown_method", format!("the REST binding has no `{method}`"))
                .hint("Use a name of A2A 1.0, for example GetTask.")
        })?;
        let params = if params.is_null() { json!({}) } else { params };
        if !op.streams() {
            return self.channel.call(op, &params).await;
        }
        let mut stream = self.channel.stream(op, &params).await?;
        let mut events = Vec::new();
        while let Some(event) = stream.next().await? {
            events.push(event);
        }
        Ok(events.into())
    }

    async fn close(&mut self) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
#[path = "client_tests.rs"]
mod tests;
