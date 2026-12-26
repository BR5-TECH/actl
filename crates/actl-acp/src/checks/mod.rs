//! The conformance checks of ACP.

mod http;
mod messages;
mod raw;
mod rpc;
mod turn;

use actl_core::check::CheckFn;
use actl_core::{Check, Level, Transport};

const BOTH: &[&str] = &["1", "2"];
const V1: &[&str] = &["1"];
const V2: &[&str] = &["2"];
const ALL: &[Transport] = &[];
const DUPLEX: &[Transport] = &[Transport::Stdio, Transport::WebSocket];
const REMOTE: &[Transport] = &[Transport::WebSocket, Transport::Http];
const HTTP: &[Transport] = &[Transport::Http];
const WS: &[Transport] = &[Transport::WebSocket];

const RFD: &str = "rfds/streamable-http-websocket-transport";

/// Makes the function pointer of an async check.
macro_rules! run {
    ($check:path) => {
        |context| Box::pin($check(context))
    };
}

struct Scope(&'static [&'static str], &'static [Transport]);

fn must(
    id: &'static str,
    rule: &'static str,
    section: &'static str,
    on: Scope,
    run: CheckFn,
) -> Check {
    let Scope(versions, transports) = on;
    Check { id, level: Level::Must, rule, section, versions, transports, prompts: false, run }
}

fn should(check: Check) -> Check {
    Check { level: Level::Should, ..check }
}

fn prompts(check: Check) -> Check {
    Check { prompts: true, ..check }
}

pub fn all() -> Vec<Check> {
    let mut checks = session();
    checks.extend(remote());
    checks
}

fn session() -> Vec<Check> {
    vec![
        must(
            "acp.jsonrpc.messages",
            "The agent sends only JSON-RPC 2.0 messages.",
            "protocol/transports#stdio",
            Scope(BOTH, ALL),
            run!(messages::are_json_rpc),
        ),
        must(
            "acp.schema.messages",
            "Each message of the agent matches the schema of its version.",
            "protocol/schema",
            Scope(BOTH, ALL),
            run!(messages::match_the_schema),
        ),
        must(
            "acp.initialize.version",
            "The agent selects a version that it has, and none above the requested one.",
            "protocol/initialization#version-negotiation",
            Scope(BOTH, ALL),
            run!(rpc::version_is_limited),
        ),
        must(
            "acp.initialize.unsupported",
            "A version below all versions of the agent gives the error -32022.",
            "protocol/initialization#version-negotiation",
            Scope(V2, ALL),
            run!(rpc::version_zero_is_refused),
        ),
        must(
            "acp.initialize.params",
            "An initialize request with no version gives the error -32602.",
            "protocol/initialization#version-negotiation",
            Scope(V2, ALL),
            run!(rpc::missing_version_is_refused),
        ),
        must(
            "acp.initialize.first",
            "A request before initialize gives the error -32600.",
            "protocol/initialization#before-initialization-completes",
            Scope(V2, DUPLEX),
            run!(rpc::initialize_comes_first),
        ),
        must(
            "acp.jsonrpc.unknown_method",
            "An unknown method gives the error -32601.",
            "protocol/error#unknown-methods",
            Scope(BOTH, ALL),
            run!(rpc::unknown_method_is_refused),
        ),
        must(
            "acp.jsonrpc.batch",
            "A JSON array gives one error -32600 with a null id.",
            "protocol/transports#no-batches",
            Scope(BOTH, DUPLEX),
            run!(rpc::batch_is_refused),
        ),
        should(must(
            "acp.jsonrpc.parse_error",
            "Text that is no JSON gives the error -32700.",
            "protocol/error#error-codes",
            Scope(BOTH, DUPLEX),
            run!(rpc::bad_json_is_answered),
        )),
        must(
            "acp.session.unknown",
            "A prompt for an unknown session is refused, on version 2 with -32002 and its id.",
            "protocol/error#unknown-sessions",
            Scope(BOTH, ALL),
            run!(rpc::unknown_session_is_refused),
        ),
        must(
            "acp.session.list",
            "session/list gives an array of sessions, where the agent has the method.",
            "protocol/session-list",
            Scope(BOTH, ALL),
            run!(rpc::sessions_are_listed),
        ),
        must(
            "acp.session.replay",
            "A resume from the start sends replay_complete one time, before its answer.",
            "protocol/session-setup#replay-complete",
            Scope(V2, ALL),
            run!(rpc::replay_is_complete),
        ),
        prompts(must(
            "acp.turn.end",
            "A prompt ends with a stop reason.",
            "protocol/prompt-lifecycle#stop-reasons",
            Scope(BOTH, ALL),
            run!(turn::ends),
        )),
        prompts(should(must(
            "acp.turn.order",
            "No update of the turn comes after the answer to the prompt.",
            "protocol/prompt-turn#cancellation",
            Scope(V1, ALL),
            run!(turn::has_no_late_update),
        ))),
        prompts(must(
            "acp.turn.states",
            "The agent reports `running` before it reports `idle`.",
            "protocol/prompt-lifecycle#foreground-and-background-work",
            Scope(V2, ALL),
            run!(turn::reports_its_states),
        )),
        prompts(must(
            "acp.turn.message_id",
            "The answer to the prompt names the user message that the agent reports.",
            "protocol/prompt-lifecycle",
            Scope(V2, ALL),
            run!(turn::reports_the_prompt),
        )),
        prompts(must(
            "acp.turn.cancel",
            "A cancelled turn ends with the stop reason `cancelled`, and with no error.",
            "protocol/prompt-lifecycle#cancellation",
            Scope(BOTH, ALL),
            run!(turn::can_be_cancelled),
        )),
    ]
}

