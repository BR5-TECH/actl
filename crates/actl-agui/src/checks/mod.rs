//! The conformance checks of AG-UI.

mod input;
mod run;

pub use input::find_agent;

use actl_core::check::CheckFn;
use actl_core::{Check, Level};

use crate::LEGACY;

const ALL: &[&str] = &["1.1", "1.0", LEGACY];
const DECLARED: &[&str] = &["1.1", "1.0"];
const NEWEST: &[&str] = &["1.1"];

macro_rules! run {
    ($check:path) => {
        |context| Box::pin($check(context))
    };
}

fn must(
    id: &'static str,
    rule: &'static str,
    section: &'static str,
    versions: &'static [&'static str],
    prompts: bool,
    run: CheckFn,
) -> Check {
    Check { id, level: Level::Must, rule, section, versions, transports: &[], prompts, run }
}

pub fn all() -> Vec<Check> {
    let mut checks = runs();
    checks.extend(inputs());
    checks
}

fn runs() -> Vec<Check> {
    vec![
        must(
            "agui.turn.end",
            "A run ends with RUN_FINISHED or RUN_ERROR, before the stream closes.",
            "spec/basic/transports#truncation",
            ALL,
            true,
            run!(run::ends),
        ),
        must(
            "agui.stream.order",
            "Each item opens before its content, and all of them close before the run ends.",
            "spec/basic/patterns/streaming",
            ALL,
            true,
            run!(run::order_is_kept),
        ),
        must(
            "agui.stream.close",
            "The stream closes after the end of the last run.",
            "spec/basic/transports/http-sse#response",
            ALL,
            true,
            run!(run::stream_closes),
        ),
        must(
            "agui.schema.events",
            "Each event matches the schema, with no field that the version does not know.",
            "spec/basic/versioning#what-a-producer-owes",
            DECLARED,
            true,
            run!(run::events_match_the_schema),
        ),
        must(
            "agui.event.known",
            "The agent sends only event types that the version describes.",
            "spec/basic/processing#what-a-producer-must-not-do",
            DECLARED,
            true,
            run!(run::events_are_known),
        ),
        must(
            "agui.run.version",
            "RUN_STARTED declares the version that the agent speaks.",
            "spec/basic/versioning#version-negotiation",
            DECLARED,
            true,
            run!(run::version_is_declared),
        ),
        must(
            "agui.run.ids",
            "RUN_STARTED and RUN_FINISHED name the thread and the run of the input.",
            "spec/events/lifecycle#run_started",
            ALL,
            true,
            run!(run::ids_agree),
        ),
        must(
            "agui.tool.error",
            "The `error` of a tool result is never an empty string.",
            "spec/events/tool-calls#error",
            NEWEST,
            true,
            run!(run::tool_errors_have_a_text),
        ),
        must(
            "agui.sse.content_type",
            "The content type of the stream is text/event-stream.",
            "spec/basic/transports/http-sse#response",
            ALL,
            true,
            run!(run::content_type_is_correct),
        ),
        must(
            "agui.sse.line_endings",
            "The lines of the stream end with LF.",
            "spec/basic/transports/http-sse#response",
            ALL,
            true,
            run!(run::lines_end_with_lf),
        ),
    ]
}

fn inputs() -> Vec<Check> {
    vec![
        must(
            "agui.input.json",
            "A body that is no JSON gives an HTTP error and no stream.",
            "spec/basic/transports/http-sse#errors",
            ALL,
            false,
            run!(input::bad_json_is_refused),
        ),
        must(
            "agui.input.valid",
            "An input with a wrong known field gives an HTTP error and no stream.",
            "spec/basic/transports/http-sse#errors",
            ALL,
            false,
            run!(input::wrong_input_is_refused),
        ),
        must(
            "agui.input.unknown_field",
            "An input with a field that is new still starts a run.",
            "spec/basic/processing#outgoing-material",
            DECLARED,
            true,
            run!(input::new_field_is_accepted),
        ),
        must(
            "agui.version.newer",
            "A client of a newer minor version is served, and gets the version of the agent.",
            "spec/basic/versioning#version-negotiation",
            DECLARED,
            true,
            run!(input::newer_client_is_served),
        ),
        must(
            "agui.auth",
            "A request with no token is refused with 401 or 403.",
            "spec/basic/transports/http-sse#errors",
            ALL,
            false,
            run!(input::token_is_needed),
        ),
    ]
}
