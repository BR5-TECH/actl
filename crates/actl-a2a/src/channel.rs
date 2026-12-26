//! Calls of one A2A address, on its binding and in its version.

use actl_core::http::{EVENT_STREAM, EventStream, HttpClient, JSON, content_type};
use actl_core::jsonrpc::request;
use actl_core::{Error, Result};
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use reqwest::{Method, Response};
use serde_json::{Value, json};

use crate::codec::{Binding, Codec, Interface, Op, escape, rest_route};

/// One error of the protocol: its name in the details, its code on JSON-RPC,
/// and its HTTP status with the name of the gRPC status on REST.
pub struct Known {
    pub reason: &'static str,
    pub code: i64,
    pub status: u16,
    pub grpc: &'static str,
}

const fn known(reason: &'static str, code: i64, status: u16, grpc: &'static str) -> Known {
    Known { reason, code, status, grpc }
}

pub const ERRORS: [Known; 9] = [
    known("TASK_NOT_FOUND", -32001, 404, "NOT_FOUND"),
    known("TASK_NOT_CANCELABLE", -32002, 400, "FAILED_PRECONDITION"),
    known("PUSH_NOTIFICATION_NOT_SUPPORTED", -32003, 400, "FAILED_PRECONDITION"),
    known("UNSUPPORTED_OPERATION", -32004, 400, "FAILED_PRECONDITION"),
    known("CONTENT_TYPE_NOT_SUPPORTED", -32005, 400, "INVALID_ARGUMENT"),
    known("INVALID_AGENT_RESPONSE", -32006, 500, "INTERNAL"),
    known("EXTENDED_AGENT_CARD_NOT_CONFIGURED", -32007, 400, "FAILED_PRECONDITION"),
    known("EXTENSION_SUPPORT_REQUIRED", -32008, 400, "FAILED_PRECONDITION"),
    known("VERSION_NOT_SUPPORTED", -32009, 400, "FAILED_PRECONDITION"),
];

pub const REST_JSON: &str = "application/a2a+json";

pub struct Channel {
    pub http: HttpClient,
    pub interface: Interface,
    pub binding: Binding,
    pub codec: Box<dyn Codec>,
    /// The value of `A2A-Version`. A check sets another one, or none.
    pub version_header: Option<String>,
    last_id: std::sync::atomic::AtomicU64,
}

impl Channel {
    pub fn new(
        http: HttpClient,
        interface: Interface,
        binding: Binding,
        codec: Box<dyn Codec>,
    ) -> Self {
        let version_header = Some(codec.version().to_owned());
        Self { http, interface, binding, codec, version_header, last_id: 0.into() }
    }

    /// Calls an operation. The parameters and the result have the form of
    /// version 1.0.
    pub async fn call(&self, op: Op, params: &Value) -> Result<Value> {
        let response = self.send(op, params, JSON).await?;
        let result = self.read(response, op).await?;
        Ok(self.codec.result_in(op, &result, self.binding))
    }

