use std::path::Path;

use actl_core::{Error, Result, Transport};

use crate::args::{BridgeArgs, Format};
use crate::setup::{self, Profile};

/// Moves messages between the standard streams and a remote agent. It changes
/// no message.
pub async fn run(args: BridgeArgs) -> Result<u8> {
    let profile = Profile { protocol: Some(args.protocol.clone()), ..Profile::default() };
    let setup = setup::build(&profile, &args.agent, &[], Path::new("."))?;
    if setup.protocol.id() != "acp" {
        return Err(Error::usage(
            "unsupported_transport",
            format!("{} has no stdio transport to bridge", setup.protocol.title()),
        ));
    }
    if setup.target.transport()? == Transport::Stdio {
        return Err(Error::usage("needs_url", "a bridge needs --url or --connect-file"));
    }
    let trace = setup::trace(&args.agent, &setup.target, Format::Text)?;
    let remote = actl_acp::open_link(&setup.target, trace).await?;
    actl_core::stdio::join(actl_core::stdio::own_streams(), remote, setup.timeout).await?;
    Ok(0)
}
