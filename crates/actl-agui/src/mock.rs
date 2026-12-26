//! A scripted AG-UI agent. It speaks the newest version that the client knows,
//! and the shapes from before 1.0 to a client that names no version.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use actl_core::mock::{AskStep, Director, Player, Step, ToolStep, deltas};
use actl_core::{Fault, MockOptions};
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::StatusCode;
use axum::http::header::CONTENT_TYPE;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use futures_util::stream;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::{LEGACY, schema};

const ALL: &[&str] = &["1.1", "1.0", LEGACY];
const DECLARED: &[&str] = &["1.1", "1.0"];
const NEWEST: &[&str] = &["1.1"];

const fn fault(
    id: &'static str,
    title: &'static str,
    fails: &'static [&'static str],
    versions: &'static [&'static str],
) -> Fault {
    Fault { id, title, fails, versions, transports: &[] }
}

pub const FAULTS: &[Fault] = &[
    fault("unknown-field", "sends a field that does not exist", &["agui.schema.events"], DECLARED),
    fault("unknown-event", "sends an event that does not exist", &["agui.event.known"], DECLARED),
    fault("no-version", "declares no version", &["agui.run.version"], DECLARED),
    fault("echo-version", "repeats the version of the client", &["agui.version.newer"], DECLARED),
    fault("rejects-newer", "refuses a newer client", &["agui.version.newer"], DECLARED),
    fault("other-run-id", "names another run at its end", &["agui.run.ids"], ALL),
    fault("content-first", "sends text before its start", &["agui.stream.order"], ALL),
    fault("lost-run", "closes the stream in the run", &["agui.turn.end"], ALL),
    fault("open-stream", "keeps the stream after the run", &["agui.stream.close"], ALL),
    fault("wrong-type", "sends the wrong content type", &["agui.sse.content_type"], ALL),
    fault("crlf", "ends its lines with CRLF", &["agui.sse.line_endings"], ALL),
    fault("empty-error", "sends an empty tool error", &["agui.tool.error"], NEWEST),
    fault("takes-bad-json", "starts a run for bad JSON", &["agui.input.json"], ALL),
    fault("takes-bad-input", "starts a run for a wrong input", &["agui.input.valid"], ALL),
    fault("strict-input", "refuses a field that is new", &["agui.input.unknown_field"], DECLARED),
    fault("no-auth", "ignores a missing token", &["agui.auth"], ALL),
];

struct App {
    options: MockOptions,
    director: Director,
    threads: Mutex<HashMap<String, Thread>>,
}

#[derive(Clone)]
struct Thread {
    player: Player,
    state: Value,
}

pub fn app(options: MockOptions) -> Router {
    let bearer = options.bearer.clone().filter(|_| !options.has_fault("no-auth"));
    let director = Director::new(options.script.clone());
    let app = Arc::new(App { options, director, threads: Mutex::default() });
    let routes = Router::new().route("/agent", post(run)).with_state(app);
    actl_core::server::guard(routes, bearer)
}

async fn run(State(app): State<Arc<App>>, body: Bytes) -> Response {
    let fault = |id: &str| app.options.has_fault(id);
    let refuse = |why: String| (StatusCode::BAD_REQUEST, axum::Json(json!({ "error": why })));
    let mut input: Value = match serde_json::from_slice(&body) {
        Ok(input) => input,
        Err(_) if fault("takes-bad-json") => {
            json!({ "threadId": "none", "runId": "none", "messages": [] })
        }
        Err(error) => return refuse(error.to_string()).into_response(),
    };
    let version = version(&app.options, &input);
    let is_newer = input["protocolVersion"].as_str().is_some_and(|v| !ALL.contains(&v));
    if fault("rejects-newer") && is_newer {
        return refuse("the version is not supported".into()).into_response();
    }
    let removed = schema::prune(version, "RunAgentInput", &mut input).removed;
    if fault("strict-input") && !removed.is_empty() {
        return refuse(format!("unknown field {}", removed[0])).into_response();
    }
    // An old client sends null for a field that has no value.
    if version == LEGACY
        && let Some(map) = input.as_object_mut()
    {
        map.retain(|_, value| !value.is_null());
    }
    let problem = schema::problems(version, "RunAgentInput", &input).into_iter().next();
    if let Some(problem) = problem.filter(|_| !fault("takes-bad-input")) {
        return refuse(problem).into_response();
    }
    let (tx, rx) = mpsc::unbounded_channel();
    let kind = if fault("wrong-type") { "text/plain" } else { "text/event-stream" };
    let end = if fault("crlf") { "\r\n" } else { "\n" };
    let writer = Writer { tx, app: app.clone(), version, input };
    tokio::spawn(writer.write());
    let body = stream::unfold(rx, move |mut rx| async move {
        let item = match rx.recv().await? {
            Some(event) => Ok(format!("data: {event}{end}{end}")),
            None => Err(std::io::Error::other("the script drops the connection")),
        };
        Some((item, rx))
    });
    ([(CONTENT_TYPE, kind)], Body::from_stream(body)).into_response()
}

