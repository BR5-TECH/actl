//! Builds the messages and the shared state from the events.

use serde_json::{Map, Value, json};

use super::{Step, field};

/// What the client holds of one thread, and sends with the next run.
#[derive(Debug, Clone, Default)]
pub struct Conversation {
    pub messages: Vec<Value>,
    pub state: Option<Value>,
}

impl Conversation {
    fn message(&mut self, id: &str) -> Option<&mut Value> {
        self.messages.iter_mut().find(|m| m["id"] == id)
    }

    fn tool_call(&mut self, id: &str) -> Option<&mut Value> {
        self.messages
            .iter_mut()
            .filter_map(|m| m.get_mut("toolCalls")?.as_array_mut())
            .flatten()
            .find(|call| call["id"] == id)
    }

    /// Applies an event that kept all rules.
    pub fn apply(&mut self, event: &Value, step: &mut Step) {
        let id = field(event, "messageId").to_owned();
        match field(event, "type") {
            "TEXT_MESSAGE_START" => {
                let role = event["role"].as_str().unwrap_or("assistant");
                self.start(&id, role, event);
            }
            "REASONING_MESSAGE_START" => self.start(&id, "reasoning", event),
            "TEXT_MESSAGE_CONTENT" | "REASONING_MESSAGE_CONTENT" => {
                if let Some(message) = self.message(&id) {
                    append(message, "content", field(event, "delta"));
                    merge_metadata(message, event);
                }
            }
            "TEXT_MESSAGE_END" | "REASONING_MESSAGE_END" => {
                if let Some(message) = self.message(&id) {
                    merge_metadata(message, event);
                }
            }
            "TOOL_CALL_START" => self.start_tool(event),
            "TOOL_CALL_ARGS" => {
                if let Some(call) = self.tool_call(field(event, "toolCallId")) {
                    append(&mut call["function"], "arguments", field(event, "delta"));
                    merge_metadata(call, event);
                }
            }
            "TOOL_CALL_END" => {
                if let Some(call) = self.tool_call(field(event, "toolCallId")) {
                    merge_metadata(call, event);
                }
            }
            "TOOL_CALL_RESULT" => self.tool_result(&id, event, step),
            "REASONING_ENCRYPTED_VALUE" => {
                let entity = field(event, "entityId").to_owned();
                let holder = if event["subtype"] == "tool-call" {
                    self.tool_call(&entity)
                } else {
                    self.message(&entity)
                };
                if let Some(holder) = holder {
                    copy(event, holder, &["encryptedValue", "encryptedValueType"]);
                }
            }
            "MESSAGES_SNAPSHOT" => self.snapshot(&event["messages"]),
            "STATE_SNAPSHOT" => self.state = Some(event["snapshot"].clone()),
            "STATE_DELTA" => {
                let mut state = self.state.clone().unwrap_or_else(|| json!({}));
                match patch(&mut state, &event["delta"]) {
                    Ok(()) => self.state = Some(state),
                    Err(why) => {
                        step.warn("bad_patch", format!("Failed to apply state patch: {why}"))
                    }
                }
            }
            "ACTIVITY_SNAPSHOT" => {
                let new = json!({
                    "id": id,
                    "role": "activity",
                    "activityType": event["activityType"],
                    "content": event["content"],
                });
                match self.message(&id) {
                    Some(_) if event["replace"] == false => {}
                    Some(old) => *old = new,
                    None => self.messages.push(new),
                }
            }
            "ACTIVITY_DELTA" => {
                let applied = match self.message(&id) {
                    Some(message) => {
                        let mut content = message["content"].clone();
                        patch(&mut content, &event["patch"]).map(|()| message["content"] = content)
                    }
                    None => Err(format!("there is no activity {id}")),
                };
                if let Err(why) = applied {
                    step.warn("bad_patch", format!("Failed to apply activity patch: {why}"));
                }
            }
            _ => {}
        }
    }

    /// Takes the full set of messages of the agent. A message keeps its place,
    /// and one that the set leaves out goes away. Activities and thoughts stay,
    /// because most agents do not know them, unless the set has one of its own.
    fn snapshot(&mut self, messages: &Value) {
        let messages = messages.as_array().map(Vec::as_slice).unwrap_or_default();
        let has_role = |role: &str| messages.iter().any(|m| m["role"] == role);
        self.messages.retain(|old| {
            messages.iter().any(|m| m["id"] == old["id"])
                || ["activity", "reasoning"].iter().any(|r| old["role"] == *r && !has_role(r))
        });
        for message in messages {
            match self.message(field(message, "id")) {
                Some(old) => old.clone_from(message),
                None => self.messages.push(message.clone()),
            }
        }
    }

    /// Adds a message. A message that comes again continues.
    fn start(&mut self, id: &str, role: &str, event: &Value) {
        if self.message(id).is_none() {
            let mut message = json!({ "id": id, "role": role, "content": "" });
            copy(event, &mut message, &["name", "subagentRunId"]);
            self.messages.push(message);
        }
        if let Some(message) = self.message(id) {
            merge_metadata(message, event);
        }
    }

    fn start_tool(&mut self, event: &Value) {
        let id = field(event, "toolCallId");
        if self.tool_call(id).is_some() {
            return;
        }
        let mut call = json!({
            "id": id,
            "type": "function",
            "function": { "name": event["toolCallName"], "arguments": "" },
        });
        merge_metadata(&mut call, event);
        let parent = event["parentMessageId"].as_str().unwrap_or(id).to_owned();
        if self.message(&parent).is_none() {
            let mut message = json!({ "id": parent, "role": "assistant" });
            copy(event, &mut message, &["subagentRunId"]);
            self.messages.push(message);
        }
        if let Some(message) = self.message(&parent) {
            match message.get_mut("toolCalls").and_then(Value::as_array_mut) {
                Some(calls) => calls.push(call),
                None => message["toolCalls"] = json!([call]),
            }
        }
    }

    fn tool_result(&mut self, id: &str, event: &Value, step: &mut Step) {
        let mut message = json!({
            "id": id,
            "role": "tool",
            "toolCallId": event["toolCallId"],
            "content": event["content"],
        });
        copy(event, &mut message, &["error", "subagentRunId", "metadata"]);
        if event["error"] == "" {
            let why = "TOOL_CALL_RESULT has an empty error, which an agent must not send";
            step.warn("empty_error", why.to_owned());
        }
        match self.message(id) {
            Some(old) => *old = message,
            None => self.messages.push(message),
        }
    }
}

fn copy(from: &Value, to: &mut Value, names: &[&str]) {
    for name in names {
        if let Some(value) = from.get(*name) {
            to[*name] = value.clone();
        }
    }
}

fn append(holder: &mut Value, name: &str, delta: &str) {
    match holder.get_mut(name) {
        Some(Value::String(text)) => text.push_str(delta),
        _ => holder[name] = json!(delta),
    }
}

/// The last value of each key wins. The merge does not go deeper.
fn merge_metadata(holder: &mut Value, event: &Value) {
    let Some(new) = event["metadata"].as_object() else { return };
    let mut all = holder["metadata"].as_object().cloned().unwrap_or_else(Map::new);
    all.extend(new.clone());
    holder["metadata"] = all.into();
}

fn patch(target: &mut Value, operations: &Value) -> Result<(), String> {
    let operations: json_patch::Patch =
        serde_json::from_value(operations.clone()).map_err(|e| e.to_string())?;
    json_patch::patch(target, &operations).map_err(|e| e.to_string())
}
