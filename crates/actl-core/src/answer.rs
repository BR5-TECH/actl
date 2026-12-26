//! What `actl` answers when an agent asks something inside a turn.

use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};

use crate::event::QuestionOption;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PermissionMode {
    #[default]
    Deny,
    Allow,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// The id of an option of the question.
    Option(String),
    /// The agent gave no option that fits, so the request is cancelled.
    Cancel,
}

#[derive(Debug, Default)]
struct Counts {
    allowed: usize,
    denied: usize,
}

/// Prepared answers come first, and the mode answers what is left.
#[derive(Debug, Default)]
pub struct AnswerPolicy {
    mode: PermissionMode,
    prepared: Mutex<VecDeque<String>>,
    counts: Mutex<Counts>,
    /// The answers that fit no option, with the options.
    wrong: Mutex<Vec<String>>,
}

impl AnswerPolicy {
    pub fn new(mode: PermissionMode) -> Self {
        Self { mode, ..Self::default() }
    }

    /// Adds answers for the next questions. Each one names an option by its id,
    /// its kind or its name.
    pub fn prepare(&self, answers: impl IntoIterator<Item = String>) {
        self.prepared.lock().unwrap_or_else(PoisonError::into_inner).extend(answers);
    }

    /// Removes the prepared answers that no question used.
    pub fn take_unused(&self) -> Vec<String> {
        self.prepared.lock().unwrap_or_else(PoisonError::into_inner).drain(..).collect()
    }

    /// Says which prepared answers did not fit since the last call.
    pub fn take_wrong(&self) -> Vec<String> {
        std::mem::take(&mut *self.wrong.lock().unwrap_or_else(PoisonError::into_inner))
    }

    pub fn answer(&self, options: &[QuestionOption]) -> Answer {
        let prepared = self.prepared.lock().unwrap_or_else(PoisonError::into_inner).pop_front();
        let chosen = match prepared {
            Some(wanted) => {
                let fits = |o: &&QuestionOption| {
                    o.id == wanted || o.kind.as_deref() == Some(&*wanted) || o.name == wanted
                };
                let found = options.iter().find(fits);
                if found.is_none() {
                    let ids: Vec<&str> = options.iter().map(|o| o.id.as_str()).collect();
                    let why = format!("the answer {wanted:?} is no option. Options: {ids:?}");
                    self.wrong.lock().unwrap_or_else(PoisonError::into_inner).push(why);
                }
                found
            }
            None => {
                let prefix = match self.mode {
                    PermissionMode::Allow => "allow",
                    PermissionMode::Deny => "reject",
                };
                let fits =
                    |o: &&QuestionOption| o.kind.as_deref().is_some_and(|k| k.starts_with(prefix));
                // The narrow option is safer than the one that stays on.
                options
                    .iter()
                    .filter(fits)
                    .find(|o| o.kind.as_deref().is_some_and(|k| k.ends_with("_once")))
                    .or_else(|| options.iter().find(fits))
            }
        };
        let mut counts = self.counts.lock().unwrap_or_else(PoisonError::into_inner);
        let allows = |o: &QuestionOption| o.kind.as_deref().is_some_and(|k| k.starts_with("allow"));
        if chosen.is_some_and(allows) {
            counts.allowed += 1;
        } else {
            counts.denied += 1;
        }
        chosen.map_or(Answer::Cancel, |o| Answer::Option(o.id.clone()))
    }

    /// True where the agent asked at least once and nothing was allowed.
    pub fn all_denied(&self) -> bool {
        let counts = self.counts.lock().unwrap_or_else(PoisonError::into_inner);
        counts.denied > 0 && counts.allowed == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options() -> Vec<QuestionOption> {
        [("a2", "allow_always"), ("a1", "allow_once"), ("r1", "reject_once")]
            .map(|(id, kind)| QuestionOption {
                id: id.into(),
                name: format!("name {id}"),
                kind: Some(kind.into()),
            })
            .into()
    }

    #[test]
    fn the_mode_takes_the_narrow_option_and_prepared_answers_come_first() {
        let cases = [
            (PermissionMode::Allow, None, Answer::Option("a1".into()), false),
            (PermissionMode::Deny, None, Answer::Option("r1".into()), true),
            (PermissionMode::Deny, Some("a2"), Answer::Option("a2".into()), false),
            (PermissionMode::Deny, Some("allow_once"), Answer::Option("a1".into()), false),
            (PermissionMode::Allow, Some("name r1"), Answer::Option("r1".into()), true),
            (PermissionMode::Allow, Some("missing"), Answer::Cancel, true),
        ];
        for (mode, prepared, expected, denied) in cases {
            let policy = AnswerPolicy::new(mode);
            policy.prepare(prepared.map(str::to_owned));
            assert_eq!(policy.answer(&options()), expected, "{mode:?} {prepared:?}");
            assert_eq!(policy.all_denied(), denied, "{mode:?} {prepared:?}");
            let is_wrong = prepared == Some("missing");
            assert_eq!(policy.take_wrong().len(), usize::from(is_wrong), "{prepared:?}");
        }
    }

    #[test]
    fn a_question_with_no_fitting_option_is_cancelled() {
        let only_allow = &options()[..2];
        assert_eq!(AnswerPolicy::new(PermissionMode::Deny).answer(only_allow), Answer::Cancel);
    }
}
