//! Runs the official conformance streams of AG-UI.

use std::path::Path;

use serde_json::json;

use super::*;

/// Streams that test something else than what a client reads. The README of the
/// official streams names these groups for a client that is not its own.
fn is_left_out(name: &str) -> bool {
    // These test what an SDK sends to an old agent.
    (name.starts_with("era-") && name != "era-0-0-45-thinking-translated")
        // This one pins a known gap of the official client.
        || name == "unknown-enum-value-role-fatal"
}

/// The words of another validation library.
const OTHER_WORDS: &[&str] = &["expected \\\"reasoning\\\"", "expected object, received array"];

fn at<'a>(root: &'a [Value], path: &str) -> Option<&'a Value> {
    let (index, rest) = path.split_once('.').unwrap_or((path, ""));
    let mut value = root.get(index.parse::<usize>().ok()?)?;
    for part in rest.split('.').filter(|p| !p.is_empty()) {
        value = match part.parse::<usize>() {
            Ok(index) if value.is_array() => value.get(index)?,
            _ => value.get(part)?,
        };
    }
    Some(value)
}

/// True where `value` holds all that `wanted` names.
fn holds(value: &Value, wanted: &Value) -> bool {
    match (value, wanted) {
        (Value::Object(value), Value::Object(wanted)) => {
            wanted.iter().all(|(k, w)| value.get(k).is_some_and(|v| holds(v, w)))
        }
        (Value::Array(value), Value::Array(wanted)) => {
            value.len() == wanted.len() && value.iter().zip(wanted).all(|(v, w)| holds(v, w))
        }
        _ => value == wanted,
    }
}

/// Returns what is wrong with the result of one stream.
fn run(version: &'static str, fixture: &Value) -> Vec<String> {
    let input = &fixture["input"];
    let conversation = Conversation {
        messages: input["messages"].as_array().cloned().unwrap_or_default(),
        state: input.get("state").cloned(),
    };
    let mut pipeline = Pipeline::new(version, conversation);
    let (mut events, mut warnings, mut error) = (Vec::new(), Vec::new(), None);
    for event in fixture["stream"].as_array().unwrap() {
        match pipeline.take(event.clone()) {
            Ok(step) => {
                events.extend(step.events);
                warnings.extend(step.warnings.into_iter().map(|(_, text)| text));
            }
            Err(e) => {
                error = Some(e.message);
                break;
            }
        }
    }
    let expect = &fixture["expect"];
    let list = |name: &str| expect[name].as_array().cloned().unwrap_or_default();
    let texts = |name: &str| -> Vec<String> {
        list(name).iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()
    };
    let mut wrong = Vec::new();
    let mut check = |ok: bool, what: String| {
        if !ok {
            wrong.push(what);
        }
    };
    check(
        error.is_some() == (expect["outcome"] == "failed"),
        format!("outcome {} but the error is {error:?}", expect["outcome"]),
    );
    if let (Some(part), Some(error)) = (expect["errorContains"].as_str(), &error)
        && !OTHER_WORDS.contains(&part)
    {
        check(error.contains(part), format!("error {error:?} without {part:?}"));
    }
    if let Some(part) = expect["runError"].as_str() {
        let found =
            events.iter().any(|e| e["type"] == "RUN_ERROR" && field(e, "message").contains(part));
        check(found, format!("no RUN_ERROR with {part:?}"));
    }
    let types: Vec<&str> = events.iter().map(|e| field(e, "type")).collect();
    if expect["eventTypes"].is_array() {
        check(types == texts("eventTypes"), format!("event types {types:?}"));
    }
    for absent in texts("eventTypesAbsent") {
        check(!types.contains(&absent.as_str()), format!("{absent} was delivered"));
    }
    for (path, wanted) in expect["eventPaths"].as_object().into_iter().flatten() {
        check(at(&events, path) == Some(wanted), format!("{path} is {:?}", at(&events, path)));
    }
    for path in texts("eventAbsentPaths") {
        check(at(&events, &path).is_none(), format!("{path} exists"));
    }
    for part in texts("warnings") {
        check(
            warnings.iter().any(|w| w.contains(&part)),
            format!("no warning {part}: {warnings:?}"),
        );
    }
    if expect["noWarnings"] == true {
        check(warnings.is_empty(), format!("warnings {warnings:?}"));
    }
    let messages = Value::from(pipeline.conversation.messages.clone());
    if let Some(count) = expect["messageCount"].as_u64() {
        let got = messages.as_array().map_or(0, Vec::len);
        check(got as u64 == count, format!("{got} messages"));
    }
    if expect["messages"].is_array() {
        check(holds(&messages, &expect["messages"]), format!("messages {messages}"));
    }
    for path in texts("messageAbsentPaths") {
        let found = at(messages.as_array().unwrap(), &path);
        check(found.is_none(), format!("message path {path} exists"));
    }
    if let Some(state) = expect.get("state") {
        let got = pipeline.conversation.state.clone().unwrap_or_default();
        check(holds(&got, state), format!("state {got}"));
    }
    wrong
}

