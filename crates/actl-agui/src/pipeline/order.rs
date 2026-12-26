//! The rules about the order of events: what must be open, and when.

use std::collections::{HashMap, HashSet};

use actl_core::Result;
use serde_json::Value;

use super::{field, violation};

#[derive(Debug, Default, PartialEq, Eq, Clone, Copy)]
enum Run {
    #[default]
    NotStarted,
    Active,
    Finished,
    Failed,
}

type Owner = String;

#[derive(Default)]
pub struct Order {
    run: Run,
    texts: HashMap<String, Owner>,
    tools: HashMap<String, Owner>,
    reasoning: HashMap<String, Owner>,
    spans: HashMap<String, Owner>,
    steps: HashSet<(Owner, String)>,
    subagents: HashSet<String>,
    /// The subagents that ended in this run. Their ids cannot come again.
    ended: HashSet<String>,
}

impl Order {
    pub fn is_over(&self) -> bool {
        matches!(self.run, Run::Finished | Run::Failed)
    }

    pub fn check(&mut self, event: &Value) -> Result<()> {
        let kind = field(event, "type");
        self.check_run(kind)?;
        match kind {
            "RUN_STARTED" => *self = Self { run: Run::Active, ..Self::default() },
            "RUN_FINISHED" => {
                self.all_closed()?;
                self.run = Run::Finished;
            }
            "RUN_ERROR" => self.run = Run::Failed,
            "TEXT_MESSAGE_START" => open(&mut self.texts, "text message", event, "messageId")?,
            "TEXT_MESSAGE_CONTENT" => find(&self.texts, "text message", event, "messageId")?,
            "TEXT_MESSAGE_END" => close(&mut self.texts, "text message", event, "messageId")?,
            "TOOL_CALL_START" => open(&mut self.tools, "tool call", event, "toolCallId")?,
            "TOOL_CALL_ARGS" => find(&self.tools, "tool call", event, "toolCallId")?,
            "TOOL_CALL_END" => close(&mut self.tools, "tool call", event, "toolCallId")?,
            "REASONING_START" => open(&mut self.spans, "reasoning span", event, "messageId")?,
            "REASONING_END" => close(&mut self.spans, "reasoning span", event, "messageId")?,
            "REASONING_MESSAGE_START" => {
                open(&mut self.reasoning, "reasoning message", event, "messageId")?;
            }
            "REASONING_MESSAGE_CONTENT" => {
                find(&self.reasoning, "reasoning message", event, "messageId")?;
            }
            "REASONING_MESSAGE_END" => {
                close(&mut self.reasoning, "reasoning message", event, "messageId")?;
            }
            "STEP_STARTED" => self.open_step(event)?,
            "STEP_FINISHED" => self.close_step(event)?,
            "SUBAGENT_STARTED" => {
                let id = field(event, "subagentRunId");
                let parent = event["parentSubagentRunId"].as_str();
                if let Some(parent) = parent
                    && !self.subagents.contains(parent)
                    && !self.ended.contains(parent)
                {
                    return Err(violation(format!(
                        "the subagent '{id}' names the parent '{parent}', which never started"
                    )));
                }
                if self.ended.contains(id) || !self.subagents.insert(id.to_owned()) {
                    return Err(violation(format!("the subagent '{id}' was already started")));
                }
            }
            "SUBAGENT_FINISHED" | "SUBAGENT_ERROR" => {
                let id = field(event, "subagentRunId");
                if !self.subagents.remove(id) {
                    return Err(violation(format!("the subagent '{id}' is not active")));
                }
                self.ended.insert(id.to_owned());
                if kind == "SUBAGENT_FINISHED" {
                    self.none_left_of(id)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn open_step(&mut self, event: &Value) -> Result<()> {
        if self.steps.insert(step(event)) {
            return Ok(());
        }
        let name = field(event, "stepName");
        Err(violation(format!("the step '{name}' is already active")))
    }

    fn close_step(&mut self, event: &Value) -> Result<()> {
        if self.steps.remove(&step(event)) {
            return Ok(());
        }
        let name = field(event, "stepName");
        Err(violation(format!(
            "Cannot send 'STEP_FINISHED' for step '{name}' that was not started"
        )))
    }

    fn check_run(&self, kind: &str) -> Result<()> {
        let is_start = kind == "RUN_STARTED";
        let is_error = kind == "RUN_ERROR";
        let why = match self.run {
            Run::NotStarted if !is_start && !is_error => {
                format!("First event must be 'RUN_STARTED', not '{kind}'")
            }
            Run::Active if is_start => {
                "Cannot send 'RUN_STARTED' while a run is still active".to_owned()
            }
            Run::Finished if !is_start && !is_error => {
                format!("Cannot send '{kind}': The run has already finished with 'RUN_FINISHED'")
            }
            Run::Failed if !is_start => {
                format!("Cannot send '{kind}': The run has already failed with 'RUN_ERROR'")
            }
            _ => return Ok(()),
        };
        Err(violation(why))
    }

    fn all_closed(&self) -> Result<()> {
        let ids = |map: &HashMap<String, Owner>| map.keys().cloned().collect::<Vec<_>>();
        let open = [
            ("text messages", ids(&self.texts)),
            ("tool calls", ids(&self.tools)),
            ("reasoning messages", ids(&self.reasoning)),
            ("reasoning spans", ids(&self.spans)),
            ("steps", self.steps.iter().map(|(_, name)| name.clone()).collect()),
            ("subagents", self.subagents.iter().cloned().collect()),
        ];
        match open.into_iter().find(|(_, ids)| !ids.is_empty()) {
            None => Ok(()),
            Some((what, mut ids)) => {
                ids.sort();
                let ids = ids.join(", ");
                Err(violation(format!(
                    "Cannot send 'RUN_FINISHED' while {what} are still active: {ids}"
                )))
            }
        }
    }

    /// A subagent closes what it opened before it finishes.
    fn none_left_of(&self, subagent: &str) -> Result<()> {
        let maps = [&self.texts, &self.tools, &self.reasoning, &self.spans];
        let left = maps.iter().flat_map(|m| m.iter()).find(|(_, owner)| *owner == subagent);
        let step = self.steps.iter().find(|(owner, _)| owner == subagent);
        match left.map(|(id, _)| id).or(step.map(|(_, name)| name)) {
            Some(id) => Err(violation(format!(
                "the subagent '{subagent}' finished while '{id}' is still active"
            ))),
            None => Ok(()),
        }
    }
}

fn step(event: &Value) -> (Owner, String) {
    (field(event, "subagentRunId").to_owned(), field(event, "stepName").to_owned())
}

fn open(
    items: &mut HashMap<String, Owner>,
    what: &str,
    event: &Value,
    id_field: &str,
) -> Result<()> {
    let id = field(event, id_field);
    let owner = field(event, "subagentRunId").to_owned();
    if items.insert(id.to_owned(), owner).is_some() {
        return Err(violation(format!("A {what} with ID '{id}' is already in progress")));
    }
    Ok(())
}

fn find(items: &HashMap<String, Owner>, what: &str, event: &Value, id_field: &str) -> Result<()> {
    let id = field(event, id_field);
    let kind = field(event, "type");
    let owner = items.get(id).ok_or_else(|| {
        violation(format!("Cannot send '{kind}': No active {what} found with ID '{id}'"))
    })?;
    // An event with no owner continues whatever its id names.
    match event["subagentRunId"].as_str() {
        Some(tag) if tag != owner => Err(violation(format!(
            "the subagentRunId '{tag}' of '{kind}' does not match the owner of '{id}'"
        ))),
        _ => Ok(()),
    }
}

fn close(
    items: &mut HashMap<String, Owner>,
    what: &str,
    event: &Value,
    id_field: &str,
) -> Result<()> {
    find(items, what, event, id_field)?;
    items.remove(field(event, id_field));
    Ok(())
}
