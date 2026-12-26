//! One connection of the mock.

use std::sync::Arc;

use actl_core::Outcome;
use actl_core::duplex::Duplex;
use actl_core::jsonrpc::{
    self, INTERNAL_ERROR, INVALID_PARAMS, INVALID_REQUEST, METHOD_NOT_FOUND, Message, PARSE_ERROR,
};
use actl_core::mock::{AskStep, Player, Step, deltas};
use serde_json::{Value, json};

use super::{Session, Shared, encode};

const NOT_FOUND: i64 = -32002;
const UNSUPPORTED_VERSION: i64 = -32022;

pub struct Engine {
    shared: Arc<Shared>,
    link: Duplex,
    version: Option<u64>,
    count: u64,
}

/// Why a wait inside a turn ended.
enum Woken {
    Answer(Value),
    Cancelled,
    Closed,
}

impl Engine {
    pub fn new(shared: Arc<Shared>, link: Duplex) -> Self {
        Self { shared, link, version: None, count: 0 }
    }

    pub async fn run(mut self) {
        while let Some(Ok(text)) = self.link.receive().await {
            if !self.take(&text).await {
                break;
            }
        }
        self.link.close().await;
    }

    fn id(&mut self, kind: &str) -> String {
        self.count += 1;
        format!("{kind}-{}", self.count)
    }

    fn send(&self, message: &Value) {
        // A client that is gone needs no message.
        let _ = self.link.send(message.to_string());
    }

    fn update(&self, session: &str, update: &Value) {
        let params = json!({ "sessionId": session, "update": update });
        self.send(&jsonrpc::notification("session/update", &params));
    }

    /// Takes one message. Returns false where the connection must end.
    async fn take(&mut self, text: &str) -> bool {
        let Ok(value) = actl_core::json::read(text.as_bytes()) else {
            if !self.shared.has_fault("silent-parse-error") {
                self.send(&jsonrpc::error(&Value::Null, PARSE_ERROR, "Parse error"));
            }
            return true;
        };
        if let (Value::Array(items), true) = (&value, self.shared.has_fault("batch")) {
            for item in items {
                if let Ok(Message::Request { id, method, params }) = Message::read(item) {
                    Box::pin(self.request(&id, &method, &params)).await;
                }
            }
            return true;
        }
        match Message::read(&value) {
            Ok(Message::Request { id, method, params }) => {
                self.request(&id, &method, &params).await
            }
            Ok(_) => true,
            Err(why) => {
                self.send(&jsonrpc::error(&Value::Null, INVALID_REQUEST, &why));
                true
            }
        }
    }

    async fn request(&mut self, id: &Value, method: &str, params: &Value) -> bool {
        if method == "initialize" {
            let answer = self.initialize(id, params);
            self.send(&answer);
            return true;
        }
        if self.version.is_none() && !self.shared.has_fault("early-session") {
            self.send(&jsonrpc::error(id, INVALID_REQUEST, "send initialize first"));
            return true;
        }
        if method == "session/prompt" {
            return self.prompt(id, params).await;
        }
        let answer = self.plain(id, method, params);
        self.send(&answer);
        true
    }

    fn initialize(&mut self, id: &Value, params: &Value) -> Value {
        let wanted = params["protocolVersion"].as_u64().filter(|v| *v <= 65535);
        let wanted = match wanted {
            None if self.shared.has_fault("lax-initialize") => 2,
            None => return jsonrpc::error(id, INVALID_PARAMS, "`protocolVersion` is not valid"),
            Some(wanted) => wanted,
        };
        let options = &self.shared.options;
        let has: Vec<u64> =
            [1, 2].into_iter().filter(|v| options.accepts(&v.to_string())).collect();
        let fits = has.iter().rev().find(|v| **v <= wanted).copied();
        let selected = match fits {
            Some(version) => version,
            // Version 1 has no error for this. Its agent names what it has.
            None if has == [1] || self.shared.has_fault("version-zero") => 1,
            None => {
                let data = json!({ "requested": wanted, "supported": has });
                let text = "Unsupported protocol version";
                return jsonrpc::error_with(id, UNSUPPORTED_VERSION, text, data);
            }
        };
        self.version = Some(selected);
        let mut result = encode::initialized(selected);
        if self.shared.has_fault("version-echo") {
            result["protocolVersion"] = json!(wanted);
        }
        jsonrpc::response(id, result)
    }

