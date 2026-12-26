//! Checks of single requests. None of them starts a turn of a correct agent.

use actl_core::jsonrpc::{INVALID_PARAMS, INVALID_REQUEST, METHOD_NOT_FOUND, PARSE_ERROR};
use actl_core::{CheckContext, Result, Transport, Verdict};
use serde_json::{Value, json};

use super::raw::{Raw, refused};
use crate::schema;

/// The largest version number that the protocol allows.
const HIGHEST: u64 = 65535;
const NOT_FOUND: i64 = -32002;
const UNSUPPORTED_VERSION: i64 = -32022;

/// Turns an error of the connection into a failure.
fn done(result: Result<Verdict>) -> Verdict {
    result.unwrap_or_else(Verdict::from)
}

pub async fn version_is_limited(context: &CheckContext<'_>) -> Verdict {
    let work = async {
        let mut raw = Raw::open(context).await?;
        // The request has the fields of both versions, as a newer client sends.
        let mut params = raw.dialect.initialize(context.options);
        params["protocolVersion"] = json!(HIGHEST);
        params["info"] = json!({ "name": "actl", "version": env!("CARGO_PKG_VERSION") });
        params["capabilities"] = json!({});
        let answer = raw.ask(json!(1), "initialize", &params).await?;
        Ok(match answer {
            Ok(result) => {
                let selected = result["protocolVersion"].as_u64();
                let ok = selected.is_some_and(|v| (1..HIGHEST).contains(&v));
                let why = format!(
                    "for version {HIGHEST}, the agent selected {}",
                    result["protocolVersion"]
                );
                Verdict::of(ok, why, &result)
            }
            Err(error) => Verdict::fail_with(
                format!("for version {HIGHEST}, the agent must select its newest version"),
                error,
            ),
        })
    };
    done(work.await)
}

pub async fn version_zero_is_refused(context: &CheckContext<'_>) -> Verdict {
    let work = async {
        let mut raw = Raw::open(context).await?;
        let mut params = raw.dialect.initialize(context.options);
        params["protocolVersion"] = json!(0);
        // On HTTP, a refused initialize can come with an error status.
        let answer = raw.ask(json!(1), "initialize", &params).await?;
        Ok(match &answer {
            Err(error) if error["code"] == UNSUPPORTED_VERSION => {
                let data = &error["data"];
                let ok = data["requested"] == 0 && data["supported"].is_array();
                Verdict::of(ok, "its data must hold `requested` and `supported`", error)
            }
            _ => refused(&answer, UNSUPPORTED_VERSION),
        })
    };
    done(work.await)
}

pub async fn missing_version_is_refused(context: &CheckContext<'_>) -> Verdict {
    let work = async {
        let mut raw = Raw::open(context).await?;
        let mut params = raw.dialect.initialize(context.options);
        params.as_object_mut().map(|p| p.remove("protocolVersion"));
        Ok(refused(&raw.ask(json!(1), "initialize", &params).await?, INVALID_PARAMS))
    };
    done(work.await)
}

pub async fn initialize_comes_first(context: &CheckContext<'_>) -> Verdict {
    let work = async {
        let mut raw = Raw::open(context).await?;
        let params = raw.dialect.new_session(&context.options.cwd);
        Ok(refused(&raw.ask(json!(1), "session/new", &params).await?, INVALID_REQUEST))
    };
    done(work.await)
}

pub async fn unknown_method_is_refused(context: &CheckContext<'_>) -> Verdict {
    let work = async {
        let mut raw = Raw::ready(context).await?;
        Ok(refused(&raw.ask(json!(1), "_actl/unknown", &json!({})).await?, METHOD_NOT_FOUND))
    };
    done(work.await)
}

pub async fn batch_is_refused(context: &CheckContext<'_>) -> Verdict {
    if context.version.id == "1" && context.transport == Transport::Stdio {
        return Verdict::skip("version 1 has no rule about a batch on stdio");
    }
    let work = async {
        let mut raw = Raw::ready(context).await?;
        let request = |id| actl_core::jsonrpc::request(&json!(id), "_actl/unknown", &json!({}));
        raw.link.send(Value::from(vec![request(1), request(2)]).to_string())?;
        // An agent that answers each entry gives an answer with an id.
        let answer = raw.next().await?;
        if !answer["id"].is_null() {
            return Ok(Verdict::fail_with("the agent answered an entry of the batch", answer));
        }
        Ok(refused(&Err(answer["error"].clone()), INVALID_REQUEST))
    };
    done(work.await)
}

