//! Messages as lines on the standard streams of a process.

use std::collections::{HashSet, VecDeque};
use std::process::{ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;

use crate::duplex::Duplex;
use crate::error::{Error, Result};
use crate::target::{Address, Target};
use crate::trace::{Direction, Trace};

/// The longest message that the reader holds.
const MAX_LINE: usize = 64 * 1024 * 1024;

/// How many lines of the log an error shows.
const LAST_LINES: usize = 5;

/// How long the status and the log of a process can come after its last message.
const LAST_WORDS: Duration = Duration::from_millis(500);

/// Starts the command of the target and talks to it. The process ends with the
/// connection.
pub fn spawn(target: &Target, trace: Trace) -> Result<Duplex> {
    let Address::Command { program, args, env, cwd } = &target.address else {
        return Err(Error::usage("needs_command", "stdio needs a command after `--`"));
    };
    let mut command = Command::new(program);
    command.args(args).envs(env.iter().map(|(k, v)| (k, v)));
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    // An interrupt in the terminal goes to `actl` alone, which then cancels the
    // turn and ends the agent in order.
    command.process_group(0);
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
    let (tx, out) = mpsc::unbounded_channel();
    let (into, rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        let last = Mutex::new(VecDeque::new());
        let is_closing = AtomicBool::new(false);
        let log = async {
            let mut read = BufReader::new(stderr);
            // A line that is too long ends the log, and not the connection.
            while let Ok(Some(line)) = read_line(&mut read, MAX_LINE).await {
                let line = String::from_utf8_lossy(&line).into_owned();
                errors.stderr(line.as_str());
                let mut last = last.lock().unwrap_or_else(PoisonError::into_inner);
                if last.len() == LAST_LINES {
                    last.pop_front();
                }
                last.push_back(errors.mask(&line));
            }
        };
        let write = async {
            write_lines(stdin, out, Some(trace.clone())).await;
            is_closing.store(true, Ordering::SeqCst);
        };
        let output = into.clone();
        let ended = async {
            read_lines(stdout, output, Some(trace.clone())).await;
            // The process is about to end, so its status and its last words are
            // the reason. One that only closed its output gets no more time.
            let status = tokio::time::timeout(LAST_WORDS, child.wait()).await;
            (status.ok().and_then(std::io::Result::ok), child)
        };
        let read = async {
            tokio::pin!(log);
            let mut is_log_open = true;
            tokio::pin!(ended);
            let (status, mut child) = loop {
                tokio::select! {
                    ended = &mut ended => break ended,
                    () = &mut log, if is_log_open => is_log_open = false,
                }
            };
            if is_log_open && tokio::time::timeout(LAST_WORDS, &mut log).await.is_ok() {
                is_log_open = false;
            }
            if !is_closing.load(Ordering::SeqCst) {
                let last = last.lock().unwrap_or_else(PoisonError::into_inner);
                let lines = last.iter().cloned().collect::<Vec<_>>().join("\n");
                let _ = into.send(Err(agent_ended(status, &lines)));
            }
            drop(into);
            if is_log_open {
                log.await;
            }
            let _ = child.wait().await;
        };
        tokio::join!(write, read);
    });
    Ok(Duplex::new(tx, rx, task))
}

/// The error for a process that ended before the client closed it.
fn agent_ended(status: Option<ExitStatus>, last: &str) -> Error {
    let how = match status {
        Some(status) => format!("the agent ended ({status})"),
        None => "the agent closed its output".to_owned(),
    };
    let message = if last.is_empty() { how } else { format!("{how}: {last}") };
    Error::transport("agent_ended", message)
        .hint("Test the command alone in a shell, or use --trace to see all messages.")
}

/// Serves on the standard streams of this process.
pub fn own_streams() -> Duplex {
    let (tx, out) = mpsc::unbounded_channel();
    let (into, rx) = mpsc::unbounded_channel();
    // The input can stay open for ever, so the end of the output is the end.
    let task = tokio::spawn(async move {
        let reader = tokio::spawn(read_lines(tokio::io::stdin(), into, None));
        write_lines(tokio::io::stdout(), out, None).await;
        reader.abort();
    });
    Duplex::new(tx, rx, task)
}