/// The version of the answer: the newest one that is not above the client's.
fn version(options: &MockOptions, input: &Value) -> &'static str {
    let number = |v: &str| {
        let (major, minor) = v.split_once('.')?;
        Some((major.parse::<u32>().ok()?, minor.parse::<u32>().ok()?))
    };
    let wanted = input["protocolVersion"].as_str().and_then(number);
    let mut accepted = ALL.iter().copied().filter(|v| options.accepts(v));
    let oldest = accepted.clone().next_back().unwrap_or("1.0");
    // The legacy versions have no number, so they fit only a client with none.
    accepted.find(|v| number(v).is_some() && number(v) <= wanted).unwrap_or(oldest)
}

struct Writer {
    /// `None` breaks the connection.
    tx: mpsc::UnboundedSender<Option<Value>>,
    app: Arc<App>,
    version: &'static str,
    input: Value,
}

enum End {
    Success(Vec<String>),
    Interrupt(Value),
    Error(String),
    Gone,
}

impl Writer {
    fn fault(&self, id: &str) -> bool {
        self.app.options.has_fault(id)
    }

    fn send(&self, event: Value) {
        // A client that went away needs no event.
        let _ = self.tx.send(Some(event));
    }

    async fn write(self) {
        let thread_id = self.input["threadId"].as_str().unwrap_or("none").to_owned();
        let run_id = self.input["runId"].as_str().unwrap_or("none").to_owned();
        let ids = |kind: &str| json!({ "type": kind, "threadId": thread_id, "runId": run_id });
        let mut started = ids("RUN_STARTED");
        if self.version != LEGACY && !self.fault("no-version") {
            started["protocolVersion"] = if self.fault("echo-version") {
                self.input["protocolVersion"].clone()
            } else {
                json!(self.version)
            };
        }
        self.send(started);
        self.break_rules();

        let known = self.threads().get(&thread_id).cloned();
        let mut thread = known.unwrap_or_else(|| Thread {
            player: Player::new(self.app.director.clone()),
            state: self.input["state"].clone(),
        });
        thread.player.begin(&self.prompt());
        let end = self.play(&mut thread).await;
        self.threads().insert(thread_id.clone(), thread);

        let mut finished = ids("RUN_FINISHED");
        if self.fault("other-run-id") {
            finished["runId"] = json!("another-run");
        }
        match end {
            End::Gone => return,
            End::Error(message) => {
                self.send(json!({ "type": "RUN_ERROR", "message": message }));
                return;
            }
            End::Success(_) if self.fault("lost-run") => return,
            End::Interrupt(interrupt) => {
                finished["outcome"] = json!({ "type": "interrupt", "interrupts": [interrupt] });
            }
            End::Success(pending) if self.version != LEGACY => {
                finished["outcome"] = json!({ "type": "success" });
                if !pending.is_empty() {
                    finished["outcome"]["pendingToolCallIds"] = json!(pending);
                }
            }
            End::Success(_) => {}
        }
        self.send(finished);
        if self.fault("open-stream") {
            self.tx.closed().await;
        }
    }

    fn threads(&self) -> std::sync::MutexGuard<'_, HashMap<String, Thread>> {
        self.app.threads.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sends the events of a fault that no script has.
    fn break_rules(&self) {
        if self.fault("unknown-field") {
            self.send(json!({ "type": "CUSTOM", "name": "x", "value": 1, "futureField": 1 }));
        }
        if self.fault("unknown-event") {
            self.send(json!({ "type": "FUTURE_EVENT" }));
        }
        if self.fault("content-first") {
            self.send(json!({ "type": "TEXT_MESSAGE_CONTENT", "messageId": "m", "delta": "x" }));
        }
        if self.fault("empty-error") {
            let output = Some(json!("no reason"));
            let error = Some(String::new());
            let step = ToolStep { name: "broken".into(), input: json!({}), output, error };
            self.tool(&step);
        }
    }

    /// The text that this run answers: a resume entry, a tool result, or the
    /// last message of the user.
    fn prompt(&self) -> String {
        let plain = |value: &Value| value.as_str().map_or_else(|| value.to_string(), str::to_owned);
        if let Some(entry) = self.input["resume"].as_array().and_then(|r| r.first()) {
            return plain(&entry["payload"]);
        }
        let last = self.input["messages"].as_array().and_then(|m| m.last());
        match last.map(|m| &m["content"]) {
            Some(Value::Array(parts)) => parts.iter().filter_map(|p| p["text"].as_str()).collect(),
            Some(content) => plain(content),
            None => String::new(),
        }
    }

