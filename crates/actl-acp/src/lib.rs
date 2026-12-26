//! The Agent Client Protocol: versions 1 and 2, over stdio, WebSocket and
//! streamable HTTP.

mod checks;
mod client;
mod dialect;
mod host;
mod http_link;
mod mock;
mod schema;
mod v1;
mod v2;

use actl_core::duplex::Duplex;
use actl_core::protocol::select_version;
use actl_core::{
    Agent, Check, ClientOptions, Fault, MockOptions, Protocol, Result, Stability, Target, Trace,
    Transport, VersionInfo, async_trait,
};

/// The remote transports come from a proposal that is not a part of the
/// protocol yet: `docs/rfds/streamable-http-websocket-transport.mdx`.
const TRANSPORTS: &[(Transport, Stability)] = &[
    (Transport::Stdio, Stability::Stable),
    (Transport::WebSocket, Stability::Preview),
    (Transport::Http, Stability::Preview),
];

const VERSIONS: &[VersionInfo] = &[
    VersionInfo {
        id: "2",
        stability: Stability::Preview,
        transports: TRANSPORTS,
        source: "schema-v2.0.0-beta.9",
    },
    VersionInfo {
        id: "1",
        stability: Stability::Stable,
        transports: TRANSPORTS,
        source: "schema-v1.39.1",
    },
];

pub struct Acp;

#[async_trait]
impl Protocol for Acp {
    fn id(&self) -> &'static str {
        "acp"
    }

    fn title(&self) -> &'static str {
        "ACP"
    }

    fn versions(&self) -> &'static [VersionInfo] {
        VERSIONS
    }

    fn mock_path(&self) -> &'static str {
        "/acp"
    }

    async fn connect(
        &self,
        target: &Target,
        options: &ClientOptions,
        trace: Trace,
    ) -> Result<Box<dyn Agent>> {
        let version = select_version(self, options.version.as_deref(), target.transport()?)?;
        let link = open_link(target, trace).await?;
        Ok(Box::new(client::AcpAgent::start(link, version, options).await?))
    }

    async fn version_for(
        &self,
        target: &Target,
        options: &ClientOptions,
    ) -> Result<&'static VersionInfo> {
        select_version(self, options.version.as_deref(), target.transport()?)
    }

    fn ignored(&self, options: &ClientOptions) -> Vec<&'static str> {
        let has_host = options.read_files || options.write_files || options.run_commands;
        let flags = [
            ("--binding", options.binding.is_some()),
            ("--tools", !options.tools.is_empty()),
            ("--state", options.state.is_some()),
            // Version 2 has no files and no commands of the client.
            ("--allow", has_host && options.version.as_deref() == Some("2")),
        ];
        flags.into_iter().filter_map(|(flag, is_set)| is_set.then_some(flag)).collect()
    }

    fn checks(&self) -> Vec<Check> {
        checks::all()
    }

    fn faults(&self) -> &'static [Fault] {
        mock::FAULTS
    }

    fn mock_app(&self, options: MockOptions, _base: &str) -> Result<axum::Router> {
        Ok(mock::app(options))
    }

    async fn mock_stdio(&self, options: MockOptions, link: Duplex) -> Result<()> {
        mock::serve_stdio(options, link).await
    }
}

/// Opens the transport that the target selects. The link carries one JSON-RPC
/// message at a time, on each transport.
pub async fn open_link(target: &Target, trace: Trace) -> Result<Duplex> {
    match target.transport()? {
        Transport::Stdio => actl_core::stdio::spawn(target, trace),
        Transport::WebSocket => Ok(actl_core::websocket::connect(target, trace).await?.0),
        Transport::Http => http_link::connect(target, trace),
    }
}
