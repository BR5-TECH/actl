use actl_core::mock::Script;
use actl_core::server::MockServer;
use actl_core::{Error, MockOptions, Result, Secret, Transport};
use serde_json::{Map, json};

use crate::args::MockArgs;
use crate::{output, registry};

pub async fn run(args: MockArgs) -> Result<u8> {
    let protocol = registry::find(&args.protocol)?;
    let script = match &args.script {
        None => Script::default(),
        Some(path) => {
            let text = std::fs::read_to_string(path).map_err(|e| {
                Error::usage("no_script", format!("cannot read {}: {e}", path.display()))
            })?;
            Script::parse(&text)?
        }
    };
    let fault = match &args.fault {
        None => None,
        Some(id) => {
            let known = protocol.faults().iter().find(|f| f.id == id);
            Some(known.map(|f| f.id).ok_or_else(|| {
                Error::usage("unknown_fault", format!("{} has no fault `{id}`", protocol.title()))
                    .hint("Use `actl protocols --faults` to list the ids.")
            })?)
        }
    };
    for version in &args.protocol_version {
        if !protocol.versions().iter().any(|v| v.id == version) {
            return Err(Error::usage(
                "unsupported_version",
                format!("{} has no version {version}", protocol.title()),
            ));
        }
    }
    let bearer = match &args.bearer_env {
        None => None,
        Some(name) => Some(Secret::new(std::env::var(name).map_err(|_| {
            Error::usage("no_variable", format!("the environment variable `{name}` is not set"))
        })?)),
    };
    let options = MockOptions { versions: args.protocol_version, script, fault, bearer };
    if args.stdio {
        protocol.mock_stdio(options, actl_core::stdio::own_streams()).await?;
        return Ok(0);
    }
    let loopback = args.listen.parse::<std::net::SocketAddr>().is_ok_and(|a| a.ip().is_loopback());
    if !loopback {
        return Err(Error::usage(
            "bad_address",
            format!("`{}` is not a loopback address with a port", args.listen),
        )
        .hint("For example 127.0.0.1:0, where port 0 selects a free one."));
    }
    let mut server = MockServer::start(protocol, options, &args.listen).await?;
    // One JSON line, so a script can read the port that the system selected.
    let mut urls = Map::new();
    for transport in [Transport::Http, Transport::WebSocket] {
        if protocol.versions().iter().any(|v| v.has(transport)) {
            urls.insert(transport.as_str().into(), json!(server.url(transport)));
        }
    }
    output::json(json!({ "protocol": protocol.id(), "urls": urls }));
    tokio::select! {
        () = server.wait() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
    Ok(0)
}
