use tokio::sync::mpsc;

use super::*;

struct Fixture {
    host: Host,
    folder: tempfile::TempDir,
    to: Outgoing,
    from: mpsc::UnboundedReceiver<String>,
}

fn fixture(allowed: bool) -> Fixture {
    let folder = tempfile::tempdir().unwrap();
    let options = ClientOptions {
        read_files: allowed,
        write_files: allowed,
        run_commands: allowed,
        ..ClientOptions::default()
    };
    let (to, from) = mpsc::unbounded_channel();
    Fixture { host: Host::new(folder.path().to_owned(), &options), folder, to, from }
}

impl Fixture {
    async fn ask(&mut self, method: &str, params: Value) -> Value {
        assert!(self.host.serve(&json!(1), method, &params, self.to.clone()), "{method}");
        serde_json::from_str(&self.from.recv().await.unwrap()).unwrap()
    }
}

#[tokio::test]
async fn nothing_is_served_before_the_user_allows_it() {
    let mut f = fixture(false);
    for method in ["fs/read_text_file", "fs/write_text_file", "terminal/create", "terminal/kill"] {
        assert!(!f.host.serve(&json!(1), method, &json!({}), f.to.clone()), "{method}");
    }
}

#[tokio::test]
async fn files_are_read_by_line_and_written() {
    let mut f = fixture(true);
    let path = f.folder.path().join("a.txt");
    let written =
        f.ask("fs/write_text_file", json!({ "path": path, "content": "one\ntwo\nthree\n" })).await;
    assert_eq!(written["result"], json!({}));
    for (line, limit, expected) in [
        (Value::Null, Value::Null, "one\ntwo\nthree\n"),
        (json!(2), json!(1), "two\n"),
        (json!(3), Value::Null, "three\n"),
        (json!(9), Value::Null, ""),
    ] {
        let params = json!({ "path": path, "line": line, "limit": limit });
        assert_eq!(f.ask("fs/read_text_file", params).await["result"]["content"], expected);
    }
}

#[tokio::test]
async fn no_path_leaves_the_session_folder() {
    let mut f = fixture(true);
    let outside = tempfile::tempdir().unwrap();
    let secret = outside.path().join("secret");
    std::fs::write(&secret, "x").unwrap();
    let inside = f.folder.path();
    let mut paths = vec![
        secret.clone(),
        inside.join("..").join(outside.path().file_name().unwrap()).join("secret"),
        "relative.txt".into(),
        inside.join("missing/file"),
        inside.join(".."),
        // A file that does not exist yet, in a real folder outside.
        inside.join("..").join(outside.path().file_name().unwrap()).join("new"),
    ];
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&secret, inside.join("link")).unwrap();
        std::os::unix::fs::symlink(outside.path().join("new"), inside.join("dangling")).unwrap();
        std::os::unix::fs::symlink(outside.path(), inside.join("folder")).unwrap();
        paths.extend(["link", "dangling", "folder/new"].map(|p| inside.join(p)));
    }
    for path in paths {
        for method in ["fs/read_text_file", "fs/write_text_file"] {
            let answer = f.ask(method, json!({ "path": path, "content": "y" })).await;
            assert_eq!(answer["error"]["code"], INVALID_PARAMS, "{method} {}", path.display());
        }
    }
    assert_eq!(std::fs::read_to_string(&secret).unwrap(), "x");
    assert!(!outside.path().join("new").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn a_command_runs_ends_and_can_be_killed() {
    let mut f = fixture(true);
    let run =
        |script: &str| json!({ "command": "sh", "args": ["-c", script], "outputByteLimit": 4 });
    let created = f.ask("terminal/create", run("printf 123456; exit 3")).await;
    let id = json!({ "terminalId": created["result"]["terminalId"] });
    let exit = f.ask("terminal/wait_for_exit", id.clone()).await;
    assert_eq!(exit["result"], json!({ "exitCode": 3, "signal": null }));
    let output = f.ask("terminal/output", id.clone()).await;
    assert_eq!(output["result"]["output"], "3456");
    assert_eq!(output["result"]["truncated"], true);
    assert_eq!(output["result"]["exitStatus"]["exitCode"], 3);
    f.ask("terminal/release", id.clone()).await;
    assert_eq!(f.ask("terminal/output", id).await["error"]["code"], INVALID_PARAMS);

    // The output is cut between two characters, and a process that stays in the
    // background does not hold the end of the command.
    let created = f.ask("terminal/create", run("printf ééé; sleep 600 & exit 0")).await;
    let id = json!({ "terminalId": created["result"]["terminalId"] });
    let exit = f.ask("terminal/wait_for_exit", id.clone()).await;
    assert_eq!(exit["result"]["exitCode"], 0);
    let output = f.ask("terminal/output", id.clone()).await;
    assert_eq!(output["result"]["output"], "éé");
    let small = json!({ "command": "printf", "args": ["ééé"], "outputByteLimit": 3 });
    let created = f.ask("terminal/create", small).await;
    let id = json!({ "terminalId": created["result"]["terminalId"] });
    f.ask("terminal/wait_for_exit", id.clone()).await;
    assert_eq!(f.ask("terminal/output", id).await["result"]["output"], "é");

    let created = f.ask("terminal/create", run("exec sleep 600")).await;
    let id = json!({ "terminalId": created["result"]["terminalId"] });
    f.ask("terminal/kill", id.clone()).await;
    let exit = f.ask("terminal/wait_for_exit", id).await;
    assert_eq!(exit["result"], json!({ "exitCode": null, "signal": "SIGKILL" }));
}
