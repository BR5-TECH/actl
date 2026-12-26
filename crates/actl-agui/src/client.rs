//! The client side of one AG-UI agent. Each prompt is one run, and the client
//! holds the conversation.

use std::time::Duration;

use actl_core::http::{EVENT_STREAM, HttpClient, content_type, status_error};
use actl_core::{
    Agent, ClientOptions, Error, Event, FrontendTool, Outcome, QuestionKind, QuestionOption,
    Result, Target, ToolStatus, Trace, TurnControl, async_trait,
};
use serde_json::{Value, json};

use crate::LEGACY;
use crate::pipeline::{Conversation, Pipeline, field};

/// How long a stream can stay open after its last run ended.
const CLOSE_LIMIT: Duration = Duration::from_secs(5);

/// How many runs one prompt can start through the tools of the client.
const MAX_RUNS: usize = 20;

pub struct AgUiAgent {
    http: HttpClient,
    url: String,
    version: &'static str,
    about: Value,
    thread: Option<String>,
    conversation: Conversation,
    tools: Vec<FrontendTool>,
    /// The questions of the last run. The next prompt answers them.
    interrupts: Vec<Value>,
    /// Calls of client tools that have no answer yet.
    pending: Vec<String>,
}

/// How one run ended.
struct RunEnd {
    event: Value,
    pending: Vec<String>,
}

impl AgUiAgent {
    pub fn new(
        target: &Target,
        options: &ClientOptions,
        version: &'static str,
        trace: Trace,
    ) -> Result<Self> {
        Ok(Self {
            http: HttpClient::new(target, trace, false)?,
            url: target.as_url()?.to_owned(),
            version,
            about: json!({
                "note": "AG-UI has no call that describes an agent. Use `actl check` or a prompt.",
            }),
            thread: None,
            conversation: Conversation { messages: Vec::new(), state: options.state.clone() },
            tools: options.tools.clone(),
            interrupts: Vec::new(),
            pending: Vec::new(),
        })
    }

    fn input(&self, thread: &str, resume: Vec<Value>) -> Value {
        run_input(self.version, thread, &self.conversation, &self.tools, resume)
    }

    /// Sends one run and reads its events to the end of the stream.
    async fn run(
        &mut self,
        input: &Value,
        control: &mut TurnControl<'_>,
    ) -> Result<Option<RunEnd>> {
        let run = input["runId"].clone();
        let cancel = control.cancel.clone();
        let response = self.http.post(&self.url, input, EVENT_STREAM, &[]).await?;
        let status = response.status();
        if !status.is_success() {
            let body = self.http.text(response).await?;
            return Err(status_error(status, &body));
        }
        let kind = content_type(&response);
        if kind != EVENT_STREAM {
            control.emit(Event::warning(
                "wrong_content_type",
                format!("the content type is {kind:?}, not {EVENT_STREAM}"),
            ));
        }
        let mut events = self.http.events(response);
        let mut pipeline = Pipeline::new(self.version, std::mem::take(&mut self.conversation));
        let mut view = View::default();
        let mut end = None;
        let result = loop {
            let is_over = pipeline.is_over();
            let next = tokio::select! {
                next = events.next() => next,
                // The protocol has no cancel. A client that stops just goes away.
                () = cancel.cancelled() => break Ok(None),
                () = tokio::time::sleep(CLOSE_LIMIT), if is_over => {
                    control.emit(Event::warning(
                        "stream_open",
                        "the stream stays open after the end of the run",
                    ));
                    break Ok(end.take());
                }
            };
            let event = match next {
                Ok(Some(event)) => event,
                Ok(None) => break Ok(end.take()),
                Err(error) => break Err(error),
            };
            let value = match serde_json::from_str(&event.data) {
                Ok(value) => value,
                Err(e) => {
                    let why = format!("an event is not JSON: {e}");
                    break Err(Error::protocol("not_json", why));
                }
            };
            let step = match pipeline.take(value) {
                Ok(step) => step,
                Err(error) => break Err(error),
            };
            for (code, message) in step.warnings {
                control.emit(Event::Warning { code, message });
            }
            for event in step.events {
                view.show(&event, &pipeline.conversation, control);
                if matches!(field(&event, "type"), "RUN_FINISHED" | "RUN_ERROR") {
                    // A stream can start with old runs of the thread, so the last
                    // end is the one of this run.
                    let pending = view.take_pending();
                    end = Some(RunEnd { event, pending });
                }
            }
        };
        if let Ok(Some(RunEnd { event, .. })) = &result
            && event["type"] == "RUN_FINISHED"
            && event["runId"] != run
        {
            control.emit(Event::warning(
                "other_run_id",
                format!("the last run of the stream is {}, not {run}", event["runId"]),
            ));
        }
        self.conversation = pipeline.conversation;
        if events.parser.saw_cr {
            control.emit(Event::warning(
                "cr_line_endings",
                "the stream ends its lines with CR, and only LF is allowed",
            ));
        }
        match result {
            Ok(None) if !cancel.is_cancelled() => Err(Error::transport(
                "truncated_run",
                "the stream ended before RUN_FINISHED or RUN_ERROR of the run",
            )),
            other => other,
        }
    }