    /// The requests that have one answer and no turn.
    fn plain(&mut self, id: &Value, method: &str, params: &Value) -> Value {
        let version = self.version.unwrap_or(1);
        let session = params["sessionId"].as_str().unwrap_or_default();
        let missing = || not_found(id, session);
        match method {
            "session/new" => {
                let Some(cwd) = params["cwd"].as_str() else {
                    return jsonrpc::error(id, INVALID_PARAMS, "`cwd` must be a path");
                };
                let new = format!("session-{}", uuid::Uuid::new_v4());
                let session = Session {
                    cwd: cwd.to_owned(),
                    player: Player::new(self.shared.director.clone()),
                    loud: false,
                    history: Vec::new(),
                };
                self.shared.sessions().insert(new.clone(), session);
                let options = encode::config_options(version, false);
                jsonrpc::response(id, json!({ "sessionId": new, "configOptions": options }))
            }
            "session/resume" | "session/load" if version == 1 || method == "session/resume" => {
                let found =
                    self.shared.sessions().get(session).map(|s| (s.loud, s.history.clone()));
                let Some((loud, history)) = found else { return missing() };
                let from_start = params["replayFrom"]["type"] == "start";
                if method == "session/load" || from_start {
                    self.replay(session, version, &history);
                }
                if version == 2 {
                    self.update(session, &encode::state("idle"));
                }
                let options = encode::config_options(version, loud);
                jsonrpc::response(id, json!({ "configOptions": options }))
            }
            "session/list" => {
                if self.shared.has_fault("bad-session-list") {
                    return jsonrpc::response(id, json!({ "sessions": null }));
                }
                let sessions = self.shared.sessions();
                let items: Vec<Value> = sessions
                    .iter()
                    .map(|(id, s)| json!({ "sessionId": id, "cwd": s.cwd }))
                    .collect();
                jsonrpc::response(id, json!({ "sessions": items }))
            }
            "session/set_config_option" => {
                let mut sessions = self.shared.sessions();
                let Some(session) = sessions.get_mut(session) else { return missing() };
                if params["configId"] != "style" {
                    return jsonrpc::error(id, INVALID_PARAMS, "unknown config option");
                }
                match params["value"].as_str() {
                    Some(value @ ("plain" | "loud")) => session.loud = value == "loud",
                    _ => return jsonrpc::error(id, INVALID_PARAMS, "unknown value"),
                }
                let options = encode::config_options(version, session.loud);
                jsonrpc::response(id, json!({ "configOptions": options }))
            }
            "session/close" => jsonrpc::response(id, json!({})),
            _ if self.shared.has_fault("unknown-method") => jsonrpc::response(id, json!({})),
            _ => jsonrpc::error(id, METHOD_NOT_FOUND, &format!("unknown method {method}")),
        }
    }

    fn replay(&self, session: &str, version: u64, history: &[(bool, String, String)]) {
        for (is_user, message, text) in history {
            let update = if *is_user {
                encode::user_message(version, message, text)
            } else {
                encode::chunk("agent_message_chunk", message, text)
            };
            self.update(session, &update);
        }
        if version == 2 && !self.shared.has_fault("no-replay-end") {
            self.update(session, &json!({ "sessionUpdate": "replay_complete" }));
        }
    }

    async fn prompt(&mut self, id: &Value, params: &Value) -> bool {
        let version = self.version.unwrap_or(1);
        let session = params["sessionId"].as_str().unwrap_or_default().to_owned();
        let blocks = params["prompt"].as_array().map(Vec::as_slice).unwrap_or_default();
        let text: String = blocks.iter().filter_map(|b| b["text"].as_str()).collect();
        let message = self.id("user");
        let player = {
            let mut sessions = self.shared.sessions();
            sessions.get_mut(&session).map(|session| {
                session.player.begin(&text);
                session.history.push((true, message.clone(), text.clone()));
                session.player.clone()
            })
        };
        let Some(mut player) = player else {
            let answer = if !self.shared.has_fault("unknown-session") {
                not_found(id, &session)
            } else if version == 2 {
                jsonrpc::response(id, json!({ "messageId": message }))
            } else {
                jsonrpc::response(id, json!({ "stopReason": "end_turn" }))
            };
            self.send(&answer);
            return true;
        };
        if version == 2 {
            self.send(&jsonrpc::response(id, json!({ "messageId": message })));
            let reported =
                if self.shared.has_fault("wrong-message-id") { "user-0" } else { &message };
            self.update(&session, &encode::user_message(2, reported, &text));
            if !self.shared.has_fault("no-running") {
                self.update(&session, &encode::state("running"));
            }
        }
        if self.shared.has_fault("noise") {
            let _ = self.link.send("debug: the turn starts".into());
        }
        if self.shared.has_fault("bad-update") {
            let update = json!({ "sessionUpdate": "agent_message_chunk", "messageId": "bad" });
            self.update(&session, &update);
        }
        let end = self.play(&session, version, &mut player).await;
        if let Some(stored) = self.shared.sessions().get_mut(&session) {
            stored.player = player;
        }
        let Some((outcome, detail)) = end else { return false };
        if outcome == Outcome::Completed && self.shared.has_fault("lost-turn") {
            return false;
        }
        self.finish(id, &session, version, outcome, detail);
        true
    }

