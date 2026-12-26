//! JSON-RPC 2.0 messages, and a client that owns one connection.

use serde_json::{Value, json};

use crate::duplex::Duplex;
use crate::error::{Error, Result};
use crate::json;

pub const PARSE_ERROR: i64 = -32700;
pub const INVALID_REQUEST: i64 = -32600;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
pub const INTERNAL_ERROR: i64 = -32603;

/// A message with a null or absent `params` has none.
pub fn request(id: &Value, method: &str, params: &Value) -> Value {
    let mut message = notification(method, params);
    message["id"] = id.clone();
    message
}

pub fn notification(method: &str, params: &Value) -> Value {
    let mut message = json!({ "jsonrpc": "2.0", "method": method });
    if !params.is_null() {
        message["params"] = params.clone();
    }
    message
}

pub fn response(id: &Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

pub fn error(id: &Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

pub fn error_with(id: &Value, code: i64, message: &str, data: Value) -> Value {
    let mut answer = error(id, code, message);
    answer["error"]["data"] = data;
    answer
}

#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    Request { id: Value, method: String, params: Value },
    Notification { method: String, params: Value },
    Response { id: Value, result: std::result::Result<Value, Value> },
}

impl Message {
    /// Reads one message. The error says what is wrong with it.
    pub fn read(value: &Value) -> std::result::Result<Self, String> {
        let map = value.as_object().ok_or("a message must be one JSON object")?;
        if map.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return Err("`jsonrpc` must be \"2.0\"".into());
        }
        let id = map.get("id");
        if id.is_some_and(|id| !(id.is_string() || id.is_number() || id.is_null())) {
            return Err("`id` must be a string or a number".into());
        }
        if let Some(method) = map.get("method") {
            let method = method.as_str().ok_or("`method` must be a string")?.to_owned();
            let params = map.get("params").cloned().unwrap_or(Value::Null);
            return match id {
                Some(Value::Null) => Err("the `id` of a request must not be null".into()),
                Some(id) => Ok(Self::Request { id: id.clone(), method, params }),
                None => Ok(Self::Notification { method, params }),
            };
        }
        let id = id.ok_or("a message needs `method` or `id`")?.clone();
        match (map.get("result"), map.get("error")) {
            (Some(result), None) => Ok(Self::Response { id, result: Ok(result.clone()) }),
            (None, Some(error)) if error["code"].is_i64() && error["message"].is_string() => {
                Ok(Self::Response { id, result: Err(error.clone()) })
            }
            (None, Some(_)) => Err("`error` needs an integer `code` and a `message`".into()),
            _ => Err("an answer needs either `result` or `error`".into()),
        }
    }
}

/// Sends requests with new ids, and reads messages one at a time.
pub struct RpcClient {
    pub link: Duplex,
    last_id: u64,
}

impl RpcClient {
    pub fn new(link: Duplex) -> Self {
        Self { link, last_id: 0 }
    }

    pub fn send(&self, message: &Value) -> Result<()> {
        self.link.send(message.to_string())
    }

    /// Sends a request and returns its id. The answer comes with [`Self::next`].
    pub fn request(&mut self, method: &str, params: &Value) -> Result<Value> {
        self.last_id += 1;
        let id = Value::from(self.last_id);
        self.send(&request(&id, method, params))?;
        Ok(id)
    }

    pub async fn next(&mut self) -> Result<Message> {
        let text = self.link.receive().await.ok_or_else(Error::closed)??;
        let value = json::read(text.as_bytes()).map_err(|e| {
            Error::protocol("not_json", format!("the agent sent text that is not JSON: {e}"))
        })?;
        Message::read(&value).map_err(|why| {
            Error::protocol("bad_message", format!("the agent sent a bad message: {why}"))
                .data(value)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_form_of_a_message_is_read_or_refused() {
        let good = [
            json!({"jsonrpc":"2.0","id":1,"method":"m","params":{"a":1}}),
            json!({"jsonrpc":"2.0","method":"m"}),
            json!({"jsonrpc":"2.0","id":"x","result":null}),
            json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"bad"}}),
        ];
        for value in good {
            assert!(Message::read(&value).is_ok(), "{value}");
        }
        let bad = [
            json!([]),
            json!({"id":1,"method":"m"}),
            json!({"jsonrpc":"2.0","id":null,"method":"m"}),
            json!({"jsonrpc":"2.0","id":{},"method":"m"}),
            json!({"jsonrpc":"2.0","id":1,"method":5}),
            json!({"jsonrpc":"2.0"}),
            json!({"jsonrpc":"2.0","id":1}),
            json!({"jsonrpc":"2.0","id":1,"result":1,"error":{"code":1,"message":""}}),
            json!({"jsonrpc":"2.0","id":1,"error":{"code":"1","message":""}}),
        ];
        for value in bad {
            assert!(Message::read(&value).is_err(), "{value}");
        }
    }
}
