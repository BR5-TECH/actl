//! A connection for a check that sends exact messages.

use actl_core::jsonrpc::{Message, request};
use actl_core::{CheckContext, Error, Result, Trace, Verdict};
use serde_json::{Value, json};

use crate::client::dialect;
use crate::dialect::Dialect;
use actl_core::duplex::Duplex;

pub struct Raw<'a> {
    context: &'a CheckContext<'a>,
    pub link: Duplex,
    pub dialect: Box<dyn Dialect>,
    /// The messages that came while a check waited for another one.
    pub seen: Vec<Value>,
}

impl<'a> Raw<'a> {
    pub async fn open(context: &'a CheckContext<'a>) -> Result<Self> {
        let trace = Trace::default();
        context.target.secrets().for_each(|s| trace.hide(s));
        let link = context.limit(crate::open_link(context.target, trace)).await?;
        Ok(Self { context, link, dialect: dialect(context.version.id), seen: Vec::new() })
    }

    /// Opens a connection and sends a normal initialize.
    pub async fn ready(context: &'a CheckContext<'a>) -> Result<Self> {
        let mut raw = Self::open(context).await?;
        let params = raw.dialect.initialize(context.options);
        match raw.ask(json!("init"), "initialize", &params).await? {
            Ok(_) => Ok(raw),
            Err(error) => Err(Error::rpc("initialize", &error)),
        }
    }

    pub async fn new_session(&mut self) -> Result<String> {
        let cwd = std::path::absolute(&self.context.options.cwd).unwrap_or_default();
        let params = self.dialect.new_session(&cwd);
        let opened = self
            .ask(json!("new"), "session/new", &params)
            .await?
            .map_err(|e| Error::rpc("session/new", &e))?;
        let id = opened["sessionId"].as_str().map(str::to_owned);
        id.ok_or_else(|| Error::protocol("no_session_id", "session/new gave no `sessionId`"))
    }

    /// Sends a request and waits for the answer with its id.
    pub async fn ask(
        &mut self,
        id: Value,
        method: &str,
        params: &Value,
    ) -> Result<std::result::Result<Value, Value>> {
        self.link.send(request(&id, method, params).to_string())?;
        self.answer_to(&id).await
    }

    /// Waits for the answer with this id. Other messages go to `seen`.
    pub async fn answer_to(&mut self, wanted: &Value) -> Result<std::result::Result<Value, Value>> {
        loop {
            let value = self.next().await?;
            match Message::read(&value) {
                Ok(Message::Response { id, result }) if id == *wanted => return Ok(result),
                _ => self.seen.push(value),
            }
        }
    }

    pub async fn next(&mut self) -> Result<Value> {
        loop {
            let text = self.link.receive();
            let text = tokio::time::timeout(self.context.timeout, text)
                .await
                .map_err(|_| Error::timeout("the agent did not answer in time"))?
                .ok_or_else(Error::closed)??;
            if let Ok(value) = serde_json::from_str(&text) {
                return Ok(value);
            }
        }
    }
}

/// Passes where the answer is an error with this code.
pub fn refused(answer: &std::result::Result<Value, Value>, code: i64) -> Verdict {
    match answer {
        Err(error) if error["code"] == code => Verdict::Pass,
        Err(error) => Verdict::fail_with(
            format!("the error code is {}, not {code}", error["code"]),
            error.clone(),
        ),
        Ok(result) => {
            Verdict::fail_with(format!("the agent accepted it. Expected {code}"), result.clone())
        }
    }
}
