//! Version 0.3. On JSON-RPC each object names its `kind`. On REST the objects
//! have the JSON form of the protobuf file of that version.

use serde_json::{Map, Value, json};

use super::v1_0::listed;
use super::{Binding, Codec, Interface, Op, change, change_each, is_settled, major_minor, rename};

pub struct V0_3;

impl Codec for V0_3 {
    fn version(&self) -> &'static str {
        "0.3"
    }

    fn method(&self, op: Op) -> Option<&'static str> {
        Some(match op {
            Op::SendMessage => "message/send",
            Op::SendStreamingMessage => "message/stream",
            Op::GetTask => "tasks/get",
            Op::ListTasks => return None,
            Op::CancelTask => "tasks/cancel",
            Op::SubscribeToTask => "tasks/resubscribe",
            Op::ListPushConfigs => "tasks/pushNotificationConfig/list",
            Op::GetExtendedCard => "agent/getAuthenticatedExtendedCard",
        })
    }

    fn rest_prefix(&self) -> &'static str {
        "/v1"
    }

    fn interfaces(&self, card: &Value) -> Vec<Interface> {
        let mut found: Vec<Interface> =
            listed(card).filter(|i| major_minor(&i.version) == "0.3").collect();
        let version = card["protocolVersion"].as_str().unwrap_or_default();
        let Some(url) = card["url"].as_str().filter(|_| major_minor(version) == "0.3") else {
            return found;
        };
        let mut add = |url: &str, binding: &str| {
            let new = Interface {
                binding: binding.to_owned(),
                version: version.to_owned(),
                url: url.to_owned(),
                tenant: None,
            };
            if !found.iter().any(|i| i.binding == new.binding && i.url == new.url) {
                found.push(new);
            }
        };
        add(url, card["preferredTransport"].as_str().unwrap_or("JSONRPC"));
        let more = card["additionalInterfaces"].as_array().map(Vec::as_slice).unwrap_or_default();
        for item in more {
            if let (Some(url), Some(transport)) = (item["url"].as_str(), item["transport"].as_str())
            {
                add(url, transport);
            }
        }
        found
    }

    fn message_out(&self, message: &Value, binding: Binding) -> Value {
        let mut out = message.clone();
        change_each(&mut out, "parts", |p| part_out(p, binding));
        if binding == Binding::Rest {
            rename(&mut out, "parts", "content");
            return out;
        }
        change(&mut out, "role", |r| json!(if r == "ROLE_USER" { "user" } else { "agent" }));
        with_kind("message", out)
    }

    fn message_in(&self, message: &Value, binding: Binding) -> Value {
        let mut value = message.clone();
        if binding == Binding::Rest {
            rename(&mut value, "content", "parts");
        } else {
            drop_kind(&mut value);
            change(&mut value, "role", |r| {
                json!(if r == "user" { "ROLE_USER" } else { "ROLE_AGENT" })
            });
        }
        change_each(&mut value, "parts", part_in);
        value
    }

    fn result_out(&self, op: Op, result: &Value, binding: Binding) -> Value {
        match op {
            Op::GetTask | Op::CancelTask => return self.task_out(result, binding),
            Op::ListTasks | Op::ListPushConfigs | Op::GetExtendedCard => return result.clone(),
            _ => {}
        }
        let Some((name, inner)) = result.as_object().and_then(|m| m.iter().next()) else {
            return result.clone();
        };
        let out = match name.as_str() {
            "message" => self.message_out(inner, binding),
            "task" => self.task_out(inner, binding),
            "statusUpdate" => {
                let state = inner["status"]["state"].as_str().unwrap_or_default();
                let mut out = inner.clone();
                out["final"] = json!(is_settled(state));
                change(&mut out, "status", |s| self.status_out(s, binding));
                if binding == Binding::Rest { out } else { with_kind("status-update", out) }
            }
            "artifactUpdate" => {
                let mut out = inner.clone();
                change(&mut out, "artifact", |a| artifact_out(a, binding));
                if binding == Binding::Rest { out } else { with_kind("artifact-update", out) }
            }
            _ => return result.clone(),
        };
        if binding == Binding::Rest { json!({ name.as_str(): out }) } else { out }
    }

    fn result_in(&self, op: Op, result: &Value, binding: Binding) -> Value {
        match op {
            Op::GetTask | Op::CancelTask => return self.task_in(result, binding),
            Op::ListTasks | Op::ListPushConfigs | Op::GetExtendedCard => return result.clone(),
            _ => {}
        }
        let (name, inner) = if binding == Binding::Rest {
            match result.as_object().and_then(|m| m.iter().next()) {
                // Some servers use the name of the protobuf field here.
                Some((name, inner)) if name == "msg" => ("message", inner),
                Some((name, inner)) => (name.as_str(), inner),
                None => return result.clone(),
            }
        } else {
            let name = match result["kind"].as_str() {
                Some("message") => "message",
                Some("task") => "task",
                Some("status-update") => "statusUpdate",
                Some("artifact-update") => "artifactUpdate",
                _ => return result.clone(),
            };
            (name, result)
        };
        let value = match name {
            "message" => self.message_in(inner, binding),
            "task" => self.task_in(inner, binding),
            _ => {
                let mut value = inner.clone();
                drop_kind(&mut value);
                change(&mut value, "status", |s| self.status_in(s, binding));
                change(&mut value, "artifact", artifact_in);
                value
            }
        };
        json!({ name: value })
    }
}

