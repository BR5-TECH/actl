//! The client against an agent that the test plays, message by message.

use std::time::Duration;

use actl_core::{PermissionMode, Protocol, TurnReport, run_turn};

use super::*;

/// The other end of the connection.
struct Peer(Duplex);

impl Peer {
    async fn next(&mut self) -> Value {
        let text = self.0.receive().await.expect("the client is there").unwrap();
        serde_json::from_str(&text).unwrap()
    }

    fn send(&self, message: Value) {
        self.0.send(message.to_string()).unwrap();
    }

    fn answer(&self, request: &Value, result: Value) {
        self.send(jsonrpc::response(&request["id"], result));
    }

    fn update(&self, update: Value) {
        let params = json!({ "sessionId": "s", "update": update });
        self.send(jsonrpc::notification("session/update", &params));
    }

    /// Answers `initialize` and `session/new`.
    async fn open(&mut self, version: u64) {
        let request = self.next().await;
        self.answer(&request, json!({ "protocolVersion": version }));
        let request = self.next().await;
        self.answer(&request, json!({ "sessionId": "s" }));
    }
}

/// Opens a session and runs one turn with it.
async fn turn(
    version: &str,
    link: Duplex,
    answers: AnswerPolicy,
    cancel: CancellationToken,
) -> (TurnReport, Result<()>, AnswerPolicy) {
    let info = crate::Acp.versions().iter().find(|v| v.id == version).unwrap();
    let options = ClientOptions { cwd: ".".into(), ..ClientOptions::default() };
    let mut agent = AcpAgent::start(link, info, &options).await.unwrap();
    agent.open(None).await.unwrap();
    let limit = Duration::from_secs(60);
    let (report, result) = run_turn(&mut agent, "hi", &answers, cancel, limit, &mut |_| {}).await;
    (report, result, answers)
}

fn text(text: &str) -> Value {
    json!({
        "sessionUpdate": "agent_message_chunk",
        "messageId": "m",
        "content": { "type": "text", "text": text },
    })
}

fn state(state: &str) -> Value {
    json!({ "sessionUpdate": "state_update", "state": state })
}

#[tokio::test]
async fn an_idle_from_before_the_turn_does_not_end_it() {
    let (link, end) = Duplex::pair();
    let mut peer = Peer(end);
    let client = tokio::spawn(turn("2", link, AnswerPolicy::default(), CancellationToken::new()));
    peer.open(2).await;
    peer.update(state("idle"));
    let prompt = peer.next().await;
    peer.answer(&prompt, json!({ "messageId": "u" }));
    peer.update(state("running"));
    peer.update(text("hello"));
    let mut idle = state("idle");
    idle["stopReason"] = json!("end_turn");
    peer.update(idle);
    let (report, result, _) = client.await.unwrap();
    result.unwrap();
    assert_eq!(report.text, "hello");
    assert_eq!(report.warnings, Vec::<String>::new());
}

#[tokio::test]
async fn a_question_after_the_cancel_is_cancelled() {
    let (link, end) = Duplex::pair();
    let mut peer = Peer(end);
    let answers = AnswerPolicy::new(PermissionMode::Allow);
    answers.prepare(["allow_once".to_owned()]);
    let cancel = CancellationToken::new();
    let client = tokio::spawn(turn("1", link, answers, cancel.clone()));
    peer.open(1).await;
    let prompt = peer.next().await;
    cancel.cancel();
    assert_eq!(peer.next().await["method"], "session/cancel");
    let params = json!({
        "sessionId": "s",
        "toolCall": { "toolCallId": "t", "title": "Delete" },
        "options": [{ "optionId": "y", "name": "Yes", "kind": "allow_once" }],
    });
    peer.send(jsonrpc::request(&json!("ask"), "session/request_permission", &params));
    let answer = peer.next().await;
    assert_eq!(answer["result"]["outcome"], json!({ "outcome": "cancelled" }));
    peer.answer(&prompt, json!({ "stopReason": "cancelled" }));
    let (report, result, answers) = client.await.unwrap();
    result.unwrap();
    assert_eq!(report.outcome, Some(Outcome::Cancelled));
    assert_eq!(answers.take_unused(), ["allow_once"]);
}

#[test]
fn a_failure_shows_the_reason_in_its_data() {
    for (data, text) in [
        (Value::Null, "no"),
        (json!("why"), "no: why"),
        (json!({ "code": "x" }), "no: {\"code\":\"x\"}"),
    ] {
        assert_eq!(failure(&json!({ "message": "no", "data": data })), text);
    }
}

#[tokio::test]
async fn a_strange_message_is_a_warning_and_no_end() {
    let (link, end) = Duplex::pair();
    let mut peer = Peer(end);
    let client = tokio::spawn(turn("1", link, AnswerPolicy::default(), CancellationToken::new()));
    peer.open(1).await;
    let prompt = peer.next().await;
    let done = json!({ "stopReason": "end_turn" });
    // The type of an id is a part of it.
    let as_text = json!(prompt["id"].to_string());
    peer.send(jsonrpc::response(&as_text, done.clone()));
    peer.send(jsonrpc::error(&Value::Null, -32700, "Parse error"));
    peer.0.send("a log line".into()).unwrap();
    peer.answer(&prompt, done);
    let (report, result, _) = client.await.unwrap();
    result.unwrap();
    assert_eq!(report.outcome, Some(Outcome::Completed));
    assert_eq!(report.warnings.len(), 3, "{:?}", report.warnings);
    assert!(report.warnings[0].contains(&as_text.to_string()), "{:?}", report.warnings);
    assert!(report.warnings[1].contains("Parse error"), "{:?}", report.warnings);
}
