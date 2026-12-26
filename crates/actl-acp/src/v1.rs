//! ACP version 1.

use std::path::Path;

use actl_core::{ClientOptions, Error, Event, Outcome, Result};
use serde_json::{Value, json};

use crate::dialect::{self, Dialect, PromptAnswer, TurnState, block_text, text};

pub struct V1;

impl Dialect for V1 {
    fn number(&self) -> u64 {
        1
    }

    fn initialize(&self, options: &ClientOptions) -> Value {
        json!({
            "protocolVersion": 1,
            "clientCapabilities": {
                "fs": {
                    "readTextFile": options.read_files,
                    "writeTextFile": options.write_files,
                },
                "terminal": options.run_commands,
            },
            "clientInfo": { "name": "actl", "title": "actl", "version": env!("CARGO_PKG_VERSION") },
        })
    }

    fn new_session(&self, cwd: &Path) -> Value {
        json!({ "cwd": cwd, "mcpServers": [] })
    }

    fn continue_session(
        &self,
        about: &Value,
        id: &str,
        cwd: &Path,
    ) -> Result<(&'static str, Value)> {
        let can = &about["agentCapabilities"];
        let params = json!({ "sessionId": id, "cwd": cwd, "mcpServers": [] });
        if can["sessionCapabilities"]["resume"].is_object() {
            return Ok(("session/resume", params));
        }
        if can["loadSession"] == true {
            return Ok(("session/load", params));
        }
        Err(Error::usage("cannot_continue", "this agent cannot continue a session")
            .hint("Leave out --session, and give several prompts in one command."))
    }

    fn can_close(&self, about: &Value) -> bool {
        about["agentCapabilities"]["sessionCapabilities"]["close"].is_object()
    }

    fn set_option(&self, session: &str, name: &str, value: &str, known: &Value) -> Value {
        let items = known.as_array().map(Vec::as_slice).unwrap_or_default();
        let is_boolean = items.iter().any(|o| o["id"] == name && o["type"] == "boolean");
        let mut params = json!({ "sessionId": session, "configId": name, "value": value });
        if is_boolean {
            params["type"] = json!("boolean");
            params["value"] = json!(value == "true");
        }
        params
    }

    fn prompt_answer(&self, result: &Value) -> PromptAnswer {
        let reason = result["stopReason"].as_str();
        if reason.is_none() {
            let why = "the answer to the prompt has no stop reason".to_owned();
            return PromptAnswer::Ended(Outcome::Failed, Some(why));
        }
        let (outcome, detail) = dialect::stop_reason(reason);
        PromptAnswer::Ended(outcome, detail)
    }

    fn update(&self, update: &Value, state: &mut TurnState) -> Vec<Event> {
        state.active = true;
        match update["sessionUpdate"].as_str().unwrap_or_default() {
            kind @ ("agent_message_chunk" | "agent_thought_chunk") => {
                let block = &update["content"];
                if let Some(artifact) = dialect::resource(block) {
                    return vec![artifact];
                }
                let id = text(update, "messageId").unwrap_or_else(|| format!("#{}", state.segment));
                let delta = block_text(block);
                vec![if kind == "agent_message_chunk" {
                    Event::Text { id, delta }
                } else {
                    Event::Thought { id, delta }
                }]
            }
            "tool_call" | "tool_call_update" => {
                state.segment += 1;
                vec![dialect::tool(update, state)]
            }
            _ => vec![dialect::other(update)],
        }
    }

    fn question(&self, params: &Value) -> String {
        text(&params["toolCall"], "title").unwrap_or_else(|| "The agent asks for permission".into())
    }
}
