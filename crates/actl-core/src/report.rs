//! Runs one turn and folds its events into a report.

use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::answer::AnswerPolicy;
use crate::error::{Error, Result};
use crate::event::{Event, Outcome, QuestionKind, QuestionOption, ToolStatus};
use crate::protocol::{Agent, TurnControl};

/// How long an agent has to end a turn after a cancel.
const CANCEL_GRACE: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Serialize)]
pub struct ToolReport {
    pub id: String,
    pub name: Option<String>,
    pub status: ToolStatus,
    pub input: Option<Value>,
    pub output: Option<Value>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct QuestionReport {
    pub kind: QuestionKind,
    pub text: String,
    pub options: Vec<QuestionOption>,
    pub answer: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ArtifactReport {
    pub id: String,
    pub name: Option<String>,
    pub text: String,
    pub data: Option<Value>,
}

/// What one turn did. This is the `turn` object of the JSON output.
#[derive(Debug, Clone, Default, Serialize)]
pub struct TurnReport {
    /// Absent where the turn never ended.
    pub outcome: Option<Outcome>,
    pub detail: Option<String>,
    pub text: String,
    pub thought: String,
    pub tools: Vec<ToolReport>,
    pub questions: Vec<QuestionReport>,
    pub artifacts: Vec<ArtifactReport>,
    pub state: Option<Value>,
    pub warnings: Vec<String>,
    pub duration_ms: u128,
    #[serde(skip)]
    last_text: Option<String>,
}

impl TurnReport {
    pub fn calls_of<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a ToolReport> {
        self.tools.iter().filter(move |t| t.name.as_deref() == Some(name))
    }

    pub fn add(&mut self, event: &Event) {
        match event {
            Event::Text { id, delta } => {
                // Two messages of one turn must not run together.
                if self.last_text.as_ref().is_some_and(|last| last != id) && !self.text.is_empty() {
                    self.text.push('\n');
                }
                self.last_text = Some(id.clone());
                self.text.push_str(delta);
            }
            Event::Thought { delta, .. } => self.thought.push_str(delta),
            Event::Tool { id, name, status, input, output, error } => {
                let tool = match self.tools.iter_mut().find(|t| t.id == *id) {
                    Some(tool) => tool,
                    None => {
                        self.tools.push(ToolReport {
                            id: id.clone(),
                            name: None,
                            status: *status,
                            input: None,
                            output: None,
                            error: None,
                        });
                        self.tools.last_mut().expect("one was added")
                    }
                };
                tool.status = *status;
                for (slot, new) in [(&mut tool.input, input), (&mut tool.output, output)] {
                    if new.is_some() {
                        slot.clone_from(new);
                    }
                }
                for (slot, new) in [(&mut tool.name, name), (&mut tool.error, error)] {
                    if new.is_some() {
                        slot.clone_from(new);
                    }
                }
            }
            Event::Question { kind, text, options, answer, .. } => {
                self.questions.push(QuestionReport {
                    kind: *kind,
                    text: text.clone(),
                    options: options.clone(),
                    answer: answer.clone(),
                });
            }
            Event::Artifact { id, name, append, text, data } => {
                match self.artifacts.iter_mut().find(|a| a.id == *id) {
                    Some(old) if *append => {
                        old.text.push_str(text);
                        if data.is_some() {
                            old.data.clone_from(data);
                        }
                    }
                    found => {
                        let new = ArtifactReport {
                            id: id.clone(),
                            name: name.clone(),
                            text: text.clone(),
                            data: data.clone(),
                        };
                        match found {
                            Some(old) => *old = new,
                            None => self.artifacts.push(new),
                        }
                    }
                }
            }
            Event::State { value } => self.state = Some(value.clone()),
            Event::Warning { message, .. } => self.warnings.push(message.clone()),
            Event::Ended { outcome, detail } => {
                self.outcome = Some(*outcome);
                self.detail.clone_from(detail);
            }
            Event::Started | Event::Other { .. } => {}
        }
    }
}

/// Runs one turn to its end. On a timeout it sends a cancel, waits a short time
/// for the agent, and returns the timeout as the error.
pub async fn run_turn(
    agent: &mut dyn Agent,
    prompt: &str,
    answers: &AnswerPolicy,
    cancel: CancellationToken,
    timeout: Duration,
    on_event: &mut (dyn FnMut(&Event) + Send),
) -> (TurnReport, Result<()>) {
    let mut report = TurnReport::default();
    let start = Instant::now();
    let mut fold = |event: Event| {
        report.add(&event);
        on_event(&event);
    };
    let mut control = TurnControl { on_event: &mut fold, answers, cancel: cancel.clone() };
    let mut turn = agent.prompt(prompt, &mut control);
    let late = tokio::select! {
        result = &mut turn => Ok(result),
        () = tokio::time::sleep(timeout) => Err(Error::timeout(format!(
            "the turn did not end in {:.0?}", timeout
        ))),
        () = expired(&cancel) => Err(Error::timeout(
            "the turn did not end after the cancel"
        )),
    };
    let result = match late {
        Ok(result) => result,
        Err(error) => {
            if !cancel.is_cancelled() {
                cancel.cancel();
                let _ = tokio::time::timeout(CANCEL_GRACE, &mut turn).await;
            }
            Err(error)
        }
    };
    drop(turn);
    report.duration_ms = start.elapsed().as_millis();
    (report, result)
}

async fn expired(cancel: &CancellationToken) {
    cancel.cancelled().await;
    tokio::time::sleep(CANCEL_GRACE).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn events_fold_into_one_report() {
        let mut report = TurnReport::default();
        let text = |id: &str, delta: &str| Event::Text { id: id.into(), delta: delta.into() };
        let tool = |status, name: Option<&str>, output| Event::Tool {
            id: "t".into(),
            name: name.map(str::to_owned),
            status,
            input: None,
            output,
            error: None,
        };
        let artifact = |append, text: &str| Event::Artifact {
            id: "a".into(),
            name: None,
            append,
            text: text.into(),
            data: None,
        };
        for event in [
            text("1", "a"),
            text("1", "b"),
            tool(ToolStatus::Running, Some("search"), None),
            text("2", "c"),
            tool(ToolStatus::Done, None, Some(json!(3))),
            artifact(false, "old"),
            artifact(false, "x"),
            artifact(true, "y"),
            Event::ended(Outcome::Completed, None),
        ] {
            report.add(&event);
        }
        assert_eq!(report.text, "ab\nc");
        assert_eq!(report.tools.len(), 1);
        assert_eq!(report.tools[0].name.as_deref(), Some("search"));
        assert_eq!(report.tools[0].status, ToolStatus::Done);
        assert_eq!(report.tools[0].output, Some(json!(3)));
        assert_eq!(report.artifacts[0].text, "xy");
        assert_eq!(report.outcome, Some(Outcome::Completed));
    }
}
