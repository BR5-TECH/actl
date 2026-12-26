//! What differs between the versions of ACP, for the client.

use std::collections::HashMap;
use std::path::Path;

use actl_core::{ClientOptions, Event, Outcome, QuestionOption, Result, ToolStatus};
use serde_json::Value;

/// How the agent answered `session/prompt`.
pub enum PromptAnswer {
    /// The answer is the end of the turn.
    Ended(Outcome, Option<String>),
    /// The agent took the prompt. The end comes as an update.
    Accepted,
}

pub trait Dialect: Send + Sync {
    /// The number in `initialize`.
    fn number(&self) -> u64;

    fn initialize(&self, options: &ClientOptions) -> Value;

    fn new_session(&self, cwd: &Path) -> Value;

    /// The method and the parameters that continue a session.
    fn continue_session(
        &self,
        about: &Value,
        id: &str,
        cwd: &Path,
    ) -> Result<(&'static str, Value)>;

    /// True where the agent has `session/close`.
    fn can_close(&self, about: &Value) -> bool;

    /// The parameters of `session/set_config_option`. `known` is the list of
    /// options that the agent sent.
    fn set_option(&self, session: &str, name: &str, value: &str, known: &Value) -> Value;

    fn prompt_answer(&self, result: &Value) -> PromptAnswer;

    /// Maps the `update` of a `session/update`.
    fn update(&self, update: &Value, state: &mut TurnState) -> Vec<Event>;

    /// The text of a `session/request_permission`.
    fn question(&self, params: &Value) -> String;
}

/// What the client remembers inside one turn.
#[derive(Default)]
pub struct TurnState {
    pub tools: HashMap<String, ToolStatus>,
    /// The text of each message, for a message that comes again as a whole.
    pub messages: HashMap<String, String>,
    /// Counts the breaks in the text of an agent that sends no message ids.
    pub segment: usize,
    /// True where the agent said that it works.
    pub active: bool,
}

pub fn text(value: &Value, name: &str) -> Option<String> {
    value[name].as_str().map(str::to_owned)
}

/// The text of one content block, or a short name for another type.
pub fn block_text(block: &Value) -> String {
    match block["type"].as_str() {
        Some("text") => block["text"].as_str().unwrap_or_default().to_owned(),
        Some("resource_link") => block["uri"].as_str().unwrap_or_default().to_owned(),
        Some(other) => format!("[{other}]"),
        None => String::new(),
    }
}

/// An embedded resource in a message is what the other protocols call an
/// artifact.
pub fn resource(block: &Value) -> Option<Event> {
    if block["type"] != "resource" {
        return None;
    }
    let resource = &block["resource"];
    let uri = text(resource, "uri").unwrap_or_default();
    let name = uri.rsplit('/').next().filter(|n| !n.is_empty()).map(str::to_owned);
    Some(Event::Artifact {
        id: uri,
        name,
        append: false,
        text: text(resource, "text").unwrap_or_default(),
        data: None,
    })
}

pub fn tool_status(value: &Value) -> Option<ToolStatus> {
    Some(match value.as_str()? {
        "completed" => ToolStatus::Done,
        "failed" | "cancelled" => ToolStatus::Failed,
        _ => ToolStatus::Running,
    })
}

/// Maps a tool call. Both versions use the same fields.
pub fn tool(update: &Value, state: &mut TurnState) -> Event {
    let id = text(update, "toolCallId").unwrap_or_default();
    let known = state.tools.get(&id).copied();
    let status = tool_status(&update["status"]).or(known).unwrap_or(ToolStatus::Running);
    state.tools.insert(id.clone(), status);
    let present = |name: &str| update.get(name).filter(|v| !v.is_null()).cloned();
    let content = update["content"].as_array().filter(|c| !c.is_empty()).map(|items| {
        items.iter().map(|item| block_text(&item["content"])).collect::<Vec<_>>().join("\n")
    });
    let error = (status == ToolStatus::Failed).then(|| content.clone()).flatten();
    Event::Tool {
        id,
        name: text(update, "name").or_else(|| text(update, "title")),
        status,
        input: present("rawInput"),
        output: present("rawOutput").or_else(|| content.map(Value::from)),
        error,
    }
}

pub fn other(update: &Value) -> Event {
    let name = text(update, "sessionUpdate").unwrap_or_default();
    Event::Other { name, value: update.clone() }
}

/// The reasons that both versions have. Another one is a warning.
pub const STOP_REASONS: [&str; 6] =
    ["end_turn", "cancelled", "max_tokens", "max_turn_requests", "refusal", "error"];

pub fn stop_reason(reason: Option<&str>) -> (Outcome, Option<String>) {
    let outcome = match reason {
        Some("end_turn") => Outcome::Completed,
        Some("cancelled") => Outcome::Cancelled,
        Some("max_tokens" | "max_turn_requests") => Outcome::Limit,
        Some("refusal") => Outcome::Refused,
        Some("error") => Outcome::Failed,
        // A reason of a later version still means that the work ended.
        _ => Outcome::Completed,
    };
    (outcome, reason.map(str::to_owned))
}

pub fn options(params: &Value) -> Vec<QuestionOption> {
    let items = params["options"].as_array().map(Vec::as_slice).unwrap_or_default();
    items
        .iter()
        .map(|item| QuestionOption {
            id: text(item, "optionId").unwrap_or_default(),
            name: text(item, "name").unwrap_or_default(),
            kind: text(item, "kind"),
        })
        .collect()
}