    fn finish(
        &self,
        id: &Value,
        session: &str,
        version: u64,
        outcome: Outcome,
        detail: Option<String>,
    ) {
        let cancel_fails = outcome == Outcome::Cancelled && self.shared.has_fault("cancel-error");
        let outcome = if cancel_fails { Outcome::Failed } else { outcome };
        let detail = detail.unwrap_or_else(|| "aborted".into());
        if version == 2 {
            let mut idle = encode::state("idle");
            idle["stopReason"] = json!(encode::stop_reason(outcome));
            if outcome == Outcome::Failed {
                idle["error"] = json!({ "code": INTERNAL_ERROR, "message": detail });
            }
            self.update(session, &idle);
        } else if outcome == Outcome::Failed {
            self.send(&jsonrpc::error(id, INTERNAL_ERROR, &detail));
        } else {
            let result = json!({ "stopReason": encode::stop_reason(outcome) });
            self.send(&jsonrpc::response(id, result));
            if outcome == Outcome::Completed && self.shared.has_fault("late-update") {
                self.update(session, &encode::chunk("agent_message_chunk", "late", "late"));
            }
        }
    }

    /// Plays the script to the end of the turn. Returns `None` where the
    /// connection must end.
    async fn play(
        &mut self,
        session: &str,
        version: u64,
        player: &mut Player,
    ) -> Option<(Outcome, Option<String>)> {
        let cancelled = Some((Outcome::Cancelled, None));
        while let Some(step) = player.next_step() {
            match step {
                Step::Say(text) | Step::Reply(text) => self.say(session, &text),
                Step::Think(text) => {
                    let id = self.id("thought");
                    for delta in deltas(&text) {
                        self.update(session, &encode::chunk("agent_thought_chunk", &id, delta));
                    }
                }
                Step::Tool(tool) => {
                    let id = self.id("tool");
                    for update in encode::tool(version, &id, &tool) {
                        self.update(session, &update);
                    }
                }
                Step::Artifact(artifact) => {
                    let id = self.id("message");
                    self.update(session, &encode::artifact(&id, &artifact));
                }
                Step::Ask(ask) if ask.options.is_empty() => {
                    // ACP has no question that ends a turn. The agent just asks.
                    self.say(session, &ask.text);
                    return Some((Outcome::Completed, None));
                }
                Step::Ask(ask) => match self.ask(session, version, &ask).await {
                    Woken::Answer(answer) => {
                        let outcome = &answer["outcome"];
                        let chosen = outcome["optionId"].as_str().unwrap_or("cancelled");
                        player.answer(chosen);
                    }
                    Woken::Cancelled => {
                        player.stop();
                        return cancelled;
                    }
                    Woken::Closed => return None,
                },
                Step::Raw(message) => self.send(&message),
                Step::Fail(why) => {
                    player.stop();
                    return Some((Outcome::Failed, Some(why)));
                }
                Step::WaitForCancel(true) => match self.wait(session, None).await {
                    Woken::Closed => return None,
                    _ => {
                        player.stop();
                        return cancelled;
                    }
                },
                Step::Drop(true) => {
                    player.stop();
                    return None;
                }
                // ACP has no shared state.
                Step::State(_) | Step::WaitForCancel(false) | Step::Drop(false) => {}
            }
        }
        Some((Outcome::Completed, None))
    }

    fn say(&mut self, session: &str, text: &str) {
        let id = self.id("message");
        let mut text = text.to_owned();
        if let Some(session) = self.shared.sessions().get_mut(session) {
            if session.loud {
                text = text.to_uppercase();
            }
            session.history.push((false, id.clone(), text.clone()));
        }
        for delta in deltas(&text) {
            self.update(session, &encode::chunk("agent_message_chunk", &id, delta));
        }
    }

    async fn ask(&mut self, session: &str, version: u64, ask: &AskStep) -> Woken {
        let id = self.id("ask");
        if version == 2 {
            self.update(session, &encode::state("requires_action"));
        }
        let params = encode::permission(version, session, &id, ask);
        self.send(&jsonrpc::request(&json!(id), "session/request_permission", &params));
        let woken = self.wait(session, Some(&id)).await;
        if version == 2 && matches!(woken, Woken::Answer(_)) {
            self.update(session, &encode::state("running"));
        }
        woken
    }

    /// Reads messages inside a turn until the answer or a cancel comes.
    async fn wait(&mut self, session: &str, answer_to: Option<&str>) -> Woken {
        loop {
            let Some(Ok(text)) = self.link.receive().await else { return Woken::Closed };
            let value = actl_core::json::read(text.as_bytes()).unwrap_or_default();
            match Message::read(&value) {
                Ok(Message::Response { id, result }) if id.as_str() == answer_to => {
                    return Woken::Answer(result.unwrap_or_default());
                }
                Ok(Message::Notification { method, params })
                    if method == "session/cancel" && params["sessionId"] == session =>
                {
                    return Woken::Cancelled;
                }
                Ok(Message::Request { id, method, .. }) if method == "session/prompt" => {
                    self.send(&jsonrpc::error(&id, INVALID_REQUEST, "a turn is running"));
                }
                Ok(Message::Request { id, method, params }) => {
                    let answer = self.plain(&id, &method, &params);
                    self.send(&answer);
                }
                _ => {}
            }
        }
    }
}

fn not_found(id: &Value, session: &str) -> Value {
    jsonrpc::error_with(id, NOT_FOUND, "Resource not found", json!({ "sessionId": session }))
}
