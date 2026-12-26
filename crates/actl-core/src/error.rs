//! One error type with a stable code and a hint that names the next step.

use serde::Serialize;
use serde_json::Value;

pub type Result<T> = std::result::Result<T, Error>;

/// The class of an error. It selects the exit code of the program.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// The command line or a file of the user is wrong.
    Usage,
    /// The agent answered with an error of its protocol.
    Agent,
    /// The agent sent something that its protocol does not allow.
    Protocol,
    /// The agent cannot be reached, or the connection was lost.
    Transport,
    Timeout,
    Interrupted,
}

#[derive(Debug, Clone, Serialize)]
pub struct Error {
    pub kind: Kind,
    /// A stable identifier, for example `unreachable`.
    pub code: &'static str,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// The error code of the protocol, where the agent sent one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rpc_code: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl Error {
    pub fn new(kind: Kind, code: &'static str, message: impl Into<String>) -> Self {
        Self { kind, code, message: message.into(), hint: None, rpc_code: None, data: None }
    }

    pub fn usage(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(Kind::Usage, code, message)
    }

    pub fn protocol(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(Kind::Protocol, code, message)
    }

    pub fn transport(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(Kind::Transport, code, message)
    }

    pub fn timeout(message: impl Into<String>) -> Self {
        Self::new(Kind::Timeout, "timeout", message)
            .hint("Use --timeout to wait longer, and --trace to see the last message.")
    }

    /// The user stopped the command.
    pub fn interrupted() -> Self {
        Self::new(Kind::Interrupted, "interrupted", "the user stopped the command")
    }

    pub fn closed() -> Self {
        Self::transport("connection_closed", "the agent closed the connection")
            .hint("Use --trace to see the last message and the standard error of the agent.")
    }

    /// Makes an error from the `error` member of a JSON-RPC answer.
    pub fn rpc(method: &str, error: &Value) -> Self {
        let message = error["message"].as_str().unwrap_or("no message");
        let code = error["code"].as_i64();
        let shown = code.map_or_else(|| "no code".to_owned(), |c| c.to_string());
        Self {
            rpc_code: code,
            data: error.get("data").cloned(),
            ..Self::new(Kind::Agent, "agent_error", format!("{method}: {message} ({shown})"))
        }
    }

    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    pub fn data(mut self, data: Value) -> Self {
        self.data = Some(data);
        self
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for Error {}
