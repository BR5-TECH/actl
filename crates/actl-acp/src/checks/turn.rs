//! Checks of a turn. Most of them read the shared one.

use actl_core::jsonrpc::Message;
use actl_core::{CheckContext, Direction, Outcome, Result, Verdict};
use serde_json::{Value, json};

use super::raw::Raw;

/// A prompt whose answer is long enough to cancel.
const LONG_PROMPT: &str =
    "Count from 1 to 500 in words, with one number on each line. Do not use a tool.";

/// The messages of the agent from the shared prompt on, with the id of the
/// prompt.
async fn from_prompt(
    context: &CheckContext<'_>,
) -> std::result::Result<(Value, Vec<Value>), Verdict> {
    let frames = &context.turn().await?.frames;
    let is_prompt = |m: &Value| m["method"] == "session/prompt";
    let start = frames.iter().position(|f| f.message().is_some_and(is_prompt)).unwrap_or_default();
    let id = frames[start].message().map(|m| m["id"].clone()).unwrap_or_default();
    let received = frames[start..].iter().filter(|f| f.direction == Direction::Receive);
    Ok((id, received.filter_map(|f| f.message().cloned()).collect()))
}

fn is_answer(message: &Value, id: &Value) -> bool {
    message["method"].is_null() && message["id"] == *id
}

fn update_kind(message: &Value) -> Option<&str> {
    message["params"]["update"]["sessionUpdate"].as_str()
}

pub async fn ends(context: &CheckContext<'_>) -> Verdict {
    let probe = context.probe().await;
    if let Some(error) = &probe.error {
        return Verdict::from(error.clone());
    }
    match probe.report.outcome {
        Some(Outcome::Failed) => Verdict::fail(format!(
            "the turn failed: {}",
            probe.report.detail.as_deref().unwrap_or("no reason")
        )),
        _ if probe.report.detail.is_none() => Verdict::fail("the end has no stop reason"),
        _ => Verdict::Pass,
    }
}

pub async fn has_no_late_update(context: &CheckContext<'_>) -> Verdict {
    let (id, messages) = match from_prompt(context).await {
        Ok(found) => found,
        Err(verdict) => return verdict,
    };
    let Some(end) = messages.iter().position(|m| is_answer(m, &id)) else {
        return Verdict::fail("the prompt has no answer");
    };
    let belongs = |kind: &str| {
        matches!(
            kind,
            "agent_message_chunk" | "agent_thought_chunk" | "tool_call" | "tool_call_update"
        )
    };
    match messages[end..].iter().find(|m| update_kind(m).is_some_and(belongs)) {
        Some(late) => Verdict::fail_with("an update came after the end of the turn", late.clone()),
        None => Verdict::Pass,
    }
}

pub async fn reports_its_states(context: &CheckContext<'_>) -> Verdict {
    let (_, messages) = match from_prompt(context).await {
        Ok(found) => found,
        Err(verdict) => return verdict,
    };
    let states = messages.iter().filter(|m| update_kind(m) == Some("state_update"));
    for message in states {
        match message["params"]["update"]["state"].as_str() {
            Some("running" | "requires_action") => return Verdict::Pass,
            Some("idle") => {
                return Verdict::fail_with("`idle` came with no `running`", message.clone());
            }
            _ => {}
        }
    }
    Verdict::fail("the agent reported no state")
}

pub async fn reports_the_prompt(context: &CheckContext<'_>) -> Verdict {
    let (id, messages) = match from_prompt(context).await {
        Ok(found) => found,
        Err(verdict) => return verdict,
    };
    let answer = messages.iter().find(|m| is_answer(m, &id)).cloned().unwrap_or_default();
    let named = &answer["result"]["messageId"];
    let reported = messages
        .iter()
        .filter(|m| matches!(update_kind(m), Some("user_message" | "user_message_chunk")))
        .any(|m| m["params"]["update"]["messageId"] == *named);
    Verdict::of(
        named.is_string() && reported,
        format!("no user message has the id {named} of the answer"),
        &answer,
    )
}

pub async fn can_be_cancelled(context: &CheckContext<'_>) -> Verdict {
    let work = async {
        let mut raw = Raw::ready(context).await?;
        let session = raw.new_session().await?;
        raw.seen.clear();
        let id = json!("cancelled");
        let params = json!({
            "sessionId": session,
            "prompt": [{ "type": "text", "text": LONG_PROMPT }],
        });
        raw.link.send(actl_core::jsonrpc::request(&id, "session/prompt", &params).to_string())?;
        let mut cancel_sent = false;
        loop {
            let message = raw.next().await?;
            if let Some(verdict) = cancelled_end(context.version.id, &message, &id) {
                return Ok(verdict);
            }
            if message["method"] == "session/request_permission" {
                let answer = json!({ "outcome": { "outcome": "cancelled" } });
                raw.link.send(actl_core::jsonrpc::response(&message["id"], answer).to_string())?;
            }
            // The first text shows that the turn runs.
            let started = update_kind(&message).is_some_and(|kind| {
                matches!(kind, "agent_message_chunk" | "agent_thought_chunk" | "agent_message")
            });
            if started && !cancel_sent {
                cancel_sent = true;
                let params = json!({ "sessionId": session });
                let cancel = actl_core::jsonrpc::notification("session/cancel", &params);
                raw.link.send(cancel.to_string())?;
            }
        }
    };
    let result: Result<Verdict> = work.await;
    result.unwrap_or_else(Verdict::from)
}

/// The verdict where `message` ends the turn.
fn cancelled_end(version: &str, message: &Value, id: &Value) -> Option<Verdict> {
    let is_answer = is_answer(message, id);
    if is_answer && let Ok(Message::Response { result: Err(error), .. }) = Message::read(message) {
        return Some(Verdict::fail_with("the turn ended with an error", error));
    }
    let reason = if version == "1" {
        if !is_answer {
            return None;
        }
        &message["result"]["stopReason"]
    } else {
        let update = &message["params"]["update"];
        if update["sessionUpdate"] != "state_update" || update["state"] != "idle" {
            return None;
        }
        // The state of a new session is no end of the turn.
        update.get("stopReason")?
    };
    Some(match reason.as_str() {
        Some("cancelled") => Verdict::Pass,
        // The agent can be faster than the cancel.
        Some("end_turn") => Verdict::skip("the turn was complete before the cancel arrived"),
        _ => Verdict::fail_with(format!("the stop reason is {reason}"), message.clone()),
    })
}
