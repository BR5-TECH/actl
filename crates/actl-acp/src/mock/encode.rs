//! The messages of the mock in each version.

use actl_core::Outcome;
use actl_core::mock::{ArtifactStep, AskStep, ToolStep};
use serde_json::{Value, json};

pub fn initialized(version: u64) -> Value {
    let info =
        json!({ "name": "actl-mock", "title": "actl mock", "version": env!("CARGO_PKG_VERSION") });
    if version == 2 {
        return json!({
            "protocolVersion": 2,
            "capabilities": { "session": { "prompt": {} } },
            "info": info,
            "authMethods": [],
        });
    }
    json!({
        "protocolVersion": version,
        "agentCapabilities": {
            "loadSession": true,
            "sessionCapabilities": { "list": {}, "resume": {}, "close": {} },
        },
        "agentInfo": info,
        "authMethods": [],
    })
}

pub fn config_options(version: u64, loud: bool) -> Value {
    let id = if version == 2 { "configId" } else { "id" };
    json!([{
        id: "style",
        "name": "Style",
        "type": "select",
        "currentValue": if loud { "loud" } else { "plain" },
        "options": [{ "value": "plain", "name": "Plain" }, { "value": "loud", "name": "Loud" }],
    }])
}

fn block(text: &str) -> Value {
    json!({ "type": "text", "text": text })
}

pub fn chunk(kind: &str, id: &str, text: &str) -> Value {
    json!({ "sessionUpdate": kind, "messageId": id, "content": block(text) })
}

/// The message of the user, as the agent reports it. Version 1 has only chunks.
pub fn user_message(version: u64, id: &str, text: &str) -> Value {
    if version == 2 {
        json!({ "sessionUpdate": "user_message", "messageId": id, "content": [block(text)] })
    } else {
        chunk("user_message_chunk", id, text)
    }
}

/// The start of a tool call and its end.
pub fn tool(version: u64, id: &str, step: &ToolStep) -> [Value; 2] {
    let start = json!({
        "sessionUpdate": if version == 2 { "tool_call_update" } else { "tool_call" },
        "toolCallId": id,
        "name": step.name,
        "title": step.name,
        "kind": "other",
        "status": "in_progress",
        "rawInput": step.input,
    });
    let mut end = json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": id,
        "status": if step.error.is_some() { "failed" } else { "completed" },
    });
    if let Some(error) = &step.error {
        end["content"] = json!([{ "type": "content", "content": block(error) }]);
    }
    if let Some(output) = &step.output {
        end["rawOutput"] = output.clone();
    }
    [start, end]
}

pub fn artifact(id: &str, step: &ArtifactStep) -> Value {
    let data = step.data.as_ref().map(Value::to_string);
    let text = step.text.clone().or(data).or_else(|| step.url.clone());
    json!({
        "sessionUpdate": "agent_message_chunk",
        "messageId": id,
        "content": {
            "type": "resource",
            "resource": { "uri": format!("file:///{}", step.name), "text": text.unwrap_or_default() },
        },
    })
}

pub fn permission(version: u64, session: &str, id: &str, ask: &AskStep) -> Value {
    let options: Vec<Value> = ask
        .options
        .iter()
        .map(|o| {
            let kind = o.kind.as_deref().unwrap_or("allow_once");
            json!({ "optionId": o.id, "name": o.name, "kind": kind })
        })
        .collect();
    if version == 2 {
        return json!({ "sessionId": session, "title": ask.text, "options": options });
    }
    json!({
        "sessionId": session,
        "toolCall": { "toolCallId": id, "title": ask.text, "status": "pending" },
        "options": options,
    })
}

pub fn state(state: &str) -> Value {
    json!({ "sessionUpdate": "state_update", "state": state })
}

pub fn stop_reason(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::Cancelled => "cancelled",
        Outcome::Failed => "error",
        Outcome::Refused => "refusal",
        Outcome::Limit => "max_tokens",
        Outcome::Completed | Outcome::NeedsInput => "end_turn",
    }
}
