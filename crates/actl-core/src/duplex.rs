//! A connection that carries one text message at a time in both directions.

use std::time::Duration;

use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::error::{Error, Result};

/// How long the other side has to end after the connection closed.
pub const CLOSE_GRACE: Duration = Duration::from_secs(3);

pub type Outgoing = mpsc::UnboundedSender<String>;
pub type Incoming = mpsc::UnboundedReceiver<Result<String>>;

/// The sender takes any text, so a check can send a message that is wrong.
pub struct Duplex {
    tx: Option<Outgoing>,
    rx: Incoming,
    task: Option<JoinHandle<()>>,
}

impl Duplex {
    /// `task` moves the messages. It ends when the sender is gone.
    pub fn new(tx: Outgoing, rx: Incoming, task: JoinHandle<()>) -> Self {
        Self { tx: Some(tx), rx, task: Some(task) }
    }

    /// Two ends in one process.
    pub fn pair() -> (Self, Self) {
        let (a_tx, mut a_out) = mpsc::unbounded_channel::<String>();
        let (b_tx, mut b_out) = mpsc::unbounded_channel::<String>();
        let (a_in, a_rx) = mpsc::unbounded_channel();
        let (b_in, b_rx) = mpsc::unbounded_channel();
        let forward = tokio::spawn(async move {
            while let Some(text) = a_out.recv().await {
                if b_in.send(Ok(text)).is_err() {
                    break;
                }
            }
        });
        let back = tokio::spawn(async move {
            while let Some(text) = b_out.recv().await {
                if a_in.send(Ok(text)).is_err() {
                    break;
                }
            }
        });
        (Self::new(a_tx, a_rx, forward), Self::new(b_tx, b_rx, back))
    }

    pub fn send(&self, text: String) -> Result<()> {
        self.tx.as_ref().and_then(|tx| tx.send(text).ok()).ok_or_else(Error::closed)
    }

    /// A sender for a task that answers later.
    pub fn sender(&self) -> Result<Outgoing> {
        self.tx.clone().ok_or_else(Error::closed)
    }

    /// The next message, or `None` where the other side closed the connection.
    pub async fn receive(&mut self) -> Option<Result<String>> {
        self.rx.recv().await
    }

    /// Closes the sending side and waits a short time for the other side.
    pub async fn close(&mut self) {
        self.close_in(CLOSE_GRACE).await;
    }

    pub async fn close_in(&mut self, grace: Duration) {
        self.tx = None;
        if let Some(mut task) = self.task.take()
            && tokio::time::timeout(grace, &mut task).await.is_err()
        {
            // The end of the task ends a process that ignored the closed input.
            task.abort();
            let _ = task.await;
        }
    }
}

impl Drop for Duplex {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}
