//! Where the agent is, and how to sign in.

use std::path::PathBuf;

use crate::error::{Error, Result};
use crate::protocol::Transport;

/// A value that `Debug` does not show.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("***")
    }
}

#[derive(Debug, Clone)]
pub enum Address {
    Command { program: String, args: Vec<String>, env: Vec<(String, String)>, cwd: Option<PathBuf> },
    Url(String),
}

#[derive(Debug, Clone)]
pub struct Target {
    pub address: Address,
    pub bearer: Option<Secret>,
    pub headers: Vec<(String, Secret)>,
}

impl Target {
    pub fn url(url: impl Into<String>) -> Self {
        Self { address: Address::Url(url.into()), bearer: None, headers: Vec::new() }
    }

    pub fn command(program: impl Into<String>, args: Vec<String>) -> Self {
        let address =
            Address::Command { program: program.into(), args, env: Vec::new(), cwd: None };
        Self { address, bearer: None, headers: Vec::new() }
    }

    pub fn with_bearer(mut self, token: impl Into<String>) -> Self {
        self.bearer = Some(Secret::new(token));
        self
    }

    /// The transport that the address selects.
    pub fn transport(&self) -> Result<Transport> {
        let Address::Url(url) = &self.address else { return Ok(Transport::Stdio) };
        match url.split_once("://").map(|(scheme, _)| scheme.to_ascii_lowercase()).as_deref() {
            Some("ws" | "wss") => Ok(Transport::WebSocket),
            Some("http" | "https") => Ok(Transport::Http),
            _ => Err(Error::usage("bad_url", format!("`{url}` is not a URL that actl can open"))
                .hint("Use a URL that starts with ws, wss, http or https.")),
        }
    }

    pub fn as_url(&self) -> Result<&str> {
        match &self.address {
            Address::Url(url) => Ok(url),
            Address::Command { .. } => {
                Err(Error::usage("needs_url", "this transport needs --url, not a command"))
            }
        }
    }

    /// Each secret of the target, for the trace to hide.
    pub fn secrets(&self) -> impl Iterator<Item = &Secret> {
        self.bearer.iter().chain(self.headers.iter().map(|(_, value)| value))
    }
}
