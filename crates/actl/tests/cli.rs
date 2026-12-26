//! The program as a user runs it: arguments, output and exit codes.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};

use serde_json::Value;

const ACTL: &str = env!("CARGO_BIN_EXE_actl");

fn actl(folder: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(ACTL);
    command.args(args).current_dir(folder).env("ACTL_TEST_TOKEN", "s3cret");
    command.stdin(Stdio::null()).output().unwrap()
}

/// Runs the program and tests its exit code. Returns stdout.
fn expect(folder: &Path, code: i32, args: &[&str]) -> String {
    let output = actl(folder, args);
    let (out, err) = (text(&output.stdout), text(&output.stderr));
    assert_eq!(output.status.code(), Some(code), "{args:?}\n{out}\n{err}");
    out
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn folder() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

/// A mock server that ends with the test.
struct Mock {
    child: Child,
    urls: Value,
}

impl Mock {
    fn start(args: &[&str]) -> Self {
        let mut child = Command::new(ACTL)
            .arg("mock")
            .args(args)
            .env("ACTL_TEST_TOKEN", "s3cret")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
        let ready: Value = serde_json::from_str(&line).unwrap();
        Self { child, urls: ready["urls"].clone() }
    }

    fn url(&self, transport: &str) -> &str {
        self.urls[transport].as_str().unwrap()
    }
}

impl Drop for Mock {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

const STDIO: [&str; 5] = ["--", ACTL, "mock", "acp", "--stdio"];

fn with_stdio<'a>(args: &[&'a str]) -> Vec<&'a str> {
    [args, &STDIO].concat()
}

#[test]
fn each_result_has_its_exit_code() {
    let folder = folder();
    let cases: [(i32, &[&str]); 9] = [
        (0, &["prompt", "acp", "hello"]),
        (1, &["prompt", "acp", "fail"]),
        (1, &["prompt", "acp", "drop"]),
        (3, &["prompt", "acp", "wait", "--timeout", "300ms"]),
        (5, &["prompt", "acp", "ask"]),
        (0, &["prompt", "acp", "ask", "--allow", "permissions"]),
        (0, &["prompt", "acp", "ask", "--answer", "allow_once"]),
        (1, &["call", "acp", "no/method"]),
        (0, &["check", "acp", "--no-prompt"]),
    ];
    for (code, args) in cases {
        expect(folder.path(), code, &with_stdio(args));
    }
    let faulty = ["check", "acp", "--only", "acp.jsonrpc", "--", ACTL, "mock", "acp", "--stdio"];
    expect(folder.path(), 4, &[&faulty[..], &["--fault", "unknown-method"]].concat());
    // The trace of a check holds the message that broke the rule.
    let traced = ["check", "acp", "--trace", "t.jsonl", "--no-prompt"];
    expect(folder.path(), 0, &with_stdio(&traced));
    let trace = std::fs::read_to_string(folder.path().join("t.jsonl")).unwrap();
    assert!(trace.contains("_actl/unknown"), "{trace}");
}

