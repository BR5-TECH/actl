//! One module for each command.

pub mod bridge;
pub mod call;
pub mod check;
pub mod inspect;
pub mod mock;
pub mod prompt;
pub mod protocols;
pub mod skill;
pub mod test;

use std::time::Duration;

use actl_core::{Agent, Error, Result, Trace};

use crate::setup::Setup;

/// Connects to the agent of `setup`, inside its time limit.
pub async fn connect(setup: &Setup, trace: Trace) -> Result<Box<dyn Agent>> {
    limit(setup.timeout, setup.protocol.connect(&setup.target, &setup.options, trace)).await
}

pub async fn limit<T>(time: Duration, work: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::time::timeout(time, work)
        .await
        .unwrap_or_else(|_| Err(Error::timeout(format!("the agent did not answer in {time:.0?}"))))
}

/// Tests that a command took each word.
pub fn no_more(words: &[String]) -> Result<()> {
    match words.first() {
        None => Ok(()),
        Some(word) => {
            Err(Error::usage("extra_argument", format!("`{word}` has no meaning in this command")))
        }
    }
}
