//! The rules that the mock can break, with the checks that must find each one.

use actl_core::{Fault, Transport};

const BOTH: &[&str] = &["1", "2"];
const V1: &[&str] = &["1"];
const V2: &[&str] = &["2"];
const ALL: &[Transport] = &[];
const DUPLEX: &[Transport] = &[Transport::Stdio, Transport::WebSocket];
const REMOTE: &[Transport] = &[Transport::WebSocket, Transport::Http];
const HTTP: &[Transport] = &[Transport::Http];
const WS: &[Transport] = &[Transport::WebSocket];

const fn fault(
    id: &'static str,
    title: &'static str,
    fails: &'static [&'static str],
    versions: &'static [&'static str],
    transports: &'static [Transport],
) -> Fault {
    Fault { id, title, fails, versions, transports }
}

pub const FAULTS: &[Fault] = &[
    fault("noise", "writes a log line between the messages", &["acp.jsonrpc.messages"], BOTH, ALL),
    fault("bad-update", "sends an update with no content", &["acp.schema.messages"], BOTH, ALL),
    fault("version-echo", "accepts each version", &["acp.initialize.version"], BOTH, ALL),
    fault("version-zero", "accepts version 0", &["acp.initialize.unsupported"], V2, ALL),
    fault(
        "lax-initialize",
        "accepts initialize with no version",
        &["acp.initialize.params"],
        V2,
        ALL,
    ),
    fault(
        "early-session",
        "opens a session before initialize",
        &["acp.initialize.first"],
        V2,
        DUPLEX,
    ),
    fault(
        "unknown-method",
        "answers an unknown method with success",
        &["acp.jsonrpc.unknown_method"],
        BOTH,
        ALL,
    ),
    fault("batch", "accepts a batch", &["acp.jsonrpc.batch"], V2, DUPLEX),
    fault("batch", "accepts a batch", &["acp.jsonrpc.batch"], V1, WS),
    fault("batch", "accepts a batch", &["acp.http.batch"], BOTH, HTTP),
    fault(
        "silent-parse-error",
        "does not answer bad JSON",
        &["acp.jsonrpc.parse_error"],
        BOTH,
        DUPLEX,
    ),
    fault(
        "unknown-session",
        "takes a prompt for an unknown session",
        &["acp.session.unknown"],
        BOTH,
        ALL,
    ),
    fault("bad-session-list", "lists no sessions array", &["acp.session.list"], BOTH, ALL),
    fault("no-replay-end", "never ends a replay", &["acp.session.replay"], V2, ALL),
    fault("lost-turn", "closes the connection in the turn", &["acp.turn.end"], BOTH, ALL),
    fault("late-update", "sends text after the end", &["acp.turn.order"], V1, ALL),
    fault("no-running", "never says that it works", &["acp.turn.states"], V2, ALL),
    fault(
        "wrong-message-id",
        "reports another id for the prompt",
        &["acp.turn.message_id"],
        V2,
        ALL,
    ),
    fault("cancel-error", "answers a cancel as an error", &["acp.turn.cancel"], BOTH, ALL),
    fault("no-auth", "ignores a missing token", &["acp.remote.auth"], BOTH, REMOTE),
    fault("no-connection-id", "sends no connection id", &["acp.ws.connection_id"], BOTH, WS),
    fault("post-200", "answers each POST with 200", &["acp.http.accepted"], BOTH, HTTP),
    fault("any-content-type", "takes each content type", &["acp.http.content_type"], BOTH, HTTP),
    fault("any-accept", "ignores the Accept header", &["acp.http.accept"], BOTH, HTTP),
    fault(
        "no-connection-check",
        "takes a POST with no connection id",
        &["acp.http.connection"],
        BOTH,
        HTTP,
    ),
    fault(
        "no-session-check",
        "opens a stream for an unknown session",
        &["acp.http.session_stream"],
        BOTH,
        HTTP,
    ),
    fault(
        "no-session-header",
        "takes a prompt with no session header",
        &["acp.http.session_header"],
        BOTH,
        HTTP,
    ),
    fault("no-delete", "keeps a deleted connection", &["acp.http.delete"], BOTH, HTTP),
    fault("http1", "refuses HTTP/2", &["acp.http.http2"], BOTH, HTTP),
];
