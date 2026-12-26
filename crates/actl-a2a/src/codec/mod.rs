//! The versions of A2A on the wire.
//!
//! The rest of this crate works with the JSON of version 1.0. A codec turns it
//! into the JSON of its version, and back.

mod v0_3;
mod v1_0;

use reqwest::Method;
use serde_json::Value;

pub use v0_3::V0_3;
pub use v1_0::V1_0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Op {
    SendMessage,
    SendStreamingMessage,
    GetTask,
    ListTasks,
    CancelTask,
    SubscribeToTask,
    ListPushConfigs,
    GetExtendedCard,
}

impl Op {
    pub const ALL: [Self; 8] = [
        Self::SendMessage,
        Self::SendStreamingMessage,
        Self::GetTask,
        Self::ListTasks,
        Self::CancelTask,
        Self::SubscribeToTask,
        Self::ListPushConfigs,
        Self::GetExtendedCard,
    ];

    pub fn streams(self) -> bool {
        matches!(self, Self::SendStreamingMessage | Self::SubscribeToTask)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Binding {
    JsonRpc,
    Rest,
}

impl Binding {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::JsonRpc => "jsonrpc",
            Self::Rest => "rest",
        }
    }

    /// The name in an agent card.
    pub fn card_name(self) -> &'static str {
        match self {
            Self::JsonRpc => "JSONRPC",
            Self::Rest => "HTTP+JSON",
        }
    }
}

/// One address of an agent, from its card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interface {
    pub binding: String,
    pub version: String,
    pub url: String,
    pub tenant: Option<String>,
}

pub trait Codec: Send + Sync {
    /// The version as `Major.Minor`.
    fn version(&self) -> &'static str;

    /// The name of a JSON-RPC method. It is absent where the version has none.
    fn method(&self, op: Op) -> Option<&'static str>;

    /// The start of each REST path.
    fn rest_prefix(&self) -> &'static str;

    /// The addresses of a card that speak this version.
    fn interfaces(&self, card: &Value) -> Vec<Interface>;

    /// Turns a message into the form of this version.
    fn message_out(&self, message: &Value, binding: Binding) -> Value;
    fn message_in(&self, message: &Value, binding: Binding) -> Value;

    /// Turns the result of an operation, or one event of a stream.
    fn result_out(&self, op: Op, result: &Value, binding: Binding) -> Value;
    fn result_in(&self, op: Op, result: &Value, binding: Binding) -> Value;
}

pub fn codec(version: &str) -> Box<dyn Codec> {
    if version == "0.3" { Box::new(V0_3) } else { Box::new(V1_0) }
}

/// The verb and the path of a REST call, after the prefix.
pub fn rest_route(op: Op, id: &str) -> (Method, String) {
    let id = escape(id);
    match op {
        Op::SendMessage => (Method::POST, "/message:send".into()),
        Op::SendStreamingMessage => (Method::POST, "/message:stream".into()),
        Op::GetTask => (Method::GET, format!("/tasks/{id}")),
        Op::ListTasks => (Method::GET, "/tasks".into()),
        Op::CancelTask => (Method::POST, format!("/tasks/{id}:cancel")),
        // The protobuf file is the source of the protocol, and it says GET.
        Op::SubscribeToTask => (Method::GET, format!("/tasks/{id}:subscribe")),
        Op::ListPushConfigs => (Method::GET, format!("/tasks/{id}/pushNotificationConfigs")),
        Op::GetExtendedCard => (Method::GET, "/extendedAgentCard".into()),
    }
}

/// Escapes one part of a path, or one value of a query.
pub fn escape(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(byte.into());
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// `1.0.1` and `1.0` are the same version.
pub fn major_minor(version: &str) -> String {
    version.split('.').take(2).collect::<Vec<_>>().join(".")
}

/// True where the task does nothing more until the client sends something.
pub fn is_settled(state: &str) -> bool {
    is_terminal(state) || matches!(state, "TASK_STATE_INPUT_REQUIRED" | "TASK_STATE_AUTH_REQUIRED")
}

pub fn is_terminal(state: &str) -> bool {
    matches!(
        state,
        "TASK_STATE_COMPLETED"
            | "TASK_STATE_FAILED"
            | "TASK_STATE_CANCELED"
            | "TASK_STATE_REJECTED"
    )
}

/// Maps the field `name` of `value` with `map`, where it exists.
fn change(value: &mut Value, name: &str, map: impl Fn(&Value) -> Value) {
    if let Some(field) = value.get_mut(name)
        && !field.is_null()
    {
        *field = map(field);
    }
}

/// Maps each entry of the list `name`.
fn change_each(value: &mut Value, name: &str, map: impl Fn(&Value) -> Value) {
    if let Some(items) = value.get_mut(name).and_then(Value::as_array_mut) {
        items.iter_mut().for_each(|item| *item = map(item));
    }
}

/// Gives the field `from` the name `to`.
fn rename(value: &mut Value, from: &str, to: &str) {
    if let Some(map) = value.as_object_mut()
        && let Some(field) = map.shift_remove(from)
    {
        map.insert(to.to_owned(), field);
    }
}

#[cfg(test)]
mod tests;
