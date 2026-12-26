//! Runs the conformance checks of a protocol against one agent.

use std::time::Duration;

use serde::Serialize;
use serde_json::Value;
use tokio::sync::OnceCell;
use tokio_util::sync::CancellationToken;

use crate::BoxFuture;
use crate::answer::{AnswerPolicy, PermissionMode};
use crate::error::{Error, Result};
use crate::protocol::{ClientOptions, Protocol, Transport, VersionInfo};
use crate::report::{TurnReport, run_turn};
use crate::target::Target;
use crate::trace::{Frame, Trace};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Level {
    Should,
    Must,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    Pass,
    Fail {
        why: String,
        /// The message that broke the rule, where there is one.
        seen: Option<Value>,
    },
    Skip(String),
}

impl Verdict {
    pub fn fail(why: impl Into<String>) -> Self {
        Self::Fail { why: why.into(), seen: None }
    }

    pub fn fail_with(why: impl Into<String>, seen: Value) -> Self {
        Self::Fail { why: why.into(), seen: Some(seen) }
    }

    pub fn skip(why: impl Into<String>) -> Self {
        Self::Skip(why.into())
    }

    /// Passes where `ok` is true.
    pub fn of(ok: bool, why: impl Into<String>, seen: &Value) -> Self {
        if ok { Self::Pass } else { Self::fail_with(why, seen.clone()) }
    }
}

/// An error in a check is a failure of the agent, not of the check.
impl From<Error> for Verdict {
    fn from(error: Error) -> Self {
        Self::Fail { why: format!("{} [{}]", error.message, error.code), seen: error.data }
    }
}

pub type CheckFn = for<'a> fn(&'a CheckContext<'a>) -> BoxFuture<'a, Verdict>;

#[derive(Clone, Copy)]
pub struct Check {
    /// A stable id, for example `acp.initialize.version`.
    pub id: &'static str,
    pub level: Level,
    /// The rule in one sentence.
    pub rule: &'static str,
    /// Where the specification states the rule.
    pub section: &'static str,
    pub versions: &'static [&'static str],
    /// The transports that the rule is about. Empty means all.
    pub transports: &'static [Transport],
    /// True where the check sends a prompt, which can cost money.
    pub prompts: bool,
    pub run: CheckFn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Pass,
    Fail,
    Skip,
}

#[derive(Debug, Clone, Serialize)]
pub struct CheckResult {
    pub id: &'static str,
    pub level: Level,
    pub status: Status,
    pub rule: &'static str,
    pub section: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seen: Option<Value>,
}

/// One normal session that many checks read, so an agent works on one prompt
/// and not on one for each check.
pub struct Probe {
    pub about: Value,
    pub session: Option<String>,
    pub report: TurnReport,
    /// Why the turn has no end, where it has none.
    pub error: Option<Error>,
    pub frames: Vec<Frame>,
}

pub struct CheckContext<'a> {
    pub protocol: &'a dyn Protocol,
    pub target: &'a Target,
    pub options: &'a ClientOptions,
    pub version: &'static VersionInfo,
    pub transport: Transport,
    pub prompt: &'a str,
    pub timeout: Duration,
    /// False where the user allows no prompt.
    pub may_prompt: bool,
    /// The record of all checks. It hides the secrets of the target.
    pub trace: Trace,
    /// Ends the checks. The shared turn gets a cancel first.
    pub interrupt: CancellationToken,
    probe: OnceCell<Probe>,
}

/// What the user selected.
#[derive(Debug, Clone, Default)]
pub struct Selection {
    pub min_level: Option<Level>,
    /// Ids, or the start of ids. Empty means all.
    pub only: Vec<String>,
}

impl Selection {
    fn has(&self, check: &Check) -> bool {
        self.min_level.is_none_or(|min| check.level >= min)
            && (self.only.is_empty() || self.only.iter().any(|id| check.id.starts_with(&**id)))
    }
}

