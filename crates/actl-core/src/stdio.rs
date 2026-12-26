//! Messages as lines on the standard streams of a process.

use std::process::Stdio;

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;

use crate::duplex::Duplex;
use crate::error::{Error, Result};
use crate::target::{Address, Target};
use crate::trace::{Direction, Trace};

/// Starts the command of the target and talks to it. The process ends with the
/// connection.
pub fn spawn(target: &Target, trace: Trace) -> Result<Duplex> {
    let Address::Command { program, args, env, cwd } = &target.address else {
        return Err(Error::usage("needs_command", "stdio needs a command after `--`"));
    };
    let mut command = Command::new(program);
    command.args(args).envs(env.iter().map(|(k, v)| (k, v)));
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    let mut child = command.spawn().map_err(|e| {
        Error::transport("cannot_start", format!("cannot start `{program}`: {e}"))
            .hint("Test the command alone in a shell first.")
    })?;
    let stdin = child.stdin.take().expect("stdin is a pipe");
    let stdout = child.stdout.take().expect("stdout is a pipe");
    let stderr = child.stderr.take().expect("stderr is a pipe");

    let errors = trace.clone();
    tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            errors.stderr(line);
        }
    });

    let (tx, out) = mpsc::unbounded_channel();
    let (into, rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        pump(stdout, stdin, out, into, Some(trace)).await;
        let _ = child.wait().await;
    });
    Ok(Duplex::new(tx, rx, task))
}

/// Serves on the standard streams of this process.
pub fn own_streams() -> Duplex {
    let (tx, out) = mpsc::unbounded_channel();
    let (into, rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(pump(tokio::io::stdin(), tokio::io::stdout(), out, into, None));
    Duplex::new(tx, rx, task)
}

async fn pump(
    read: impl AsyncRead + Unpin,
    mut write: impl AsyncWrite + Unpin,
    mut out: mpsc::UnboundedReceiver<String>,
    into: mpsc::UnboundedSender<Result<String>>,
    trace: Option<Trace>,
) {
    let mut lines = BufReader::new(read).split(b'\n');
    // The receiver sees the end when this is gone. The writer continues, so an
    // answer to the last message is not lost.
    let mut into = Some(into);
    loop {
        tokio::select! {
            text = out.recv() => {
                let Some(text) = text else { break };
                if let Some(trace) = &trace {
                    trace.message(Direction::Send, "stdio", &text);
                }
                let line = text + "\n";
                if write.write_all(line.as_bytes()).await.is_err() || write.flush().await.is_err() {
                    break;
                }
            }
            line = lines.next_segment(), if into.is_some() => match line {
                Ok(Some(bytes)) => {
                    let text = String::from_utf8_lossy(&bytes);
                    let text = text.trim_end_matches('\r');
                    if text.trim().is_empty() {
                        continue;
                    }
                    if let Some(trace) = &trace {
                        trace.message(Direction::Receive, "stdio", text);
                    }
                    let sent = into.as_ref().map(|into| into.send(Ok(text.to_owned())));
                    if !matches!(sent, Some(Ok(()))) {
                        break;
                    }
                }
                _ => into = None,
            },
        }
    }
    let _ = write.shutdown().await;
}

/// Joins two connections until one of them ends.
pub async fn join(mut left: Duplex, mut right: Duplex) -> Result<()> {
    let result = loop {
        let (message, to): (_, &Duplex) = tokio::select! {
            message = left.receive() => (message, &right),
            message = right.receive() => (message, &left),
        };
        match message {
            Some(Ok(text)) => {
                if let Err(error) = to.send(text) {
                    break Err(error);
                }
            }
            Some(Err(error)) => break Err(error),
            None => break Ok(()),
        }
    };
    left.close().await;
    right.close().await;
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn a_process_echoes_and_its_errors_reach_the_trace() {
        let trace = Trace::default();
        let script =
            "echo problem >&2; while read -r line; do printf '%s\\r\\n\\n' \"$line\"; done";
        let target = Target::command("sh", vec!["-c".into(), script.into()]);
        let mut link = spawn(&target, trace.clone()).unwrap();
        link.send(r#"{"a":1}"#.into()).unwrap();
        assert_eq!(link.receive().await.unwrap().unwrap(), r#"{"a":1}"#);
        link.close().await;
        assert!(link.receive().await.is_none());
        let shown = serde_json::to_string(&trace.frames()).unwrap();
        assert!(shown.contains(r#""kind":"stderr","line":"problem""#), "{shown}");
    }

    #[tokio::test]
    async fn a_missing_program_is_a_clear_error() {
        let target = Target::command("actl-no-such-program", Vec::new());
        assert_eq!(spawn(&target, Trace::default()).err().unwrap().code, "cannot_start");
    }
}
