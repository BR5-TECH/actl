//! The tasks of the mock, in the form of version 1.0.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use actl_core::MockOptions;
use actl_core::mock::{Director, Player, Step};
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;

use super::card::card;
use crate::codec::{is_settled, is_terminal};

/// What the mock reads. Its card names the same types.
pub const INPUT_TYPES: [&str; 2] = ["text/plain", "application/json"];

/// A code of [`crate::channel::ERRORS`] with a message.
pub type Refusal = (i64, String);

/// What a stream gives. `None` means that the connection breaks.
pub type Events = mpsc::UnboundedReceiver<Option<Value>>;

pub struct Agent {
    pub options: MockOptions,
    pub card: Value,
    director: Director,
    tasks: Mutex<Tasks>,
}

#[derive(Default)]
struct Tasks {
    count: u64,
    records: HashMap<String, Record>,
}

struct Record {
    task: Value,
    player: Player,
    listeners: Vec<mpsc::UnboundedSender<Option<Value>>>,
    settled: watch::Sender<bool>,
    cancel: CancellationToken,
    /// The place in the order of the last changes.
    changed: u64,
}

impl Record {
    fn send(&mut self, event: Option<Value>) {
        self.listeners.retain(|l| l.send(event.clone()).is_ok());
    }

    fn remember(&mut self, message: Value) {
        match self.task.get_mut("history").and_then(Value::as_array_mut) {
            Some(history) => history.push(message),
            None => self.task["history"] = json!([message]),
        }
    }

    fn state(&self) -> &str {
        self.task["status"]["state"].as_str().unwrap_or_default()
    }
}

impl Agent {
    pub fn new(options: MockOptions, base: &str) -> Self {
        let card = card(&options, base);
        let director = Director::new(options.script.clone());
        Self { options, card, director, tasks: Mutex::default() }
    }

    pub fn has_fault(&self, id: &str) -> bool {
        self.options.has_fault(id)
    }

    fn tasks(&self) -> MutexGuard<'_, Tasks> {
        self.tasks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts or continues a task. Returns its id and its events. The id is
    /// empty where the script answers with no task.
    pub fn send(self: &Arc<Self>, message: &Value) -> Result<(String, Events), Refusal> {
        let is_list = message["parts"].as_array().is_some_and(|p| !p.is_empty());
        if !is_list || !message["messageId"].is_string() {
            return Err((-32602, "the message needs `messageId` and `parts`".into()));
        }
        let parts = message["parts"].as_array().map(Vec::as_slice).unwrap_or_default();
        let is_known = |kind: &str| kind.is_empty() || INPUT_TYPES.contains(&kind);
        if parts.iter().any(|p| !is_known(p["mediaType"].as_str().unwrap_or_default())) {
            return Err((-32005, "Incompatible content types".into()));
        }
        let text: String = parts.iter().filter_map(|p| p["text"].as_str()).collect();
        let (tx, rx) = mpsc::unbounded_channel();
        let mut tasks = self.tasks();
        tasks.count += 1;
        let count = tasks.count;
        let mut is_new = false;
        let known = message["taskId"].as_str().map(str::to_owned);
        let id = match known {
            Some(id) if tasks.records.contains_key(&id) => {
                let record = &tasks.records[&id];
                if is_terminal(record.state()) && !self.has_fault("reopens-tasks") {
                    return Err((-32004, "the task is in a terminal state".into()));
                }
                let other = message["contextId"].as_str();
                if other.is_some_and(|c| record.task["contextId"] != c) {
                    return Err((-32602, "the task belongs to another context".into()));
                }
                id
            }
            Some(_) if !self.has_fault("unknown-task-message") => {
                return Err((-32001, "Task not found".into()));
            }
            _ => {
                let id = uuid::Uuid::new_v4().to_string();
                let context = message["contextId"].as_str().map(str::to_owned);
                let context = context.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
                let mut player = Player::new(self.director.clone());
                player.begin_with_id(&text, message["messageId"].as_str().unwrap_or_default());
                if player.replies()
                    && let Some(Step::Reply(text)) = player.next_step()
                {
                    let _ = tx.send(Some(json!({ "message": {
                        "messageId": uuid::Uuid::new_v4().to_string(),
                        "role": "ROLE_AGENT",
                        "contextId": context,
                        "parts": [{ "text": text }],
                    } })));
                    return Ok((String::new(), rx));
                }
                is_new = true;
                let task = json!({
                    "id": id,
                    "contextId": context,
                    "status": { "state": "TASK_STATE_SUBMITTED", "timestamp": now(count) },
                });
                tasks.records.insert(
                    id.clone(),
                    Record {
                        task,
                        player,
                        listeners: Vec::new(),
                        settled: watch::channel(false).0,
                        cancel: CancellationToken::new(),
                        changed: count,
                    },
                );
                id
            }
        };
        let record = tasks.records.get_mut(&id).expect("the task is known");
        if !is_new {
            let message_id = message["messageId"].as_str().unwrap_or_default();
            record.player.begin_with_id(&text, message_id);
        }
        record.changed = count;
        // A field that the client made up does not go back to it.
        record.remember(json!({
            "messageId": message["messageId"],
            "role": "ROLE_USER",
            "parts": message["parts"],
            "taskId": id,
            "contextId": record.task["contextId"],
        }));
        record.settled.send_replace(false);
        record.task["status"]["state"] = json!("TASK_STATE_SUBMITTED");
        if let Some(status) = record.task["status"].as_object_mut() {
            status.shift_remove("message");
        }
        if !self.has_fault("no-first-task") {
            let _ = tx.send(Some(json!({ "task": record.task })));
        }
        record.listeners.push(tx);
        drop(tasks);
        tokio::spawn(self.clone().play(id.clone()));
        Ok((id, rx))
    }

