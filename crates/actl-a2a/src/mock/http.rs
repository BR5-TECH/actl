//! Both bindings of the mock.

use std::sync::Arc;

use actl_core::jsonrpc::{self, INVALID_REQUEST, METHOD_NOT_FOUND, Message, PARSE_ERROR};
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, ETAG};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use futures_util::stream;
use serde_json::{Map, Value, json};

use super::tasks::{Agent, Events, Refusal};
use crate::card::WELL_KNOWN;
use crate::channel::{ERRORS, REST_JSON};
use crate::codec::{Binding, Codec, Op, V1_0, codec, major_minor};

const PUSH_NOT_SUPPORTED: i64 = -32003;
const UNSUPPORTED: i64 = -32004;
const VERSION_NOT_SUPPORTED: i64 = -32009;

/// The largest body that the mock reads. The other routes have the same limit,
/// which is the default of axum.
const MAX_BODY: usize = 2 * 1024 * 1024;

pub fn app(agent: Arc<Agent>) -> Router {
    let bearer = agent.options.bearer.clone().filter(|_| !agent.has_fault("no-auth"));
    let calls = Router::new()
        .route("/rpc", post(rpc))
        // Some clients add a slash to each address.
        .route("/rpc/", post(rpc))
        .route("/rest/{*path}", axum::routing::any(rest))
        .with_state(agent.clone());
    // The card is public, so a client can learn how to sign in.
    let card = get(async |State(agent): State<Arc<Agent>>| {
        // The card changes only with the program.
        let tag = format!("\"{}\"", agent.card["version"].as_str().unwrap_or_default());
        ([(CACHE_CONTROL, "max-age=60".to_owned()), (ETAG, tag)], axum::Json(agent.card.clone()))
    });
    actl_core::server::guard(calls, bearer)
        .merge(Router::new().route(WELL_KNOWN, card).with_state(agent))
}

/// What an operation gives.
enum Reply {
    One(Value),
    Many(Events),
}

/// Finds the version of a request. No header means version 0.3.
fn version(agent: &Agent, headers: &HeaderMap) -> Result<Box<dyn Codec>, Refusal> {
    let sent = headers.get("A2A-Version").and_then(|v| v.to_str().ok()).unwrap_or_default();
    let wanted = match sent {
        "" if agent.has_fault("no-version-is-new") => "1.0".to_owned(),
        "" => "0.3".to_owned(),
        sent => major_minor(sent),
    };
    let known = ["1.0", "0.3"].contains(&wanted.as_str()) && agent.options.accepts(&wanted);
    if known {
        Ok(codec(&wanted))
    } else if agent.has_fault("any-version") {
        Ok(codec("1.0"))
    } else {
        Err((VERSION_NOT_SUPPORTED, format!("version {wanted} is not supported")))
    }
}

/// Runs an operation with parameters in the form of version 1.0.
async fn run(agent: &Arc<Agent>, op: Op, params: &Value) -> Result<Reply, Refusal> {
    let id = params["id"].as_str().unwrap_or_default();
    match op {
        Op::SendMessage => {
            let (id, mut events) = agent.send(&params["message"])?;
            if id.is_empty() {
                let reply = events.recv().await.flatten().unwrap_or_default();
                return Ok(Reply::One(reply));
            }
            if !agent.has_fault("returns-early") {
                agent.settled(&id).await;
            }
            let length = &params["configuration"]["historyLength"];
            Ok(Reply::One(json!({ "task": agent.get(&id, length)? })))
        }
        Op::SendStreamingMessage => Ok(Reply::Many(agent.send(&params["message"])?.1)),
        Op::GetTask => agent.get(id, &params["historyLength"]).map(Reply::One),
        Op::ListTasks => Ok(Reply::One(agent.list(params))),
        Op::CancelTask => agent.cancel(id).map(Reply::One),
        Op::SubscribeToTask => agent.subscribe(id).map(Reply::Many),
        Op::ListPushConfigs if agent.has_fault("push-undeclared") => {
            Ok(Reply::One(json!({ "configs": [] })))
        }
        Op::ListPushConfigs => {
            Err((PUSH_NOT_SUPPORTED, "Push Notification is not supported".into()))
        }
        Op::GetExtendedCard if agent.has_fault("extended-undeclared") => {
            Ok(Reply::One(agent.card.clone()))
        }
        Op::GetExtendedCard => Err((UNSUPPORTED, "there is no extended card".into())),
    }
}

