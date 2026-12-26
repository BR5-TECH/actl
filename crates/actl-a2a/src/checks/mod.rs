//! The conformance checks of A2A.

mod calls;
mod raw;
mod turn;

use actl_core::check::CheckFn;
use actl_core::{Check, Level};

const BOTH: &[&str] = &["1.0", "0.3"];
const NEW: &[&str] = &["1.0"];
const OLD: &[&str] = &["0.3"];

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
    run: CheckFn,
) -> Check {
    Check { id, level: Level::Must, rule, section, versions, transports: &[], prompts: false, run }
}

fn prompts(check: Check) -> Check {
    Check { prompts: true, ..check }
}

pub fn all() -> Vec<Check> {
    let mut checks = calls();
    checks.extend(turns());
    checks
}

fn calls() -> Vec<Check> {
    vec![
        must(
            "a2a.card.schema",
            "The card matches the schema and holds each required field.",
            "specification 4.4.1",
            BOTH,
            run!(calls::card_is_valid),
        ),
        must(
            "a2a.card.extended",
            "An agent that declares no extended card refuses it with -32004.",
            "specification 3.3.4",
            NEW,
            run!(calls::extended_card_is_declared),
        ),
        must(
            "a2a.version.unsupported",
            "An unknown A2A-Version gives VersionNotSupportedError (-32009).",
            "specification 3.6.2",
            NEW,
            run!(calls::unknown_version_is_refused),
        ),
        must(
            "a2a.version.missing",
            "A request with no A2A-Version has the meaning of version 0.3.",
            "specification 3.6.2",
            NEW,
            run!(calls::missing_version_is_old),
        ),
        must(
            "a2a.jsonrpc.unknown_method",
            "An unknown method gives the error -32601.",
            "specification 9.5",
            BOTH,
            run!(calls::unknown_method_is_refused),
        ),
        must(
            "a2a.jsonrpc.parse_error",
            "A body that is no JSON gives the error -32700.",
            "specification 9.5",
            BOTH,
            run!(calls::bad_json_is_answered),
        ),
        must(
            "a2a.task.not_found",
            "GetTask of an unknown task gives TaskNotFoundError (-32001).",
            "specification 3.1.3",
            BOTH,
            run!(calls::unknown_task_is_refused),
        ),
        must(
            "a2a.message.unknown_task",
            "A message for an unknown task gives TaskNotFoundError (-32001).",
            "specification 3.4.2",
            BOTH,
            run!(calls::message_needs_a_known_task),
        ),
        must(
            "a2a.task.list",
            "ListTasks gives the tasks, the page sizes and `nextPageToken`, with no artifacts.",
            "specification 3.1.4",
            NEW,
            run!(calls::tasks_are_listed),
        ),
        must(
            "a2a.push.undeclared",
            "An agent that declares no push notifications refuses their calls with -32003.",
            "specification 3.3.4",
            NEW,
            run!(calls::push_is_declared),
        ),
        must(
            "a2a.auth",
            "A request with no token is refused with 401 or 403.",
            "specification 7.4",
            BOTH,
            run!(calls::token_is_needed),
        ),
    ]
}

fn turns() -> Vec<Check> {
    vec![
        prompts(must(
            "a2a.schema.messages",
            "Each answer and each event matches the schema of its version.",
            "specification 4",
            BOTH,
            run!(turn::messages_match_the_schema),
        )),
        prompts(must(
            "a2a.turn.end",
            "A message ends in a task that settles, or in one message.",
            "specification 3.1.1",
            BOTH,
            run!(turn::ends),
        )),
        prompts(Check {
            level: Level::Should,
            ..must(
                "a2a.turn.cancel",
                "A cancelled task ends with the state `canceled`.",
                "specification 3.1.5",
                BOTH,
                run!(turn::can_be_cancelled),
            )
        }),
        prompts(must(
            "a2a.stream.first",
            "A stream starts with the task, or holds exactly one message.",
            "specification 3.1.2",
            BOTH,
            run!(turn::stream_starts_with_the_task),
        )),
        prompts(must(
            "a2a.stream.close",
            "The stream closes when the task settles.",
            "specification 3.1.2",
            BOTH,
            run!(turn::stream_closes),
        )),
        prompts(must(
            "a2a.stream.final",
            "The last status of a stream has `final` with the value true.",
            "specification 7.2.2",
            OLD,
            run!(turn::last_status_is_final),
        )),
        prompts(must(
            "a2a.stream.undeclared",
            "An agent that declares no streaming refuses it with -32004.",
            "specification 3.3.4",
            NEW,
            run!(turn::streaming_is_declared),
        )),
        prompts(must(
            "a2a.message.blocking",
            "SendMessage waits until the task settles, where the client asks for nothing else.",
            "specification 3.2.2",
            NEW,
            run!(turn::send_waits_for_the_task),
        )),
        prompts(must(
            "a2a.message.finished_task",
            "A message for a finished task gives UnsupportedOperationError (-32004).",
            "specification 3.1.1",
            NEW,
            run!(turn::finished_task_takes_no_message),
        )),
        prompts(must(
            "a2a.task.get",
            "GetTask gives a finished task with its last state.",
            "specification 3.1.3",
            BOTH,
            run!(turn::finished_task_is_kept),
        )),
        prompts(must(
            "a2a.task.cancel_done",
            "CancelTask of a finished task gives TaskNotCancelableError (-32002).",
            "specification 3.1.5",
            BOTH,
            run!(turn::finished_task_is_not_cancelled),
        )),
        prompts(must(
            "a2a.task.subscribe_done",
            "SubscribeToTask of a finished task gives UnsupportedOperationError (-32004).",
            "specification 3.1.6",
            NEW,
            run!(turn::finished_task_has_no_stream),
        )),
    ]
}
