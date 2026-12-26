//! The record of each message on the wire.

use std::io::Write;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use serde::Serialize;
use serde_json::Value;

use crate::json;
use crate::target::Secret;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Send,
    Receive,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FrameKind {
    /// One message of the protocol.
    Message { body: Value },
    /// Text where the protocol expects a message.
    NotJson { text: String },
    /// The start of an HTTP exchange, or its status.
    Http { line: String },
    /// One line on the standard error of a stdio agent.
    Stderr { line: String },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Frame {
    pub seq: usize,
    /// Milliseconds from the start of the trace.
    pub ms: u128,
    pub direction: Direction,
    pub via: &'static str,
    #[serde(flatten)]
    pub kind: FrameKind,
}

impl Frame {
    pub fn message(&self) -> Option<&Value> {
        match &self.kind {
            FrameKind::Message { body } => Some(body),
            _ => None,
        }
    }
}

type Listener = Box<dyn FnMut(&Frame) + Send>;

struct Inner {
    start: Instant,
    frames: Vec<Frame>,
    secrets: Vec<Secret>,
    listener: Option<Listener>,
    file: Option<std::fs::File>,
}

/// A trace that the parts of one connection share. A clone is the same trace.
#[derive(Clone)]
pub struct Trace(Arc<Mutex<Inner>>);

impl Default for Trace {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(Inner {
            start: Instant::now(),
            frames: Vec::new(),
            secrets: Vec::new(),
            listener: None,
            file: None,
        })))
    }
}

impl Trace {
    /// Calls `listener` with each later frame.
    pub fn on_frame(self, listener: impl FnMut(&Frame) + Send + 'static) -> Self {
        self.lock().listener = Some(Box::new(listener));
        self
    }

    /// Writes each later frame to `file`, one JSON object on each line.
    pub fn to_file(self, file: std::fs::File) -> Self {
        self.lock().file = Some(file);
        self
    }

    /// Removes `secret` from each later frame.
    pub fn hide(&self, secret: &Secret) {
        if !secret.expose().is_empty() {
            let mut inner = self.lock();
            inner.secrets.push(secret.clone());
            // One secret can be the start of another one.
            inner.secrets.sort_by_key(|s| std::cmp::Reverse(s.expose().len()));
        }
    }

    /// Removes each secret from a text that goes into an error.
    pub fn mask(&self, text: &str) -> String {
        let secrets = &self.lock().secrets;
        secrets.iter().fold(text.to_owned(), |text, s| text.replace(s.expose(), "***"))
    }

    pub fn frames(&self) -> Vec<Frame> {
        self.lock().frames.clone()
    }

    pub fn len(&self) -> usize {
        self.lock().frames.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn message(&self, direction: Direction, via: &'static str, text: &str) {
        let kind = match json::read(text.as_bytes()) {
            Ok(body) => FrameKind::Message { body },
            Err(_) => FrameKind::NotJson { text: text.to_owned() },
        };
        self.push(direction, via, kind);
    }

    pub fn http(&self, direction: Direction, line: impl Into<String>) {
        self.push(direction, "http", FrameKind::Http { line: line.into() });
    }

    pub fn stderr(&self, line: impl Into<String>) {
        self.push(Direction::Receive, "stdio", FrameKind::Stderr { line: line.into() });
    }

    fn push(&self, direction: Direction, via: &'static str, mut kind: FrameKind) {
        let mut inner = self.lock();
        for secret in &inner.secrets {
            mask(&mut kind, secret.expose());
        }
        let frame = Frame {
            seq: inner.frames.len(),
            ms: inner.start.elapsed().as_millis(),
            direction,
            via,
            kind,
        };
        if let Some(listener) = &mut inner.listener {
            listener(&frame);
        }
        if let Some(file) = &mut inner.file
            && let Ok(line) = serde_json::to_string(&frame)
        {
            // A full disk must not end the turn that the trace describes.
            let _ = writeln!(file, "{line}");
        }
        inner.frames.push(frame);
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn mask(kind: &mut FrameKind, secret: &str) {
    match kind {
        FrameKind::Message { body } => mask_value(body, secret),
        FrameKind::NotJson { text: line }
        | FrameKind::Http { line }
        | FrameKind::Stderr { line } => *line = line.replace(secret, "***"),
    }
}

fn mask_value(value: &mut Value, secret: &str) {
    match value {
        Value::String(text) if text.contains(secret) => *text = text.replace(secret, "***"),
        Value::Array(items) => items.iter_mut().for_each(|v| mask_value(v, secret)),
        Value::Object(map) => {
            if map.keys().any(|key| key.contains(secret)) {
                *map = std::mem::take(map)
                    .into_iter()
                    .map(|(key, value)| (key.replace(secret, "***"), value))
                    .collect();
            }
            map.values_mut().for_each(|v| mask_value(v, secret));
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_never_reaches_a_frame() {
        let trace = Trace::default();
        // The first secret is the start of the second one.
        trace.hide(&Secret::new("s3cret"));
        trace.hide(&Secret::new("s3cret-long"));
        trace.message(Direction::Send, "ws", r#"{"s3cret":["x s3cret-long y"]}"#);
        trace.message(Direction::Receive, "ws", "not json s3cret");
        trace.http(Direction::Send, "GET /?token=s3cret");
        trace.stderr("s3cret");
        let shown = serde_json::to_string(&trace.frames()).unwrap();
        assert!(!shown.contains("s3cret") && !shown.contains("-long"), "{shown}");
        assert_eq!(shown.matches("***").count(), 5);
        assert_eq!(trace.mask("bad token s3cret-long"), "bad token ***");
    }
}
