//! The list of protocols. A new protocol is one more line here.

use actl_core::{Error, Protocol, Result};

pub static PROTOCOLS: &[&dyn Protocol] = &[&actl_acp::Acp, &actl_a2a::A2a, &actl_agui::AgUi];

pub fn find(id: &str) -> Result<&'static dyn Protocol> {
    PROTOCOLS.iter().copied().find(|p| p.id() == id).ok_or_else(|| {
        let known: Vec<&str> = PROTOCOLS.iter().map(|p| p.id()).collect();
        Error::usage("unknown_protocol", format!("there is no protocol `{id}`"))
            .hint(format!("Known protocols: {}.", known.join(", ")))
    })
}
