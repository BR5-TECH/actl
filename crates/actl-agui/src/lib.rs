//! AG-UI: versions 1.0 and 1.1, and the shapes from before 1.0, over HTTP with
//! server-sent events.

mod checks;
mod client;
mod mock;
mod pipeline;
mod schema;

use actl_core::protocol::select_version;
use actl_core::{
    Agent, Check, ClientOptions, Fault, MockOptions, Protocol, Result, Stability, Target, Trace,
    Transport, VersionInfo, async_trait,
};

const TRANSPORTS: &[(Transport, Stability)] = &[(Transport::Http, Stability::Stable)];

/// The versions from before the protocol had a specification.
pub const LEGACY: &str = "0.x";

const VERSIONS: &[VersionInfo] = &[
    VersionInfo {
        id: "1.1",
        stability: Stability::Preview,
        transports: TRANSPORTS,
        source: "draft at a1a30759",
    },
    VersionInfo {
        id: "1.0",
        stability: Stability::Stable,
        transports: TRANSPORTS,
        source: "1.0 at a1a30759",
    },
    VersionInfo {
        id: LEGACY,
        stability: Stability::Legacy,
        transports: TRANSPORTS,
        source: "1.0 at a1a30759, with the retired shapes",
    },
];

pub struct AgUi;

#[async_trait]
impl Protocol for AgUi {
    fn id(&self) -> &'static str {
        "agui"
    }

    fn title(&self) -> &'static str {
        "AG-UI"
    }

    fn versions(&self) -> &'static [VersionInfo] {
        VERSIONS
    }

    fn mock_path(&self) -> &'static str {
        "/agent"
    }

    async fn connect(
        &self,
        target: &Target,
        options: &ClientOptions,
        trace: Trace,
    ) -> Result<Box<dyn Agent>> {
        let version = select_version(self, options.version.as_deref(), target.transport()?)?;
        Ok(Box::new(client::AgUiAgent::new(target, options, version.id, trace)?))
    }

    async fn version_for(
        &self,
        target: &Target,
        options: &ClientOptions,
    ) -> Result<&'static VersionInfo> {
        select_version(self, options.version.as_deref(), target.transport()?)
    }

    async fn find_agent(&self, target: &Target) -> Result<()> {
        checks::find_agent(target).await
    }

    fn ignored(&self, options: &ClientOptions) -> Vec<&'static str> {
        let has_host = options.read_files || options.write_files || options.run_commands;
        let flags = [
            ("--set", !options.settings.is_empty()),
            ("--binding", options.binding.is_some()),
            ("--allow", has_host),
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
}
