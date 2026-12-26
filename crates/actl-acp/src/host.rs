//! What the client does for an agent of version 1: files and commands. Each
//! one is off until the user allows it, and files stay inside the session folder.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use actl_core::ClientOptions;
use actl_core::duplex::Outgoing;
use actl_core::jsonrpc::{self, INTERNAL_ERROR, INVALID_PARAMS};
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

/// The output that a terminal keeps where the agent gives no limit.
const OUTPUT_LIMIT: usize = 1024 * 1024;

/// The largest file that an agent can read.
const MAX_FILE: u64 = 16 * 1024 * 1024;

/// How long the output of a command can come after its end.
const LAST_OUTPUT: Duration = Duration::from_millis(500);

pub struct Host {
    cwd: PathBuf,
    read: bool,
    write: bool,
    commands: bool,
    terminals: HashMap<String, Terminal>,
}

struct Terminal {
    output: Arc<Mutex<Output>>,
    kill: CancellationToken,
    exit: watch::Receiver<Option<Value>>,
}

struct Output {
    bytes: Vec<u8>,
    limit: usize,
    truncated: bool,
}

impl Output {
    fn add(&mut self, new: &[u8]) {
        self.bytes.extend_from_slice(new);
        if self.bytes.len() > self.limit {
            // The end of the output is the part that matters.
            let cut = self.bytes.len() - self.limit;
            // A cut inside a character moves to the next one.
            let is_inside = |b: &u8| b & 0b1100_0000 == 0b1000_0000;
            let inside = self.bytes[cut..].iter().take(3).take_while(|b| is_inside(b)).count();
            self.bytes.drain(..cut + inside);
            self.truncated = true;
        }
    }
}

type Answer = std::result::Result<Value, (i64, String)>;

impl Host {
    pub fn new(cwd: PathBuf, options: &ClientOptions) -> Self {
        Self {
            cwd,
            read: options.read_files,
            write: options.write_files,
            commands: options.run_commands,
            terminals: HashMap::new(),
        }
    }

    /// Answers the request, now or later. Returns false where the client did not
    /// offer the method.
    pub fn serve(&mut self, id: &Value, method: &str, params: &Value, to: Outgoing) -> bool {
        let answer = match method {
            "fs/read_text_file" if self.read => self.read_file(params),
            "fs/write_text_file" if self.write => self.write_file(params),
            "terminal/create" if self.commands => self.start(params),
            "terminal/wait_for_exit" if self.commands => match self.terminal(params) {
                Ok(terminal) => {
                    let mut exit = terminal.exit.clone();
                    let id = id.clone();
                    tokio::spawn(async move {
                        let ended = exit.wait_for(Option::is_some).await;
                        let status = ended.ok().and_then(|s| s.clone()).unwrap_or_default();
                        let _ = to.send(jsonrpc::response(&id, status).to_string());
                    });
                    return true;
                }
                Err(error) => Err(error),
            },
            "terminal/output" if self.commands => self.terminal(params).map(|terminal| {
                let output = terminal.output.lock().unwrap_or_else(PoisonError::into_inner);
                let mut answer = json!({
                    "output": String::from_utf8_lossy(&output.bytes),
                    "truncated": output.truncated,
                });
                if let Some(status) = &*terminal.exit.borrow() {
                    answer["exitStatus"] = status.clone();
                }
                answer
            }),
            "terminal/kill" if self.commands => self.terminal(params).map(|terminal| {
                terminal.kill.cancel();
                json!({})
            }),
            "terminal/release" if self.commands => {
                let found = params["terminalId"].as_str().and_then(|t| self.terminals.remove(t));
                if let Some(terminal) = found {
                    terminal.kill.cancel();
                }
                Ok(json!({}))
            }
            _ => return false,
        };
        let message = match answer {
            Ok(result) => jsonrpc::response(id, result),
            Err((code, why)) => jsonrpc::error(id, code, &why),
        };
        let _ = to.send(message.to_string());
        true
    }

    pub fn stop(&mut self) {
        self.terminals.drain().for_each(|(_, terminal)| terminal.kill.cancel());
    }

    fn terminal(&self, params: &Value) -> std::result::Result<&Terminal, (i64, String)> {
        params["terminalId"]
            .as_str()
            .and_then(|id| self.terminals.get(id))
            .ok_or_else(|| (INVALID_PARAMS, "unknown terminal".into()))
    }

    /// The real place of a path, which must be inside the session folder. For a
    /// file that does not exist yet, its folder must be inside.
    fn inside(&self, path: &Value) -> std::result::Result<PathBuf, (i64, String)> {
        let refuse = |why: &str| (INVALID_PARAMS, why.to_owned());
        let path = Path::new(path.as_str().ok_or_else(|| refuse("`path` must be a string"))?);
        if !path.is_absolute() {
            return Err(refuse("`path` must be absolute"));
        }
        let root = self.cwd.canonicalize().map_err(|_| refuse("the session folder is gone"))?;
        // A link that points to nothing would let a write leave the folder.
        let exists = path.symlink_metadata().is_ok();
        let real = if exists {
            path.canonicalize().map_err(|e| refuse(&e.to_string()))?
        } else {
            let (Some(folder), Some(Component::Normal(name))) =
                (path.parent(), path.components().next_back())
            else {
                return Err(refuse("`path` names no file"));
            };
            folder.canonicalize().map_err(|_| refuse("the folder does not exist"))?.join(name)
        };
        if real.starts_with(&root) {
            Ok(real)
        } else {
            Err(refuse("the path is outside the session folder"))
        }
    }

