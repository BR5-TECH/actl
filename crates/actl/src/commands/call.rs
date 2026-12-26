use actl_core::{Error, Result};
use serde_json::{Value, json};

use super::{connect, limit, no_more};
use crate::args::{CallArgs, Format};
use crate::{output, setup};

pub async fn run(args: CallArgs) -> Result<u8> {
    let (setup, rest) = setup::from_words(&args.words, &args.agent, &args.command)?;
    let (method, rest) = rest.split_first().ok_or_else(|| {
        Error::usage("no_method", "the method is not given")
            .hint("For example `actl call acp --url … session/list`.")
    })?;
    let params = match rest.first() {
        Some(text) => serde_json::from_str(text)
            .map_err(|e| Error::usage("bad_params", format!("the parameters are not JSON: {e}")))?,
        None => Value::Null,
    };
    no_more(rest.get(1..).unwrap_or_default())?;
    let trace = setup::trace(&args.agent, &setup.target, args.format)?;
    let mut agent = connect(&setup, trace).await?;
    let result = limit(setup.timeout, agent.call(method, params)).await;
    let _ = limit(setup.timeout, agent.close()).await;
    let result = result?;
    match args.format {
        Format::Json => output::json(json!({ "result": result })),
        Format::Text | Format::Quiet => {
            output::line(&serde_json::to_string_pretty(&result).expect("the value is JSON"));
        }
        Format::Wire => {}
    }
    Ok(0)
}
