//! What a reader does with each event, in the order that the specification
//! gives: old shapes, unknown material, chunks, sequence rules, then the
//! messages and the state.

mod apply;
mod chunks;
mod compat;
mod order;

use actl_core::{Error, Result};
use serde_json::Value;

use crate::{LEGACY, schema};

pub use apply::Conversation;

/// Reads a stream of events in one version.
pub struct Pipeline {
    version: &'static str,
    chunks: chunks::Chunks,
    order: order::Order,
    pub conversation: Conversation,
}

/// What one event of the stream gave.
#[derive(Debug, Default)]
pub struct Step {
    /// The events for the application, with each chunk in its long form.
    pub events: Vec<Value>,
    pub warnings: Vec<(&'static str, String)>,
}

impl Step {
    fn warn(&mut self, code: &'static str, message: String) {
        self.warnings.push((code, message));
    }
}

pub fn violation(message: impl Into<String>) -> Error {
    Error::protocol("stream_violation", message)
}

pub fn field<'a>(event: &'a Value, name: &str) -> &'a str {
    event[name].as_str().unwrap_or_default()
}

impl Pipeline {
    pub fn new(version: &'static str, conversation: Conversation) -> Self {
        Self {
            version,
            chunks: chunks::Chunks::default(),
            order: order::Order::default(),
            conversation,
        }
    }

    /// Takes one event. An error means that the stream broke a rule and that
    /// nothing after it can be trusted.
    pub fn take(&mut self, event: Value) -> Result<Step> {
        let mut step = Step::default();
        let Some(mut event) = compat::translate(event, &mut step) else { return Ok(step) };
        let seen = event.clone();
        let kind = event["type"]
            .as_str()
            .ok_or_else(|| violation("an event needs a `type`").data(seen.clone()))?
            .to_owned();
        let Some(definition) = schema::definition_of(self.version, &kind) else {
            step.warn("unknown_event", format!("dropped an event of the unknown type {kind}"));
            return Ok(step);
        };
        let pruned = schema::prune(self.version, &definition, &mut event);
        for path in pruned.removed {
            step.warn("unknown_field", format!("removed {path} from {kind}, which is not known"));
        }
        if !pruned.is_known {
            step.warn(
                "unknown_value",
                format!("dropped a {kind} with a required value that is new"),
            );
            return Ok(step);
        }
        if let Some(problem) = schema::problems(self.version, &definition, &event).first() {
            return Err(violation(format!("{kind} is not valid. {problem}")).data(seen));
        }
        self.check_version(&event, &mut step);
        let expanded = self.chunks.expand(event).map_err(|e| e.data(seen.clone()))?;
        for event in expanded {
            self.order.check(&event).map_err(|e| e.data(seen.clone()))?;
            self.conversation.apply(&event, &mut step);
            step.events.push(event);
        }
        Ok(step)
    }

    /// True after `RUN_FINISHED` or `RUN_ERROR`, until a new run starts.
    pub fn is_over(&self) -> bool {
        self.order.is_over()
    }

    fn check_version(&self, event: &Value, step: &mut Step) {
        let Some(theirs) = event["protocolVersion"].as_str() else { return };
        if event["type"] != "RUN_STARTED" {
            return;
        }
        let parse = |text: &str| {
            let (major, minor) = text.split_once('.')?;
            Some((major.parse::<u32>().ok()?, minor.parse::<u32>().ok()?))
        };
        let ours = if self.version == LEGACY { "1.0" } else { self.version };
        match parse(theirs) {
            None => step.warn("strange_version", format!("cannot interpret version {theirs:?}")),
            Some(theirs_parsed) if Some(theirs_parsed) > parse(ours) => step.warn(
                "newer_version",
                format!("the agent speaks version {theirs}, which is newer than {ours}"),
            ),
            Some(_) => {}
        }
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
