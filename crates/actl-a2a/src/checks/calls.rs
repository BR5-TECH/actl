//! Checks of single calls. None of them starts work of a correct agent.

use actl_core::jsonrpc::{METHOD_NOT_FOUND, PARSE_ERROR};
use actl_core::{CheckContext, Target, Verdict};
use reqwest::Method;
use reqwest::header::CONTENT_TYPE;
use serde_json::{Value, json};

use super::raw::{channel, channel_as, done, refused};
use crate::client::message;
use crate::codec::{Binding, Op};
use crate::schema;

const UNKNOWN: &str = "00000000-0000-4000-8000-000000000000";
const NOT_FOUND: i64 = -32001;

pub async fn card_is_valid(context: &CheckContext<'_>) -> Verdict {
    let card = &context.probe().await.about;
    let version = context.version.id;
    // An agent of version 1.0 can also list an address of version 0.3. Its card
    // has the form of the new version.
    let form = if version == "0.3" && card["protocolVersion"].is_null() { "1.0" } else { version };
    match schema::problem(form, "AgentCard", card) {
        Some(problem) => Verdict::fail_with(problem, card.clone()),
        None => Verdict::Pass,
    }
}

pub async fn extended_card_is_declared(context: &CheckContext<'_>) -> Verdict {
    if context.probe().await.about["capabilities"]["extendedAgentCard"] == true {
        return Verdict::skip("the agent declares an extended card");
    }
    let work = async {
        let channel = channel(context).await?;
        Ok(refused(context.limit(channel.call(Op::GetExtendedCard, &json!({}))).await, -32004))
    };
    done(work.await)
}

pub async fn unknown_version_is_refused(context: &CheckContext<'_>) -> Verdict {
    let work = async {
        let mut channel = channel(context).await?;
        channel.version_header = Some("99.0".into());
        Ok(refused(
            context.limit(channel.call(Op::GetTask, &json!({ "id": UNKNOWN }))).await,
            -32009,
        ))
    };
    done(work.await)
}

/// The names of version 1.0 do not exist in version 0.3. An agent that reads the
/// request as version 0.3 cannot answer that the task is unknown.
pub async fn missing_version_is_old(context: &CheckContext<'_>) -> Verdict {
    let work = async {
        let mut channel = channel(context).await?;
        channel.version_header = None;
        Ok(match context.limit(channel.call(Op::GetTask, &json!({ "id": UNKNOWN }))).await {
            Err(error) if error.rpc_code == Some(NOT_FOUND) => Verdict::Fail {
                why: "the agent answered with the meaning of version 1.0".into(),
                seen: error.data,
            },
            Err(error) if error.code == "agent_error" || error.code == "http_status" => {
                Verdict::Pass
            }
            Err(error) => Verdict::from(error),
            Ok(result) => Verdict::fail_with("the agent gave an unknown task", result),
        })
    };
    done(work.await)
}

pub async fn unknown_method_is_refused(context: &CheckContext<'_>) -> Verdict {
    let work = async {
        let channel = channel(context).await?;
        if channel.binding == Binding::Rest {
            return Ok(Verdict::skip("the rule is about JSON-RPC"));
        }
        Ok(refused(context.limit(channel.raw("ActlUnknown", &json!({}))).await, METHOD_NOT_FOUND))
    };
    done(work.await)
}

pub async fn bad_json_is_answered(context: &CheckContext<'_>) -> Verdict {
    let work = async {
        let channel = channel(context).await?;
        if channel.binding == Binding::Rest {
            return Ok(Verdict::skip("the rule is about JSON-RPC"));
        }
        let request = channel
            .http
            .request(Method::POST, &channel.interface.url)
            .header(CONTENT_TYPE, "application/json")
            .header("A2A-Version", context.version.id)
            .body("{ not json");
        let response = context.limit(channel.http.send(request)).await?;
        let body = context.limit(channel.http.json(response)).await?;
        let code = &body["error"]["code"];
        Ok(Verdict::of(*code == PARSE_ERROR, format!("the error is {code}"), &body))
    };
    done(work.await)
}

pub async fn unknown_task_is_refused(context: &CheckContext<'_>) -> Verdict {
    let work = async {
        let channel = channel(context).await?;
        Ok(refused(
            context.limit(channel.call(Op::GetTask, &json!({ "id": UNKNOWN }))).await,
            NOT_FOUND,
        ))
    };
    done(work.await)
}

pub async fn message_needs_a_known_task(context: &CheckContext<'_>) -> Verdict {
    let work = async {
        let channel = channel(context).await?;
        let params = message("This task does not exist.", None, Some(UNKNOWN));
        Ok(refused(context.limit(channel.call(Op::SendMessage, &params)).await, NOT_FOUND))
    };
    done(work.await)
}

pub async fn tasks_are_listed(context: &CheckContext<'_>) -> Verdict {
    let work = async {
        let channel = channel(context).await?;
        let list = context.limit(channel.call(Op::ListTasks, &json!({}))).await?;
        if let Some(problem) = schema::problem("1.0", "ListTasksResponse", &list) {
            return Ok(Verdict::fail_with(problem, list));
        }
        let tasks = list["tasks"].as_array().cloned().unwrap_or_default();
        if let Some(task) = tasks.iter().find(|t| t.get("artifacts").is_some()) {
            let why = "a task shows its artifacts, and the client did not ask for them";
            return Ok(Verdict::fail_with(why, task.clone()));
        }
        // Times in the same form sort as text.
        let times: Vec<&str> =
            tasks.iter().filter_map(|t| t["status"]["timestamp"].as_str()).collect();
        let in_order = times.windows(2).all(|pair| pair[0] >= pair[1]);
        Ok(Verdict::of(in_order, "the newest task is not the first", &json!(times)))
    };
    done(work.await)
}

pub async fn push_is_declared(context: &CheckContext<'_>) -> Verdict {
    if context.probe().await.about["capabilities"]["pushNotifications"] == true {
        return Verdict::skip("the agent declares push notifications");
    }
    let work = async {
        let channel = channel(context).await?;
        Ok(refused(
            context.limit(channel.call(Op::ListPushConfigs, &json!({ "taskId": UNKNOWN }))).await,
            -32003,
        ))
    };
    done(work.await)
}

pub async fn token_is_needed(context: &CheckContext<'_>) -> Verdict {
    if context.target.bearer.is_none() {
        return Verdict::skip("the target has no token");
    }
    let target = Target { bearer: None, ..context.target.clone() };
    let work = async {
        let channel = channel_as(context, &target).await?;
        let result: actl_core::Result<Value> =
            context.limit(channel.call(Op::GetTask, &json!({ "id": UNKNOWN }))).await;
        Ok(match result {
            Err(error) if error.code == "rejected" => Verdict::Pass,
            Err(error) if error.rpc_code == Some(NOT_FOUND) => {
                Verdict::fail("the agent took a request with no token")
            }
            Err(error) => Verdict::from(error),
            Ok(_) => Verdict::fail("the agent took a request with no token"),
        })
    };
    done(work.await)
}
