//! The client against a server that plays one answer for each run and keeps
//! each input.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use actl_core::{AnswerPolicy, TurnReport, run_turn};
use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use super::*;

enum End {
    /// Closes the stream.
    Close,
    /// Breaks the connection after the test allows it.
    Reset,
    /// Keeps the stream open.
    Hold,
    /// Sends no headers at all.
    Silent,
}

#[derive(Default)]
struct Server {
    answers: Mutex<VecDeque<(Vec<Value>, End)>>,
    inputs: Mutex<Vec<Value>>,
    asked: Notify,
    reset: Notify,
}

async fn on_run(
    State(server): State<Arc<Server>>,
    axum::Json(input): axum::Json<Value>,
) -> Response {
    let ids = |mut event: Value| {
        if matches!(field(&event, "type"), "RUN_STARTED" | "RUN_FINISHED") {
            event["threadId"] = input["threadId"].clone();
            event["runId"] = input["runId"].clone();
        }
        format!("data: {event}\n\n")
    };
    server.inputs.lock().unwrap().push(input.clone());
    let (events, end) = server.answers.lock().unwrap().pop_front().expect("an answer is left");
    server.asked.notify_one();
    let mut parts: VecDeque<std::io::Result<String>> =
        events.into_iter().map(|e| Ok(ids(e))).collect();
    match end {
        End::Silent => std::future::pending::<()>().await,
        End::Close | End::Hold | End::Reset => {}
    }
    let end = Arc::new(end);
    let body = futures_util::stream::unfold(parts, move |mut parts| {
        let (end, server) = (end.clone(), server.clone());
        async move {
            match (parts.pop_front(), &*end) {
                (Some(part), _) => Some((part, parts)),
                (None, End::Close | End::Silent) => None,
                (None, End::Hold) => std::future::pending().await,
                (None, End::Reset) => {
                    server.reset.notified().await;
                    Some((Err(std::io::Error::other("reset")), parts))
                }
            }
        }
    });
    ([("content-type", EVENT_STREAM)], Body::from_stream(body)).into_response()
}

struct Fixture {
    agent: AgUiAgent,
    server: Arc<Server>,
}

