use serde_json::json;

use super::*;

fn step(expect: &str) -> ScenarioStep {
    let text = format!("[[step]]\nprompt = 'p'\nexpect = [{expect}]");
    Scenario::parse(&text).unwrap().steps.remove(0)
}

fn report() -> StepReport {
    let mut turn = TurnReport::default();
    let tool = |name: &str, status| Event::Tool {
        id: name.into(),
        name: Some(name.into()),
        status,
        input: None,
        output: None,
        error: None,
    };
    for event in [
        Event::Text { id: "1".into(), delta: "Three drafts".into() },
        Event::Thought { id: "2".into(), delta: "hmm".into() },
        tool("list", ToolStatus::Done),
        tool("send", ToolStatus::Failed),
        Event::Question {
            id: "q".into(),
            kind: crate::QuestionKind::Input,
            text: "Which color?".into(),
            options: Vec::new(),
            answer: None,
        },
        Event::Artifact {
            id: "a".into(),
            name: Some("report.md".into()),
            append: false,
            text: "# Report".into(),
            data: None,
        },
        Event::State { value: json!({ "count": 2 }) },
        Event::warning("w", "old field"),
        Event::ended(Outcome::Completed, None),
    ] {
        turn.add(&event);
    }
    StepReport {
        step: 1,
        title: "p".into(),
        turn: Some(turn),
        result: Some(json!({ "sessions": [] })),
        error: None,
        failures: Vec::new(),
        duration_ms: 1500,
    }
}

#[test]
fn each_expectation_holds_and_fails() {
    let messages = [json!({ "params": { "update": { "n": null } } })];
    let cases = [
        ("{ outcome = 'completed' }", "{ outcome = 'cancelled' }"),
        ("{ text_contains = 'drafts' }", "{ text_contains = 'notes' }"),
        ("{ text_matches = '(?i)THREE' }", "{ text_matches = '^drafts' }"),
        ("{ text_lacks = 'notes' }", "{ text_lacks = 'drafts' }"),
        ("{ thought_contains = 'hm' }", "{ thought_contains = 'x' }"),
        ("{ tool_called = 'list' }", "{ tool_called = 'delete' }"),
        ("{ tool_not_called = 'delete' }", "{ tool_not_called = 'list' }"),
        ("{ tool_failed = 'send' }", "{ tool_failed = 'list' }"),
        ("{ question = 'color' }", "{ question = 'size' }"),
        ("{ artifact = 'report.md' }", "{ artifact = 'other' }"),
        ("{ artifact_contains = 'Report' }", "{ artifact_contains = 'x' }"),
        ("{ state = { at = '/count', equals = 2 } }", "{ state = { at = '/count', equals = 3 } }"),
        ("{ result = { at = '/sessions' } }", "{ result = { at = '/tasks' } }"),
        ("{ message = { at = '/params/update/n' } }", "{ message = { at = '/params/x' } }"),
        ("{ warning_contains = 'old' }", "{ warning_contains = 'new' }"),
        ("{ no_warnings = false }", "{ no_warnings = true }"),
        ("{ within = '2s' }", "{ within = '1s' }"),
    ];
    for (good, bad) in cases {
        assert_eq!(failures(&step(good), &report(), &messages), Vec::<String>::new(), "{good}");
        assert_eq!(failures(&step(bad), &report(), &messages).len(), 1, "{bad}");
    }
}

#[test]
fn an_error_or_a_failed_turn_never_passes_in_silence() {
    let mut failed = report();
    failed.error = Some(Error::closed());
    assert_eq!(failures(&step(""), &failed, &[]).len(), 1);
    assert!(failures(&step("{ error = 'connection_closed' }"), &failed, &[]).is_empty());
    assert_eq!(failures(&step("{ error = 'timeout' }"), &failed, &[]).len(), 1);
    assert_eq!(failures(&step("{ error = 'timeout' }"), &report(), &[]).len(), 1);

    for (outcome, passes) in [
        (Outcome::Completed, true),
        (Outcome::NeedsInput, true),
        (Outcome::Failed, false),
        (Outcome::Refused, false),
        (Outcome::Limit, false),
        (Outcome::Cancelled, false),
    ] {
        let mut ended = report();
        let end = Event::ended(outcome, Some("why".into()));
        ended.turn.as_mut().unwrap().add(&end);
        let expected =
            if passes { vec![] } else { vec![format!("the turn is {}: why", outcome.as_str())] };
        assert_eq!(failures(&step(""), &ended, &[]), expected);
        let asked = format!("{{ outcome = '{}' }}", outcome.as_str());
        assert!(failures(&step(&asked), &ended, &[]).is_empty(), "{asked}");
    }
}

#[test]
fn a_bad_file_is_refused_with_its_place() {
    let cases = [
        ("[[step]]\nexpect = []", "step 1"),
        ("[[step]]\nprompt = 'a'\ncall = { method = 'm' }", "step 1"),
        ("[[step]]\nprompt = 'a'\n[[step]]\nprompt='b'\nexpect=[{ text_matches = '(' }]", "step 2"),
        ("[[step]]\nprompt = 'a'\nexpect = [{ state = { at = 'count' } }]", "step 1"),
        ("[[step]]\nprompt = 'a'\nexpect = [{ text_conains = 'x' }]", "text_conains"),
        ("[[step]]\nprompt = 'a'\ntimeout = 'soon'", "soon"),
        ("name = 'x'", "step"),
    ];
    for (text, place) in cases {
        let error = Scenario::parse(text).unwrap_err();
        assert_eq!(error.code, "bad_scenario", "{text}");
        assert!(error.message.contains(place), "{}", error.message);
    }
}