    /// Plays the script of one task to the end of the turn.
    async fn play(self: Arc<Self>, id: String) {
        self.status(&id, "TASK_STATE_WORKING", None);
        loop {
            let (step, cancel) = {
                let mut tasks = self.tasks();
                let Some(record) = tasks.records.get_mut(&id) else { return };
                if is_terminal(record.state()) {
                    return;
                }
                (record.player.next_step(), record.cancel.clone())
            };
            match step {
                None => break,
                Some(Step::Say(text) | Step::Reply(text)) => {
                    self.status(&id, "TASK_STATE_WORKING", Some(&text));
                }
                Some(Step::Artifact(artifact)) => {
                    let mut parts = Vec::new();
                    parts.extend(artifact.text.map(|t| json!({ "text": t })));
                    parts.extend(artifact.data.map(|d| json!({ "data": d })));
                    parts.extend(artifact.url.map(|u| json!({ "url": u })));
                    parts.extend(artifact.base64.map(|b| json!({ "raw": b })));
                    if let Some(kind) = &artifact.media_type {
                        for part in &mut parts {
                            part["mediaType"] = json!(kind);
                            part["filename"] = json!(artifact.name);
                        }
                    }
                    let artifact = json!({
                        "artifactId": artifact.name,
                        "name": artifact.name,
                        "parts": parts,
                    });
                    self.artifact(&id, &artifact);
                }
                Some(Step::Ask(ask)) => {
                    let names: Vec<_> = ask.options.iter().map(|o| o.id.as_str()).collect();
                    let text = if names.is_empty() {
                        ask.text
                    } else {
                        format!("{} ({})", ask.text, names.join(", "))
                    };
                    return self.status(&id, "TASK_STATE_INPUT_REQUIRED", Some(&text));
                }
                Some(Step::Fail(why)) => return self.status(&id, "TASK_STATE_FAILED", Some(&why)),
                Some(Step::WaitForCancel(true)) => return cancel.cancelled().await,
                Some(Step::Drop(true)) => return self.lose(&id),
                Some(Step::Raw(event)) => self.publish(&id, event),
                // A2A shows no thoughts, no tool calls and no shared state.
                Some(_) => {}
            }
        }
        if self.has_fault("lost-stream") {
            return self.lose(&id);
        }
        self.status(&id, "TASK_STATE_COMPLETED", None);
    }

    /// Breaks the streams of a task and forgets it.
    fn lose(&self, id: &str) {
        if let Some(mut record) = self.tasks().records.remove(id) {
            record.send(None);
        }
    }

    fn publish(&self, id: &str, event: Value) {
        if let Some(record) = self.tasks().records.get_mut(id) {
            record.send(Some(event));
        }
    }

    fn status(&self, id: &str, state: &str, text: Option<&str>) {
        let mut tasks = self.tasks();
        tasks.count += 1;
        let count = tasks.count;
        let Some(record) = tasks.records.get_mut(id) else { return };
        let mut status = json!({ "state": state, "timestamp": now(count) });
        let context = record.task["contextId"].clone();
        if let Some(text) = text {
            status["message"] = json!({
                "messageId": uuid::Uuid::new_v4().to_string(),
                "role": "ROLE_AGENT",
                "taskId": id,
                "contextId": context,
                "parts": [{ "text": text }],
            });
        }
        if let Some(message) = status.get("message") {
            record.remember(message.clone());
        }
        record.task["status"] = status.clone();
        record.changed = count;
        let mut update = json!({ "taskId": id, "contextId": context, "status": status });
        if self.has_fault("no-context-id")
            && let Some(update) = update.as_object_mut()
        {
            update.shift_remove("contextId");
        }
        record.send(Some(json!({ "statusUpdate": update })));
        if is_settled(state) {
            // The end of the senders closes each stream.
            if !self.has_fault("open-stream") {
                record.listeners.clear();
            }
            record.settled.send_replace(true);
        }
    }