async fn rpc(State(agent): State<Arc<Agent>>, headers: HeaderMap, body: Bytes) -> Response {
    let answer = |value: Value| axum::Json(value).into_response();
    let Ok(value) = actl_core::json::read(&body) else {
        let code = if agent.has_fault("wrong-parse-error") { INVALID_REQUEST } else { PARSE_ERROR };
        return answer(jsonrpc::error(&Value::Null, code, "Invalid JSON payload"));
    };
    let Ok(Message::Request { id, method, mut params }) = Message::read(&value) else {
        return answer(jsonrpc::error(&Value::Null, INVALID_REQUEST, "no valid request"));
    };
    let refuse = |code: i64, message: &str| match details(code) {
        Some(details) => answer(jsonrpc::error_with(&id, code, message, json!([details]))),
        None => answer(jsonrpc::error(&id, code, message)),
    };
    let codec = match version(&agent, &headers) {
        Ok(codec) => codec,
        Err((code, message)) => return refuse(code, &message),
    };
    let Some(op) = Op::ALL.into_iter().find(|op| codec.method(*op) == Some(&method)) else {
        let is_new_name = Op::ALL.iter().any(|op| V1_0.method(*op) == Some(&method));
        if agent.has_fault("unknown-method") && !is_new_name {
            return answer(jsonrpc::response(&id, json!({})));
        }
        // The mock knows the other push calls only to refuse them.
        if method.to_ascii_lowercase().contains("pushnotificationconfig") {
            return refuse(PUSH_NOT_SUPPORTED, "Push Notification is not supported");
        }
        return answer(jsonrpc::error(&id, METHOD_NOT_FOUND, "Method not found"));
    };
    params = in_camel_case(params);
    if let Some(message) = params.get("message") {
        params["message"] = codec.message_in(message, Binding::JsonRpc);
    }
    match run(&agent, op, &params).await {
        Ok(Reply::One(result)) => {
            answer(jsonrpc::response(&id, codec.result_out(op, &result, Binding::JsonRpc)))
        }
        Ok(Reply::Many(events)) => {
            let no_end = agent.has_fault("no-final");
            events_response(events, move |event| {
                let mut result = codec.result_out(op, event, Binding::JsonRpc);
                if no_end && result.get("final").is_some() {
                    result["final"] = json!(false);
                }
                jsonrpc::response(&id, result)
            })
        }
        Err((code, message)) => refuse(code, &message),
    }
}

/// A reader of protobuf JSON takes `history_length` for `historyLength`. The
/// official test kit depends on it.
fn in_camel_case(params: Value) -> Value {
    let Value::Object(fields) = params else { return params };
    let rename = |name: String| {
        let mut words = name.split('_');
        let first = words.next().unwrap_or_default().to_owned();
        words.fold(first, |name, word| {
            let mut letters = word.chars();
            name.chars()
                .chain(letters.next().map(|c| c.to_ascii_uppercase()))
                .chain(letters)
                .collect()
        })
    };
    fields.into_iter().map(|(name, value)| (rename(name), value)).collect::<Map<_, _>>().into()
}

/// The details that name an error of the protocol.
fn details(code: i64) -> Option<Value> {
    let known = ERRORS.iter().find(|k| k.code == code)?;
    Some(json!({
        "@type": "type.googleapis.com/google.rpc.ErrorInfo",
        "reason": known.reason,
        "domain": "a2a-protocol.org",
    }))
}

