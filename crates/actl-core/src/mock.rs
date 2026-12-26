//! The script of a mock agent, in the words of the neutral events.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{Error, Result};
use crate::event::QuestionOption;

const DEFAULT_SCRIPT: &str = include_str!("default-script.toml");

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Script {
    #[serde(default)]
    pub turn: Vec<ScriptTurn>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptTurn {
    /// A regular expression. The turn answers each prompt that matches it. A
    /// turn without it answers one prompt, in the order of the file.
    pub when: Option<String>,
    #[serde(rename = "do")]
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    /// One part of the answer. `{prompt}` and `{answer}` are replaced.
    Say(String),
    Think(String),
    Tool(ToolStep),
    Ask(AskStep),
    Artifact(ArtifactStep),
    /// The new shared state.
    State(Value),
    /// Sends this exact message of the protocol.
    Raw(Value),
    /// Ends the turn as a failure.
    Fail(String),
    /// Keeps the turn open until the client cancels it.
    WaitForCancel(bool),
    /// Closes the connection inside the turn.
    Drop(bool),
    /// Answers with one message and makes no task. Only A2A has this, and it must
    /// be the first step. Another protocol says the text.
    Reply(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolStep {
    pub name: String,
    #[serde(default)]
    pub input: Value,
    /// Absent for a call that the client must answer.
    pub output: Option<Value>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AskStep {
    pub text: String,
    #[serde(default)]
    pub options: Vec<QuestionOption>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactStep {
    pub name: String,
    pub text: Option<String>,
    pub data: Option<Value>,
    /// The place of a file.
    pub url: Option<String>,
    /// The content of a file, in base64.
    pub base64: Option<String>,
    pub media_type: Option<String>,
}

impl Default for Script {
    fn default() -> Self {
        Self::parse(DEFAULT_SCRIPT).expect("the default script is valid")
    }
}

impl Script {
    pub fn parse(text: &str) -> Result<Self> {
        let script: Self = toml::from_str(text).map_err(|e| {
            Error::usage("bad_script", format!("the mock script is not valid: {e}"))
        })?;
        for when in script.turn.iter().filter_map(|t| t.when.as_deref()) {
            Regex::new(when)
                .map_err(|e| Error::usage("bad_script", format!("`{when}` is not valid: {e}")))?;
        }
        Ok(script)
    }
}

/// Gives the turns of one script to all sessions of a mock.
#[derive(Debug, Clone, Default)]
pub struct Director {
    script: Arc<Script>,
    played: Arc<AtomicUsize>,
}

impl Director {
    pub fn new(script: Script) -> Self {
        Self { script: Arc::new(script), played: Arc::default() }
    }

    fn choose(&self, prompt: &str, id: &str) -> Vec<Step> {
        let matches = |t: &&ScriptTurn| {
            let pattern = t.when.as_deref().and_then(|w| Regex::new(w).ok());
            pattern.is_some_and(|p| p.is_match(prompt) || p.is_match(id))
        };
        if let Some(turn) = self.script.turn.iter().find(matches) {
            return turn.steps.clone();
        }
        let mut in_order = self.script.turn.iter().filter(|t| t.when.is_none()).peekable();
        if in_order.peek().is_some() {
            let index = self.played.fetch_add(1, Ordering::SeqCst);
            if let Some(turn) = in_order.nth(index) {
                return turn.steps.clone();
            }
        }
        vec![Step::Say("Echo: {prompt}".into())]
    }
}

/// The place of one session in its script.
#[derive(Debug, Clone, Default)]
pub struct Player {
    director: Director,
    steps: VecDeque<Step>,
    prompt: String,
    answer: String,
}

impl Player {
    pub fn new(director: Director) -> Self {
        Self { director, ..Self::default() }
    }

    /// Starts a turn. Where the last turn stopped at a question, the prompt is
    /// the answer and the same script turn continues.
    pub fn begin(&mut self, prompt: &str) {
        self.begin_with_id(prompt, "");
    }

    /// The same, for a protocol where the client gives each message an id. A
    /// script can select its turn by that id too.
    pub fn begin_with_id(&mut self, prompt: &str, id: &str) {
        if self.steps.is_empty() {
            prompt.clone_into(&mut self.prompt);
            self.steps = self.director.choose(prompt, id).into();
        } else {
            prompt.clone_into(&mut self.answer);
        }
    }

    pub fn answer(&mut self, answer: &str) {
        answer.clone_into(&mut self.answer);
    }

    /// Forgets the rest of the turn.
    pub fn stop(&mut self) {
        self.steps.clear();
    }

    pub fn is_waiting(&self) -> bool {
        !self.steps.is_empty()
    }

    /// True where the next step answers with no task.
    pub fn replies(&self) -> bool {
        matches!(self.steps.front(), Some(Step::Reply(_)))
    }

    pub fn next_step(&mut self) -> Option<Step> {
        let mut step = self.steps.pop_front()?;
        if let Step::Say(text) | Step::Think(text) | Step::Reply(text) = &mut step {
            *text = text.replace("{prompt}", &self.prompt).replace("{answer}", &self.answer);
        }
        Some(step)
    }
}

/// Splits a text into two deltas, so a client must join them.
pub fn deltas(text: &str) -> Vec<&str> {
    let middle = text.char_indices().nth(text.chars().count() / 2).map_or(0, |(i, _)| i);
    if middle == 0 { vec![text] } else { vec![&text[..middle], &text[middle..]] }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn play(player: &mut Player, prompt: &str) -> Vec<String> {
        player.begin(prompt);
        let mut said = Vec::new();
        while let Some(step) = player.next_step() {
            match step {
                Step::Say(text) => said.push(text),
                Step::Ask(_) => break,
                _ => {}
            }
        }
        said
    }

    #[test]
    fn a_match_comes_first_then_the_turns_in_order_then_an_echo() {
        let script = Script::parse(
            r#"
            [[turn]]
            do = [{ say = "one" }]
            [[turn]]
            when = "^x"
            do = [{ say = "matched {prompt}" }]
            [[turn]]
            do = [{ say = "two" }]
            "#,
        );
        let director = Director::new(script.unwrap());
        let mut first = Player::new(director.clone());
        let mut second = Player::new(director);
        assert_eq!(play(&mut first, "a"), ["one"]);
        assert_eq!(play(&mut first, "xy"), ["matched xy"]);
        assert_eq!(play(&mut second, "b"), ["two"]);
        assert_eq!(play(&mut second, "c"), ["Echo: c"]);
    }

    #[test]
    fn the_prompt_after_a_question_is_its_answer() {
        let mut player = Player::default();
        assert!(play(&mut player, "input").is_empty());
        assert!(player.is_waiting());
        assert_eq!(play(&mut player, "blue"), ["You said blue."]);
    }

    #[test]
    fn a_bad_script_is_refused() {
        for text in ["[[turn]]\nwhen='('\ndo=[]", "[[turn]]\ndo=[{ sing='x' }]", "x=1"] {
            assert_eq!(Script::parse(text).unwrap_err().code, "bad_script", "{text}");
        }
    }

    #[test]
    fn deltas_join_to_the_text() {
        for (text, parts) in [("", 1), ("a", 1), ("éé", 2), ("abc", 2)] {
            assert_eq!(deltas(text).concat(), text);
            assert_eq!(deltas(text).len(), parts, "{text}");
        }
    }
}
