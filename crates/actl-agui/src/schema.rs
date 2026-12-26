//! The official schema, and the removal of what it does not describe.
//!
//! A reader must survive a field, an event or a union member that is new, and
//! must fail on a known field with a wrong value. [`prune`] removes the first
//! kind, and the schema validation after it finds the second kind.

use std::sync::LazyLock;

use actl_core::schema::SchemaSet;
use serde_json::Value;

struct Version {
    root: Value,
    set: SchemaSet,
}

fn load(text: &str) -> Version {
    let root: Value = serde_json::from_str(text).expect("a schema file is JSON");
    Version { set: SchemaSet::from_value(root.clone()), root }
}

static V1_0: LazyLock<Version> =
    LazyLock::new(|| load(include_str!("../../../schemas/agui/v1.0/schema.json")));
static V1_1: LazyLock<Version> =
    LazyLock::new(|| load(include_str!("../../../schemas/agui/v1.1/schema.json")));

fn version(id: &str) -> &'static Version {
    if id == "1.1" { &V1_1 } else { &V1_0 }
}

/// The definition of an event type. `TEXT_MESSAGE_START` has the definition
/// `TextMessageStartEvent`.
pub fn definition_of(id: &str, event_type: &str) -> Option<String> {
    let known = version(id).root["$defs"]["EventType"]["enum"].as_array()?;
    if !known.iter().any(|name| name == event_type) {
        return None;
    }
    let mut name: String = event_type
        .split('_')
        .map(|word| {
            let (first, rest) = word.split_at(word.len().min(1));
            first.to_owned() + &rest.to_ascii_lowercase()
        })
        .collect();
    name.push_str("Event");
    version(id).set.has(&name).then_some(name)
}

/// The problems of a value as it is. A field that is new is a problem here.
pub fn problems(id: &str, name: &str, value: &Value) -> Vec<String> {
    version(id).set.problems(name, value)
}

/// What [`prune`] did.
#[derive(Debug, PartialEq, Eq)]
pub struct Pruned {
    /// The paths that are gone.
    pub removed: Vec<String>,
    /// False where a required field has a value that is new, so the whole value
    /// has no meaning for this version.
    pub is_known: bool,
}

/// Removes what the version does not describe.
pub fn prune(id: &str, name: &str, value: &mut Value) -> Pruned {
    let version = version(id);
    let mut pruner = Pruner { root: &version.root, removed: Vec::new() };
    let is_known = pruner.walk(&version.root["$defs"][name], value, "");
    Pruned { removed: pruner.removed, is_known }
}

struct Pruner<'a> {
    root: &'a Value,
    removed: Vec<String>,
}

/// False where the value itself has a form that the version does not know.
type Known = bool;