impl<'a> CheckContext<'a> {
    pub fn new(
        protocol: &'a dyn Protocol,
        target: &'a Target,
        options: &'a ClientOptions,
        version: &'static VersionInfo,
        prompt: &'a str,
        timeout: Duration,
        may_prompt: bool,
    ) -> Result<Self> {
        let transport = target.transport()?;
        Ok(Self {
            protocol,
            target,
            options,
            version,
            transport,
            prompt,
            timeout,
            may_prompt,
            trace: Trace::default(),
            interrupt: CancellationToken::new(),
            probe: OnceCell::new(),
        })
    }

    /// Records all checks in `trace`.
    pub fn with_trace(self, trace: Trace) -> Self {
        Self { trace, ..self }
    }

    pub fn with_interrupt(self, interrupt: CancellationToken) -> Self {
        Self { interrupt, ..self }
    }

    /// The shared session. It is made one time.
    pub async fn probe(&self) -> &Probe {
        self.probe.get().expect("the runner makes the probe first")
    }

    /// The shared turn, or the verdict of a check that needs it.
    pub async fn turn(&self) -> std::result::Result<&Probe, Verdict> {
        let probe = self.probe().await;
        match &probe.error {
            Some(_) => Err(Verdict::skip("the test turn did not end, see the check of the turn")),
            None => Ok(probe),
        }
    }

    async fn make_probe(&self) -> Result<Probe> {
        // The probe is the first session, so the frames up to its end are its own.
        let connect = self.protocol.connect(self.target, self.options, self.trace.clone());
        let mut agent = self.limit(connect).await?;
        let about = agent.about().clone();
        self.limit(agent.open(None)).await?;
        let mut report = TurnReport::default();
        let mut error = None;
        if self.may_prompt {
            let answers = AnswerPolicy::new(PermissionMode::Deny);
            let cancel = self.interrupt.child_token();
            let (made, result) =
                run_turn(&mut *agent, self.prompt, &answers, cancel, self.timeout, &mut |_| {})
                    .await;
            report = made;
            error = result.err();
        }
        let session = agent.session();
        let _ = self.limit(agent.close()).await;
        Ok(Probe { about, session, report, error, frames: self.trace.frames() })
    }

    pub async fn limit<T>(&self, work: impl Future<Output = Result<T>>) -> Result<T> {
        tokio::time::timeout(self.timeout, work)
            .await
            .unwrap_or_else(|_| Err(Error::timeout("the agent did not answer in time")))
    }
}

/// Runs the selected checks in order. It fails only where the agent cannot be
/// reached or opens no session, because no check has a meaning then.
pub async fn run_checks(
    context: &CheckContext<'_>,
    selection: &Selection,
    mut on_result: impl FnMut(&CheckResult),
) -> Result<Vec<CheckResult>> {
    let checks: Vec<Check> = context
        .protocol
        .checks()
        .into_iter()
        .filter(|c| c.versions.contains(&context.version.id))
        .filter(|c| c.transports.is_empty() || c.transports.contains(&context.transport))
        .filter(|c| selection.has(c))
        .collect();
    if checks.is_empty() {
        return Err(Error::usage("no_checks", "no check matches the selection")
            .hint("Use `actl protocols --checks` to list the ids."));
    }
    context.limit(context.protocol.find_agent(context.target)).await?;
    let probe = context.make_probe().await?;
    let _ = context.probe.set(probe);
    let mut results = Vec::new();
    for check in checks {
        let verdict =
            if !check.transports.is_empty() && !check.transports.contains(&context.transport) {
                Verdict::skip(format!("the rule is not about {}", context.transport.as_str()))
            } else if check.prompts && !context.may_prompt {
                Verdict::skip("the check needs a prompt, and --no-prompt forbids it")
            } else {
                tokio::select! {
                    verdict = (check.run)(context) => verdict,
                    () = context.interrupt.cancelled() => break,
                }
            };
        let (status, why, seen) = match verdict {
            Verdict::Pass => (Status::Pass, None, None),
            Verdict::Fail { why, seen } => (Status::Fail, Some(why), seen),
            Verdict::Skip(why) => (Status::Skip, Some(why), None),
        };
        let result = CheckResult {
            id: check.id,
            level: check.level,
            status,
            rule: check.rule,
            section: check.section,
            why,
            seen,
        };
        on_result(&result);
        results.push(result);
    }
    if context.interrupt.is_cancelled() {
        return Err(Error::interrupted());
    }
    Ok(results)
}