    pub async fn stream(&self, op: Op, params: &Value) -> Result<TaskStream<'_>> {
        let response = self.send(op, params, EVENT_STREAM).await?;
        if response.status().is_success() && content_type(&response) == EVENT_STREAM {
            return Ok(TaskStream { channel: self, op, events: self.http.events(response) });
        }
        // An error before the first event comes as a normal answer.
        let result = self.read(response, op).await?;
        Err(Error::protocol("no_stream", "the agent answered a stream request with one object")
            .data(result))
    }

    /// Sends one raw JSON-RPC call and returns its answer as it is.
    pub async fn raw(&self, method: &str, params: &Value) -> Result<Value> {
        let accept = format!("{JSON}, {EVENT_STREAM}");
        let response = self.post_rpc(&self.rpc(method, params), &accept).await?;
        if content_type(&response) != EVENT_STREAM {
            return self.read(response, Op::GetTask).await;
        }
        let mut events = self.http.events(response);
        let mut results = Vec::new();
        while let Some(event) = events.next().await? {
            results.push(self.unwrap(&parse(&event.data)?, method)?);
        }
        Ok(results.into())
    }

    fn rpc(&self, method: &str, params: &Value) -> Value {
        let id = self.last_id.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        request(&json!(id), method, params)
    }

    async fn post_rpc(&self, body: &Value, accept: &str) -> Result<Response> {
        let mut headers = Vec::new();
        if let Some(version) = &self.version_header {
            headers.push(("A2A-Version", version.as_str()));
        }
        self.http.post(&self.interface.url, body, accept, &headers).await
    }

    async fn send(&self, op: Op, params: &Value, accept: &str) -> Result<Response> {
        let mut params = params.clone();
        if let Some(message) = params.get("message") {
            params["message"] = self.codec.message_out(message, self.binding);
        }
        if let Some(tenant) = &self.interface.tenant {
            params["tenant"] = json!(tenant);
        }
        if self.binding == Binding::JsonRpc {
            let method = self.codec.method(op).ok_or_else(|| self.missing(op))?;
            return self.post_rpc(&self.rpc(method, &params), accept).await;
        }
        self.send_rest(op, params, accept).await
    }

    async fn send_rest(&self, op: Op, mut params: Value, accept: &str) -> Result<Response> {
        if self.codec.method(op).is_none() {
            return Err(self.missing(op));
        }
        // The task is a part of the path. The rest goes to the body or the query.
        let mut id = String::new();
        if let Some(map) = params.as_object_mut() {
            let name = if op == Op::ListPushConfigs { "taskId" } else { "id" };
            if !matches!(op, Op::SendMessage | Op::SendStreamingMessage) {
                let found = map.shift_remove(name);
                id = found.and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default();
            }
        }
        let (method, path) = rest_route(op, &id);
        let path = if op == Op::GetExtendedCard && self.codec.version() == "0.3" {
            "/card".to_owned()
        } else {
            path
        };
        let base = self.interface.url.trim_end_matches('/');
        let mut url = format!("{base}{}{path}", self.codec.rest_prefix());
        let is_get = method == Method::GET;
        if is_get {
            let pairs: Vec<String> = params
                .as_object()
                .into_iter()
                .flatten()
                .map(|(name, value)| {
                    let value = value.as_str().map_or_else(|| value.to_string(), str::to_owned);
                    format!("{}={}", escape(name), escape(&value))
                })
                .collect();
            if !pairs.is_empty() {
                url = format!("{url}?{}", pairs.join("&"));
            }
        }
        let accept = match (accept, self.codec.version()) {
            (JSON, "1.0") => format!("{REST_JSON}, {JSON}"),
            _ => accept.to_owned(),
        };
        let mut request = self.http.request(method, &url).header(ACCEPT, accept);
        if let Some(version) = &self.version_header {
            request = request.header("A2A-Version", version);
        }
        if !is_get {
            let kind = if self.codec.version() == "1.0" { REST_JSON } else { JSON };
            self.http.trace.message(actl_core::Direction::Send, "http", &params.to_string());
            request = request.header(CONTENT_TYPE, kind).body(params.to_string());
        }
        self.http.send(request).await
    }

    fn missing(&self, op: Op) -> Error {
        Error::usage("no_operation", format!("A2A {} has no {op:?}", self.codec.version()))
    }

    /// Reads an answer that is one object.
    async fn read(&self, response: Response, op: Op) -> Result<Value> {
        let status = response.status();
        let mut text = self.http.text(response).await?;
        if !status.is_success() {
            text = self.http.trace.mask(&text);
        }
        // A refused token can come with an error of JSON-RPC too. The status is
        // what tells a client to sign in.
        if matches!(status.as_u16(), 401 | 403) {
            return Err(self.http.refused(status, &text));
        }
        let body = actl_core::json::read(text.as_bytes()).ok();
        if self.binding == Binding::JsonRpc {
            return match body {
                // The error of the protocol says more than the status.
                Some(body) if body["error"].is_object() || status.is_success() => {
                    self.unwrap(&body, &format!("{op:?}"))
                }
                _ if status.is_success() => {
                    Err(Error::protocol("not_json", "the answer is not JSON"))
                }
                _ => Err(self.http.refused(status, &text)),
            };
        }
        match body {
            Some(body) if status.is_success() => Ok(body),
            Some(body) => Err(rest_error(&body, op)
                .unwrap_or_else(|| self.http.refused(status, &text).data(body.clone()))),
            None if status.is_success() => {
                Err(Error::protocol("not_json", "the answer is not JSON"))
            }
            None => Err(self.http.refused(status, &text)),
        }
    }

    /// Takes the result out of a JSON-RPC answer.
    fn unwrap(&self, body: &Value, method: &str) -> Result<Value> {
        if self.binding == Binding::Rest {
            return Ok(body.clone());
        }
        // Each call has its own exchange, so a wrong id cannot mix two answers.
        // It is still an error that a client with one connection would meet.
        let newest = self.last_id.load(std::sync::atomic::Ordering::Relaxed);
        let is_ours = body["id"].as_u64().is_some_and(|id| (1..=newest).contains(&id));
        // An agent that cannot read the request has no id to send back.
        let has_no_id = body["id"].is_null() && body["error"].is_object();
        if !is_ours && !has_no_id {
            return Err(Error::protocol(
                "wrong_id",
                format!("the answer has the id {}, which no request has", body["id"]),
            )
            .data(body.clone()));
        }
        if body["error"].is_object() {
            return Err(Error::rpc(method, &body["error"]));
        }
        body.get("result").cloned().ok_or_else(|| {
            Error::protocol("bad_message", "the answer has no `result` and no `error`")
                .data(body.clone())
        })
    }
}

