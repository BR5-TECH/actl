//! Turns the compact chunk events into start, content and end events.

use std::collections::{BTreeMap, HashMap};

use actl_core::Result;
use serde_json::{Value, json};

use super::{field, violation};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Family {
    Text,
    Tool,
    Reasoning,
}

impl Family {
    fn of(chunk: &str) -> Option<Self> {
        Some(match chunk {
            "TEXT_MESSAGE_CHUNK" => Self::Text,
            "TOOL_CALL_CHUNK" => Self::Tool,
            "REASONING_MESSAGE_CHUNK" => Self::Reasoning,
            _ => return None,
        })
    }

    /// The start of the event names, the name of the content event, and the
    /// field that holds the id.
    fn names(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Text => ("TEXT_MESSAGE", "CONTENT", "messageId"),
            Self::Tool => ("TOOL_CALL", "ARGS", "toolCallId"),
            Self::Reasoning => ("REASONING_MESSAGE", "CONTENT", "messageId"),
        }
    }

    /// The fields of the start event that a later chunk can only repeat.
    fn opener_fields(self) -> &'static [&'static str] {
        match self {
            Self::Text => &["role", "name"],
            Self::Tool => &["toolCallName", "parentMessageId"],
            Self::Reasoning => &[],
        }
    }
}

struct Open {
    family: Family,
    id: String,
    /// The start event.
    start: Value,
}

/// The agent itself has the empty lane. Each subagent has its own.
type Lane = String;

#[derive(Default)]
pub struct Chunks {
    open: BTreeMap<Lane, Open>,
    /// The lane of each item with an explicit start.
    owners: HashMap<String, Lane>,
}

impl Chunks {
    pub fn expand(&mut self, event: Value) -> Result<Vec<Value>> {
        let kind = field(&event, "type").to_owned();
        if let Some(family) = Family::of(&kind) {
            return self.chunk(family, &kind, &event);
        }
        let mut out = Vec::new();
        match kind.as_str() {
            // These stand beside a chunk stream and do not end it.
            "RAW"
            | "ACTIVITY_SNAPSHOT"
            | "ACTIVITY_DELTA"
            | "REASONING_ENCRYPTED_VALUE"
            | "SUBAGENT_STARTED" => {}
            "RUN_STARTED" | "RUN_FINISHED" | "RUN_ERROR" | "MESSAGES_SNAPSHOT" => {
                let lanes: Vec<Lane> = self.open.keys().cloned().collect();
                out.extend(lanes.iter().filter_map(|lane| self.close(lane)));
                if kind == "RUN_STARTED" {
                    self.owners.clear();
                }
            }
            _ => {
                let lane = self.lane_of(&kind, &event);
                out.extend(self.close(&lane));
            }
        }
        out.push(event);
        Ok(out)
    }

    /// The lane of an event. A continuation with no tag belongs to the owner of
    /// its item.
    fn lane_of(&mut self, kind: &str, event: &Value) -> Lane {
        let id = [field(event, "messageId"), field(event, "toolCallId")]
            .into_iter()
            .find(|id| !id.is_empty())
            .unwrap_or_default();
        let family = kind.rsplit_once('_').map_or(kind, |(family, _)| family);
        let key = format!("{family} {id}");
        if let Some(tag) = event["subagentRunId"].as_str() {
            if kind.ends_with("_START") {
                self.owners.insert(key, tag.to_owned());
            }
            return tag.to_owned();
        }
        if kind.ends_with("_START") {
            self.owners.remove(&key);
            return Lane::new();
        }
        self.owners.get(&key).cloned().unwrap_or_default()
    }

    fn close(&mut self, lane: &str) -> Option<Value> {
        let open = self.open.remove(lane)?;
        let (prefix, _, id_field) = open.family.names();
        let mut end = json!({ "type": format!("{prefix}_END"), id_field: open.id });
        if !lane.is_empty() {
            end["subagentRunId"] = json!(lane);
        }
        Some(end)
    }

    fn chunk(&mut self, family: Family, kind: &str, chunk: &Value) -> Result<Vec<Value>> {
        let (prefix, content, id_field) = family.names();
        let id = chunk[id_field].as_str();
        let lane = self.lane_of_chunk(family, id, chunk)?;
        let continues = self
            .open
            .get(&lane)
            .is_some_and(|open| open.family == family && id.is_none_or(|id| id == open.id));
        let mut out = Vec::new();
        if continues {
            let open = &self.open[&lane];
            for name in family.opener_fields() {
                let is_default = *name == "role" && open.start.get("role").is_none();
                let before =
                    if is_default { json!("assistant") } else { open.start[*name].clone() };
                if chunk.get(*name).is_some_and(|new| *new != before) {
                    return Err(violation(format!(
                        "the `{name}` of a {kind} does not match the open stream's {name}"
                    )));
                }
            }
        } else {
            out.extend(self.close(&lane));
            let id = id.ok_or_else(|| violation(format!("First {kind} must have a {id_field}")))?;
            if family == Family::Tool && chunk["toolCallName"].is_null() {
                return Err(violation(format!("First {kind} must have a toolCallName")));
            }
            let mut start = json!({ "type": format!("{prefix}_START"), id_field: id });
            for name in family.opener_fields().iter().chain(&["rawEvent"]) {
                if let Some(value) = chunk.get(*name) {
                    start[*name] = value.clone();
                }
            }
            match family {
                Family::Text if start.get("role").is_none() => start["role"] = json!("assistant"),
                Family::Reasoning => start["role"] = json!("reasoning"),
                _ => {}
            }
            if !lane.is_empty() {
                start["subagentRunId"] = json!(lane);
            }
            out.push(start.clone());
            self.open.insert(lane.clone(), Open { family, id: id.to_owned(), start });
        }
        // A chunk with only metadata still reaches its item.
        if chunk.get("delta").is_some() || chunk.get("metadata").is_some() {
            let open = &self.open[&lane];
            let mut event = json!({
                "type": format!("{prefix}_{content}"),
                id_field: open.id,
                "delta": chunk.get("delta").cloned().unwrap_or_else(|| json!("")),
            });
            if let Some(metadata) = chunk.get("metadata") {
                event["metadata"] = metadata.clone();
            }
            if !lane.is_empty() {
                event["subagentRunId"] = json!(lane);
            }
            out.push(event);
        }
        Ok(out)
    }

    fn lane_of_chunk(&self, family: Family, id: Option<&str>, chunk: &Value) -> Result<Lane> {
        if let Some(tag) = chunk["subagentRunId"].as_str() {
            return Ok(tag.to_owned());
        }
        let mut same = self
            .open
            .iter()
            .filter(|(_, o)| o.family == family)
            .filter(|(_, o)| id.is_none_or(|id| id == o.id));
        let Some((lane, _)) = same.next() else { return Ok(Lane::new()) };
        // The agent's own stream comes first, because its lane is the empty one.
        if lane.is_empty() || same.next().is_none() {
            return Ok(lane.clone());
        }
        Err(violation("a chunk with no id and no owner fits more than one open stream"))
    }
}
