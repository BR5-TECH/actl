//! Validation of A2A objects.
//!
//! The JSON schema of version 1.0 comes from a protobuf file, so it does not
//! know which fields are required. It also allows the snake_case names that the
//! specification forbids. This module adds both rules.

use std::sync::LazyLock;

use actl_core::schema::SchemaSet;
use serde_json::{Map, Value, json};

static V0_3: LazyLock<SchemaSet> =
    LazyLock::new(|| SchemaSet::new(include_str!("../../../schemas/a2a/v0.3/schema.json")));
static V1_0: LazyLock<SchemaSet> = LazyLock::new(|| {
    let text = include_str!("../../../schemas/a2a/v1.0/schema.json");
    SchemaSet::from_value(prepare(&serde_json::from_str(text).expect("a schema file is JSON")))
});

/// The fields that `specification/a2a.proto` marks as REQUIRED.
const REQUIRED: &[(&str, &[&str])] = &[
    ("Task", &["id", "status"]),
    ("TaskStatus", &["state"]),
    ("Message", &["messageId", "role", "parts"]),
    ("Artifact", &["artifactId", "parts"]),
    ("TaskStatusUpdateEvent", &["taskId", "contextId", "status"]),
    ("TaskArtifactUpdateEvent", &["taskId", "contextId", "artifact"]),
    ("ListTasksResponse", &["tasks", "nextPageToken", "pageSize", "totalSize"]),
    ("AgentInterface", &["url", "protocolBinding", "protocolVersion"]),
    ("AgentProvider", &["url", "organization"]),
    ("AgentSkill", &["id", "name", "description", "tags"]),
    (
        "AgentCard",
        &[
            "name",
            "description",
            "supportedInterfaces",
            "version",
            "capabilities",
            "defaultInputModes",
            "defaultOutputModes",
            "skills",
        ],
    ),
];

pub fn set(version: &str) -> &'static SchemaSet {
    if version == "0.3" { &V0_3 } else { &V1_0 }
}

/// `Task Status` is the title of the definition that others call
/// `lf.a2a.v1.TaskStatus.jsonschema.json`.
fn prepare(root: &Value) -> Value {
    let mut definitions = Map::new();
    for (title, definition) in
        root["$defs"].as_object().or(root["definitions"].as_object()).into_iter().flatten()
    {
        let name = title.replace(' ', "");
        let mut definition = definition.clone();
        clean(&mut definition);
        if let Some((_, fields)) = REQUIRED.iter().find(|(n, _)| *n == name) {
            definition["required"] = json!(fields);
        }
        only_names(&mut definition);
        definitions.insert(name, definition);
    }
    json!({ "$schema": "https://json-schema.org/draft/2020-12/schema", "$defs": definitions })
}

/// Protobuf JSON can hold the number of an enum value. A2A allows only its name.
fn only_names(definition: &mut Value) {
    for field in ["/properties/state/anyOf", "/properties/role/anyOf"] {
        if let Some(Value::Array(forms)) = definition.pointer_mut(field) {
            // The first form is each string, and the second one lists the names.
            forms.retain(|form| form.get("enum").is_some());
        }
    }
}

fn clean(value: &mut Value) {
    match value {
        Value::Object(map) => {
            map.shift_remove("$schema");
            map.shift_remove("$id");
            // These are the snake_case names.
            map.shift_remove("patternProperties");
            // A later version can add a field, which a reader must ignore.
            if map.get("additionalProperties") == Some(&Value::Bool(false)) {
                map.shift_remove("additionalProperties");
            }
            if let Some(Value::String(link)) = map.get_mut("$ref") {
                let name = link.trim_end_matches(".jsonschema.json").rsplit('.').next();
                *link = format!("#/$defs/{}", name.unwrap_or_default());
            }
            map.values_mut().for_each(clean);
        }
        Value::Array(items) => items.iter_mut().for_each(clean),
        _ => {}
    }
}

/// The first problem of the object `name`, for example `Task`.
pub fn problem(version: &str, name: &str, value: &Value) -> Option<String> {
    set(version).problems(name, value).into_iter().next()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rules_of_version_1_0_are_strict_and_open() {
        let task = json!({ "id": "t", "status": { "state": "TASK_STATE_WORKING" }, "future": 1 });
        assert_eq!(problem("1.0", "Task", &task), None);
        for bad in [
            json!({ "status": { "state": "TASK_STATE_WORKING" } }),
            json!({ "id": "t", "status": { "state": "working" } }),
            json!({ "id": "t", "status": { "state": 2 } }),
            json!({ "id": "t", "status": {} }),
            json!({ "id": "t", "status": { "state": "TASK_STATE_WORKING" },
                    "history": [{ "messageId": "m", "role": "user", "parts": [] }] }),
            json!({ "id": "t", "status": { "state": "TASK_STATE_WORKING" },
                    "artifacts": [{ "artifact_id": "a", "parts": [] }] }),
        ] {
            assert!(problem("1.0", "Task", &bad).is_some(), "{bad}");
        }
    }

    #[test]
    fn version_0_3_validates_too() {
        let task = json!({
            "kind": "task", "id": "t", "contextId": "c", "status": { "state": "working" },
        });
        assert_eq!(problem("0.3", "Task", &task), None);
        assert!(problem("0.3", "Task", &json!({ "kind": "task", "id": "t" })).is_some());
    }
}
