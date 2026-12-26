use actl_core::{Protocol, Result, Stability};
use serde_json::{Value, json};

use crate::args::{Format, ProtocolsArgs};
use crate::output;
use crate::registry::PROTOCOLS;

pub fn run(args: &ProtocolsArgs) -> Result<u8> {
    let list = PROTOCOLS.iter().map(|p| {
        if args.checks {
            checks(*p)
        } else if args.faults {
            faults(*p)
        } else {
            versions(*p)
        }
    });
    if args.format == Format::Json {
        let items: Vec<Value> = list.map(|(value, _)| value).collect();
        output::json(json!({ "protocols": items }));
    } else {
        for (_, lines) in list {
            output::line(&lines.join("\n"));
        }
    }
    Ok(0)
}

type Listed = (Value, Vec<String>);

fn versions(protocol: &dyn Protocol) -> Listed {
    let mut lines = Vec::new();
    let mut values = Vec::new();
    for version in protocol.versions() {
        let mark = |s: Stability| match s {
            Stability::Stable => "",
            Stability::Preview => " (preview)",
            Stability::Legacy => " (legacy)",
        };
        let transports: Vec<String> = version
            .transports
            .iter()
            .map(|(t, stability)| format!("{}{}", t.as_str(), mark(*stability)))
            .collect();
        lines.push(format!(
            "{:<5} {:<16} {:<50} schema {}",
            protocol.id(),
            format!("{}{}", version.id, mark(version.stability)),
            transports.join(", "),
            version.source
        ));
        values.push(json!({
            "version": version.id,
            "stability": version.stability,
            "schema": version.source,
            "transports": version
                .transports
                .iter()
                .map(|(t, s)| json!({ "transport": t, "stability": s }))
                .collect::<Vec<_>>(),
        }));
    }
    (json!({ "protocol": protocol.id(), "versions": values }), lines)
}

fn checks(protocol: &dyn Protocol) -> Listed {
    let checks = protocol.checks();
    let lines = checks
        .iter()
        .map(|c| {
            let level = if c.level == actl_core::Level::Must { "MUST" } else { "SHOULD" };
            format!("{:<32} {level:<6} {} [{}]", c.id, c.rule, c.versions.join(", "))
        })
        .collect();
    let values: Vec<Value> = checks
        .iter()
        .map(|c| {
            json!({
                "id": c.id,
                "level": c.level,
                "rule": c.rule,
                "section": c.section,
                "versions": c.versions,
                "transports": c.transports,
                "prompts": c.prompts,
            })
        })
        .collect();
    (json!({ "protocol": protocol.id(), "checks": values }), lines)
}

fn faults(protocol: &dyn Protocol) -> Listed {
    let faults = protocol.faults();
    let lines = faults
        .iter()
        .map(|f| {
            let versions = f.versions.join(", ");
            format!("{:<5} {:<24} {} [{versions}]", protocol.id(), f.id, f.title)
        })
        .collect();
    (json!({ "protocol": protocol.id(), "faults": faults }), lines)
}