async fn fixture(tools: Vec<FrontendTool>, answers: Vec<(Vec<Value>, End)>) -> Fixture {
    let server = Arc::new(Server { answers: Mutex::new(answers.into()), ..Server::default() });
    let app = Router::new().route("/", post(on_run)).with_state(server.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = Target::url(format!("http://{}/", listener.local_addr().unwrap()));
    tokio::spawn(async move { axum::serve(listener, app).await });
    let options = ClientOptions { tools, ..ClientOptions::default() };
    let mut agent = AgUiAgent::new(&target, &options, "1.0", Trace::default()).unwrap();
    agent.open(None).await.unwrap();
    Fixture { agent, server }
}

impl Fixture {
    async fn turn(&mut self, cancel_on: fn(&Event) -> bool) -> (TurnReport, Result<()>) {
        let cancel = CancellationToken::new();
        self.turn_with(cancel.clone(), &mut |event| {
            if cancel_on(event) {
                cancel.cancel();
            }
        })
        .await
    }

    async fn turn_with(
        &mut self,
        cancel: CancellationToken,
        watch: &mut (dyn FnMut(&Event) + Send),
    ) -> (TurnReport, Result<()>) {
        let answers = AnswerPolicy::default();
        let limit = Duration::from_secs(60);
        run_turn(&mut self.agent, "hi", &answers, cancel, limit, watch).await
    }

    /// The tool messages of the last input, as the call, the content and the error.
    fn tool_messages(&self) -> Vec<(String, String, bool)> {
        let inputs = self.server.inputs.lock().unwrap();
        let messages = inputs.last().unwrap()["messages"].as_array().unwrap().clone();
        let tools = messages.iter().filter(|m| m["role"] == "tool");
        tools
            .map(|m| {
                let text = |name: &str| field(m, name).to_owned();
                (text("toolCallId"), text("content"), m["error"].is_string())
            })
            .collect()
    }
}

fn event(kind: &str) -> Value {
    json!({ "type": kind })
}

/// The start and the end of a call, whose id is also its name.
fn call(id: &str) -> [Value; 2] {
    [
        json!({ "type": "TOOL_CALL_START", "toolCallId": id, "toolCallName": id }),
        json!({ "type": "TOOL_CALL_END", "toolCallId": id }),
    ]
}

/// One run with these events between its start and its end.
fn run_of(events: impl IntoIterator<Item = Value>) -> (Vec<Value>, End) {
    let mut all = vec![event("RUN_STARTED")];
    all.extend(events);
    all.push(event("RUN_FINISHED"));
    (all, End::Close)
}

fn tool(name: &str, result: Option<&str>) -> FrontendTool {
    FrontendTool {
        name: name.into(),
        description: "a tool".into(),
        parameters: None,
        result: result.map(str::to_owned),
    }
}

const NEVER: fn(&Event) -> bool = |_| false;

#[tokio::test]
async fn a_call_that_a_failed_run_left_open_gets_an_answer() {
    let [start, end] = call("c");
    let error = json!({ "type": "RUN_ERROR", "message": "no model" });
    let is_tool: fn(&Event) -> bool = |e| matches!(e, Event::Tool { .. });
    let cases = [
        ((vec![event("RUN_STARTED"), start.clone(), end, error], End::Close), NEVER),
        ((vec![event("RUN_STARTED"), start], End::Hold), is_tool),
    ];
    for (answer, cancel_on) in cases {
        let mut f = fixture(Vec::new(), vec![answer, run_of([])]).await;
        f.turn(cancel_on).await.1.unwrap();
        f.turn(NEVER).await.1.unwrap();
        let messages = f.tool_messages();
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert!(messages[0].0 == "c" && messages[0].2, "{messages:?}");
    }
}

#[tokio::test]
async fn a_tool_of_the_client_answers_in_a_new_run() {
    let tools = vec![tool("place", Some("Berlin")), tool("time", None)];
    let answers = vec![run_of(call("place")), run_of(call("time")), run_of([])];
    let mut f = fixture(tools, answers).await;
    let (report, result) = f.turn(NEVER).await;
    result.unwrap();
    // The first call has a result, so a second run began. Its call has none.
    assert_eq!(f.tool_messages(), [("place".into(), "Berlin".into(), false)]);
    assert!(report.warnings[0].contains("1 tool calls wait"), "{:?}", report.warnings);
    f.turn(NEVER).await.1.unwrap();
    let messages = f.tool_messages();
    assert_eq!(messages.len(), 2);
    assert!(messages[1].0 == "time" && messages[1].2, "{messages:?}");
}

#[tokio::test]
async fn an_agent_that_always_calls_a_tool_is_stopped() {
    let answers = (0..MAX_RUNS)
        .map(|n| {
            // Each call has its own id, and the name of the same tool.
            let mut events = call(&n.to_string());
            events[0]["toolCallName"] = json!("place");
            run_of(events)
        })
        .collect();
    let mut f = fixture(vec![tool("place", Some("Berlin"))], answers).await;
    assert_eq!(f.turn(NEVER).await.1.unwrap_err().code, "too_many_runs");
}

#[tokio::test]
async fn a_cancel_works_before_the_agent_answers() {
    let mut f = fixture(Vec::new(), vec![(Vec::new(), End::Silent)]).await;
    let cancel = CancellationToken::new();
    let (server, token) = (f.server.clone(), cancel.clone());
    tokio::spawn(async move {
        server.asked.notified().await;
        token.cancel();
    });
    let (report, result) = f.turn_with(cancel, &mut |_| {}).await;
    result.unwrap();
    assert_eq!(report.outcome, Some(Outcome::Cancelled));
}

#[tokio::test]
async fn a_reset_after_the_end_is_a_warning() {
    let (events, _) = run_of([json!({ "type": "CUSTOM", "name": "seen", "value": 1 })]);
    let mut f = fixture(Vec::new(), vec![(events, End::Reset)]).await;
    let server = f.server.clone();
    // The server writes all events before it waits, so the end is on its way too.
    let mut watch = |event: &Event| {
        if matches!(event, Event::Other { .. }) {
            server.reset.notify_one();
        }
    };
    let (report, result) = f.turn_with(CancellationToken::new(), &mut watch).await;
    result.unwrap();
    assert_eq!(report.outcome, Some(Outcome::Completed));
    assert_eq!(report.warnings.len(), 1, "{:?}", report.warnings);
}

#[tokio::test]
async fn a_result_that_comes_in_a_snapshot_is_an_answer() {
    let snapshot = json!({ "type": "MESSAGES_SNAPSHOT", "messages": [
        { "id": "c", "role": "assistant", "toolCalls": [
            { "id": "c", "type": "function", "function": { "name": "c", "arguments": "{}" } },
        ] },
        { "id": "r", "role": "tool", "toolCallId": "c", "content": "done" },
    ] });
    let [start, end] = call("c");
    let mut f = fixture(Vec::new(), vec![run_of([start, end, snapshot]), run_of([])]).await;
    let (report, result) = f.turn(NEVER).await;
    result.unwrap();
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    f.turn(NEVER).await.1.unwrap();
    assert_eq!(f.tool_messages(), [("c".into(), "done".into(), false)]);
}