    /// Answers the open calls of client tools. Returns false where one of them
    /// has no result.
    fn answer_tools(&mut self, pending: &[String]) -> bool {
        let mut all = true;
        for id in pending {
            let calls = self.conversation.messages.iter();
            let name = calls
                .filter_map(|m| m["toolCalls"].as_array())
                .flatten()
                .find(|call| call["id"] == id.as_str())
                .map(|call| field(&call["function"], "name").to_owned())
                .unwrap_or_default();
            let tool = self.tools.iter().find(|t| t.name == name);
            match tool.and_then(|t| t.result.clone()) {
                Some(result) => self.conversation.messages.push(tool_message(id, &result, None)),
                None => {
                    all = false;
                    self.pending.push(id.clone());
                }
            }
        }
        all
    }

    fn end(&mut self, end: &RunEnd, control: &mut TurnControl<'_>) {
        let event = &end.event;
        if event["type"] == "RUN_ERROR" {
            let message = field(event, "message").to_owned();
            control.emit(Event::ended(Outcome::Failed, Some(message)));
            return;
        }
        let outcome = match event["outcome"]["type"].as_str() {
            Some("interrupt") => Outcome::NeedsInput,
            Some("cancelled") => Outcome::Cancelled,
            _ => Outcome::Completed,
        };
        if outcome == Outcome::NeedsInput {
            self.interrupts =
                event["outcome"]["interrupts"].as_array().cloned().unwrap_or_default();
            for interrupt in &self.interrupts {
                control.emit(question(interrupt));
            }
        }
        if !self.pending.is_empty() {
            control.emit(Event::warning(
                "tool_not_answered",
                format!("{} tool calls wait for a result of the client", self.pending.len()),
            ));
        }
        let detail = event["outcome"]["type"].as_str().unwrap_or("success");
        control.emit(Event::ended(outcome, Some(detail.to_owned())));
    }

    /// The answers for the open questions. One prompt answers all of them.
    fn take_resume(&mut self, text: &str) -> Vec<Value> {
        let interrupts = std::mem::take(&mut self.interrupts);
        interrupts
            .iter()
            .map(|interrupt| {
                let wants_text =
                    matches!(interrupt["responseSchema"]["type"].as_str(), None | Some("string"));
                // A form gets the JSON that the user wrote.
                let parsed = (!wants_text).then(|| serde_json::from_str(text).ok()).flatten();
                json!({
                    "interruptId": interrupt["id"],
                    "status": "resolved",
                    "payload": parsed.unwrap_or_else(|| json!(text)),
                })
            })
            .collect()
    }
}

fn new_id(kind: &str) -> String {
    format!("{kind}-{}", uuid::Uuid::new_v4())
}

fn tool_message(call: &str, content: &str, error: Option<&str>) -> Value {
    let id = new_id("message");
    let mut message = json!({ "id": id, "role": "tool", "toolCallId": call, "content": content });
    if let Some(error) = error {
        message["error"] = json!(error);
    }
    message
}