    async fn play(&self, thread: &mut Thread) -> End {
        while let Some(step) = thread.player.next_step() {
            match step {
                Step::Say(text) | Step::Reply(text) => {
                    self.say("TEXT_MESSAGE", "assistant", &text);
                }
                Step::Think(text) => self.think(&text),
                Step::Tool(tool) => {
                    let id = self.tool(&tool);
                    if tool.output.is_none() && tool.error.is_none() {
                        // The client has this tool, so the run ends here.
                        return End::Success(vec![id]);
                    }
                }
                Step::State(state) => {
                    let event = if thread.state.is_null() {
                        json!({ "type": "STATE_SNAPSHOT", "snapshot": state })
                    } else {
                        let delta = json_patch::diff(&thread.state, &state);
                        json!({ "type": "STATE_DELTA", "delta": delta })
                    };
                    self.send(event);
                    thread.state = state;
                }
                Step::Ask(ask) if self.version == LEGACY => {
                    // The old versions have no question. The agent just asks.
                    self.say("TEXT_MESSAGE", "assistant", &ask.text);
                    return End::Success(Vec::new());
                }
                Step::Ask(ask) => return End::Interrupt(interrupt(&ask)),
                Step::Artifact(artifact) => {
                    let value = json!({
                        "name": artifact.name,
                        "text": artifact.text,
                        "data": artifact.data,
                    });
                    self.send(json!({ "type": "CUSTOM", "name": "artifact", "value": value }));
                }
                Step::Raw(event) => self.send(event),
                Step::Fail(why) => {
                    thread.player.stop();
                    return End::Error(why);
                }
                Step::WaitForCancel(true) => {
                    thread.player.stop();
                    self.tx.closed().await;
                    return End::Gone;
                }
                Step::Drop(true) => {
                    thread.player.stop();
                    let _ = self.tx.send(None);
                    return End::Gone;
                }
                Step::WaitForCancel(false) | Step::Drop(false) => {}
            }
        }
        End::Success(Vec::new())
    }

    fn say(&self, family: &str, role: &str, text: &str) {
        let id = format!("message-{}", uuid::Uuid::new_v4());
        self.send(json!({ "type": format!("{family}_START"), "messageId": id, "role": role }));
        for delta in deltas(text) {
            self.send(
                json!({ "type": format!("{family}_CONTENT"), "messageId": id, "delta": delta }),
            );
        }
        self.send(json!({ "type": format!("{family}_END"), "messageId": id }));
    }

    fn think(&self, text: &str) {
        if self.version != LEGACY {
            let id = format!("span-{}", uuid::Uuid::new_v4());
            self.send(json!({ "type": "REASONING_START", "messageId": id }));
            self.say("REASONING_MESSAGE", "reasoning", text);
            self.send(json!({ "type": "REASONING_END", "messageId": id }));
            return;
        }
        self.send(json!({ "type": "THINKING_START" }));
        self.send(json!({ "type": "THINKING_TEXT_MESSAGE_START" }));
        for delta in deltas(text) {
            self.send(json!({ "type": "THINKING_TEXT_MESSAGE_CONTENT", "delta": delta }));
        }
        self.send(json!({ "type": "THINKING_TEXT_MESSAGE_END" }));
        self.send(json!({ "type": "THINKING_END" }));
    }

    fn tool(&self, tool: &ToolStep) -> String {
        let id = format!("call-{}", uuid::Uuid::new_v4());
        let event = |kind: &str| json!({ "type": format!("TOOL_CALL_{kind}"), "toolCallId": id });
        let mut start = event("START");
        start["toolCallName"] = json!(tool.name);
        self.send(start);
        for delta in deltas(&tool.input.to_string()) {
            let mut arguments = event("ARGS");
            arguments["delta"] = json!(delta);
            self.send(arguments);
        }
        self.send(event("END"));
        if tool.output.is_none() && tool.error.is_none() {
            return id;
        }
        let mut result = event("RESULT");
        result["messageId"] = json!(format!("message-{}", uuid::Uuid::new_v4()));
        let output = tool.output.as_ref().map(|o| match o {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        });
        // The content tells the model about the failure in each version.
        result["content"] = json!(output.or_else(|| tool.error.clone()).unwrap_or_default());
        if let Some(error) = tool.error.as_ref().filter(|_| self.version == "1.1") {
            result["error"] = json!(error);
        }
        self.send(result);
        id
    }
}

fn interrupt(ask: &AskStep) -> Value {
    let mut interrupt = json!({
        "id": format!("interrupt-{}", uuid::Uuid::new_v4()),
        "reason": "input_required",
        "message": ask.text,
    });
    if !ask.options.is_empty() {
        let ids: Vec<&str> = ask.options.iter().map(|o| o.id.as_str()).collect();
        interrupt["responseSchema"] = json!({ "type": "string", "enum": ids });
        interrupt["metadata"] = json!({ "options": ask.options });
    }
    interrupt
}
