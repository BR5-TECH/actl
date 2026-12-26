//! The Agent2Agent protocol: versions 0.3 and 1.0, over JSON-RPC and REST.

mod card;
mod channel;
mod checks;
mod client;
mod codec;
mod mock;
mod schema;

use actl_core::protocol::select_version;
use actl_core::{
    Agent, Check, ClientOptions, Fault, MockOptions, Protocol, Result, Stability, Target, Trace,
    Transport, VersionInfo, async_trait,
};

const TRANSPORTS: &[(Transport, Stability)] = &[(Transport::Http, Stability::Stable)];

const VERSIONS: &[VersionInfo] = &[
    VersionInfo {
        id: "1.0",
        stability: Stability::Stable,
        transports: TRANSPORTS,
        source: "v1.0.1 (a2a-tck 5e6f37c2)",
    },
    VersionInfo {
        id: "0.3",
        stability: Stability::Legacy,
        transports: TRANSPORTS,
        source: "v0.3.0",
    },
];

pub struct A2a;

#[async_trait]
impl Protocol for A2a {
    fn id(&self) -> &'static str {
        "a2a"
    }

    fn title(&self) -> &'static str {
        "A2A"
    }

    fn versions(&self) -> &'static [VersionInfo] {
        VERSIONS
    }

    fn mock_path(&self) -> &'static str {
        ""
    }

    async fn connect(
        &self,
        target: &Target,
        options: &ClientOptions,
        trace: Trace,
    ) -> Result<Box<dyn Agent>> {
        let version = select_version(self, options.version.as_deref(), target.transport()?)?;
        Ok(Box::new(client::A2aAgent::connect(target, options, version.id, trace).await?))
    }

    /// The card lists the versions of the agent.
    async fn version_for(
        &self,
        target: &Target,
        options: &ClientOptions,
    ) -> Result<&'static VersionInfo> {
        let mut version = options.version.clone();
        if version.is_none() {
            target.transport()?;
            let agent = self.connect(target, options, Trace::default()).await?;
            version = Some(agent.version().to_owned());
        }
        select_version(self, version.as_deref(), target.transport()?)
    }

    fn ignored(&self, options: &ClientOptions) -> Vec<&'static str> {
        let has_host = options.read_files || options.write_files || options.run_commands;
        let flags = [
            ("--set", !options.settings.is_empty()),
            ("--tools", !options.tools.is_empty()),
            ("--state", options.state.is_some()),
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

    fn mock_app(&self, options: MockOptions, base: &str) -> Result<axum::Router> {
        Ok(mock::app(options, base))
    }
}
