//! Shared parts of `actl`.
//!
//! A protocol crate implements [`Protocol`] and [`Agent`]. This crate gives it
//! the transports, the trace, schema validation, and the scenario, check and
//! mock engines. Nothing here names a protocol.

pub mod answer;
pub mod check;
pub mod config;
pub mod duplex;
pub mod error;
pub mod event;
pub mod http;
pub mod json;
pub mod jsonrpc;
pub mod mock;
pub mod protocol;
pub mod report;
pub mod scenario;
pub mod schema;
pub mod server;
pub mod sse;
pub mod stdio;
pub mod target;
pub mod trace;
pub mod websocket;

pub use answer::{Answer, AnswerPolicy, PermissionMode};
pub use async_trait::async_trait;
pub use check::{Check, CheckContext, CheckResult, Level, Status, Verdict};
pub use error::{Error, Kind, Result};
pub use event::{Event, Outcome, QuestionKind, QuestionOption, ToolStatus};
pub use protocol::{
    Agent, ClientOptions, Fault, FrontendTool, MockOptions, Protocol, Stability, Transport,
    TurnControl, VersionInfo,
};
pub use report::{TurnReport, run_turn};
pub use target::{Secret, Target};
pub use trace::{Direction, Frame, FrameKind, Trace};

/// The type of a boxed future that borrows from its arguments.
pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;
