//! The shapes that the protocol retired. An old agent still sends them.

use serde_json::{Value, json};

use super::Step;

/// Fields that an old agent sent as null, by event type. `*` is each type.
const NULL_FIELDS: &[(&str, &str)] = &[
    ("*", "rawEvent"),
    ("*", "subagentRunId"),
    ("RUN_STARTED", "parentRunId"),
    ("RUN_STARTED", "input"),
    ("RUN_FINISHED", "result"),
    ("RUN_FINISHED", "outcome"),
    ("TOOL_CALL_START", "parentMessageId"),
    ("TOOL_CALL_CHUNK", "parentMessageId"),
    ("RUN_ERROR", "usage"),
    ("SUBAGENT_FINISHED", "result"),
    ("TOOL_CALL_RESULT", "role"),
];

/// Fields of a `usage` entry that an old agent sent as null.
const NULL_COUNTS: &[&str] =
    &["provider", "reasoningTokens", "cachedInputTokens", "cacheWriteInputTokens"];

/// The thought that the old events never named.
const THOUGHT: &str = "thinking";

/// Turns a retired shape into its replacement, with a warning. Returns `None`
/// for an event that has none.
pub fn translate(mut event: Value, step: &mut Step) -> Option<Value> {
    let kind = event["type"].as_str().unwrap_or_default().to_owned();
    if let Some(map) = event.as_object_mut() {
        for (on, name) in NULL_FIELDS {
            if (*on == "*" || *on == kind) && map.get(*name).is_some_and(Value::is_null) {
                map.shift_remove(*name);
                step.warn("null_field", format!("{kind} has {name}: null. It must be absent"));
            }
        }
    }
    if kind == "RUN_FINISHED" || kind == "RUN_ERROR" {
        let usage = event.get_mut("usage").and_then(Value::as_array_mut);
        let entries = usage.into_iter().flatten();
        for entry in entries.filter_map(Value::as_object_mut) {
            for name in NULL_COUNTS {
                if entry.get(*name).is_some_and(Value::is_null) {
                    entry.shift_remove(*name);
                    step.warn("null_field", format!("{kind} has {name}: null in `usage`"));
                }
            }
        }
    }
    let new = match kind.as_str() {
        "THINKING_START" => "REASONING_START",
        "THINKING_END" => "REASONING_END",
        "THINKING_TEXT_MESSAGE_START" => "REASONING_MESSAGE_START",
        "THINKING_TEXT_MESSAGE_CONTENT" => "REASONING_MESSAGE_CONTENT",
        "THINKING_TEXT_MESSAGE_END" => "REASONING_MESSAGE_END",
        _ => return Some(event),
    };
    step.warn("retired_event", format!("{kind} is retired. It became {new}"));
    let mut translated = json!({ "type": new, "messageId": THOUGHT });
    if new == "REASONING_MESSAGE_START" {
        translated["role"] = json!("reasoning");
    }
    for name in ["delta", "timestamp", "metadata"] {
        if let Some(value) = event.get(name) {
            translated[name] = value.clone();
        }
    }
    Some(translated)
}
