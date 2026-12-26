//! A channel for a check, and the comparison of an error.

use actl_core::http::HttpClient;
use actl_core::{CheckContext, Error, Result, Target, Trace, Verdict};
use serde_json::Value;

use crate::card::{self, Selected};
use crate::channel::Channel;

/// Opens the same address as the shared session.
pub async fn channel(context: &CheckContext<'_>) -> Result<Channel> {
    channel_as(context, context.target).await
}

/// Opens that address with the credentials of `target`.
pub async fn channel_as(context: &CheckContext<'_>, target: &Target) -> Result<Channel> {
    let about = &context.probe().await.about;
    let Selected { interface, binding, codec } =
        card::select(about, context.version.id, context.options)?;
    card::may_send_credentials(target, context.options, &interface.url)?;
    let http = HttpClient::new(target, Trace::default(), false)?;
    Ok(Channel::new(http, interface, binding, codec))
}

/// Passes where the call failed with this error of the protocol.
pub fn refused(result: Result<Value>, code: i64) -> Verdict {
    match result {
        Err(Error { rpc_code: Some(got), .. }) if got == code => Verdict::Pass,
        Err(error) if error.rpc_code.is_some() => {
            let got = error.rpc_code.unwrap_or_default();
            Verdict::Fail { why: format!("the error is {got}, not {code}"), seen: error.data }
        }
        Err(error) => Verdict::from(error),
        Ok(result) => {
            Verdict::fail_with(format!("the agent accepted it. Expected the error {code}"), result)
        }
    }
}

pub fn done(result: Result<Verdict>) -> Verdict {
    result.unwrap_or_else(Verdict::from)
}
