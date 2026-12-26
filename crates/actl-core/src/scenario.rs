//! A test file: steps against one agent, and what each step must give.

use std::path::Path;
use std::time::{Duration, Instant};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::answer::{AnswerPolicy, PermissionMode};
use crate::config::{TargetConfig, duration};
use crate::error::{Error, Result};
use crate::event::{Event, Outcome, ToolStatus};
use crate::protocol::{Agent, FrontendTool};
use crate::report::{TurnReport, run_turn};
use crate::trace::Trace;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    pub name: Option<String>,
    pub protocol: Option<String>,
    pub protocol_version: Option<String>,
    #[serde(default)]
    pub target: TargetConfig,
    #[serde(default)]
    pub session: SessionConfig,
    /// The limit of each step that has none.
    #[serde(default, deserialize_with = "duration")]
    pub timeout: Option<Duration>,
    #[serde(rename = "step")]
    pub steps: Vec<ScenarioStep>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionConfig {
    /// A session to continue.
    pub id: Option<String>,
    pub cwd: Option<String>,
    /// `jsonrpc` or `rest`, for A2A.
    pub binding: Option<String>,
    #[serde(default)]
    pub allow: Allow,
    #[serde(default)]
    pub settings: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub tools: Vec<FrontendTool>,
    pub state: Option<Value>,
}

