//! The neutral events of a turn. Each protocol crate maps its messages to them,
//! so an output format, a scenario and a mock script are the same for all.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// How a turn ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Completed,
    Cancelled,
    Failed,
    /// The agent refused to do the work.
    Refused,
    /// A token limit or a request limit stopped the turn.
    Limit,
    /// The turn stopped to wait for the user. The next prompt answers it.
    NeedsInput,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
            Self::Refused => "refused",
            Self::Limit => "limit",
            Self::NeedsInput => "needs_input",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    Running,
    Done,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestionKind {
    /// The agent asks to be allowed to do something. It waits in the turn.
    Permission,
    /// The agent asks for text or data. The turn ends, or waits for a form.
    Input,
    /// The agent asks for a sign-in that `actl` does not do.
    Auth,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionOption {
    pub id: String,
    pub name: String,
    /// The class that the protocol gives, for example `allow_once`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    /// The agent began to work on the prompt.
    Started,
    Text {
        id: String,
        delta: String,
    },
    Thought {
        id: String,
        delta: String,
    },
    /// The first report of a tool call, or a change of it. An absent field did
    /// not change.
    Tool {
        id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        status: ToolStatus,
        #[serde(skip_serializing_if = "Option::is_none")]
        input: Option<Value>,
        #[serde(skip_serializing_if = "Option::is_none")]
        output: Option<Value>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    Question {
        id: String,
        kind: QuestionKind,
        text: String,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        options: Vec<QuestionOption>,
        /// What `actl` answered, where the answer belongs to the same turn.
        #[serde(skip_serializing_if = "Option::is_none")]
        answer: Option<String>,
    },
    Artifact {
        id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        /// True where the content continues an artifact with the same id.
        append: bool,
        text: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        data: Option<Value>,
    },
    /// The full shared state after a change.
    State {
        value: Value,
    },
    /// Something that the protocol allows but that a developer should see.
    Warning {
        code: &'static str,
        message: String,
    },
    /// A message with no neutral meaning.
    Other {
        name: String,
        value: Value,
    },
    Ended {
        outcome: Outcome,
        #[serde(skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
}

impl Event {
    pub fn warning(code: &'static str, message: impl Into<String>) -> Self {
        Self::Warning { code, message: message.into() }
    }

    pub fn ended(outcome: Outcome, detail: Option<String>) -> Self {
        Self::Ended { outcome, detail }
    }
}
