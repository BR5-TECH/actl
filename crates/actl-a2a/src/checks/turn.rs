//! Checks of a task and its stream.

use std::time::Duration;

use actl_core::{CheckContext, Direction, Error, Outcome, Verdict};
use serde_json::{Value, json};

use super::raw::{channel, done, refused};
use crate::client::message;
use crate::codec::{Binding, Op, codec, is_settled, is_terminal};
use crate::schema;

/// A prompt whose answer is long enough to cancel.
const LONG_PROMPT: &str =
    "Count from 1 to 500 in words, with one number on each line. Do not use a tool.";

/// How long a stream can stay open after its task settled.
const CLOSE_LIMIT: Duration = Duration::from_secs(5);

/// The binding that the shared session used.
fn binding(context: &CheckContext<'_>, about: &Value) -> Binding {
    crate::card::select(about, context.version.id, context.options)
        .map_or(Binding::JsonRpc, |s| s.binding)
}

/// The results that the agent sent in the shared session, as they came.
async fn results(context: &CheckContext<'_>) -> std::result::Result<Vec<Value>, Verdict> {
    let probe = context.turn().await?;
    let binding = binding(context, &probe.about);
    let received = probe.frames.iter().filter(|f| f.direction == Direction::Receive);
    let bodies = received.filter_map(|f| f.message()).filter(|m| m["skills"].is_null());
    Ok(match binding {
        Binding::JsonRpc => bodies.filter_map(|m| m.get("result")).cloned().collect(),
        Binding::Rest => bodies.cloned().collect(),
    })
}

/// The same results in the form of version 1.0.
async fn events(context: &CheckContext<'_>) -> std::result::Result<Vec<Value>, Verdict> {
    let results = results(context).await?;
    let binding = binding(context, &context.probe().await.about);
    let codec = codec(context.version.id);
    Ok(results.iter().map(|r| codec.result_in(Op::SendStreamingMessage, r, binding)).collect())
}

fn state(event: &Value) -> Option<&str> {
    event["statusUpdate"]["status"]["state"].as_str().or(event["task"]["status"]["state"].as_str())
}

fn streams(about: &Value) -> bool {
    about["capabilities"]["streaming"] == true
}

const NO_STREAM: &str = "the agent does not stream";
const NO_TASK: &str = "the agent answered with a message and made no task";

/// The task of the shared session, where it is finished.
async fn finished_task(
    context: &CheckContext<'_>,
) -> std::result::Result<(String, String), Verdict> {
    let events = events(context).await?;
    let id = events.iter().find_map(|e| {
        e["task"]["id"].as_str().or(e["statusUpdate"]["taskId"].as_str()).map(str::to_owned)
    });
    let last = events.iter().rev().find_map(state).unwrap_or_default().to_owned();
    match id {
        None => Err(Verdict::skip(NO_TASK)),
        Some(_) if !is_terminal(&last) => {
            Err(Verdict::skip(format!("the test task is not finished, its state is {last}")))
        }
        Some(id) => Ok((id, last)),
    }
}

pub async fn messages_match_the_schema(context: &CheckContext<'_>) -> Verdict {
    let results = match results(context).await {
        Ok(results) => results,
        Err(verdict) => return verdict,
    };
    let version = context.version.id;
    let is_old = version == "0.3";
    let is_rest = binding(context, &context.probe().await.about) == Binding::Rest;
    for result in &results {
        // The REST form of version 0.3 has no JSON schema, so its content is
        // compared in the form of version 1.0.
        let (form, value) = if is_old && is_rest {
            ("1.0", codec("0.3").result_in(Op::SendStreamingMessage, result, Binding::Rest))
        } else {
            (version, result.clone())
        };
        let (name, inner) = if form == "0.3" {
            let name = match value["kind"].as_str() {
                Some("task") => "Task",
                Some("message") => "Message",
                Some("status-update") => "TaskStatusUpdateEvent",
                Some("artifact-update") => "TaskArtifactUpdateEvent",
                _ => return Verdict::fail_with("the `kind` is not known", result.clone()),
            };
            (name, value.clone())
        } else {
            let fields = value.as_object();
            let known = [
                ("task", "Task"),
                ("message", "Message"),
                ("statusUpdate", "TaskStatusUpdateEvent"),
                ("artifactUpdate", "TaskArtifactUpdateEvent"),
            ];
            let found = known.iter().find(|(field, _)| value.get(field).is_some());
            match (found, fields.map(serde_json::Map::len)) {
                (Some((field, name)), Some(1)) => (*name, value[field].clone()),
                _ => {
                    let why = "the result must hold one of task, message, statusUpdate, \
                               artifactUpdate";
                    return Verdict::fail_with(why, result.clone());
                }
            }
        };
        if let Some(problem) = schema::problem(form, name, &inner) {
            return Verdict::fail_with(format!("it is no valid {name}. {problem}"), result.clone());
        }
    }
    Verdict::Pass
}

