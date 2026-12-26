//! What the program prints.

use std::collections::HashMap;
use std::io::{IsTerminal, Write};

use actl_core::error::Kind;
use actl_core::{Error, Event, Frame, Outcome, QuestionKind, ToolStatus, TurnReport};
use serde::Serialize;
use serde_json::{Value, json};

use crate::args::Format;

/// The version of the JSON output. It changes when a field changes its meaning
/// or goes away.
pub const JSON_VERSION: u32 = 1;

/// How much of a tool value the text format shows.
const SHORT: usize = 400;

pub const FAILED: u8 = 1;
pub const WRONG_USE: u8 = 2;
pub const TIMEOUT: u8 = 3;
pub const NOT_AS_EXPECTED: u8 = 4;
pub const DENIED: u8 = 5;
pub const INTERRUPTED: u8 = 130;

pub fn exit_code(error: &Error) -> u8 {
    match error.kind {
        Kind::Usage => WRONG_USE,
        Kind::Timeout => TIMEOUT,
        Kind::Interrupted => INTERRUPTED,
        Kind::Agent | Kind::Protocol | Kind::Transport => FAILED,
    }
}

/// Prints a text. Where the reader closed the pipe, the command still ends with
/// its own exit code.
pub fn print(text: &str) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(text.as_bytes()).and_then(|()| out.flush());
}

pub fn line(text: &str) {
    print(&format!("{text}\n"));
}

/// Prints one JSON object with the version of its form.
pub fn json(value: impl Serialize) {
    let mut object = json!({ "actl": JSON_VERSION });
    let value = serde_json::to_value(value).expect("the output is plain data");
    if let (Some(object), Value::Object(fields)) = (object.as_object_mut(), value) {
        object.extend(fields);
    }
    line(&object.to_string());
}

pub fn error(error: &Error, format: Format) {
    if format == Format::Json {
        json(json!({ "error": error }));
        return;
    }
    eprintln!("error[{}]: {}", error.code, error.message);
    if let Some(data) = &error.data {
        eprintln!("  data: {}", short(&data.to_string()));
    }
    if let Some(hint) = &error.hint {
        eprintln!("  hint: {hint}");
    }
}

/// Prints one message of the protocol as it is.
pub fn wire(frame: &Frame) {
    if let Some(body) = frame.message() {
        line(&body.to_string());
    }
}

pub fn short(text: &str) -> String {
    if text.chars().count() <= SHORT {
        return text.to_owned();
    }
    let start: String = text.chars().take(SHORT).collect();
    format!("{start}… (use --trace to see all)")
}

/// Removes the control characters of an agent from a text for a terminal. They
/// could change what the user sees. A file or a pipe gets the text as it is.
fn safe(text: &str) -> String {
    if !std::io::stdout().is_terminal() {
        return text.to_owned();
    }
    without_controls(text)
}

fn without_controls(text: &str) -> String {
    let is_safe = |c: char| !c.is_control() || matches!(c, '\n' | '\t');
    text.chars().map(|c| if is_safe(c) { c } else { '\u{fffd}' }).collect()
}

/// Prints the events of a turn for a person.
#[derive(Default)]
pub struct TextView {
    /// True where the last output was a part of a message, with no new line.
    open: bool,
    last_message: Option<String>,
    /// The name and the status of each tool call, because a later event has only
    /// what changed.
    tools: HashMap<String, (String, ToolStatus)>,
    quiet: bool,
}

impl TextView {
    pub fn new(format: Format) -> Self {
        Self { quiet: format == Format::Quiet, ..Self::default() }
    }

    pub fn show(&mut self, event: &Event) {
        match event {
            Event::Text { id, delta } => {
                if self.last_message.as_ref() != Some(id) {
                    self.end_line();
                    self.last_message = Some(id.clone());
                }
                print(&safe(delta));
                self.open = !delta.ends_with('\n') && (self.open || !delta.is_empty());
            }
            _ if self.quiet => {}
            Event::Thought { id, delta } => {
                if self.last_message.as_ref() != Some(id) {
                    self.end_line();
                    print("[thought] ");
                    self.last_message = Some(id.clone());
                }
                print(&safe(delta));
                self.open = true;
            }
            Event::Tool { id, name, status, input, output, error } => {
                let before = self.tools.get(id).cloned();
                let name = name.clone().or(before.clone().map(|(name, _)| name));
                let name = name.unwrap_or_else(|| id.clone());
                if before != Some((name.clone(), *status)) {
                    let word = match status {
                        ToolStatus::Running => "running",
                        ToolStatus::Done => "done",
                        ToolStatus::Failed => "failed",
                    };
                    self.note(&format!("[tool] {name} ({word})"));
                    self.tools.insert(id.clone(), (name, *status));
                }
                let output = output.as_ref().filter(|_| error.is_none()).map(plain);
                let input = input.as_ref().map(Value::to_string);
                for (label, value) in
                    [("input", input), ("output", output), ("error", error.clone())]
                {
                    if let Some(value) = value {
                        self.note(&format!("  {label}: {}", short(&value)));
                    }
                }
            }
            Event::Question { kind, text, options, answer, .. } => {
                let kind = match kind {
                    QuestionKind::Permission => "permission",
                    QuestionKind::Input => "question",
                    QuestionKind::Auth => "sign-in",
                };
                let answer = answer.as_ref().map(|a| format!(" -> {a}")).unwrap_or_default();
                self.note(&format!("[{kind}] {text}{answer}"));
                for option in options {
                    self.note(&format!("  {}: {}", option.id, option.name));
                }
            }
            Event::Artifact { id, name, text, data, .. } => {
                self.note(&format!("[artifact] {}", name.as_deref().unwrap_or(id)));
                let data = data.as_ref().map(Value::to_string);
                for value in [Some(text.clone()), data].into_iter().flatten() {
                    if !value.is_empty() {
                        self.note(&format!("  {}", short(&value)));
                    }
                }
            }
            Event::State { value } => self.note(&format!("[state] {}", short(&value.to_string()))),
            Event::Warning { code, message } => self.note(&format!("[warning] {code}: {message}")),
            Event::Ended { outcome, detail } => {
                let detail = detail.as_ref().filter(|d| *d != outcome.as_str());
                let detail = detail.map(|d| format!(" {d}")).unwrap_or_default();
                self.note(&format!("[{}]{detail}", outcome.as_str()));
            }
            Event::Started | Event::Other { .. } => {}
        }
    }

    pub fn note(&mut self, text: &str) {
        self.end_line();
        self.last_message = None;
        line(&safe(text));
    }

    pub fn end_line(&mut self) {
        if std::mem::take(&mut self.open) {
            line("");
        }
    }
}

/// A string without its quotes, and each other value as JSON.
fn plain(value: &Value) -> String {
    value.as_str().map_or_else(|| value.to_string(), str::to_owned)
}

/// The exit code of a turn that ended.
pub fn turn_code(report: &TurnReport) -> u8 {
    match report.outcome {
        Some(Outcome::Completed | Outcome::NeedsInput) => 0,
        _ => FAILED,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_cannot_control_the_terminal() {
        assert_eq!(without_controls("a\u{1b}[2J\tb\n\u{9b}c"), "a\u{fffd}[2J\tb\n\u{fffd}c");
    }
}