#[test]
fn the_official_streams_give_the_official_results() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/conformance/agui");
    let mut problems = Vec::new();
    for (version, count) in [("1.0", 63), ("1.1", 66)] {
        let mut ran = 0;
        for entry in std::fs::read_dir(root.join(format!("v{version}"))).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let fixture: Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            let name = field(&fixture, "name").to_owned();
            // A reader of version 1.1 knows the version that this stream calls new.
            if is_left_out(&name)
                || (version == "1.1" && name == "producer-declares-newer-version-warns")
            {
                continue;
            }
            ran += 1;
            problems.extend(
                run(version, &fixture).into_iter().map(|p| format!("{version} {name}: {p}")),
            );
        }
        assert!(ran >= count - 2, "only {ran} streams of {version} ran");
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn an_encrypted_value_goes_back_with_its_type() {
    let run = |kind: &str| json!({ "type": kind, "threadId": "t", "runId": "r" });
    let mut pipeline = Pipeline::new("1.1", Conversation::default());
    for event in [
        run("RUN_STARTED"),
        json!({ "type": "REASONING_MESSAGE_CHUNK", "messageId": "m", "delta": "hm" }),
        json!({ "type": "REASONING_ENCRYPTED_VALUE", "subtype": "message", "entityId": "m",
                "encryptedValue": "abc", "encryptedValueType": "signature" }),
        run("RUN_FINISHED"),
    ] {
        pipeline.take(event).unwrap();
    }
    let message = &pipeline.conversation.messages[0];
    assert_eq!(message["encryptedValue"], "abc");
    assert_eq!(message["encryptedValueType"], "signature");
}

#[test]
fn chunks_with_no_owner_need_one_open_stream() {
    let chunk = |owner: Option<&str>, id: Option<&str>| {
        let mut chunk = json!({ "type": "TEXT_MESSAGE_CHUNK", "delta": "x" });
        for (name, value) in [("subagentRunId", owner), ("messageId", id)] {
            if let Some(value) = value {
                chunk[name] = json!(value);
            }
        }
        chunk
    };
    let start = json!({ "type": "RUN_STARTED", "threadId": "t", "runId": "r" });
    let mut pipeline = Pipeline::new("1.0", Conversation::default());
    for event in [start, chunk(Some("a"), Some("1"))] {
        pipeline.take(event).unwrap();
    }
    // There is one stream, so the chunk continues it.
    let step = pipeline.take(chunk(None, None)).unwrap();
    assert_eq!(step.events[0]["messageId"], "1");
    pipeline.take(chunk(Some("b"), Some("2"))).unwrap();
    assert_eq!(pipeline.take(chunk(None, None)).unwrap_err().code, "stream_violation");
}

/// Runs events and gives the types that come out, or the error.
fn types(events: &[Value]) -> std::result::Result<Vec<String>, String> {
    let mut pipeline = Pipeline::new("1.0", Conversation::default());
    let start = json!({ "type": "RUN_STARTED", "threadId": "t", "runId": "r" });
    let mut out = Vec::new();
    for event in std::iter::once(&start).chain(events) {
        let step = pipeline.take(event.clone()).map_err(|e| e.message)?;
        out.extend(step.events.iter().map(|e| field(e, "type").to_owned()));
    }
    Ok(out.split_off(1))
}

