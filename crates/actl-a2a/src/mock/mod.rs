//! A scripted A2A agent. It speaks both versions on both bindings.

mod card;
mod faults;
mod http;
mod tasks;

use std::sync::Arc;

use actl_core::MockOptions;

pub use faults::FAULTS;

pub fn app(options: MockOptions, base: &str) -> axum::Router {
    http::app(Arc::new(tasks::Agent::new(options, base)))
}