    fn read_file(&self, params: &Value) -> Answer {
        let path = self.inside(&params["path"])?;
        // A pipe would block for ever, and a huge file would fill the memory.
        let about = path.metadata().map_err(|e| (INTERNAL_ERROR, e.to_string()))?;
        if !about.is_file() || about.len() > MAX_FILE {
            return Err((INVALID_PARAMS, "the path is no file, or the file is too large".into()));
        }
        let text = std::fs::read_to_string(path).map_err(|e| (INTERNAL_ERROR, e.to_string()))?;
        let number = |name: &str| params[name].as_u64().and_then(|n| usize::try_from(n).ok());
        let skip = number("line").map_or(0, |line| line.saturating_sub(1));
        let limit = number("limit").unwrap_or(usize::MAX);
        let content: String = text.split_inclusive('\n').skip(skip).take(limit).collect();
        Ok(json!({ "content": content }))
    }

    fn write_file(&self, params: &Value) -> Answer {
        let path = self.inside(&params["path"])?;
        let content = params["content"]
            .as_str()
            .ok_or_else(|| (INVALID_PARAMS, "`content` must be a string".to_owned()))?;
        std::fs::write(path, content).map_err(|e| (INTERNAL_ERROR, e.to_string()))?;
        Ok(json!({}))
    }

    fn start(&mut self, params: &Value) -> Answer {
        let program = params["command"]
            .as_str()
            .ok_or_else(|| (INVALID_PARAMS, "`command` must be a string".to_owned()))?;
        let list = |name: &str| params[name].as_array().cloned().unwrap_or_default();
        let mut command = Command::new(program);
        command.args(list("args").iter().filter_map(Value::as_str));
        for variable in list("env") {
            if let (Some(name), Some(value)) =
                (variable["name"].as_str(), variable["value"].as_str())
            {
                command.env(name, value);
            }
        }
        command.current_dir(params["cwd"].as_str().map_or(self.cwd.as_path(), Path::new));
        command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        command.kill_on_drop(true);
        let mut child = command.spawn().map_err(|e| (INTERNAL_ERROR, e.to_string()))?;

        let limit = params["outputByteLimit"].as_u64().and_then(|n| usize::try_from(n).ok());
        let output = Arc::new(Mutex::new(Output {
            bytes: Vec::new(),
            limit: limit.unwrap_or(OUTPUT_LIMIT),
            truncated: false,
        }));
        let stdout = child.stdout.take().expect("stdout is a pipe");
        let stderr = child.stderr.take().expect("stderr is a pipe");
        let (ended, exit) = watch::channel(None);
        let kill = CancellationToken::new();
        let killed = kill.clone();
        let into = output.clone();
        tokio::spawn(async move {
            let copy = async {
                tokio::join!(copy(stdout, &into), copy(stderr, &into));
            };
            tokio::pin!(copy);
            let mut copied = false;
            let status = loop {
                tokio::select! {
                    status = child.wait() => break status.ok(),
                    () = &mut copy, if !copied => copied = true,
                    () = killed.cancelled(), if child.id().is_some() => {
                        let _ = child.start_kill();
                        break child.wait().await.ok();
                    }
                }
            };
            // A process in the background can hold the pipes for ever, so the
            // rest of the output has a limit.
            if !copied {
                let _ = tokio::time::timeout(LAST_OUTPUT, &mut copy).await;
            }
            let code = status.and_then(|s| s.code());
            let signal = status.and_then(signal_name);
            let _ = ended.send(Some(json!({ "exitCode": code, "signal": signal })));
        });
        let id = format!("terminal-{}", uuid::Uuid::new_v4());
        self.terminals.insert(id.clone(), Terminal { output, kill, exit });
        Ok(json!({ "terminalId": id }))
    }
}

#[cfg(unix)]
fn signal_name(status: std::process::ExitStatus) -> Option<String> {
    use std::os::unix::process::ExitStatusExt;
    status.signal().map(|number| match number {
        2 => "SIGINT".into(),
        6 => "SIGABRT".into(),
        9 => "SIGKILL".into(),
        11 => "SIGSEGV".into(),
        15 => "SIGTERM".into(),
        other => format!("signal {other}"),
    })
}

#[cfg(not(unix))]
fn signal_name(_: std::process::ExitStatus) -> Option<String> {
    None
}

async fn copy(mut from: impl AsyncReadExt + Unpin, to: &Mutex<Output>) {
    let mut buffer = [0; 8192];
    while let Ok(count @ 1..) = from.read(&mut buffer).await {
        to.lock().unwrap_or_else(PoisonError::into_inner).add(&buffer[..count]);
    }
}

#[cfg(test)]
#[path = "host_tests.rs"]
mod tests;
