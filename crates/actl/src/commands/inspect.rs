use actl_core::Result;
use serde_json::json;

use super::{connect, limit, no_more};
use crate::args::{Format, InspectArgs};
use crate::{output, setup};

pub async fn run(args: InspectArgs) -> Result<u8> {
    let (setup, rest) = setup::from_words(&args.words, &args.agent, &args.command)?;
    no_more(rest)?;
    let trace = setup::trace(&args.agent, &setup.target, args.format)?;
    let mut agent = connect(&setup, trace).await?;
    let transport = setup.target.transport()?;
    match args.format {
        Format::Json => output::json(json!({
            "protocol": setup.protocol.id(),
            "version": agent.version(),
            "transport": transport,
            "address": agent.address(),
            "about": agent.about(),
        })),
        Format::Text | Format::Quiet => {
            if args.format == Format::Text {
                output::line(&format!(
                    "{} {} over {}",
                    setup.protocol.title(),
                    agent.version(),
                    transport.as_str()
                ));
                if let Some(address) = agent.address() {
                    output::line(&format!("selected {address}"));
                }
            }
            let about = serde_json::to_string_pretty(agent.about()).expect("the value is JSON");
            output::line(&about);
        }
        Format::Wire => {}
    }
    let _ = limit(setup.timeout, agent.close()).await;
    Ok(0)
}
