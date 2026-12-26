//! Checks that read the events of the shared run. They read what came on the
//! wire, so one broken rule does not hide the others.

use actl_core::check::Probe;
use actl_core::{CheckContext, Direction, FrameKind, Outcome, Verdict};
use serde_json::{Value, json};

use crate::pipeline::{Conversation, Pipeline, field};
use crate::schema;

/// The events as they came.
fn events(probe: &Probe) -> impl Iterator<Item = &Value> {
    let received = probe.frames.iter().filter(|f| f.direction == Direction::Receive);
    received.filter_map(|f| f.message()).filter(|m| m["type"].is_string())
}

/// A rule about events has no result where none came.
fn has_no_event(probe: &Probe) -> Option<Verdict> {
    events(probe).next().is_none().then(|| Verdict::skip("the agent sent no event"))
}

fn has_warning(probe: &Probe, part: &str) -> bool {
    probe.report.warnings.iter().any(|w| w.contains(part))
}

pub async fn ends(context: &CheckContext<'_>) -> Verdict {
    let probe = context.probe().await;
    match &probe.error {
        // The check of the order reports this one.
        Some(error) if error.code == "stream_violation" => {
            Verdict::skip("the stream broke a rule before its end")
        }
        Some(error) => Verdict::from(error.clone()),
        None if probe.report.outcome == Some(Outcome::Failed) => Verdict::fail(format!(
            "the run failed: {}",
            probe.report.detail.as_deref().unwrap_or("no reason")
        )),
        None => Verdict::Pass,
    }
}

pub async fn order_is_kept(context: &CheckContext<'_>) -> Verdict {
    if let Some(skip) = has_no_event(context.probe().await) {
        return skip;
    }
    let probe = context.probe().await;
    let mut pipeline = Pipeline::new(context.version.id, Conversation::default());
    for event in events(probe) {
        if let Err(error) = pipeline.take(event.clone()) {
            return Verdict::fail_with(error.message, event.clone());
        }
    }
    Verdict::Pass
}

pub async fn stream_closes(context: &CheckContext<'_>) -> Verdict {
    let probe = context.probe().await;
    if has_warning(probe, "stays open after the end") {
        return Verdict::fail("the stream stayed open for more than 5 seconds");
    }
    match &probe.error {
        Some(_) => Verdict::skip("the run did not end"),
        None => Verdict::Pass,
    }
}

pub async fn events_match_the_schema(context: &CheckContext<'_>) -> Verdict {
    if let Some(skip) = has_no_event(context.probe().await) {
        return skip;
    }
    let version = context.version.id;
    for event in events(context.probe().await) {
        let kind = field(event, "type");
        // Another check reports an unknown type.
        let Some(name) = schema::definition_of(version, kind) else { continue };
        if let Some(problem) = schema::problems(version, &name, event).first() {
            return Verdict::fail_with(format!("it is no valid {kind}. {problem}"), event.clone());
        }
    }
    Verdict::Pass
}

pub async fn events_are_known(context: &CheckContext<'_>) -> Verdict {
    if let Some(skip) = has_no_event(context.probe().await) {
        return skip;
    }
    let is_unknown =
        |e: &&Value| schema::definition_of(context.version.id, field(e, "type")).is_none();
    match events(context.probe().await).find(is_unknown) {
        Some(event) => Verdict::fail_with(
            format!("{} is no event of version {}", field(event, "type"), context.version.id),
            event.clone(),
        ),
        None => Verdict::Pass,
    }
}

pub async fn version_is_declared(context: &CheckContext<'_>) -> Verdict {
    let started = events(context.probe().await).find(|e| e["type"] == "RUN_STARTED");
    match started {
        Some(event) => Verdict::of(
            event["protocolVersion"].is_string(),
            "RUN_STARTED has no `protocolVersion`",
            event,
        ),
        None => Verdict::skip("the run did not start"),
    }
}

pub async fn ids_agree(context: &CheckContext<'_>) -> Verdict {
    if let Some(skip) = has_no_event(context.probe().await) {
        return skip;
    }
    let probe = context.probe().await;
    let sent =
        probe.frames.iter().find(|f| f.direction == Direction::Send && f.message().is_some());
    let input = sent.and_then(|f| f.message()).cloned().unwrap_or_default();
    // Runs of the past can come first, so the last run is the one of the input.
    for kind in ["RUN_STARTED", "RUN_FINISHED"] {
        let Some(event) = events(probe).filter(|e| e["type"] == kind).last() else { continue };
        for name in ["threadId", "runId"] {
            if event[name] != input[name] {
                let why = format!("the {name} of {kind} is not {}", input[name]);
                return Verdict::fail_with(why, event.clone());
            }
        }
    }
    Verdict::Pass
}

pub async fn tool_errors_have_a_text(context: &CheckContext<'_>) -> Verdict {
    let probe = context.probe().await;
    let results: Vec<&Value> = events(probe).filter(|e| e["type"] == "TOOL_CALL_RESULT").collect();
    if results.is_empty() {
        return Verdict::skip("the agent used no tool. Use --prompt to make it use one");
    }
    match results.iter().find(|e| e["error"] == "") {
        Some(event) => Verdict::fail_with("the `error` is empty", (*event).clone()),
        None => Verdict::Pass,
    }
}

pub async fn content_type_is_correct(context: &CheckContext<'_>) -> Verdict {
    if let Some(skip) = has_no_event(context.probe().await) {
        return skip;
    }
    let probe = context.probe().await;
    let answer = probe.frames.iter().find_map(|f| match &f.kind {
        FrameKind::Http { line } if f.direction == Direction::Receive => Some(line),
        _ => None,
    });
    let line = answer.cloned().unwrap_or_default();
    Verdict::of(
        line.contains(" text/event-stream"),
        "the content type is not text/event-stream",
        &json!(line),
    )
}

pub async fn lines_end_with_lf(context: &CheckContext<'_>) -> Verdict {
    if let Some(skip) = has_no_event(context.probe().await) {
        return skip;
    }
    if has_warning(context.probe().await, "ends its lines with CR") {
        return Verdict::fail("the stream has lines that end with CR or CRLF");
    }
    Verdict::Pass
}
