//! Checks of the input that the agent takes and refuses.

use actl_core::http::{EVENT_STREAM, HttpClient, JSON, content_type};
use actl_core::{CheckContext, Error, Result, Target, Trace, Verdict};
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use reqwest::{Method, Response};
use serde_json::{Value, json};

use crate::client::{run_input, user_message};
use crate::pipeline::Conversation;

struct Sender<'a> {
    context: &'a CheckContext<'a>,
    http: HttpClient,
}

impl<'a> Sender<'a> {
    fn new(context: &'a CheckContext<'a>, target: &Target) -> Result<Self> {
        Ok(Self { context, http: HttpClient::new(target, context.trace.clone(), false)? })
    }

    async fn send(&self, body: String) -> Result<Response> {
        let request = self
            .http
            .request(Method::POST, self.context.target.as_url()?)
            .header(CONTENT_TYPE, JSON)
            .header(ACCEPT, EVENT_STREAM)
            .body(body);
        self.context.limit(self.http.send(request)).await
    }

    /// Reads the events of an answer up to the start of the run.
    async fn started(&self, response: Response) -> Result<Value> {
        let status = response.status();
        if !status.is_success() {
            let body = self.context.limit(self.http.text(response)).await?;
            return Err(self.http.refused(status, &body));
        }
        let mut events = self.http.events(response);
        while let Some(event) = self.context.limit(events.next()).await? {
            let event = actl_core::json::read(event.data.as_bytes()).unwrap_or_default();
            match event["type"].as_str() {
                Some("RUN_STARTED") => return Ok(event),
                Some("RUN_ERROR") => {
                    let why = event["message"].as_str().unwrap_or("no reason");
                    return Err(
                        Error::protocol("run_failed", format!("the run failed: {why}")).data(event)
                    );
                }
                _ => {}
            }
        }
        Err(Error::protocol("no_run", "the stream ended with no RUN_STARTED"))
    }
}

fn input(context: &CheckContext<'_>) -> Value {
    let conversation = Conversation { messages: vec![user_message(context.prompt)], state: None };
    run_input(context.version.id, "actl-check", &conversation, &[], Vec::new())
}

/// Sends a body that no agent can take. A server that has no agent at this path
/// says so with another status than an agent.
pub async fn find_agent(target: &Target) -> Result<()> {
    let http = HttpClient::new(target, Trace::default(), false)?;
    let url = target.as_url()?;
    let request = http.request(Method::POST, url).header(CONTENT_TYPE, JSON).body("{ not json");
    let status = http.send(request).await?.status();
    let is_other = matches!(status.as_u16(), 300..=399 | 404 | 405 | 410 | 501..=599);
    if is_other || matches!(status.as_u16(), 401 | 403) {
        let mut error = http.refused(status, "");
        if is_other {
            error.code = "no_agent";
            error.hint = Some("Give the URL that takes the POST of a run.".into());
        }
        return Err(error);
    }
    Ok(())
}

fn done(result: Result<Verdict>) -> Verdict {
    result.unwrap_or_else(Verdict::from)
}

fn is_refused(response: &Response) -> Verdict {
    let status = response.status();
    if status.is_client_error() && content_type(response) != EVENT_STREAM {
        return Verdict::Pass;
    }
    Verdict::fail(format!("the status is {}, not an error of the client", status.as_u16()))
}

pub async fn bad_json_is_refused(context: &CheckContext<'_>) -> Verdict {
    let work = async {
        let sender = Sender::new(context, context.target)?;
        Ok(is_refused(&sender.send("{ not json".into()).await?))
    };
    done(work.await)
}

pub async fn wrong_input_is_refused(context: &CheckContext<'_>) -> Verdict {
    let work = async {
        let sender = Sender::new(context, context.target)?;
        let mut input = input(context);
        input["messages"] = json!("this must be a list");
        Ok(is_refused(&sender.send(input.to_string()).await?))
    };
    done(work.await)
}

pub async fn new_field_is_accepted(context: &CheckContext<'_>) -> Verdict {
    let work = async {
        let sender = Sender::new(context, context.target)?;
        let mut input = input(context);
        input["actlFutureField"] = json!(true);
        let response = sender.send(input.to_string()).await?;
        sender.started(response).await.map(|_| Verdict::Pass)
    };
    done(work.await)
}

pub async fn newer_client_is_served(context: &CheckContext<'_>) -> Verdict {
    const NEWER: &str = "1.999";
    let work = async {
        let sender = Sender::new(context, context.target)?;
        let mut input = input(context);
        input["protocolVersion"] = json!(NEWER);
        let response = sender.send(input.to_string()).await?;
        let started = sender.started(response).await?;
        Ok(Verdict::of(
            started["protocolVersion"] != NEWER,
            "the agent repeats the version of the client",
            &started,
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
        let sender = Sender::new(context, &target)?;
        // A server that ignores the token refuses this body with another status.
        let status = sender.send("{ not json".into()).await?.status().as_u16();
        Ok(if matches!(status, 401 | 403) {
            Verdict::Pass
        } else {
            Verdict::fail(format!("the status with no token is {status}"))
        })
    };
    done(work.await)
}
