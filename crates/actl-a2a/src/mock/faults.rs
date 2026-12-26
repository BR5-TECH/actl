//! The rules that the mock can break, with the checks that must find each one.

use actl_core::Fault;

const BOTH: &[&str] = &["1.0", "0.3"];
const NEW: &[&str] = &["1.0"];
const OLD: &[&str] = &["0.3"];

const fn fault(
    id: &'static str,
    title: &'static str,
    fails: &'static [&'static str],
    versions: &'static [&'static str],
) -> Fault {
    Fault { id, title, fails, versions, transports: &[] }
}

pub const FAULTS: &[Fault] = &[
    fault("bad-card", "sends a card with an incomplete skill", &["a2a.card.schema"], BOTH),
    fault("no-context-id", "sends a status with no context", &["a2a.schema.messages"], BOTH),
    fault("any-version", "takes each version", &["a2a.version.unsupported"], NEW),
    fault("no-version-is-new", "reads a missing version as 1.0", &["a2a.version.missing"], NEW),
    fault("unknown-method", "answers an unknown method", &["a2a.jsonrpc.unknown_method"], BOTH),
    fault("wrong-parse-error", "gives bad JSON another error", &["a2a.jsonrpc.parse_error"], BOTH),
    fault("unknown-task", "makes up an unknown task", &["a2a.task.not_found"], BOTH),
    fault("forgets-tasks", "forgets each task", &["a2a.task.get", "a2a.message.blocking"], NEW),
    fault("forgets-tasks", "forgets each task", &["a2a.task.get"], OLD),
    fault("cancel-done", "cancels a finished task", &["a2a.task.cancel_done"], BOTH),
    fault("reopens-tasks", "continues a finished task", &["a2a.message.finished_task"], NEW),
    fault("subscribe-done", "streams a finished task", &["a2a.task.subscribe_done"], NEW),
    fault(
        "unknown-task-message",
        "takes a message for an unknown task",
        &["a2a.message.unknown_task"],
        BOTH,
    ),
    fault("list-no-token", "lists tasks with no page token", &["a2a.task.list"], NEW),
    fault("lost-stream", "breaks the stream and loses the task", &["a2a.turn.end"], BOTH),
    fault("no-first-task", "starts a stream with a status", &["a2a.stream.first"], BOTH),
    fault("open-stream", "keeps the stream of a finished task", &["a2a.stream.close"], BOTH),
    fault("no-final", "never sends `final`", &["a2a.stream.final"], OLD),
    fault("returns-early", "answers before the task settles", &["a2a.message.blocking"], NEW),
    fault("cancel-completes", "completes a cancelled task", &["a2a.turn.cancel"], BOTH),
    fault("streams-undeclared", "streams, and its card denies it", &["a2a.stream.undeclared"], NEW),
    fault("push-undeclared", "takes push calls", &["a2a.push.undeclared"], NEW),
    fault("extended-undeclared", "gives an extended card", &["a2a.card.extended"], NEW),
    fault("no-auth", "ignores a missing token", &["a2a.auth"], BOTH),
];