fn remote() -> Vec<Check> {
    vec![
        must(
            "acp.remote.auth",
            "A request with no token is refused with 401 or 403.",
            RFD,
            Scope(BOTH, REMOTE),
            run!(http::token_is_needed),
        ),
        must(
            "acp.ws.connection_id",
            "The answer to the upgrade has an Acp-Connection-Id header.",
            RFD,
            Scope(BOTH, WS),
            run!(http::upgrade_names_the_connection),
        ),
        must(
            "acp.http.accepted",
            "Each POST after initialize is answered 202.",
            RFD,
            Scope(BOTH, HTTP),
            run!(http::posts_are_accepted),
        ),
        must(
            "acp.http.content_type",
            "A POST with another content type is answered 415.",
            RFD,
            Scope(BOTH, HTTP),
            run!(http::content_type_is_checked),
        ),
        must(
            "acp.http.accept",
            "A GET that does not accept an event stream is answered 406.",
            RFD,
            Scope(BOTH, HTTP),
            run!(http::accept_is_checked),
        ),
        must(
            "acp.http.connection",
            "A POST with no connection id is answered 400, and with an unknown one 404.",
            RFD,
            Scope(BOTH, HTTP),
            run!(http::connection_is_checked),
        ),
        // The proposal also tells a client to open this stream before
        // `session/load`, so a server can have a reason to accept it.
        should(must(
            "acp.http.session_stream",
            "A stream for an unknown session is answered 404.",
            RFD,
            Scope(BOTH, HTTP),
            run!(http::session_stream_is_checked),
        )),
        must(
            "acp.http.session_header",
            "A prompt with no Acp-Session-Id header is answered 400.",
            RFD,
            Scope(BOTH, HTTP),
            run!(http::session_header_is_needed),
        ),
        must(
            "acp.http.batch",
            "A JSON array is answered 400 with the error -32600.",
            RFD,
            Scope(BOTH, HTTP),
            run!(http::batch_is_refused),
        ),
        must(
            "acp.http.delete",
            "DELETE is answered 202, and the connection is gone after it.",
            RFD,
            Scope(BOTH, HTTP),
            run!(http::delete_ends_the_connection),
        ),
        must(
            "acp.http.http2",
            "The server speaks HTTP/2.",
            RFD,
            Scope(BOTH, HTTP),
            run!(http::http2_works),
        ),
    ]
}
