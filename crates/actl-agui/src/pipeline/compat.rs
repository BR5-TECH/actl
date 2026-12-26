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
    ("RUN_ERROR", "usage"),
    ("SUBAGENT_FINISHED", "result"),
    ("TOOL_CALL_RESULT", "role"),
];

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
