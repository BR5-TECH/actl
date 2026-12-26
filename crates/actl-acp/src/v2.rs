//! ACP version 2, as its authors preview it.

use std::path::Path;

use actl_core::{ClientOptions, Event, Outcome, Result};
use serde_json::{Value, json};

use crate::dialect::{self, Dialect, PromptAnswer, TurnState, block_text, text};

pub struct V2;

impl Dialect for V2 {
    fn number(&self) -> u64 {
        2
    }

    fn initialize(&self, _options: &ClientOptions) -> Value {
        // Version 2 has no file and no terminal methods for a client to offer.
        json!({
            "protocolVersion": 2,
            "capabilities": {},
            "info": { "name": "actl", "title": "actl", "version": env!("CARGO_PKG_VERSION") },
        })
    }

    fn new_session(&self, cwd: &Path) -> Value {
        json!({ "cwd": cwd })
    }

    fn continue_session(
        &self,
        _about: &Value,
        id: &str,
        cwd: &Path,
    ) -> Result<(&'static str, Value)> {
        Ok(("session/resume", json!({ "sessionId": id, "cwd": cwd })))
    }

    fn can_close(&self, _about: &Value) -> bool {
        true
    }

    fn set_option(&self, session: &str, name: &str, value: &str, known: &Value) -> Value {
        let items = known.as_array().map(Vec::as_slice).unwrap_or_default();
        let is_boolean = items.iter().any(|o| o["configId"] == name && o["type"] == "boolean");
        let (kind, value) =
            if is_boolean { ("boolean", json!(value == "true")) } else { ("id", json!(value)) };
        json!({ "sessionId": session, "configId": name, "type": kind, "value": value })
    }

    fn prompt_answer(&self, _result: &Value) -> PromptAnswer {
        PromptAnswer::Accepted
    }

    fn update(&self, update: &Value, state: &mut TurnState) -> Vec<Event> {
        match update["sessionUpdate"].as_str().unwrap_or_default() {
            kind @ ("agent_message_chunk" | "agent_thought_chunk") => {
                let block = &update["content"];
                if let Some(artifact) = dialect::resource(block) {
                    return vec![artifact];
                }
                let id = text(update, "messageId").unwrap_or_default();
                let is_thought = kind == "agent_thought_chunk";
                let delta = block_text(block);
                state.messages.entry(key(is_thought, &id)).or_default().push_str(&delta);
                vec![said(is_thought, id, delta)]
            }
            kind @ ("agent_message" | "agent_thought") => whole(update, kind, state),
            "tool_call_update" => vec![dialect::tool(update, state)],
            "state_update" => match update["state"].as_str() {
                Some("running" | "requires_action") => {
                    state.active = true;
                    Vec::new()
                }
                // A session can report that it is idle after it opens. That is no
                // end of a turn: nothing ran, and there is no stop reason.
                Some("idle") if !state.active && update["stopReason"].is_null() => Vec::new(),
                Some("idle") => {
                    let (outcome, reason) = dialect::stop_reason(update["stopReason"].as_str());
                    let detail = match outcome {
                        Outcome::Failed if update["error"].is_object() => {
                            Some(crate::client::failure(&update["error"]))
                        }
                        _ => reason,
                    };
                    vec![Event::ended(outcome, detail)]
                }
                _ => vec![dialect::other(update)],
            },
            _ => vec![dialect::other(update)],
        }
    }

    fn question(&self, params: &Value) -> String {
        text(params, "title").unwrap_or_else(|| "The agent asks for permission".into())
    }
}

/// A thought and a message can have the same id.
fn key(is_thought: bool, id: &str) -> String {
    format!("{}{id}", if is_thought { "thought " } else { "message " })
}

fn said(is_thought: bool, id: String, delta: String) -> Event {
    if is_thought { Event::Thought { id, delta } } else { Event::Text { id, delta } }
}

/// A message that comes as a whole replaces its chunks. The neutral events can
/// only add text, so the part that is new becomes a delta.
fn whole(update: &Value, kind: &str, state: &mut TurnState) -> Vec<Event> {
    let Some(blocks) = update["content"].as_array() else { return Vec::new() };
    let is_thought = kind == "agent_thought";
    let id = text(update, "messageId").unwrap_or_default();
    let mut events: Vec<Event> = blocks.iter().filter_map(dialect::resource).collect();
    let plain = blocks.iter().filter(|b| b["type"] != "resource");
    let now: String = plain.map(block_text).collect();
    let before = state.messages.entry(key(is_thought, &id)).or_default();
    match now.strip_prefix(before.as_str()) {
        Some("") => {}
        Some(new) => events.push(said(is_thought, id, new.to_owned())),
        None => events.push(Event::warning(
            "message_replaced",
            format!("the agent replaced the text of the message {id}"),
        )),
    }
    *before = now;
    events
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_whole_message_adds_only_what_is_new() {
        let mut state = TurnState::default();
        let mut send = |update: Value| V2.update(&update, &mut state);
        let block = |t: &str| json!({ "type": "text", "text": t });
        let chunk = |t: &str| json!({"sessionUpdate":"agent_message_chunk","messageId":"m","content":block(t)});
        let full =
            |t: &str| json!({"sessionUpdate":"agent_message","messageId":"m","content":[block(t)]});
        let text = |t: &str| vec![Event::Text { id: "m".into(), delta: t.into() }];
        assert_eq!(send(chunk("Hel")), text("Hel"));
        assert_eq!(send(full("Hello")), text("lo"));
        assert_eq!(send(full("Hello")), []);
        assert!(matches!(send(full("Bye"))[..], [Event::Warning { .. }]));
        // The same id names another entity here.
        let thought =
            json!({"sessionUpdate":"agent_thought","messageId":"m","content":[block("x")]});
        assert_eq!(send(thought), [Event::Thought { id: "m".into(), delta: "x".into() }]);
    }
}