pub async fn ends(context: &CheckContext<'_>) -> Verdict {
    let probe = context.probe().await;
    if let Some(error) = &probe.error {
        return Verdict::from(error.clone());
    }
    match probe.report.outcome {
        Some(Outcome::Failed) => Verdict::fail(format!(
            "the task failed: {}",
            probe.report.detail.as_deref().unwrap_or("no reason")
        )),
        _ => Verdict::Pass,
    }
}

pub async fn stream_starts_with_the_task(context: &CheckContext<'_>) -> Verdict {
    if !streams(&context.probe().await.about) {
        return Verdict::skip(NO_STREAM);
    }
    let events = match events(context).await {
        Ok(events) => events,
        Err(verdict) => return verdict,
    };
    let first = events.first().cloned().unwrap_or_default();
    if first.get("message").is_some() {
        return Verdict::of(
            events.len() == 1,
            "more events follow the message",
            &events[events.len() - 1],
        );
    }
    Verdict::of(first.get("task").is_some(), "the first event is no task and no message", &first)
}

pub async fn last_status_is_final(context: &CheckContext<'_>) -> Verdict {
    if !streams(&context.probe().await.about) {
        return Verdict::skip(NO_STREAM);
    }
    let results = match results(context).await {
        Ok(results) => results,
        Err(verdict) => return verdict,
    };
    let update = |r: &Value| {
        let inner = if r["kind"] == "status-update" { r } else { &r["statusUpdate"] };
        inner.is_object().then(|| inner.clone())
    };
    match results.iter().rev().find_map(update) {
        Some(last) => Verdict::of(last["final"] == true, "`final` is not true", &last),
        None => Verdict::skip("the stream had no status update"),
    }
}

/// Reads one own stream to the state that settles, and then to its end.
pub async fn stream_closes(context: &CheckContext<'_>) -> Verdict {
    if let Err(verdict) = context.turn().await {
        return verdict;
    }
    if !streams(&context.probe().await.about) {
        return Verdict::skip(NO_STREAM);
    }
    let work = async {
        let channel = channel(context).await?;
        let params = message(context.prompt, None, None);
        let mut stream = context.limit(channel.stream(Op::SendStreamingMessage, &params)).await?;
        let mut last = Value::Null;
        while !state(&last).is_some_and(is_settled) && last.get("message").is_none() {
            match context.limit(stream.next()).await? {
                Some(event) => last = event,
                None => {
                    let why = "the stream closed before the task settled";
                    return Ok(Verdict::fail_with(why, last));
                }
            }
        }
        // A last snapshot of the task is allowed here.
        let rest = async { while let Ok(Some(_)) = stream.next().await {} };
        Ok(match tokio::time::timeout(CLOSE_LIMIT, rest).await {
            Ok(()) => Verdict::Pass,
            Err(_) => Verdict::fail_with("the stream stays open after this event", last),
        })
    };
    done(work.await)
}

pub async fn streaming_is_declared(context: &CheckContext<'_>) -> Verdict {
    if streams(&context.probe().await.about) {
        return Verdict::skip("the agent declares streaming");
    }
    let work = async {
        let channel = channel(context).await?;
        let params = message(context.prompt, None, None);
        let result = context.limit(channel.stream(Op::SendStreamingMessage, &params)).await;
        Ok(refused(result.map(|_| json!("a stream")), -32004))
    };
    done(work.await)
}

