//! The client against a server that the test controls.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use actl_core::{AnswerPolicy, Trace, TurnReport, run_turn};
use axum::Router;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::card::WELL_KNOWN;

struct Server {
    streaming: bool,
    /// The events of the stream. Without them the server never answers.
    events: Option<Vec<Value>>,
    /// The answer to `GetTask`.
    task: Value,
    id_of_answers: Option<Value>,
    base: Mutex<String>,
    asked: Notify,
}

async fn on_card(State(server): State<Arc<Server>>) -> axum::Json<Value> {
    let url = server.base.lock().unwrap().clone() + "/rpc";
    axum::Json(json!({
        "capabilities": { "streaming": server.streaming },
        "supportedInterfaces": [
            { "url": url, "protocolBinding": "JSONRPC", "protocolVersion": "1.0" },
        ],
    }))
}

async fn on_call(
    State(server): State<Arc<Server>>,
    axum::Json(call): axum::Json<Value>,
) -> Response {
    let id = server.id_of_answers.clone().unwrap_or_else(|| call["id"].clone());
    let answer = |result: &Value| json!({ "jsonrpc": "2.0", "id": id, "result": result });
    server.asked.notify_one();
    if call["method"] == "GetTask" {
        return axum::Json(answer(&server.task)).into_response();
    }
    let Some(events) = &server.events else { return std::future::pending().await };
    let body: String = events.iter().map(|e| format!("data: {}\n\n", answer(e))).collect();
    ([("content-type", "text/event-stream")], body).into_response()
}

async fn turn(server: Server, cancel: CancellationToken) -> (TurnReport, Result<()>) {
    let server = Arc::new(server);
    let app = Router::new()
        .route(WELL_KNOWN, get(on_card))
        .route("/rpc", post(on_call))
        .with_state(server.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    server.base.lock().unwrap().clone_from(&base);
    tokio::spawn(async move { axum::serve(listener, app).await });
    if server.events.is_none() {
        let token = cancel.clone();
        tokio::spawn(async move {
            server.asked.notified().await;
            token.cancel();
        });
    }
    let options = ClientOptions::default();
    let mut agent =
        A2aAgent::connect(&Target::url(base), &options, "1.0", Trace::default()).await.unwrap();
    let answers = AnswerPolicy::default();
    let limit = Duration::from_secs(60);
    run_turn(&mut agent, "hi", &answers, cancel, limit, &mut |_| {}).await
}

fn server(events: Option<Vec<Value>>) -> Server {
    Server {
        streaming: true,
        events,
        task: Value::Null,
        id_of_answers: None,
        base: Mutex::default(),
        asked: Notify::new(),
    }
}

fn artifact(text: &str) -> Value {
    json!({ "artifactId": "a", "parts": [{ "text": text }] })
}

fn task(state: &str, artifacts: Value) -> Value {
    json!({ "id": "t", "contextId": "c", "status": { "state": state }, "artifacts": artifacts })
}

/// The stream closes early, and the task that the client asks for has the rest.
#[tokio::test]
async fn an_artifact_is_complete_after_a_lost_stream() {
    for (first, last) in [("par", "partial"), ("all", "all")] {
        let update = json!({ "taskId": "t", "contextId": "c", "artifact": artifact(first) });
        let events = vec![
            json!({ "task": task("TASK_STATE_WORKING", json!([])) }),
            json!({ "artifactUpdate": update }),
        ];
        let mut server = server(Some(events));
        server.task = task("TASK_STATE_COMPLETED", json!([artifact(last)]));
        let (report, result) = turn(server, CancellationToken::new()).await;
        result.unwrap();
        assert_eq!(report.outcome, Some(Outcome::Completed));
        assert_eq!(report.artifacts.len(), 1);
        assert_eq!(report.artifacts[0].text, last);
    }
}

#[tokio::test]
async fn a_cancel_works_before_the_agent_names_a_task() {
    for streaming in [true, false] {
        let mut server = server(None);
        server.streaming = streaming;
        let (report, result) = turn(server, CancellationToken::new()).await;
        result.unwrap();
        assert_eq!(report.outcome, Some(Outcome::Cancelled), "streaming: {streaming}");
    }
}

#[tokio::test]
async fn an_answer_with_another_id_is_an_error() {
    let mut server = server(Some(vec![json!({ "task": task("TASK_STATE_COMPLETED", json!([])) })]));
    server.id_of_answers = Some(json!("other"));
    let (_, result) = turn(server, CancellationToken::new()).await;
    assert_eq!(result.unwrap_err().code, "wrong_id");
}
