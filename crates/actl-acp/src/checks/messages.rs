//! Checks that read the messages of the shared session.

use std::collections::HashMap;

use actl_core::jsonrpc::Message;
use actl_core::{CheckContext, Direction, FrameKind, Verdict};
use serde_json::json;

use crate::schema;

pub async fn are_json_rpc(context: &CheckContext<'_>) -> Verdict {
    for frame in context.probe().await.frames.iter().filter(|f| f.direction == Direction::Receive) {
        match &frame.kind {
            FrameKind::NotJson { text } => {
                let start: String = text.chars().take(200).collect();
                return Verdict::fail_with("the agent sent text that is not JSON", json!(start));
            }
            FrameKind::Message { body } => {
                if let Err(why) = Message::read(body) {
                    return Verdict::fail_with(why, body.clone());
                }
            }
            _ => {}
        }
    }
    Verdict::Pass
}

pub async fn match_the_schema(context: &CheckContext<'_>) -> Verdict {
    let version = context.version.id;
    let set = schema::set(version);
    let mut asked = HashMap::new();
    for frame in &context.probe().await.frames {
        let Some(body) = frame.message() else { continue };
        let Ok(message) = Message::read(body) else { continue };
        let (name, value) = match (frame.direction, message) {
            (Direction::Send, Message::Request { id, method, .. }) => {
                asked.insert(id.to_string(), method);
                continue;
            }
            (Direction::Receive, Message::Response { id, result: Ok(result) }) => {
                let method = asked.get(&id.to_string());
                (method.and_then(|m| schema::result_of(m)), result)
            }
            (Direction::Receive, Message::Response { result: Err(error), .. }) => {
                (Some("Error"), error)
            }
            (
                Direction::Receive,
                Message::Notification { method, params } | Message::Request { method, params, .. },
            ) => (schema::params_of(version, &method), params),
            _ => continue,
        };
        let Some(name) = name else { continue };
        if let Some(problem) = set.problems(name, &value).first() {
            return Verdict::fail_with(format!("it is no valid {name}. {problem}"), body.clone());
        }
    }
    Verdict::Pass
}
