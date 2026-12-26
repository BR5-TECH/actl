use super::*;

#[tokio::test]
async fn a_missing_program_is_a_clear_error() {
    let target = Target::command("actl-no-such-program", Vec::new());
    assert_eq!(spawn(&target, Trace::default()).err().unwrap().code, "cannot_start");
}

#[tokio::test]
async fn a_line_has_a_limit() {
    let cases: [(&str, usize, &[&str], bool); 4] = [
        ("ab\ncd", 2, &["ab", "cd"], false),
        ("ab\n\n", 2, &["ab", ""], false),
        ("abc\n", 2, &[], true),
        ("ab\nabcdef", 3, &["ab"], true),
    ];
    for (text, limit, expected, fails) in cases {
        // A small buffer splits each line into parts.
        let mut read = BufReader::with_capacity(1, text.as_bytes());
        let mut lines = Vec::new();
        let error = loop {
            match read_line(&mut read, limit).await {
                Ok(Some(line)) => lines.push(String::from_utf8(line).unwrap()),
                Ok(None) => break None,
                Err(error) => break Some(error.code),
            }
        };
        assert_eq!(lines, expected, "{text:?}");
        assert_eq!(error, fails.then_some("message_too_large"), "{text:?}");
    }
}

fn shell(script: &str) -> (Duplex, Trace) {
    let trace = Trace::default();
    let target = Target::command("sh", vec!["-c".into(), script.into()]);
    (spawn(&target, trace.clone()).unwrap(), trace)
}

fn stderr(trace: &Trace) -> Vec<String> {
    let lines = trace.frames().into_iter().filter_map(|f| match f.kind {
        crate::FrameKind::Stderr { line } => Some(line),
        _ => None,
    });
    lines.collect()
}

#[tokio::test]
async fn a_process_gets_and_gives_each_message() {
    let (mut link, _) = shell("while read -r line; do printf '%s\\r\\n\\n' \"$line\"; done");
    link.send(r#"{"a":1}"#.into()).unwrap();
    assert_eq!(link.receive().await.unwrap().unwrap(), r#"{"a":1}"#);
    link.close().await;
    assert!(link.receive().await.is_none());
}

/// More than a pipe holds, in both directions at the same time.
#[tokio::test]
async fn a_large_message_does_not_block_the_other_direction() {
    let (mut link, _) = shell("exec cat");
    let large = "x".repeat(4 * 1024 * 1024);
    link.send(large.clone()).unwrap();
    assert_eq!(link.receive().await.unwrap().unwrap(), large);
}

#[tokio::test]
async fn the_log_of_a_process_is_complete() {
    let (mut link, trace) = shell("printf 'a\\377\\n' >&2; echo last >&2");
    link.close().await;
    assert_eq!(stderr(&trace), ["a\u{fffd}", "last"]);
}

/// The process holds a pipe that this test reads. The end of the pipe is the
/// end of the process.
#[tokio::test]
async fn close_ends_a_process_that_ignores_the_end_of_its_input() {
    let folder = tempfile::tempdir().unwrap();
    let pipe = folder.path().join("alive");
    let made = std::process::Command::new("mkfifo").arg(&pipe).status().unwrap();
    assert!(made.success());
    let path = pipe.display().to_string();
    let (mut link, _) = shell(&format!("exec 9>'{path}'; echo ready; exec sleep 600"));
    let reading = tokio::task::spawn_blocking(move || std::fs::read(pipe).unwrap());
    assert_eq!(link.receive().await.unwrap().unwrap(), "ready");
    link.close_in(std::time::Duration::ZERO).await;
    assert!(reading.await.unwrap().is_empty());
}

#[tokio::test]
async fn a_bridge_gives_the_last_answers_to_a_client_that_closed() {
    let (client, mut client_end) = Duplex::pair();
    let (mut agent_end, agent) = Duplex::pair();
    client_end.send(r#"{"jsonrpc":"2.0","id":1,"method":"m"}"#.into()).unwrap();
    client_end.close().await;
    let bridge = tokio::spawn(join(client, agent, std::time::Duration::from_secs(60)));
    assert!(agent_end.receive().await.is_some());
    agent_end.send(r#"{"jsonrpc":"2.0","id":1,"result":1}"#.into()).unwrap();
    assert!(client_end.receive().await.is_some());
    bridge.await.unwrap().unwrap();
    // The answer was the last open one, so the bridge closed the agent too.
    assert!(agent_end.receive().await.is_none());
}

#[tokio::test]
async fn a_bridge_says_when_answers_are_missing() {
    let (client, mut client_end) = Duplex::pair();
    let (_agent_end, agent) = Duplex::pair();
    client_end.send(r#"{"jsonrpc":"2.0","id":1,"method":"m"}"#.into()).unwrap();
    client_end.close().await;
    let result = join(client, agent, std::time::Duration::from_millis(1)).await;
    assert_eq!(result.unwrap_err().code, "timeout");
}

#[tokio::test]
async fn the_error_says_how_an_agent_ended() {
    let (mut link, _) = shell("echo first >&2; echo 'no API key' >&2; exit 3");
    let error = link.receive().await.unwrap().unwrap_err();
    assert_eq!(error.code, "agent_ended");
    assert!(error.message.contains("exit status: 3"), "{}", error.message);
    assert!(error.message.ends_with("first\nno API key"), "{}", error.message);
}