#[test]
fn wrong_use_gives_code_2_and_names_the_next_step() {
    let folder = folder();
    let cases: [(&str, &[&str]); 14] = [
        ("unknown_protocol", &["prompt", "acpp", "hi"]),
        ("no_prompt", &["prompt", "acp", "--url", "ws://127.0.0.1:1"]),
        ("no_target", &["prompt", "acp", "hi"]),
        ("two_targets", &["prompt", "acp", "hi", "--url", "ws://127.0.0.1:1", "--", "x"]),
        ("bad_url", &["prompt", "acp", "hi", "--url", "127.0.0.1:1"]),
        ("unsupported_transport", &["prompt", "a2a", "hi", "--url", "ws://127.0.0.1:1"]),
        ("unsupported_transport", &["prompt", "agui", "hi", "--", "x"]),
        ("unsupported_version", &["prompt", "acp", "hi", "--protocol-version", "9", "--", "x"]),
        ("no_config", &["prompt", "@local", "hi"]),
        ("no_scenario", &["test", "missing.toml"]),
        ("unknown_fault", &["mock", "acp", "--fault", "none"]),
        ("bad_address", &["mock", "acp", "--listen", "0.0.0.0:0"]),
        ("unsupported_transport", &["mock", "a2a", "--stdio"]),
        ("unsupported_transport", &["bridge", "a2a", "--url", "http://127.0.0.1:1"]),
    ];
    for (code, args) in cases {
        let output = actl(folder.path(), args);
        let err = text(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{args:?} {err}");
        assert!(err.starts_with(&format!("error[{code}]")), "{args:?} {err}");
    }
}

#[test]
fn an_unreachable_agent_is_a_json_error_on_request() {
    let folder = folder();
    // Port 1 is reserved, and no agent listens there.
    let args = ["prompt", "acp", "hi", "--url", "http://127.0.0.1:1/acp", "--format", "json"];
    let out: Value = serde_json::from_str(&expect(folder.path(), 1, &args)).unwrap();
    assert_eq!(out["actl"], 1);
    assert_eq!(out["error"]["code"], "unreachable");
    assert!(out["error"]["hint"].is_string());
}

#[test]
fn each_format_has_its_own_form() {
    let folder = folder();
    let run = |format: &str| {
        let args = ["prompt", "acp", "tool", "hello", "--format", format];
        expect(folder.path(), 0, &with_stdio(&args))
    };
    assert_eq!(run("quiet"), "I found 3 results.\nEcho: hello\n");
    let text = run("text");
    assert!(text.contains("[tool] search (done)\n  output: 3 results\n"), "{text}");
    assert!(text.ends_with("[completed] end_turn\n"), "{text}");
    let json: Value = serde_json::from_str(&run("json")).unwrap();
    assert_eq!(json["turns"][0]["tools"][0]["name"], "search");
    assert_eq!(json["turns"][1]["text"], "Echo: hello");
    assert_eq!(json["error"], Value::Null);
    let wire: Vec<Value> =
        run("wire").lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(wire[0]["method"], "initialize");
    assert!(wire.iter().all(|message| message["jsonrpc"] == "2.0"));
}

#[test]
fn a_profile_names_an_agent_and_its_token_stays_hidden() {
    let folder = folder();
    let mock = Mock::start(&["acp", "--bearer-env", "ACTL_TEST_TOKEN"]);
    let config = format!(
        "[profile.local]\nprotocol = 'acp'\nprotocol_version = '2'\n\
         target = {{ url = '{}', bearer_env = 'ACTL_TEST_TOKEN' }}\n\
         session = {{ settings = {{ style = 'loud' }} }}\n",
        mock.url("websocket")
    );
    std::fs::write(folder.path().join("actl.toml"), config).unwrap();
    let args = ["prompt", "@local", "my s3cret", "--trace", "trace.jsonl", "--format", "quiet"];
    assert_eq!(expect(folder.path(), 0, &args), "ECHO: MY S3CRET\n");
    let trace = std::fs::read_to_string(folder.path().join("trace.jsonl")).unwrap();
    assert!(trace.contains("\"method\":\"session/prompt\""), "{trace}");
    assert!(!trace.contains("s3cret"), "{trace}");

    let connect = format!(r#"{{"url":"{}","token":"s3cret"}}"#, mock.url("http"));
    std::fs::write(folder.path().join("agent.json"), connect).unwrap();
    expect(folder.path(), 0, &["inspect", "acp", "--connect-file", "agent.json"]);

    // The token of the command line is stronger than the one of a profile or a file.
    let url = mock.url("http");
    let trace = ["--trace", "bearer.jsonl"];
    for (target, token, code) in [
        (["--url", url], "s3cret", 0),
        (["--url", url], "wrong", 1),
        (["--connect-file", "agent.json"], "wrong", 1),
        (["--config", "actl.toml"], "wrong", 1),
        (["--url", url], "", 2),
    ] {
        let agent = if target[0] == "--config" { "@local" } else { "acp" };
        let args = [&["inspect", agent, "--bearer", token][..], &target, &trace].concat();
        let output = actl(folder.path(), &args);
        assert_eq!(output.status.code(), Some(code), "{args:?}: {}", text(&output.stderr));
        let shown = text(&output.stdout) + &text(&output.stderr);
        assert!(!shown.contains("s3cret"), "{shown}");
    }
    expect(
        folder.path(),
        2,
        &["inspect", "acp", "--url", url, "--bearer", "a", "--bearer-env", "B"],
    );

    let output = actl(folder.path(), &["inspect", "acp", "--url", url]);
    assert_eq!(output.status.code(), Some(1));
    assert!(text(&output.stderr).starts_with("error[rejected]"));
}

const SCENARIO: &str = r#"
name = "one file, each protocol"
timeout = "60s"

[[step]]
prompt = "input"

[[step]]
prompt = "blue"
expect = [{ text_contains = "blue" }, { outcome = "completed" }, { no_warnings = true }]

[[step]]
prompt = "count"
cancel_on = "text"
expect = [{ outcome = "cancelled" }]
"#;

#[test]
fn one_scenario_tests_an_agent_of_each_protocol() {
    let folder = folder();
    std::fs::write(folder.path().join("s.toml"), SCENARIO).unwrap();
    for protocol in ["acp", "a2a", "agui"] {
        let mock = Mock::start(&[protocol]);
        let args = ["test", "s.toml", "--on", protocol, "--url", mock.url("http")];
        let out = expect(folder.path(), 0, &args);
        assert!(out.contains("PASS one file, each protocol (3 steps"), "{protocol} {out}");
    }
}

#[test]
fn a_failed_scenario_shows_the_step_in_each_format() {
    let folder = folder();
    let scenario = "protocol = 'acp'\n[[step]]\nprompt = 'hello'\n\
                    expect = [{ text_contains = 'bye' }]\n\
                    [[step]]\ncall = { method = 'session/list' }\n\
                    expect = [{ result = { at = '/sessions/0/sessionId' } }]\n";
    std::fs::write(folder.path().join("bad.toml"), scenario).unwrap();
    let run = |format: &str| {
        let args = ["test", "bad.toml", "--format", format];
        expect(folder.path(), 4, &with_stdio(&args))
    };
    let text = run("text");
    assert!(text.contains("FAIL bad (2 steps"), "{text}");
    assert!(text.contains("does not contain \"bye\": \"Echo: hello\""), "{text}");
    let json: Value = serde_json::from_str(&run("json")).unwrap();
    assert_eq!(json["passed"], false);
    assert_eq!(json["scenarios"][0]["steps"][1]["failures"], Value::Array(Vec::new()));
    let xml = run("junit");
    assert!(xml.contains("tests=\"2\" failures=\"1\""), "{xml}");
}

/// A flag is stronger than the file, above all for the folder of the agent.
#[test]
fn a_flag_is_stronger_than_the_test_file() {
    let folder = folder();
    std::fs::create_dir(folder.path().join("box")).unwrap();
    let scenario = "protocol = 'acp'\n[session]\ncwd = '.'\nsettings = { style = 'loud' }\n\
                    [[step]]\nprompt = 'ask'\nexpect = [{ text_contains = 'You chose yes' }]\n\
                    [[step]]\ncall = { method = 'session/list' }\n\
                    expect = [{ result = { at = '/sessions/0/cwd', equals = 'CWD' } }]\n";
    let cwd = std::fs::canonicalize(folder.path()).unwrap().join("box");
    let scenario = scenario.replace("CWD", &cwd.to_string_lossy());
    std::fs::write(folder.path().join("s.toml"), scenario).unwrap();
    let cwd = cwd.to_string_lossy();
    let args = ["test", "s.toml", "--cwd", &cwd, "--set", "style=plain", "--allow", "permissions"];
    expect(folder.path(), 0, &with_stdio(&args));
}

#[test]
fn a_mistake_in_one_file_keeps_the_results_of_the_others() {
    let folder = folder();
    let good = format!(
        "protocol = 'acp'\n[target]\ncommand = [{ACTL:?}, 'mock', 'acp', '--stdio']\n\
                        [[step]]\nprompt = 'hello'\n"
    );
    std::fs::write(folder.path().join("good.toml"), good).unwrap();
    std::fs::write(folder.path().join("bad.toml"), "protocol = 'acp'\n[[step]]\nprompt = 'x'\n")
        .unwrap();
    let out = expect(folder.path(), 2, &["test", "good.toml", "bad.toml"]);
    assert!(
        out.contains("PASS good") && out.contains("FAIL bad") && out.contains("no_target"),
        "{out}"
    );
}

#[test]
fn a_wrong_answer_is_a_failure_and_an_expected_timeout_is_none() {
    let folder = folder();
    let cases = [
        (
            4,
            "is no option. Options: [\\\"yes\\\", \\\"no\\\"]",
            "prompt = 'ask'\nanswers = ['bogus']",
        ),
        (0, "", "prompt = 'wait'\ntimeout = '300ms'\nexpect = [{ error = 'timeout' }]"),
        (4, "1 more steps did not run, because of timeout", "prompt = 'wait'\ntimeout = '300ms'"),
    ];
    for (code, part, step) in cases {
        let next = "[[step]]\nprompt = 'hello'\nexpect = [{ text_contains = 'hello' }]";
        let scenario = format!("protocol = 'acp'\n[[step]]\n{step}\n{next}\n");
        std::fs::write(folder.path().join("s.toml"), scenario).unwrap();
        let args = ["test", "s.toml", "--format", "json"];
        let out = expect(folder.path(), code, &with_stdio(&args));
        assert!(out.contains(part), "{step} {out}");
    }
}

/// An interrupt cancels the turn of the agent before the program ends.
#[test]
fn an_interrupt_reaches_the_agent_in_each_command() {
    let folder = folder();
    let mock = Mock::start(&["acp"]);
    let url = mock.url("websocket");
    std::fs::write(folder.path().join("s.toml"), "protocol = 'acp'\n[[step]]\nprompt = 'wait'\n")
        .unwrap();
    let commands: [&[&str]; 3] =
        [&["prompt", "acp", "wait"], &["test", "s.toml"], &["check", "acp", "--prompt", "wait"]];
    for command in commands {
        let trace = folder.path().join("t.jsonl");
        let _ = std::fs::remove_file(&trace);
        let mut child = Command::new(ACTL)
            .args(command)
            .args(["--url", url, "--trace", "t.jsonl"])
            .current_dir(folder.path())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let read = || std::fs::read_to_string(&trace).unwrap_or_default();
        // The text of the agent shows that the turn runs.
        while !read().contains("agent_message_chunk") {
            assert!(child.try_wait().unwrap().is_none(), "{command:?} ended");
            std::thread::yield_now();
        }
        let id = child.id().to_string();
        assert!(Command::new("kill").args(["-INT", &id]).status().unwrap().success());
        assert_eq!(child.wait().unwrap().code(), Some(130), "{command:?}");
        assert!(read().contains("session/cancel"), "{command:?}");
    }
}

/// A wrong URL must not look like an agent that keeps the rules.
#[test]
fn a_check_needs_an_agent() {
    let folder = folder();
    let mock = Mock::start(&["agui"]);
    let wrong = mock.url("http").replace("/agent", "/other");
    for (url, code) in [(wrong.as_str(), "no_agent"), ("http://127.0.0.1:1/", "unreachable")] {
        for more in [&["--no-prompt"][..], &[]] {
            let args = [&["check", "agui", "--url", url][..], more].concat();
            let output = actl(folder.path(), &args);
            assert_eq!(output.status.code(), Some(1), "{args:?}");
            let err = text(&output.stderr);
            assert!(err.contains(&format!("error[{code}]")), "{args:?} {err}");
        }
    }
}

/// The card of an old agent selects the rules that apply to it.
#[test]
fn a_check_uses_the_version_of_the_agent() {
    let folder = folder();
    let mock = Mock::start(&["a2a", "--protocol-version", "0.3"]);
    let args = ["check", "a2a", "--url", mock.url("http"), "--format", "json"];
    let out: Value = serde_json::from_str(&expect(folder.path(), 0, &args)).unwrap();
    assert_eq!(out["version"], "0.3");
}

/// The bridge gives a stdio client an agent that is on the network.
#[test]
fn a_bridge_joins_stdio_to_each_remote_transport() {
    let folder = folder();
    let mock = Mock::start(&["acp", "--bearer-env", "ACTL_TEST_TOKEN"]);
    for transport in ["websocket", "http"] {
        let bridge = [
            "--",
            ACTL,
            "bridge",
            "acp",
            "--url",
            mock.url(transport),
            "--bearer-env",
            "ACTL_TEST_TOKEN",
        ];
        let args = [&["prompt", "acp", "hello", "tool", "--format", "quiet"][..], &bridge].concat();
        assert_eq!(expect(folder.path(), 0, &args), "Echo: hello\nI found 3 results.\n");
    }
}

/// A client can close the input of a stdio agent right after its last request.
#[test]
fn the_stdio_mock_answers_before_it_ends() {
    let mut child = Command::new(ACTL)
        .args(["mock", "acp", "--stdio"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let request =
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1}}"#;
    writeln!(stdin, "{request}").unwrap();
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let answer: Value = serde_json::from_str(&text(&output.stdout)).unwrap();
    assert_eq!(answer["result"]["protocolVersion"], 1);
}

#[test]
fn the_skill_is_installed_with_its_references() {
    let folder = folder();
    let printed = expect(folder.path(), 0, &["skill", "print"]);
    assert!(printed.starts_with("---\nname: actl\n"), "{printed}");
    expect(folder.path(), 0, &["skill", "install", "--dir", "skills"]);
    let root = folder.path().join("skills/actl");
    assert_eq!(std::fs::read_to_string(root.join("SKILL.md")).unwrap(), printed);
    for name in ["scenarios", "mock", "acp", "a2a", "agui"] {
        let file = format!("references/{name}.md");
        assert!(printed.contains(&file), "the skill does not name {file}");
        let printed = expect(folder.path(), 0, &["skill", "print", name]);
        assert_eq!(std::fs::read_to_string(root.join(file)).unwrap(), printed);
    }
    let output = actl(folder.path(), &["skill", "print", "none"]);
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn the_lists_name_each_check_and_fault() {
    let folder = folder();
    for (flag, field) in [("--checks", "checks"), ("--faults", "faults")] {
        let out = expect(folder.path(), 0, &["protocols", flag, "--format", "json"]);
        let json: Value = serde_json::from_str(&out).unwrap();
        for protocol in json["protocols"].as_array().unwrap() {
            assert!(!protocol[field].as_array().unwrap().is_empty(), "{protocol}");
        }
    }
    assert!(expect(folder.path(), 0, &["protocols"]).contains("2 (preview)"));
}