/// Each owner has its own lane, so an event closes the chunks of one owner alone.
#[test]
fn an_event_closes_the_chunks_of_its_own_lane() {
    let text = |owner: &str, id: &str| {
        let mut chunk = json!({ "type": "TEXT_MESSAGE_CHUNK", "messageId": id, "delta": "x" });
        if !owner.is_empty() {
            chunk["subagentRunId"] = json!(owner);
        }
        chunk
    };
    let tool = json!({ "type": "TOOL_CALL_CHUNK", "toolCallId": "c", "toolCallName": "n",
                       "subagentRunId": "a" });
    let begin = |id: &str| json!({ "type": "SUBAGENT_STARTED", "subagentRunId": id, "name": id });
    let finish = |id: &str| json!({ "type": "SUBAGENT_FINISHED", "subagentRunId": id });
    let opened = ["TEXT_MESSAGE_START", "TEXT_MESSAGE_CONTENT"];
    let cases: [(&str, Vec<Value>, &[&str]); 3] = [
        (
            "a tool of `a` closes the text of `a`, and not the one of the agent",
            vec![text("", "1"), text("a", "2"), tool],
            &["TEXT_MESSAGE_END", "TOOL_CALL_START"],
        ),
        (
            "the end of `a` leaves the text of `b` open",
            vec![begin("a"), begin("b"), text("a", "1"), text("b", "2"), finish("a")],
            &["TEXT_MESSAGE_END", "SUBAGENT_FINISHED"],
        ),
        (
            "content with no owner belongs to the owner of its message",
            vec![
                json!({ "type": "TEXT_MESSAGE_START", "messageId": "1", "subagentRunId": "a" }),
                text("", "2"),
                json!({ "type": "TEXT_MESSAGE_CONTENT", "messageId": "1", "delta": "x" }),
            ],
            &["TEXT_MESSAGE_CONTENT"],
        ),
    ];
    for (what, events, last) in cases {
        let before = types(&events[..events.len() - 1]).unwrap();
        assert!(before.ends_with(&opened.map(str::to_owned)), "{what}: {before:?}");
        let all = types(&events).unwrap();
        assert_eq!(all[before.len()..], *last, "{what}");
    }
}

#[test]
fn a_subagent_names_a_parent_that_exists() {
    let child = |parent: &str| {
        json!({ "type": "SUBAGENT_STARTED", "subagentRunId": "b", "name": "b",
                "parentSubagentRunId": parent })
    };
    let parent = json!({ "type": "SUBAGENT_STARTED", "subagentRunId": "a", "name": "a" });
    assert!(types(&[parent.clone(), child("a")]).is_ok());
    assert!(types(&[parent, child("x")]).unwrap_err().contains("never started"));
}

#[test]
fn the_null_fields_of_old_agents_go_away() {
    let finished = json!({ "type": "RUN_FINISHED", "threadId": "t", "runId": "r", "outcome": null,
        "result": null, "usage": [{ "model": "m", "inputTokens": 1, "reasoningTokens": null }] });
    let call = json!({ "type": "TOOL_CALL_START", "toolCallId": "c", "toolCallName": "n",
                       "parentMessageId": null });
    let end = json!({ "type": "TOOL_CALL_END", "toolCallId": "c" });
    let mut pipeline = Pipeline::new("1.0", Conversation::default());
    let start = json!({ "type": "RUN_STARTED", "threadId": "t", "runId": "r", "input": null });
    let mut warnings = Vec::new();
    for event in [start, call, end, finished] {
        warnings.extend(pipeline.take(event).unwrap().warnings);
    }
    assert!(pipeline.is_over());
    assert_eq!(warnings.len(), 5, "{warnings:?}");
    assert!(warnings.iter().all(|(code, _)| *code == "null_field"));
}

#[test]
fn an_event_with_a_required_value_that_is_new_is_dropped() {
    let event = json!({ "type": "REASONING_ENCRYPTED_VALUE", "subtype": "future",
                        "entityId": "e", "encryptedValue": "x" });
    assert_eq!(types(&[event]), Ok(Vec::new()));
}