/// What the agent may do. The default is nothing.
#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Allow {
    pub permissions: bool,
    pub read: bool,
    pub write: bool,
    pub commands: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Moment {
    Started,
    Text,
    Tool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScenarioStep {
    pub prompt: Option<String>,
    pub call: Option<Call>,
    /// Answers for the questions of the turn, in order.
    #[serde(default)]
    pub answers: Vec<String>,
    /// Cancels the turn at the first event of this kind.
    pub cancel_on: Option<Moment>,
    #[serde(default, deserialize_with = "duration")]
    pub timeout: Option<Duration>,
    #[serde(default)]
    pub expect: Vec<Expect>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Call {
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Expect {
    Outcome(Outcome),
    TextContains(String),
    TextMatches(String),
    TextLacks(String),
    ThoughtContains(String),
    ToolCalled(String),
    ToolNotCalled(String),
    ToolFailed(String),
    /// The text of a question holds this.
    Question(String),
    /// The name of an artifact.
    Artifact(String),
    ArtifactContains(String),
    State(At),
    /// The result of a `call`.
    Result(At),
    /// One message of the step, sent or received.
    Message(At),
    WarningContains(String),
    NoWarnings(bool),
    /// The step fails with this error code.
    Error(String),
    Within(String),
}

/// A value at a JSON pointer. Without `equals`, the value must exist.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct At {
    pub at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equals: Option<Value>,
}

impl At {
    fn is_in(&self, value: &Value) -> bool {
        value.pointer(&self.at).is_some_and(|found| self.equals.as_ref().is_none_or(|e| e == found))
    }

    fn describe(&self) -> String {
        match &self.equals {
            Some(value) => format!("`{}` is not {value}", self.at),
            None => format!("`{}` does not exist", self.at),
        }
    }
}

/// What one step gave.
#[derive(Debug, Clone, Serialize)]
pub struct StepReport {
    pub step: usize,
    /// The prompt or the method.
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn: Option<TurnReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Error>,
    pub failures: Vec<String>,
    pub duration_ms: u128,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScenarioReport {
    pub name: String,
    pub version: String,
    pub session: Option<String>,
    pub passed: bool,
    pub steps: Vec<StepReport>,
}

impl Scenario {
    pub fn load(path: &Path) -> Result<Self> {
        let shown = path.display();
        let text = std::fs::read_to_string(path)
            .map_err(|e| Error::usage("no_scenario", format!("cannot read {shown}: {e}")))?;
        let mut scenario = Self::parse(&text).map_err(|mut e| {
            e.message = format!("{shown}: {}", e.message);
            e
        })?;
        scenario.name.get_or_insert_with(|| {
            path.file_stem().unwrap_or_default().to_string_lossy().into_owned()
        });
        Ok(scenario)
    }

    pub fn parse(text: &str) -> Result<Self> {
        let bad = |why: String| {
            Error::usage("bad_scenario", why)
                .hint("Use `actl skill print scenarios` to see each field.")
        };
        let scenario: Self =
            toml::from_str(text).map_err(|e| bad(crate::config::toml_error(text, &e)))?;
        for (index, step) in scenario.steps.iter().enumerate() {
            let place = index + 1;
            if step.prompt.is_some() == step.call.is_some() {
                return Err(bad(format!("step {place} needs either `prompt` or `call`")));
            }
            for expect in &step.expect {
                match expect {
                    Expect::TextMatches(pattern) => {
                        Regex::new(pattern).map_err(|e| bad(format!("step {place}: {e}")))?;
                    }
                    Expect::Within(limit) => {
                        crate::config::parse_duration(limit)?;
                    }
                    Expect::State(at) | Expect::Result(at) | Expect::Message(at)
                        if !at.at.is_empty() && !at.at.starts_with('/') =>
                    {
                        return Err(bad(format!("step {place}: `{}` must start with /", at.at)));
                    }
                    _ => {}
                }
            }
        }
        Ok(scenario)
    }
}

/// Runs each step in `session`, or in a new one. A step that ends the connection
/// ends the scenario.
pub async fn run(
    scenario: &Scenario,
    session: Option<&str>,
    permissions: PermissionMode,
    agent: &mut dyn Agent,
    trace: &Trace,
    default_timeout: Duration,
    interrupt: &CancellationToken,
) -> Result<ScenarioReport> {
    agent.open(session).await?;
    let answers = AnswerPolicy::new(permissions);
    let mut steps = Vec::new();
    for (index, step) in scenario.steps.iter().enumerate() {
        let timeout = step.timeout.or(scenario.timeout).unwrap_or(default_timeout);
        let first_frame = trace.len();
        let start = Instant::now();
        let mut report = StepReport {
            step: index + 1,
            title: String::new(),
            turn: None,
            result: None,
            error: None,
            failures: Vec::new(),
            duration_ms: 0,
        };
        if let Some(prompt) = &step.prompt {
            report.title.clone_from(prompt);
            answers.prepare(step.answers.iter().cloned());
            let cancel = interrupt.child_token();
            let stop = cancel.clone();
            let mut watch = |event: &Event| {
                let reached = matches!(
                    (step.cancel_on, event),
                    (Some(Moment::Started), Event::Started)
                        | (Some(Moment::Text), Event::Text { .. })
                        | (Some(Moment::Tool), Event::Tool { .. })
                );
                if reached {
                    stop.cancel();
                }
            };
            let (turn, result) =
                run_turn(agent, prompt, &answers, cancel, timeout, &mut watch).await;
            report.turn = Some(turn);
            report.error = result.err();
            report.failures.extend(answers.take_wrong());
            let unused = answers.take_unused();
            if !unused.is_empty() {
                report.failures.push(format!("no question used the answers {unused:?}"));
            }
        } else if let Some(call) = &step.call {
            report.title.clone_from(&call.method);
            let late = || Err(Error::timeout(format!("{} did not answer", call.method)));
            let work = agent.call(&call.method, call.params.clone());
            let work = async {
                tokio::select! {
                    result = tokio::time::timeout(timeout, work) => result.unwrap_or_else(|_| late()),
                    () = interrupt.cancelled() => Err(Error::interrupted()),
                }
            };
            match work.await {
                Ok(result) => report.result = Some(result),
                Err(error) => report.error = Some(error),
            }
        }
        report.duration_ms = start.elapsed().as_millis();
        let messages: Vec<Value> =
            trace.frames()[first_frame..].iter().filter_map(|f| f.message().cloned()).collect();
        report.failures.extend(failures(step, &report, &messages));
        // After a lost connection nothing can follow. After a timeout the agent
        // can still work on the old prompt, so the file must expect that.
        let is_expected = report.failures.is_empty();
        let stop = interrupt.is_cancelled()
            || report.error.as_ref().is_some_and(|e| match e.kind {
                crate::Kind::Transport => true,
                crate::Kind::Timeout => !is_expected,
                _ => false,
            });
        let left = scenario.steps.len() - index - 1;
        if stop && left > 0 {
            let why = report.error.as_ref().map_or("the interrupt", |e| e.code);
            report.failures.push(format!("{left} more steps did not run, because of {why}"));
        }
        steps.push(report);
        if stop {
            break;
        }
    }
    let passed = steps.iter().all(|s| s.failures.is_empty());
    let name = scenario.name.clone().unwrap_or_else(|| "scenario".into());
    let (version, session) = (agent.version().to_owned(), agent.session());
    Ok(ScenarioReport { name, version, session, passed, steps })
}

fn failures(step: &ScenarioStep, report: &StepReport, messages: &[Value]) -> Vec<String> {
    let mut found: Vec<String> =
        step.expect.iter().filter_map(|e| failure(e, report, messages)).collect();
    let wants_error = step.expect.iter().any(|e| matches!(e, Expect::Error(_)));
    if let Some(error) = &report.error
        && !wants_error
    {
        found.insert(0, format!("{} [{}]", error.message, error.code));
    }
    // A turn that went wrong must not pass because the file forgot to ask. A
    // cancel is an expected end only where the step asks for one.
    let wants_outcome = step.expect.iter().any(|e| matches!(e, Expect::Outcome(_)));
    if !wants_outcome
        && !wants_error
        && let Some(turn) = &report.turn
        && let Some(outcome) = turn.outcome
    {
        let is_good = match outcome {
            Outcome::Completed | Outcome::NeedsInput => true,
            Outcome::Cancelled => step.cancel_on.is_some(),
            Outcome::Failed | Outcome::Refused | Outcome::Limit => false,
        };
        if !is_good {
            let detail = turn.detail.as_deref().unwrap_or("no reason");
            found.push(format!("the turn is {}: {detail}", outcome.as_str()));
        }
    }
    found
}

fn failure(expect: &Expect, report: &StepReport, messages: &[Value]) -> Option<String> {
    let empty = TurnReport::default();
    let turn = report.turn.as_ref().unwrap_or(&empty);
    let short = |text: &str| text.chars().take(200).collect::<String>();
    let called = || turn.tools.iter().filter_map(|t| t.name.as_deref()).collect::<Vec<_>>();
    let check = |ok: bool, why: String| (!ok).then_some(why);
    match expect {
        Expect::Outcome(wanted) => {
            let got = turn.outcome.map_or("no end", Outcome::as_str);
            check(
                turn.outcome == Some(*wanted),
                format!("the outcome is {got}, not {}", wanted.as_str()),
            )
        }
        Expect::TextContains(part) => check(
            turn.text.contains(part),
            format!("the text does not contain {part:?}: {:?}", short(&turn.text)),
        ),
        Expect::TextMatches(pattern) => check(
            Regex::new(pattern).is_ok_and(|r| r.is_match(&turn.text)),
            format!("the text does not match {pattern:?}: {:?}", short(&turn.text)),
        ),
        Expect::TextLacks(part) => {
            check(!turn.text.contains(part), format!("the text contains {part:?}"))
        }
        Expect::ThoughtContains(part) => {
            check(turn.thought.contains(part), format!("no thought contains {part:?}"))
        }
        Expect::ToolCalled(name) => check(
            turn.calls_of(name).next().is_some(),
            format!("the tool {name:?} was not called. Called: {:?}", called()),
        ),
        Expect::ToolNotCalled(name) => {
            check(turn.calls_of(name).next().is_none(), format!("the tool {name:?} was called"))
        }
        Expect::ToolFailed(name) => check(
            turn.calls_of(name).any(|t| t.status == ToolStatus::Failed),
            format!("no call of the tool {name:?} failed. Called: {:?}", called()),
        ),
        Expect::Question(part) => check(
            turn.questions.iter().any(|q| q.text.contains(part)),
            format!("the agent did not ask {part:?}"),
        ),
        Expect::Artifact(name) => check(
            turn.artifacts.iter().any(|a| a.name.as_deref() == Some(name)),
            format!(
                "there is no artifact {name:?}. The turn gave: {:?}",
                turn.artifacts.iter().filter_map(|a| a.name.as_deref()).collect::<Vec<_>>()
            ),
        ),
        Expect::ArtifactContains(part) => check(
            turn.artifacts.iter().any(|a| {
                a.text.contains(part)
                    || a.data.as_ref().is_some_and(|d| d.to_string().contains(part))
            }),
            format!("no artifact contains {part:?}"),
        ),
        Expect::State(at) => check(
            turn.state.as_ref().is_some_and(|s| at.is_in(s)),
            format!("in the state, {}", at.describe()),
        ),
        Expect::Result(at) => check(
            report.result.as_ref().is_some_and(|r| at.is_in(r)),
            format!("in the result, {}", at.describe()),
        ),
        Expect::Message(at) => check(
            messages.iter().any(|m| at.is_in(m)),
            format!("in each message, {}", at.describe()),
        ),
        Expect::WarningContains(part) => check(
            turn.warnings.iter().any(|w| w.contains(part)),
            format!("no warning contains {part:?}: {:?}", turn.warnings),
        ),
        Expect::NoWarnings(wanted) => check(
            turn.warnings.is_empty() == *wanted,
            format!("the warnings are {:?}", turn.warnings),
        ),
        Expect::Error(code) => {
            let got = report.error.as_ref().map_or("no error", |e| e.code);
            check(got == code, format!("the step gave {got}, not the error {code}"))
        }
        Expect::Within(limit) => {
            let limit = crate::config::parse_duration(limit).ok()?;
            check(
                report.duration_ms <= limit.as_millis(),
                format!("the step took {} ms, more than {limit:?}", report.duration_ms),
            )
        }
    }
}

#[cfg(test)]
#[path = "scenario_tests.rs"]
mod tests;