async fn rest(State(agent): State<Arc<Agent>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let path = parts.uri.path().trim_start_matches("/rest");
    let codec = match version(&agent, &parts.headers) {
        Ok(codec) => codec,
        Err((code, message)) => return refuse(code, &message, "1.0"),
    };
    let version = codec.version();
    let route = path.strip_prefix(codec.rest_prefix()).and_then(|p| find(&parts.method, p));
    let Some((op, id)) = route.filter(|(op, _)| codec.method(*op).is_some()) else {
        if path.contains("/pushNotificationConfigs") {
            return refuse(PUSH_NOT_SUPPORTED, "Push Notification is not supported", version);
        }
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut params = Map::new();
    if parts.method == Method::GET {
        for pair in parts.uri.query().unwrap_or_default().split('&') {
            if let Some((name, value)) = pair.split_once('=') {
                params.insert(name.to_owned(), json!(unescape(value)));
            }
        }
    } else {
        let Ok(bytes) = axum::body::to_bytes(body, MAX_BODY).await else {
            return StatusCode::PAYLOAD_TOO_LARGE.into_response();
        };
        match actl_core::json::read(&bytes) {
            Ok(Value::Object(fields)) => params = fields,
            // An action on a task needs no body.
            _ if bytes.is_empty() => {}
            _ => return refuse(PARSE_ERROR, "Invalid JSON payload", version),
        }
    }
    if let Some(message) = params.get_mut("message") {
        *message = codec.message_in(message, Binding::Rest);
    }
    params.insert("id".into(), json!(id));
    match run(&agent, op, &params.into()).await {
        Ok(Reply::One(result)) => {
            let kind = if version == "1.0" { REST_JSON } else { "application/json" };
            let body = codec.result_out(op, &result, Binding::Rest).to_string();
            ([(CONTENT_TYPE, kind)], body).into_response()
        }
        Ok(Reply::Many(events)) => {
            let no_end = agent.has_fault("no-final");
            events_response(events, move |event| {
                let mut result = codec.result_out(op, event, Binding::Rest);
                if no_end && result["statusUpdate"].is_object() {
                    result["statusUpdate"]["final"] = json!(false);
                }
                result
            })
        }
        Err((code, message)) => refuse(code, &message, version),
    }
}

/// Finds the operation of a path, and the task that it names.
fn find(method: &Method, path: &str) -> Option<(Op, String)> {
    let get = method == Method::GET;
    let fixed = match path {
        "/message:send" if !get => Some(Op::SendMessage),
        "/message:stream" if !get => Some(Op::SendStreamingMessage),
        "/tasks" if get => Some(Op::ListTasks),
        "/extendedAgentCard" | "/card" if get => Some(Op::GetExtendedCard),
        _ => None,
    };
    if let Some(op) = fixed {
        return Some((op, String::new()));
    }
    let rest = path.strip_prefix("/tasks/")?;
    let (id, op) = if let Some(id) = rest.strip_suffix(":cancel") {
        (id, Op::CancelTask)
    } else if let Some(id) = rest.strip_suffix(":subscribe") {
        // The text of the specification says POST, and its protobuf file GET.
        (id, Op::SubscribeToTask)
    } else if let Some(id) = rest.strip_suffix("/pushNotificationConfigs") {
        (id, Op::ListPushConfigs)
    } else {
        (rest, Op::GetTask)
    };
    let allowed = op == Op::SubscribeToTask || get != (op == Op::CancelTask);
    (allowed && !id.contains('/')).then(|| (op, unescape(id)))
}

fn unescape(text: &str) -> String {
    let mut bytes = Vec::new();
    let mut rest = text.as_bytes();
    while let [first, tail @ ..] = rest {
        rest = tail;
        let code = tail.get(..2).and_then(|hex| std::str::from_utf8(hex).ok());
        match code.and_then(|hex| u8::from_str_radix(hex, 16).ok()).filter(|_| *first == b'%') {
            Some(byte) => {
                bytes.push(byte);
                rest = &tail[2..];
            }
            None => bytes.push(*first),
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// A REST error. Version 1.0 has the form of `google.rpc.Status`.
fn refuse(code: i64, message: &str, version: &str) -> Response {
    let known = ERRORS.iter().find(|k| k.code == code);
    let status = known.map_or(400, |k| k.status);
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST);
    if version == "0.3" {
        let body = json!({ "code": code, "message": message });
        return (status, axum::Json(body)).into_response();
    }
    let body = json!({ "error": {
        "code": status.as_u16(),
        "status": known.map_or("INVALID_ARGUMENT", |k| k.grpc),
        "message": message,
        "details": details(code).into_iter().collect::<Vec<_>>(),
    } });
    (status, [(CONTENT_TYPE, REST_JSON)], body.to_string()).into_response()
}

fn events_response(events: Events, form: impl Fn(&Value) -> Value + Send + 'static) -> Response {
    let body = stream::unfold((events, form), |(mut events, form)| async move {
        let item = match events.recv().await? {
            Some(event) => Ok(format!("data: {}\n\n", form(&event))),
            // An error here breaks the connection, as a lost network does.
            None => Err(std::io::Error::other("the script drops the connection")),
        };
        Some((item, (events, form)))
    });
    ([(CONTENT_TYPE, "text/event-stream")], Body::from_stream(body)).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_path_names_one_operation() {
        let cases = [
            ("GET", "/tasks/a%2Fb", Some((Op::GetTask, "a/b"))),
            ("POST", "/tasks/a:cancel", Some((Op::CancelTask, "a"))),
            ("GET", "/tasks/a:cancel", None),
            ("GET", "/tasks/a:subscribe", Some((Op::SubscribeToTask, "a"))),
            ("POST", "/tasks/a:subscribe", Some((Op::SubscribeToTask, "a"))),
            ("GET", "/tasks/a/pushNotificationConfigs", Some((Op::ListPushConfigs, "a"))),
            ("GET", "/tasks/a/b", None),
            ("POST", "/tasks/a", None),
            ("GET", "/message:send", None),
        ];
        for (method, path, expected) in cases {
            let found = find(&method.parse().unwrap(), path);
            let expected = expected.map(|(op, id)| (op, id.to_owned()));
            assert_eq!(found, expected, "{method} {path}");
        }
    }

    #[test]
    fn a_strange_escape_stays_as_it_is() {
        assert_eq!(unescape("%zz%4"), "%zz%4");
        assert_eq!(unescape("%é"), "%é");
        assert_eq!(unescape("a%20b"), "a b");
    }
}
