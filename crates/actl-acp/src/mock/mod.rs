//! A scripted ACP agent. It speaks both versions on all transports.

mod encode;
mod engine;
mod faults;
mod http;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use actl_core::duplex::Duplex;
use actl_core::mock::{Director, Player};
use actl_core::{MockOptions, Result};

pub use faults::FAULTS;

/// What all connections of one mock share.
pub struct Shared {
    options: MockOptions,
    director: Director,
    sessions: Mutex<HashMap<String, Session>>,
}

pub struct Session {
    cwd: String,
    player: Player,
    /// The value of the config option `style`.
    loud: bool,
    /// Each message, as who said it, its id and its text.
    history: Vec<(bool, String, String)>,
}

impl Shared {
    pub fn new(options: MockOptions) -> Arc<Self> {
        let director = Director::new(options.script.clone());
        Arc::new(Self { options, director, sessions: Mutex::default() })
    }

    pub fn has_fault(&self, id: &str) -> bool {
        self.options.has_fault(id)
    }

    fn sessions(&self) -> MutexGuard<'_, HashMap<String, Session>> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub async fn serve_stdio(options: MockOptions, link: Duplex) -> Result<()> {
    engine::Engine::new(Shared::new(options), link).run().await;
    Ok(())
}

pub fn app(options: MockOptions) -> axum::Router {
    http::app(Shared::new(options))
}