pub async fn bad_json_is_answered(context: &CheckContext<'_>) -> Verdict {
    let work = async {
        let mut raw = Raw::ready(context).await?;
        raw.link.send("{ not json".into())?;
        // A second request shows that the agent still works, and it ends the wait
        // for an agent that says nothing about the first text.
        let probe = raw.ask(json!("after"), "_actl/unknown", &json!({})).await;
        let parse_error = raw.seen.iter().find(|m| m["error"]["code"] == PARSE_ERROR);
        Ok(match (parse_error, probe) {
            (Some(answer), Ok(_)) => {
                Verdict::of(answer["id"].is_null(), "its id must be null", answer)
            }
            (_, Err(error)) => {
                let mut verdict = Verdict::from(error);
                if let Verdict::Fail { why, .. } = &mut verdict {
                    why.insert_str(0, "after bad JSON, the agent gave no more answers: ");
                }
                verdict
            }
            (None, Ok(_)) => Verdict::fail("the agent did not answer the bad JSON"),
        })
    };
    done(work.await)
}

pub async fn unknown_session_is_refused(context: &CheckContext<'_>) -> Verdict {
    const UNKNOWN: &str = "actl-unknown-session";
    let work = async {
        let mut raw = Raw::ready(context).await?;
        let params = json!({
            "sessionId": UNKNOWN,
            "prompt": [{ "type": "text", "text": "This session does not exist." }],
        });
        let answer = raw.ask(json!(1), "session/prompt", &params).await?;
        Ok(match (&answer, context.version.id) {
            (Err(_), "1") => Verdict::Pass,
            (Err(error), _) if error["code"] == NOT_FOUND => Verdict::of(
                error["data"]["sessionId"] == UNKNOWN,
                "its data must hold the `sessionId` of the request",
                error,
            ),
            _ => refused(&answer, NOT_FOUND),
        })
    };
    done(work.await)
}

pub async fn sessions_are_listed(context: &CheckContext<'_>) -> Verdict {
    let about = &context.probe().await.about;
    let list = &about["agentCapabilities"]["sessionCapabilities"]["list"];
    if context.version.id == "1" && !list.is_object() {
        return Verdict::skip("the agent does not offer session/list");
    }
    let work = async {
        let mut raw = Raw::ready(context).await?;
        let answer = raw.ask(json!(1), "session/list", &json!({})).await?;
        Ok(match answer {
            Ok(result) => {
                let set = schema::set(context.version.id);
                let problems = set.problems("ListSessionsResponse", &result);
                match problems.into_iter().next() {
                    Some(problem) => Verdict::fail_with(problem, result),
                    None => Verdict::Pass,
                }
            }
            Err(error) => Verdict::fail_with("the agent refused session/list", error),
        })
    };
    done(work.await)
}

/// Uses a session with no prompt, which must also give the end of a replay. The
/// session is resumed on its own connection, because the next process of a
/// stdio agent can be one that never saw it.
pub async fn replay_is_complete(context: &CheckContext<'_>) -> Verdict {
    let work = async {
        let mut raw = Raw::ready(context).await?;
        let session = raw.new_session().await?;
        let id = json!({ "sessionId": session });
        if let Err(error) = raw.ask(json!(1), "session/close", &id).await? {
            return Ok(Verdict::fail_with("the agent did not close its own session", error));
        }
        raw.seen.clear();
        let cwd = std::path::absolute(&context.options.cwd).unwrap_or_default();
        let params = json!({ "sessionId": session, "cwd": cwd, "replayFrom": { "type": "start" } });
        match raw.ask(json!(2), "session/resume", &params).await? {
            Err(error) if error["code"] == NOT_FOUND => {
                return Ok(Verdict::skip("the agent does not keep a session with no prompt"));
            }
            Err(error) => {
                return Ok(Verdict::fail_with("the agent did not resume its own session", error));
            }
            Ok(_) => {}
        }
        let is_end = |m: &&Value| m["params"]["update"]["sessionUpdate"] == "replay_complete";
        let ends = raw.seen.iter().filter(is_end).count();
        Ok(if ends == 1 {
            Verdict::Pass
        } else {
            Verdict::fail(format!("replay_complete came {ends} times before the answer"))
        })
    };
    done(work.await)
}