impl V0_3 {
    fn status_out(&self, status: &Value, binding: Binding) -> Value {
        let mut out = status.clone();
        change(&mut out, "message", |m| self.message_out(m, binding));
        if binding == Binding::JsonRpc {
            change(&mut out, "state", |s| json!(old_state(s.as_str().unwrap_or_default())));
        }
        out
    }

    fn status_in(&self, status: &Value, binding: Binding) -> Value {
        let mut value = status.clone();
        rename(&mut value, "update", "message");
        change(&mut value, "message", |m| self.message_in(m, binding));
        if binding == Binding::JsonRpc {
            change(&mut value, "state", |s| json!(new_state(s.as_str().unwrap_or_default())));
        }
        // The first draft of the protobuf file spelled this state differently.
        change(&mut value, "state", |s| {
            if s == "TASK_STATE_CANCELLED" { json!("TASK_STATE_CANCELED") } else { s.clone() }
        });
        value
    }

    fn task_out(&self, task: &Value, binding: Binding) -> Value {
        let mut out = task.clone();
        change(&mut out, "status", |s| self.status_out(s, binding));
        change_each(&mut out, "history", |m| self.message_out(m, binding));
        change_each(&mut out, "artifacts", |a| artifact_out(a, binding));
        if binding == Binding::Rest { out } else { with_kind("task", out) }
    }

    fn task_in(&self, task: &Value, binding: Binding) -> Value {
        let mut value = task.clone();
        drop_kind(&mut value);
        change(&mut value, "status", |s| self.status_in(s, binding));
        change_each(&mut value, "history", |m| self.message_in(m, binding));
        change_each(&mut value, "artifacts", artifact_in);
        value
    }
}

fn with_kind(kind: &str, value: Value) -> Value {
    let mut out = Map::new();
    out.insert("kind".into(), json!(kind));
    if let Value::Object(fields) = value {
        out.extend(fields);
    }
    out.into()
}

fn drop_kind(value: &mut Value) {
    if let Some(map) = value.as_object_mut() {
        map.shift_remove("kind");
    }
}

/// `TASK_STATE_INPUT_REQUIRED` was `input-required`.
fn old_state(state: &str) -> String {
    state.trim_start_matches("TASK_STATE_").to_ascii_lowercase().replace('_', "-")
}

fn new_state(state: &str) -> String {
    format!("TASK_STATE_{}", state.to_ascii_uppercase().replace('-', "_"))
}

fn artifact_out(artifact: &Value, binding: Binding) -> Value {
    let mut out = artifact.clone();
    change_each(&mut out, "parts", |p| part_out(p, binding));
    out
}

fn artifact_in(artifact: &Value) -> Value {
    let mut value = artifact.clone();
    change_each(&mut value, "parts", part_in);
    value
}

fn part_out(part: &Value, binding: Binding) -> Value {
    let is_rest = binding == Binding::Rest;
    let mut out = if let Some(text) = part.get("text") {
        json!({ "kind": "text", "text": text })
    } else if let Some(data) = part.get("data") {
        // This version allows only an object here.
        let object = if data.is_object() { data.clone() } else { json!({ "value": data }) };
        json!({ "kind": "data", "data": if is_rest { json!({ "data": object }) } else { object } })
    } else {
        let mut file = Map::new();
        let names = if is_rest {
            [("url", "fileWithUri"), ("raw", "fileWithBytes")]
        } else {
            [("url", "uri"), ("raw", "bytes")]
        };
        for (from, to) in names.into_iter().chain([("mediaType", "mimeType"), ("filename", "name")])
        {
            if let Some(field) = part.get(from) {
                file.insert(to.to_owned(), field.clone());
            }
        }
        json!({ "kind": "file", "file": file })
    };
    if is_rest {
        drop_kind(&mut out);
    }
    if let Some(metadata) = part.get("metadata") {
        out["metadata"] = metadata.clone();
    }
    out
}

fn part_in(part: &Value) -> Value {
    let mut value = if let Some(text) = part.get("text") {
        json!({ "text": text })
    } else if let Some(data) = part.get("data") {
        let is_wrapped = part.get("kind").is_none() && data["data"].is_object();
        json!({ "data": if is_wrapped { &data["data"] } else { data } })
    } else if let Some(file) = part.get("file") {
        let mut out = json!({});
        for (from, to) in [
            ("uri", "url"),
            ("fileWithUri", "url"),
            ("bytes", "raw"),
            ("fileWithBytes", "raw"),
            ("mimeType", "mediaType"),
            ("name", "filename"),
        ] {
            if let Some(field) = file.get(from) {
                out[to] = field.clone();
            }
        }
        out
    } else {
        return part.clone();
    };
    if let Some(metadata) = part.get("metadata") {
        value["metadata"] = metadata.clone();
    }
    value
}
