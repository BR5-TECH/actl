use std::path::Path;

use actl_core::scenario::{self, Scenario, ScenarioReport, StepReport};
use actl_core::{Error, Result};
use serde::Serialize;

use super::{connect, limit};
use crate::args::{Format, ReportFormat, TestArgs};
use crate::junit::{self, Case, CaseResult};
use crate::output::{self, short};
use crate::setup::{self, Profile};

#[derive(Serialize)]
#[serde(untagged)]
enum Ran {
    Report(ScenarioReport),
    /// The scenario did not start.
    Stopped {
        name: String,
        passed: bool,
        error: Error,
    },
}

impl Ran {
    fn passed(&self) -> bool {
        matches!(self, Self::Report(report) if report.passed)
    }
}

pub async fn run(args: TestArgs) -> Result<u8> {
    // Each file is read first, so a mistake shows before an agent works.
    let scenarios = args
        .files
        .iter()
        .map(|path| Scenario::load(path).map(|s| (path.as_path(), s)))
        .collect::<Result<Vec<_>>>()?;
    let mut ran = Vec::new();
    for (path, scenario) in &scenarios {
        let name = scenario.name.clone().unwrap_or_default();
        let result = match run_one(path, scenario, &args).await {
            // A mistake of the user is no failure of the agent.
            Err(error) if output::exit_code(&error) == 2 => return Err(error),
            Err(error) => Ran::Stopped { name, passed: false, error },
            Ok(report) => Ran::Report(report),
        };
        if args.format == ReportFormat::Text {
            show(&result);
        }
        ran.push(result);
    }
    let passed = ran.iter().filter(|r| r.passed()).count();
    match args.format {
        ReportFormat::Text => output::line(&format!("{passed} of {} passed", ran.len())),
        ReportFormat::Json => output::json(serde_json::json!({
            "passed": passed == ran.len(),
            "scenarios": ran,
        })),
        ReportFormat::Junit => output::print(&junit::render("actl test", &cases(&ran))),
    }
    Ok(if passed == ran.len() { 0 } else { output::NOT_AS_EXPECTED })
}

async fn run_one(path: &Path, scenario: &Scenario, args: &TestArgs) -> Result<ScenarioReport> {
    let base = path.parent().unwrap_or(Path::new("."));
    let mut profile = match &args.on {
        Some(word) => setup::split_words(std::slice::from_ref(word), &args.agent)?.0,
        None => Profile::default(),
    };
    if profile.protocol.is_none() {
        profile.protocol.clone_from(&scenario.protocol);
    }
    let base = if profile.target.is_empty() {
        profile.target = scenario.target.clone();
        base
    } else {
        args.agent.config.parent().unwrap_or(Path::new("."))
    };
    let mut setup = setup::build(&profile, &args.agent, &args.command, base)?;
    scenario.apply(&mut setup.options, path.parent().unwrap_or(Path::new(".")));
    let trace = setup::trace(&args.agent, &setup.target, Format::Text)?;
    let mut agent = connect(&setup, trace.clone()).await?;
    let result =
        scenario::run(scenario, &mut *agent, &trace, setup.timeout, &mut |_: &StepReport| {}).await;
    let _ = limit(setup.timeout, agent.close()).await;
    result
}

fn show(ran: &Ran) {
    match ran {
        Ran::Stopped { name, error, .. } => {
            output::line(&format!("FAIL {name}"));
            output::line(&format!("  {} [{}]", error.message, error.code));
        }
        Ran::Report(report) => {
            let word = if report.passed { "PASS" } else { "FAIL" };
            let time: u128 = report.steps.iter().map(|s| s.duration_ms).sum();
            let count = report.steps.len();
            output::line(&format!("{word} {} ({count} steps, {time} ms)", report.name));
            for step in report.steps.iter().filter(|s| !s.failures.is_empty()) {
                output::line(&format!("  step {}: {}", step.step, short(&step.title)));
                for failure in &step.failures {
                    output::line(&format!("    {failure}"));
                }
            }
        }
    }
}

fn cases(ran: &[Ran]) -> Vec<Case> {
    let mut cases = Vec::new();
    for scenario in ran {
        match scenario {
            Ran::Stopped { name, error, .. } => cases.push(Case {
                name: name.clone(),
                seconds: 0.0,
                result: CaseResult::Fail(error.message.clone()),
            }),
            Ran::Report(report) => cases.extend(report.steps.iter().map(|step| {
                Case {
                    name: format!("{} / step {}: {}", report.name, step.step, short(&step.title)),
                    seconds: std::time::Duration::from_millis(
                        u64::try_from(step.duration_ms).unwrap_or(u64::MAX),
                    )
                    .as_secs_f64(),
                    result: if step.failures.is_empty() {
                        CaseResult::Pass
                    } else {
                        CaseResult::Fail(step.failures.join("\n"))
                    },
                }
            })),
        }
    }
    cases
}