fn parse(text: &str) -> Result<Value> {
    actl_core::json::read(text.as_bytes())
        .map_err(|e| Error::protocol("not_json", format!("an event is not JSON: {e}")))
}

/// Reads the error of the protocol from a REST answer. Version 1.0 names the
/// reason in the details, and version 0.3 sends the code itself.
fn rest_error(body: &Value, op: Op) -> Option<Error> {
    let error = if body["error"].is_object() { &body["error"] } else { body };
    let details = error["details"].as_array().map(Vec::as_slice).unwrap_or_default();
    let reason = details.iter().find_map(|d| d["reason"].as_str());
    let code = match reason {
        Some(reason) => ERRORS.iter().find(|k| k.reason == reason).map(|k| k.code),
        None => error["code"].as_i64().filter(|c| *c < 0),
    }?;
    let message = error["message"].as_str().unwrap_or("no message");
    let mut found = Error::rpc(&format!("{op:?}"), &json!({ "code": code, "message": message }));
    found.data = Some(body.clone());
    Some(found)
}

/// The events of a task, in the form of version 1.0.
pub struct TaskStream<'a> {
    channel: &'a Channel,
    op: Op,
    events: EventStream,
}

impl TaskStream<'_> {
    pub async fn next(&mut self) -> Result<Option<Value>> {
        let Some(event) = self.events.next().await? else { return Ok(None) };
        let body = parse(&event.data)?;
        // An error in a stream has the form of the binding.
        if self.channel.binding == Binding::Rest && body["error"].is_object() {
            return Err(rest_error(&body, self.op).unwrap_or_else(|| {
                Error::new(actl_core::Kind::Agent, "agent_error", "the stream ended with an error")
                    .data(body)
            }));
        }
        let result = self.channel.unwrap(&body, &format!("{:?}", self.op))?;
        Ok(Some(self.channel.codec.result_in(self.op, &result, self.channel.binding)))
    }
}