    fn artifact(&self, id: &str, artifact: &Value) {
        let mut tasks = self.tasks();
        let Some(record) = tasks.records.get_mut(id) else { return };
        let mut all = record.task["artifacts"].as_array().cloned().unwrap_or_default();
        all.push(artifact.clone());
        record.task["artifacts"] = all.into();
        let context = record.task["contextId"].clone();
        let update = json!({
            "taskId": id,
            "contextId": context,
            "artifact": artifact,
            "lastChunk": true,
        });
        record.send(Some(json!({ "artifactUpdate": update })));
    }

    /// Gives a task with at most `length` messages of its history.
    pub fn get(&self, id: &str, length: &Value) -> Result<Value, Refusal> {
        let not_found = || (-32001, "Task not found".to_owned());
        if self.has_fault("unknown-task") && !self.tasks().records.contains_key(id) {
            let status = json!({ "state": "TASK_STATE_COMPLETED" });
            return Ok(json!({ "id": id, "contextId": "none", "status": status }));
        }
        if self.has_fault("forgets-tasks") {
            return Err(not_found());
        }
        let mut task =
            self.tasks().records.get(id).map(|r| r.task.clone()).ok_or_else(not_found)?;
        // On REST the number comes as text.
        let length = length.as_u64().or(length.as_str().and_then(|l| l.parse().ok()));
        if let (Some(length), Some(fields)) = (length, task.as_object_mut()) {
            let history = fields.get_mut("history").and_then(Value::as_array_mut);
            if let Some(history) = history {
                let length = usize::try_from(length).unwrap_or(usize::MAX);
                history.drain(..history.len().saturating_sub(length));
            }
            if length == 0 {
                fields.shift_remove("history");
            }
        }
        Ok(task)
    }

    /// Waits until the task settles.
    pub async fn settled(&self, id: &str) {
        let watch = self.tasks().records.get(id).map(|r| r.settled.subscribe());
        if let Some(mut watch) = watch {
            let _ = watch.wait_for(|settled| *settled).await;
        }
    }

    pub fn cancel(&self, id: &str) -> Result<Value, Refusal> {
        let state = {
            let tasks = self.tasks();
            let record = tasks.records.get(id).ok_or((-32001, "Task not found".to_owned()))?;
            if is_terminal(record.state()) && !self.has_fault("cancel-done") {
                return Err((-32002, "Task cannot be canceled".into()));
            }
            record.cancel.cancel();
            record.state().to_owned()
        };
        if self.has_fault("cancel-completes") {
            self.status(id, "TASK_STATE_COMPLETED", None);
        } else if !is_terminal(&state) {
            self.status(id, "TASK_STATE_CANCELED", None);
        }
        self.tasks()
            .records
            .get(id)
            .map(|r| r.task.clone())
            .ok_or((-32001, "Task not found".to_owned()))
    }

    pub fn subscribe(&self, id: &str) -> Result<Events, Refusal> {
        let mut tasks = self.tasks();
        let record = tasks.records.get_mut(id).ok_or((-32001, "Task not found".to_owned()))?;
        let done = is_terminal(record.state());
        if done && !self.has_fault("subscribe-done") {
            return Err((-32004, "the task is in a terminal state".into()));
        }
        let (tx, rx) = mpsc::unbounded_channel();
        let _ = tx.send(Some(json!({ "task": record.task })));
        if !done {
            record.listeners.push(tx);
        }
        Ok(rx)
    }

    pub fn list(&self, params: &Value) -> Value {
        let tasks = self.tasks();
        let mut records: Vec<&Record> = tasks
            .records
            .values()
            .filter(|r| {
                let same = |name: &str, value: &Value| {
                    params[name].as_str().is_none_or(|wanted| wanted.is_empty() || value == wanted)
                };
                same("contextId", &r.task["contextId"])
                    && same("status", &r.task["status"]["state"])
            })
            .collect();
        records.sort_by_key(|r| std::cmp::Reverse(r.changed));
        let with_artifacts =
            params["includeArtifacts"] == true || params["includeArtifacts"] == "true";
        let items: Vec<Value> = records
            .iter()
            .map(|r| {
                let mut task = r.task.clone();
                if !with_artifacts && let Some(task) = task.as_object_mut() {
                    task.shift_remove("artifacts");
                }
                task
            })
            .collect();
        let mut result =
            json!({ "tasks": items, "pageSize": items.len(), "totalSize": items.len() });
        if !self.has_fault("list-no-token") {
            result["nextPageToken"] = json!("");
        }
        result
    }
}

/// A time that grows with each change, so an order never depends on a clock.
fn now(count: u64) -> String {
    let (minutes, seconds) = (count / 1000 / 60 % 60, count / 1000 % 60);
    format!("2026-01-01T00:{minutes:02}:{seconds:02}.{:03}Z", count % 1000)
}