pub fn user_message(text: &str) -> Value {
    json!({ "id": new_id("message"), "role": "user", "content": text })
}

pub fn run_input(
    version: &str,
    thread: &str,
    conversation: &Conversation,
    tools: &[FrontendTool],
    resume: Vec<Value>,
) -> Value {
    let tools: Vec<Value> = tools
        .iter()
        .map(|tool| {
            let mut value = json!({ "name": tool.name, "description": tool.description });
            if let Some(parameters) = &tool.parameters {
                value["parameters"] = parameters.clone();
            }
            value
        })
        .collect();
    // An activity belongs to the client alone.
    let messages: Vec<&Value> =
        conversation.messages.iter().filter(|m| m["role"] != "activity").collect();
    let mut input = json!({
        "threadId": thread,
        "runId": new_id("run"),
        "messages": messages,
        "tools": tools,
        "context": [],
    });
    if version == LEGACY {
        // An old parser wants each field, and does not know a version.
        input["state"] = conversation.state.clone().unwrap_or_else(|| json!({}));
        input["forwardedProps"] = json!({});
        return input;
    }
    input["protocolVersion"] = json!(version);
    if let Some(state) = conversation.state.as_ref().filter(|s| !s.is_null()) {
        input["state"] = state.clone();
    }
    if !resume.is_empty() {
        input["resume"] = resume.into();
    }
    input
}

fn question(interrupt: &Value) -> Event {
    let options = interrupt["metadata"]["options"].as_array().cloned().unwrap_or_default();
    let choices = interrupt["responseSchema"]["enum"].as_array().cloned().unwrap_or_default();
    let options = if options.is_empty() { choices } else { options };
    Event::Question {
        id: field(interrupt, "id").to_owned(),
        kind: QuestionKind::Input,
        text: interrupt["message"].as_str().unwrap_or(field(interrupt, "reason")).to_owned(),
        options: options
            .iter()
            .filter_map(|option| {
                let id = option["id"].as_str().or(option.as_str())?;
                let name = option["name"].as_str().unwrap_or(id);
                Some(QuestionOption { id: id.into(), name: name.into(), kind: None })
            })
            .collect(),
        answer: None,
    }
}

/// Maps the events of the protocol to the neutral ones.
#[derive(Default)]
struct View {
    /// The calls of this run that have no result yet, in order.
    calls: Vec<String>,
}

impl View {
    fn take_pending(&mut self) -> Vec<String> {
        std::mem::take(&mut self.calls)
    }

    fn show(&mut self, event: &Value, now: &Conversation, control: &mut TurnControl<'_>) {
        let text = |name: &str| field(event, name).to_owned();
        let tool = |status| Event::Tool {
            id: text("toolCallId"),
            name: None,
            status,
            input: None,
            output: None,
            error: None,
        };
        let shown = match field(event, "type") {
            "TEXT_MESSAGE_CONTENT" => {
                let id = text("messageId");
                let message = now.messages.iter().find(|m| m["id"] == id.as_str());
                if message.is_some_and(|m| m["role"] != "assistant") {
                    return;
                }
                Event::Text { id, delta: text("delta") }
            }
            "REASONING_MESSAGE_CONTENT" => {
                Event::Thought { id: text("messageId"), delta: text("delta") }
            }
            "TOOL_CALL_START" => {
                self.calls.push(text("toolCallId"));
                let mut started = tool(ToolStatus::Running);
                if let Event::Tool { name, .. } = &mut started {
                    *name = Some(text("toolCallName"));
                }
                started
            }
            "TOOL_CALL_END" => {
                let calls = now.messages.iter().filter_map(|m| m["toolCalls"].as_array());
                let call = calls.flatten().find(|c| c["id"] == event["toolCallId"]);
                let arguments =
                    call.map(|c| field(&c["function"], "arguments")).unwrap_or_default();
                let mut called = tool(ToolStatus::Running);
                if let Event::Tool { input, .. } = &mut called {
                    let parsed = serde_json::from_str(arguments);
                    *input = Some(parsed.unwrap_or_else(|_| json!(arguments)));
                }
                called
            }
            "TOOL_CALL_RESULT" => {
                self.calls.retain(|id| event["toolCallId"] != id.as_str());
                let failed = event["error"].is_string();
                let mut ended = tool(if failed { ToolStatus::Failed } else { ToolStatus::Done });
                if let Event::Tool { output, error, .. } = &mut ended {
                    *output = Some(event["content"].clone());
                    *error = event["error"].as_str().map(str::to_owned);
                }
                ended
            }
            "STATE_SNAPSHOT" | "STATE_DELTA" => {
                Event::State { value: now.state.clone().unwrap_or_default() }
            }
            "CUSTOM" | "RAW" | "ACTIVITY_SNAPSHOT" | "ACTIVITY_DELTA" | "STEP_STARTED"
            | "STEP_FINISHED" | "SUBAGENT_STARTED" | "SUBAGENT_FINISHED" | "SUBAGENT_ERROR"
            | "MESSAGES_SNAPSHOT" => Event::Other { name: text("type"), value: event.clone() },
            _ => return,
        };
        control.emit(shown);
    }
}

