use std::path::Path;

use actl_core::scenario::{self, Allow, Scenario, ScenarioReport, SessionConfig};
use actl_core::{Error, Result};
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use super::{connect, limit, listen_for_interrupt};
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
    let mut is_wrong_use = false;
    let interrupt = listen_for_interrupt();
    for (path, scenario) in &scenarios {
        let name = scenario.name.clone().unwrap_or_default();
        let result = match run_one(path, scenario, &args, &interrupt).await {
            Err(error) => {
                // A mistake of the user is no failure of the agent.
                is_wrong_use |= output::exit_code(&error) == output::WRONG_USE;
                Ran::Stopped { name, passed: false, error }
            }
            Ok(report) => Ran::Report(report),
        };
        if args.format == ReportFormat::Text {
            show(&result);
        }
        ran.push(result);
        if interrupt.is_cancelled() {
            break;
        }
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
    if interrupt.is_cancelled() {
        return Ok(output::INTERRUPTED);
    }
    Ok(match passed == ran.len() {
        true => 0,
        false if is_wrong_use => output::WRONG_USE,
        false => output::NOT_AS_EXPECTED,
    })
}

async fn run_one(
    path: &Path,
    scenario: &Scenario,
    args: &TestArgs,
    interrupt: &CancellationToken,
) -> Result<ScenarioReport> {
    let here = path.parent().unwrap_or(Path::new("."));
    let config = args.agent.config.parent().unwrap_or(Path::new("."));
    let mut profile = match &args.on {
        Some(word) => setup::split_words(std::slice::from_ref(word), &args.agent)?.0,
        None => Profile::default(),
    };
    // The version of the file has no meaning for another protocol.
    let is_same = profile.protocol.is_none()
        || scenario.protocol.is_none()
        || profile.protocol == scenario.protocol;
    if profile.protocol_version.is_none() && is_same {
        profile.protocol_version.clone_from(&scenario.protocol_version);
    }
    if profile.protocol.is_none() {
        profile.protocol.clone_from(&scenario.protocol);
    }
    profile.session = join(&profile.session, config, &scenario.session, here)?;
    let base = if profile.target.is_empty() {
        profile.target = scenario.target.clone();
        here
    } else {
        config
    };
    let setup = setup::build(&profile, &args.agent, &args.command, base)?;
    let trace = setup::trace(&args.agent, &setup.target, Format::Text)?;
    let mut agent = connect(&setup, trace.clone()).await?;
    let result = scenario::run(
        scenario,
        setup.session.as_deref(),
        setup.permissions,
        &mut *agent,
        &trace,
        setup.timeout,
        interrupt,
    )
    .await;
    let _ = limit(setup.timeout, agent.close()).await;
    result
}

/// The session of a profile with the changes of a test file. Each folder starts
/// at the file that names it.
fn join(
    profile: &SessionConfig,
    config: &Path,
    file: &SessionConfig,
    here: &Path,
) -> Result<SessionConfig> {
    let full = |base: &Path, cwd: &Option<String>| -> Result<Option<String>> {
        let Some(cwd) = cwd else { return Ok(None) };
        let path = std::path::absolute(base.join(cwd))
            .map_err(|e| Error::usage("bad_cwd", format!("`{cwd}` is not a folder: {e}")))?;
        Ok(Some(path.to_string_lossy().into_owned()))
    };
    let mut settings = profile.settings.clone();
    settings.extend(file.settings.clone());
    let mut tools = profile.tools.clone();
    tools.extend(file.tools.clone());
    let (old, new) = (profile.allow, file.allow);
    Ok(SessionConfig {
        id: file.id.clone().or_else(|| profile.id.clone()),
        cwd: full(here, &file.cwd)?.or(full(config, &profile.cwd)?),
        binding: file.binding.clone().or_else(|| profile.binding.clone()),
        allow: Allow {
            permissions: old.permissions || new.permissions,
            read: old.read || new.read,
            write: old.write || new.write,
            commands: old.commands || new.commands,
        },
        settings,
        tools,
        state: file.state.clone().or_else(|| profile.state.clone()),
    })
}

fn show(ran: &Ran) {
    match ran {
        Ran::Stopped { name, error, .. } => {
            output::line(&format!("FAIL {name}"));
            output::line(&format!("  {} [{}]", error.message, error.code));
            if let Some(hint) = &error.hint {
                output::line(&format!("  hint: {hint}"));
            }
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
