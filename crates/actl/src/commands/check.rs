use actl_core::check::{Selection, run_checks};
use actl_core::{CheckContext, CheckResult, Level, Result, Status};
use serde_json::json;

use super::{limit, listen_for_interrupt, no_more};
use crate::args::{CheckArgs, Format, LevelArg, ReportFormat};
use crate::junit::{self, Case, CaseResult};
use crate::output::{self, short};
use crate::setup;

pub async fn run(args: CheckArgs) -> Result<u8> {
    let (mut setup, rest) = setup::from_words(&args.words, &args.agent, &args.command)?;
    no_more(rest)?;
    let transport = setup.target.transport()?;
    let version = setup.protocol.version_for(&setup.target, &setup.options);
    let version = limit(setup.timeout, version).await?;
    setup.options.version = Some(version.id.to_owned());
    let context = CheckContext::new(
        setup.protocol,
        &setup.target,
        &setup.options,
        version,
        &args.prompt,
        setup.timeout,
        !args.no_prompt,
    )?
    .with_trace(setup::trace(&args.agent, &setup.target, Format::Text)?)
    .with_interrupt(listen_for_interrupt());
    let min_level = (args.level == LevelArg::Must).then_some(Level::Must);
    let selection = Selection { min_level, only: args.only };
    let text = args.format == ReportFormat::Text;
    let suite = format!("{} {} over {}", setup.protocol.title(), version.id, transport.as_str());
    if text {
        output::line(&format!("{suite}, schema {}", version.source));
    }
    let results = run_checks(&context, &selection, |result| {
        if text {
            show(result);
        }
    })
    .await?;
    // Without a turn, no message of the agent shows that it speaks the protocol.
    if args.no_prompt && setup.protocol.id() == "agui" {
        eprintln!("warning: without a prompt, nothing shows that an AG-UI agent answers here");
    }
    let count = |status| results.iter().filter(|r| r.status == status).count();
    let (passed, failed) = (count(Status::Pass), count(Status::Fail));
    let skipped = count(Status::Skip);
    match args.format {
        ReportFormat::Text => {
            output::line(&format!("{passed} passed, {failed} failed, {skipped} skipped"));
        }
        ReportFormat::Json => output::json(json!({
            "protocol": setup.protocol.id(),
            "version": version.id,
            "schema": version.source,
            "transport": transport,
            "passed": failed == 0,
            "checks": results,
        })),
        ReportFormat::Junit => {
            output::print(&junit::render(&suite, &results.iter().map(case).collect::<Vec<_>>()));
        }
    }
    Ok(if failed == 0 { 0 } else { output::NOT_AS_EXPECTED })
}

fn show(result: &CheckResult) {
    let why = result.why.as_deref().unwrap_or_default();
    match result.status {
        Status::Pass => output::line(&format!("PASS {}", result.id)),
        Status::Skip => output::line(&format!("SKIP {} ({why})", result.id)),
        Status::Fail => {
            let level = if result.level == Level::Must { "MUST" } else { "SHOULD" };
            output::line(&format!("FAIL {} [{level}]", result.id));
            output::line(&format!("     rule: {}", result.rule));
            output::line(&format!("     why:  {}", short(why)));
            if let Some(seen) = &result.seen {
                output::line(&format!("     seen: {}", short(&seen.to_string())));
            }
            output::line(&format!("     see:  {}", result.section));
        }
    }
}

fn case(result: &CheckResult) -> Case {
    let why = result.why.clone().unwrap_or_default();
    Case {
        name: result.id.to_owned(),
        seconds: 0.0,
        result: match result.status {
            Status::Pass => CaseResult::Pass,
            Status::Fail => CaseResult::Fail(format!("{} {why}", result.rule)),
            Status::Skip => CaseResult::Skip(why),
        },
    }
}