impl<'a> Pruner<'a> {
    fn resolve(&self, mut node: &'a Value) -> &'a Value {
        while let Some(name) = node["$ref"].as_str().and_then(|r| r.strip_prefix("#/$defs/")) {
            node = &self.root["$defs"][name];
        }
        node
    }

    fn walk(&mut self, node: &'a Value, value: &mut Value, path: &str) -> Known {
        let node = self.resolve(node);
        if let Some(options) = node["oneOf"].as_array() {
            return self.walk_union(options, value, path);
        }
        if let (Some(names), Value::String(text)) = (node["enum"].as_array(), &*value) {
            return names.iter().any(|name| name == text);
        }
        match value {
            Value::Object(_) => self.walk_object(node, value, path),
            Value::Array(items) => {
                let Some(form) = node.get("items") else { return true };
                let mut index = 0;
                items.retain_mut(|item| {
                    let place = format!("{path}/{index}");
                    index += 1;
                    let known = self.walk(form, item, &place);
                    if !known {
                        self.removed.push(place);
                    }
                    known
                });
                true
            }
            _ => true,
        }
    }

    /// Finds the option by its fixed field, for example `type` or `role`. An
    /// option with no such field is found by the kind of its JSON value.
    fn walk_union(&mut self, options: &'a [Value], value: &mut Value, path: &str) -> Known {
        let options: Vec<&'a Value> = options.iter().map(|o| self.resolve(o)).collect();
        if !value.is_object() {
            let kind = if value.is_array() { "array" } else { "string" };
            if let Some(option) = options.iter().find(|o| o["type"] == kind) {
                return self.walk(option, value, path);
            }
            // The validation reports the wrong kind.
            return true;
        }
        let tag = ["type", "role", "op"]
            .into_iter()
            .find(|tag| options.iter().all(|o| !o["properties"][*tag]["const"].is_null()));
        let Some(tag) = tag else { return true };
        let Some(name) = value[tag].as_str() else { return true };
        match options.iter().find(|o| o["properties"][tag]["const"] == name) {
            Some(option) => self.walk(option, value, path),
            None => false,
        }
    }

    fn walk_object(&mut self, node: &'a Value, value: &mut Value, path: &str) -> Known {
        let mut forms = Vec::new();
        self.collect(node, &mut forms);
        let is_closed = node["unevaluatedProperties"] == false;
        let required = |name: &str| {
            forms
                .iter()
                .any(|f| f["required"].as_array().is_some_and(|r| r.iter().any(|n| n == name)))
        };
        let Value::Object(map) = value else { return true };
        let mut known = true;
        map.retain(|name, field| {
            let place = format!("{path}/{name}");
            let form = forms.iter().map(|f| &f["properties"][name]).find(|f| !f.is_null());
            let Some(form) = form else {
                if is_closed {
                    self.removed.push(place);
                }
                return !is_closed;
            };
            if self.walk(form, field, &place) {
                return true;
            }
            if required(name) {
                // Without this field the object has no meaning, so it goes too.
                known = false;
                return true;
            }
            self.removed.push(place);
            false
        });
        known
    }

    /// An object with all the objects that it extends.
    fn collect(&self, node: &'a Value, into: &mut Vec<&'a Value>) {
        let node = self.resolve(node);
        into.push(node);
        for part in node["allOf"].as_array().into_iter().flatten() {
            self.collect(part, into);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn what_is_new_goes_away_and_the_rest_stays() {
        let source = |kind: &str| json!({ "type": kind, "value": "x", "mimeType": "a/b" });
        let mut event = json!({
            "type": "TOOL_CALL_RESULT", "messageId": "m", "toolCallId": "t", "new": 1,
            "metadata": { "open": { "stays": true } },
            "content": [
                { "type": "text", "text": "a", "new": 1 },
                { "type": "image", "source": source("future") },
                { "type": "image", "source": source("data") },
            ],
        });
        let removed = prune("1.0", "ToolCallResultEvent", &mut event);
        assert_eq!(removed.removed, ["/new", "/content/0/new", "/content/1"]);
        assert_eq!(event["content"].as_array().unwrap().len(), 2);
        assert_eq!(event["metadata"]["open"]["stays"], true);
        assert!(problems("1.0", "ToolCallResultEvent", &event).is_empty());
    }

    #[test]
    fn a_wrong_value_stays_for_the_validation() {
        let mut event = json!({ "type": "TEXT_MESSAGE_CONTENT", "messageId": "m", "delta": 7 });
        assert!(prune("1.0", "TextMessageContentEvent", &mut event).removed.is_empty());
        assert_eq!(problems("1.0", "TextMessageContentEvent", &event).len(), 1);
    }

    #[test]
    fn each_version_knows_its_own_fields() {
        let event = json!({
            "type": "TOOL_CALL_RESULT", "messageId": "m", "toolCallId": "t", "content": "",
            "error": "offline",
        });
        let removed = |id| prune(id, "ToolCallResultEvent", &mut event.clone()).removed;
        assert_eq!(removed("1.0"), ["/error"]);
        assert!(removed("1.1").is_empty());
    }

    #[test]
    fn a_value_that_is_new_takes_the_smallest_holder_with_it() {
        let message = |role: &str| json!({ "id": role, "role": role, "content": "x" });
        let cases = [
            (
                "TextMessageStartEvent",
                json!({ "type": "TEXT_MESSAGE_START", "messageId": "m", "role": "narrator" }),
                &["/role"][..],
                true,
            ),
            (
                "ReasoningEncryptedValueEvent",
                json!({ "type": "REASONING_ENCRYPTED_VALUE", "subtype": "future", "entityId": "e",
                        "encryptedValue": "x" }),
                &[],
                false,
            ),
            (
                "MessagesSnapshotEvent",
                json!({ "type": "MESSAGES_SNAPSHOT",
                        "messages": [message("user"), message("future"), message("system")] }),
                &["/messages/1"],
                true,
            ),
        ];
        for (name, mut event, removed, is_known) in cases {
            let pruned = prune("1.0", name, &mut event);
            assert_eq!(pruned.removed, removed, "{name}");
            assert_eq!(pruned.is_known, is_known, "{name}");
        }
        // A number is no union member at all, so it is wrong and not new.
        let mut event = json!({ "type": "TOOL_CALL_RESULT", "messageId": "m", "toolCallId": "t",
                                "content": 7 });
        assert!(prune("1.0", "ToolCallResultEvent", &mut event).is_known);
        assert_eq!(problems("1.0", "ToolCallResultEvent", &event).len(), 1);
    }

    #[test]
    fn each_event_type_has_a_definition() {
        let types = V1_1.root["$defs"]["EventType"]["enum"].as_array().unwrap();
        for name in types.iter().filter_map(Value::as_str) {
            assert!(definition_of("1.1", name).is_some(), "{name}");
            assert!(definition_of("1.0", name).is_some(), "{name}");
        }
        assert_eq!(definition_of("1.0", "FUTURE_EVENT"), None);
        assert_eq!(definition_of("1.0", "BASE"), None);
    }
}