pub async fn send_waits_for_the_task(context: &CheckContext<'_>) -> Verdict {
    if let Err(verdict) = context.turn().await {
        return verdict;
    }
    let work = async {
        let channel = channel(context).await?;
        let params = message(context.prompt, None, None);
        let result = context.limit(channel.call(Op::SendMessage, &params)).await?;
        if result["message"].is_object() {
            return Ok(Verdict::Pass);
        }
        let state = result["task"]["status"]["state"].as_str().unwrap_or("absent");
        Ok(Verdict::of(is_settled(state), format!("the state of the answer is {state}"), &result))
    };
    done(work.await)
}

pub async fn finished_task_takes_no_message(context: &CheckContext<'_>) -> Verdict {
    let (id, _) = match finished_task(context).await {
        Ok(task) => task,
        Err(verdict) => return verdict,
    };
    let work = async {
        let channel = channel(context).await?;
        let params = message("This task is finished.", None, Some(&id));
        Ok(refused(context.limit(channel.call(Op::SendMessage, &params)).await, -32004))
    };
    done(work.await)
}

pub async fn finished_task_is_kept(context: &CheckContext<'_>) -> Verdict {
    let (id, last) = match finished_task(context).await {
        Ok(task) => task,
        Err(verdict) => return verdict,
    };
    let work = async {
        let channel = channel(context).await?;
        let task = context.limit(channel.call(Op::GetTask, &json!({ "id": id }))).await?;
        let same = task["id"] == id && task["status"]["state"] == last;
        Ok(Verdict::of(same, format!("expected the task {id} with the state {last}"), &task))
    };
    done(work.await)
}

pub async fn finished_task_is_not_cancelled(context: &CheckContext<'_>) -> Verdict {
    let (id, _) = match finished_task(context).await {
        Ok(task) => task,
        Err(verdict) => return verdict,
    };
    let work = async {
        let channel = channel(context).await?;
        Ok(refused(context.limit(channel.call(Op::CancelTask, &json!({ "id": id }))).await, -32002))
    };
    done(work.await)
}

pub async fn finished_task_has_no_stream(context: &CheckContext<'_>) -> Verdict {
    if !streams(&context.probe().await.about) {
        return Verdict::skip(NO_STREAM);
    }
    let (id, _) = match finished_task(context).await {
        Ok(task) => task,
        Err(verdict) => return verdict,
    };
    let work = async {
        let channel = channel(context).await?;
        let params = json!({ "id": id });
        let open = async {
            // Some servers send the error as the first event.
            let mut stream = channel.stream(Op::SubscribeToTask, &params).await?;
            Ok(stream.next().await?.unwrap_or_default())
        };
        Ok(refused(context.limit(open).await, -32004))
    };
    done(work.await)
}

pub async fn can_be_cancelled(context: &CheckContext<'_>) -> Verdict {
    if !streams(&context.probe().await.about) {
        return Verdict::skip(NO_STREAM);
    }
    let work = async {
        let channel = channel(context).await?;
        let params = message(LONG_PROMPT, None, None);
        let mut stream = context.limit(channel.stream(Op::SendStreamingMessage, &params)).await?;
        let mut cancelled = false;
        while let Some(event) = context.limit(stream.next()).await? {
            if event.get("message").is_some() {
                return Ok(Verdict::skip(NO_TASK));
            }
            match state(&event) {
                Some("TASK_STATE_CANCELED") => return Ok(Verdict::Pass),
                Some(state) if is_settled(state) && !cancelled => {
                    return Ok(Verdict::skip("the task was complete before the cancel"));
                }
                Some(state) if is_settled(state) => {
                    let why = format!("the state after the cancel is {state}");
                    return Ok(Verdict::fail_with(why, event));
                }
                _ => {}
            }
            let task = event["statusUpdate"]["taskId"].as_str().or(event["task"]["id"].as_str());
            if let Some(task) = task.filter(|_| !cancelled) {
                cancelled = true;
                match cancel(context, &channel, task).await {
                    Ok(()) => {}
                    Err(error) if matches!(error.rpc_code, Some(-32002 | -32004)) => {
                        return Ok(Verdict::skip("the agent cannot cancel this task"));
                    }
                    Err(error) => return Err(error),
                }
            }
        }
        Ok(Verdict::fail("the stream closed before the task settled"))
    };
    done(work.await)
}

async fn cancel(
    context: &CheckContext<'_>,
    channel: &crate::channel::Channel,
    task: &str,
) -> std::result::Result<(), Error> {
    context.limit(channel.call(Op::CancelTask, &json!({ "id": task }))).await.map(|_| ())
}
