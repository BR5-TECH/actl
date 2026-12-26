//! The interface that each protocol crate implements.

use std::path::PathBuf;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::answer::AnswerPolicy;
use crate::check::Check;
use crate::duplex::Duplex;
use crate::error::{Error, Result};
use crate::event::Event;
use crate::mock::Script;
use crate::target::{Secret, Target};
use crate::trace::Trace;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Transport {
    Stdio,
    WebSocket,
    Http,
}

impl Transport {
    pub const ALL: [Self; 3] = [Self::Stdio, Self::WebSocket, Self::Http];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stdio => "stdio",
            Self::WebSocket => "websocket",
            Self::Http => "http",
        }
    }
}

/// How settled a version or a transport is, in the words of its authors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Stability {
    Stable,
    /// It can still change. `actl` uses it only on request.
    Preview,
    /// A newer version replaced it.
    Legacy,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct VersionInfo {
    pub id: &'static str,
    pub stability: Stability,
    pub transports: &'static [(Transport, Stability)],
    /// The tag or the commit that the schema file comes from.
    pub source: &'static str,
}

impl VersionInfo {
    pub fn has(&self, transport: Transport) -> bool {
        self.transports.iter().any(|(t, _)| *t == transport)
    }
}

/// A tool that the client offers to the agent, with a fixed result.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrontendTool {
    pub name: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parameters: Option<Value>,
    /// What the client answers. Without it, the call stays open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ClientOptions {
    /// The version to ask for. The default is the newest stable one.
    pub version: Option<String>,
    /// The folder of the session, where the protocol has one.
    pub cwd: PathBuf,
    pub read_files: bool,
    pub write_files: bool,
    pub run_commands: bool,
    /// `jsonrpc` or `rest`, for a protocol with more than one HTTP binding.
    pub binding: Option<String>,
    /// Other hosts that can get the credentials of the target, where the agent
    /// names an address on another host.
    pub trusted_hosts: Vec<String>,
    pub tools: Vec<FrontendTool>,
    /// Settings of the session, as `name=value`.
    pub settings: Vec<(String, String)>,
    /// The first shared state, for a protocol that has one.
    pub state: Option<Value>,
}

/// What a turn needs besides its prompt.
pub struct TurnControl<'a> {
    pub on_event: &'a mut (dyn FnMut(Event) + Send),
    pub answers: &'a AnswerPolicy,
    /// When it fires, the session sends the cancel message of its protocol and
    /// continues to read until the turn ends.
    pub cancel: CancellationToken,
}

impl TurnControl<'_> {
    pub fn emit(&mut self, event: Event) {
        (self.on_event)(event);
    }
}

/// One open connection to an agent.
#[async_trait]
pub trait Agent: Send {
    /// The version that both sides agreed on.
    fn version(&self) -> &str;

    /// What the agent says about itself: its card, or its capabilities.
    fn about(&self) -> &Value;

    /// The address that the client selected, where the agent offers several.
    fn address(&self) -> Option<String> {
        None
    }

    /// Opens a session, or continues `session`.
    async fn open(&mut self, session: Option<&str>) -> Result<()>;

    /// The id to continue the session with. It is absent while the agent gave
    /// none, which can be until the first turn.
    fn session(&self) -> Option<String>;

    /// Sends one prompt and reads until the turn ends. The last event is
    /// [`Event::Ended`]. An error means that the turn has no end.
    async fn prompt(&mut self, text: &str, control: &mut TurnControl<'_>) -> Result<()>;

    /// Sends one raw call and returns its result.
    async fn call(&mut self, method: &str, params: Value) -> Result<Value>;

    async fn close(&mut self) -> Result<()>;
}

/// A rule that a mock agent can break on purpose, to prove a check.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Fault {
    pub id: &'static str,
    pub title: &'static str,
    /// The checks that must find it, and no other.
    pub fails: &'static [&'static str],
    pub versions: &'static [&'static str],
    /// The transports where the fault shows. Empty means all.
    pub transports: &'static [Transport],
}

#[derive(Debug, Clone, Default)]
pub struct MockOptions {
    /// The versions that the mock accepts. Empty means all.
    pub versions: Vec<String>,
    pub script: Script,
    pub fault: Option<&'static str>,
    pub bearer: Option<Secret>,
}

impl MockOptions {
    pub fn has_fault(&self, id: &str) -> bool {
        self.fault == Some(id)
    }

    pub fn accepts(&self, version: &str) -> bool {
        self.versions.is_empty() || self.versions.iter().any(|v| v == version)
    }
}

#[async_trait]
pub trait Protocol: Send + Sync {
    /// The name on the command line.
    fn id(&self) -> &'static str;
    fn title(&self) -> &'static str;
    /// The newest version comes first.
    fn versions(&self) -> &'static [VersionInfo];
    /// The path that a mock server answers on.
    fn mock_path(&self) -> &'static str;

    async fn connect(
        &self,
        target: &Target,
        options: &ClientOptions,
        trace: Trace,
    ) -> Result<Box<dyn Agent>>;

    /// The version that a connection would use. A protocol where the agent
    /// publishes its versions asks the agent, where the user names none.
    async fn version_for(
        &self,
        target: &Target,
        options: &ClientOptions,
    ) -> Result<&'static VersionInfo>;

    /// Fails where nothing at the target can be an agent. A protocol that opens
    /// a connection finds that out by itself.
    async fn find_agent(&self, _target: &Target) -> Result<()> {
        Ok(())
    }

    /// The flags that the user gave and that this protocol does not have.
    fn ignored(&self, _options: &ClientOptions) -> Vec<&'static str> {
        Vec::new()
    }

    fn checks(&self) -> Vec<Check>;
    fn faults(&self) -> &'static [Fault];

    /// The mock agent as an HTTP application. `base` is its own address.
    fn mock_app(&self, options: MockOptions, base: &str) -> Result<axum::Router>;

    /// The mock agent on one stdio connection.
    async fn mock_stdio(&self, _options: MockOptions, _link: Duplex) -> Result<()> {
        Err(Error::usage("unsupported_transport", format!("{} has no stdio", self.title())))
    }
}

/// Finds the version to use and tests that it has the transport of the target.
pub fn select_version(
    protocol: &dyn Protocol,
    wanted: Option<&str>,
    transport: Transport,
) -> Result<&'static VersionInfo> {
    let versions = protocol.versions();
    let list = |items: Vec<&str>| items.join(", ");
    let found = match wanted {
        Some(id) => versions.iter().find(|v| v.id == id).ok_or_else(|| {
            let known = list(versions.iter().map(|v| v.id).collect());
            Error::usage("unsupported_version", format!("{} has no version {id}", protocol.title()))
                .hint(format!("Known versions: {known}."))
        })?,
        None => versions
            .iter()
            .find(|v| v.stability == Stability::Stable)
            .expect("each protocol has a stable version"),
    };
    if found.has(transport) {
        return Ok(found);
    }
    let valid = list(found.transports.iter().map(|(t, _)| t.as_str()).collect());
    Err(Error::usage(
        "unsupported_transport",
        format!("{} {} has no {} transport", protocol.title(), found.id, transport.as_str()),
    )
    .hint(format!("Valid transports: {valid}.")))
}