/// Writes each message as one line, until the sender is gone.
async fn write_lines(
    mut write: impl AsyncWrite + Unpin,
    mut out: mpsc::UnboundedReceiver<String>,
    trace: Option<Trace>,
) {
    while let Some(text) = out.recv().await {
        if let Some(trace) = &trace {
            trace.message(Direction::Send, "stdio", &text);
        }
        let line = text + "\n";
        if write.write_all(line.as_bytes()).await.is_err() || write.flush().await.is_err() {
            break;
        }
    }
    let _ = write.shutdown().await;
}

/// Reads each line as one message, until the stream ends. It reads on when
/// nobody takes the messages, so a process never waits for a full pipe.
async fn read_lines(
    read: impl AsyncRead + Unpin,
    into: mpsc::UnboundedSender<Result<String>>,
    trace: Option<Trace>,
) {
    let mut read = BufReader::new(read);
    loop {
        let line = match read_line(&mut read, MAX_LINE).await {
            Ok(Some(line)) => line,
            Ok(None) => return,
            Err(error) => {
                let _ = into.send(Err(error));
                return;
            }
        };
        let text = String::from_utf8_lossy(&line);
        let text = text.trim_end_matches('\r');
        if text.trim().is_empty() {
            continue;
        }
        if let Some(trace) = &trace {
            trace.message(Direction::Receive, "stdio", text);
        }
        let _ = into.send(Ok(text.to_owned()));
    }
}

/// Reads one line without its end. Returns `None` at the end of the stream.
async fn read_line(
    read: &mut (impl AsyncBufRead + Unpin),
    limit: usize,
) -> Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    loop {
        let lost = |e| Error::transport("connection_lost", format!("cannot read: {e}"));
        let bytes = read.fill_buf().await.map_err(lost)?;
        if bytes.is_empty() {
            return Ok((!line.is_empty()).then_some(line));
        }
        let end = bytes.iter().position(|b| *b == b'\n');
        let part = &bytes[..end.unwrap_or(bytes.len())];
        if line.len() + part.len() > limit {
            return Err(Error::protocol("message_too_large", "the agent sent a line with no end"));
        }
        line.extend_from_slice(part);
        let used = part.len() + usize::from(end.is_some());
        read.consume(used);
        if end.is_some() {
            return Ok(Some(line));
        }
    }
}

/// Joins a local client with a remote agent until one of them ends. A client
/// can close its side right after its last request, so the answers to its open
/// requests still go through, for as long as `limit`.
pub async fn join(mut client: Duplex, mut agent: Duplex, limit: Duration) -> Result<()> {
    let mut open: HashSet<String> = HashSet::new();
    let mut is_client_open = true;
    let mut deadline = None;
    let result = loop {
        if !is_client_open && open.is_empty() {
            break Ok(());
        }
        let late = async {
            match deadline {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            message = client.receive(), if is_client_open => match message {
                Some(Ok(text)) => {
                    let value: Value = serde_json::from_str(&text).unwrap_or_default();
                    if value["method"].is_string() && !value["id"].is_null() {
                        open.insert(value["id"].to_string());
                    }
                    if let Err(error) = agent.send(text) {
                        break Err(error);
                    }
                }
                Some(Err(error)) => break Err(error),
                None => {
                    is_client_open = false;
                    deadline = Some(tokio::time::Instant::now() + limit);
                }
            },
            message = agent.receive() => match message {
                Some(Ok(text)) => {
                    let value: Value = serde_json::from_str(&text).unwrap_or_default();
                    if value["method"].is_null() {
                        open.remove(&value["id"].to_string());
                    }
                    if let Err(error) = client.send(text) {
                        break Err(error);
                    }
                }
                Some(Err(error)) => break Err(error),
                None => break Ok(()),
            },
            () = late => break Err(Error::timeout(format!(
                "the client closed, and {} requests got no answer in {limit:.0?}",
                open.len()
            ))),
        }
    };
    client.close().await;
    agent.close().await;
    result
}

#[cfg(test)]
#[path = "stdio_tests.rs"]
mod tests;