#[async_trait]
impl Agent for AgUiAgent {
    fn version(&self) -> &str {
        self.version
    }

    fn about(&self) -> &Value {
        &self.about
    }

    /// The client makes the id of a thread, so nothing goes to the agent here.
    async fn open(&mut self, session: Option<&str>) -> Result<()> {
        self.thread = Some(session.map_or_else(|| new_id("thread"), str::to_owned));
        Ok(())
    }

    fn session(&self) -> Option<String> {
        self.thread.clone()
    }

    async fn prompt(&mut self, text: &str, control: &mut TurnControl<'_>) -> Result<()> {
        let thread = self
            .thread
            .clone()
            .ok_or_else(|| Error::usage("no_session", "open a session before the prompt"))?;
        // A thread cannot continue with an open call.
        for id in std::mem::take(&mut self.pending) {
            let why = "the client has no result for this tool";
            self.conversation.messages.push(tool_message(&id, why, Some(why)));
        }
        let mut resume = self.take_resume(text);
        if resume.is_empty() {
            self.conversation.messages.push(user_message(text));
        }
        control.emit(Event::Started);
        for _ in 0..MAX_RUNS {
            let input = self.input(&thread, std::mem::take(&mut resume));
            let Some(end) = self.run(&input, control).await? else {
                let why = "the client closed the stream".to_owned();
                control.emit(Event::ended(Outcome::Cancelled, Some(why)));
                return Ok(());
            };
            let succeeded = end.event["type"] == "RUN_FINISHED"
                && matches!(end.event["outcome"]["type"].as_str(), None | Some("success"));
            let answered = succeeded && !end.pending.is_empty() && self.answer_tools(&end.pending);
            if !answered {
                self.end(&end, control);
                return Ok(());
            }
        }
        Err(Error::protocol("too_many_runs", format!("the agent called tools for {MAX_RUNS} runs")))
    }

    /// The only call is `run`, with a `RunAgentInput` as it is.
    async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        if method != "run" {
            return Err(Error::usage("unknown_method", format!("AG-UI has no call `{method}`"))
                .hint("The only call is `run`, with a RunAgentInput as its parameters."));
        }
        let response = self.http.post(&self.url, &params, EVENT_STREAM, &[]).await?;
        let status = response.status();
        if !status.is_success() {
            let body = self.http.text(response).await?;
            return Err(status_error(status, &body));
        }
        let mut stream = self.http.events(response);
        let mut events = Vec::new();
        while let Some(event) = stream.next().await? {
            events.push(
                serde_json::from_str(&event.data).map_err(|e| {
                    Error::protocol("not_json", format!("an event is not JSON: {e}"))
                })?,
            );
        }
        Ok(Value::Array(events))
    }

    async fn close(&mut self) -> Result<()> {
        Ok(())
    }
}
