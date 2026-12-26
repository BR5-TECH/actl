//! Reads the card of an agent and selects one of its addresses.

use actl_core::http::{HttpClient, JSON, status_error};
use actl_core::{ClientOptions, Error, Result, Target};
use reqwest::header::ACCEPT;
use reqwest::{Method, Url};
use serde_json::Value;

use crate::codec::{Binding, Codec, Interface, codec, major_minor};

pub const WELL_KNOWN: &str = "/.well-known/agent-card.json";

/// The URL of the card. The target can be the agent or the card itself.
pub fn card_url(target: &str) -> String {
    let path = target.split(['?', '#']).next().unwrap_or(target);
    if path.ends_with(".json") {
        return target.to_owned();
    }
    format!("{}{WELL_KNOWN}", path.trim_end_matches('/'))
}

pub async fn read(http: &HttpClient, url: &str, version: &str) -> Result<Value> {
    let request =
        http.request(Method::GET, url).header(ACCEPT, JSON).header("A2A-Version", version);
    let response = http.send(request).await?;
    let status = response.status();
    if !status.is_success() {
        let body = http.text(response).await?;
        return Err(status_error(status, &body)
            .hint(format!("An A2A agent serves its card at {WELL_KNOWN}. Read it at {url}.")));
    }
    http.json(response).await
}

pub fn binding(name: &str) -> Result<Binding> {
    [Binding::JsonRpc, Binding::Rest].into_iter().find(|b| b.as_str() == name).ok_or_else(|| {
        Error::usage("unknown_binding", format!("there is no binding `{name}`"))
            .hint("Use jsonrpc or rest.")
    })
}

/// An address with the binding and the codec that it needs.
pub struct Selected {
    pub interface: Interface,
    pub binding: Binding,
    pub codec: Box<dyn Codec>,
}

/// Selects the first address that fits. Where the user names no version, an
/// agent that has only the old one still works.
pub fn select(card: &Value, version: &str, options: &ClientOptions) -> Result<Selected> {
    let wanted = options.binding.as_deref().map(binding).transpose()?;
    let versions: &[&str] = if options.version.is_some() { &[version] } else { &["1.0", "0.3"] };
    for version in versions {
        let codec = codec(version);
        for interface in codec.interfaces(card) {
            let known = [Binding::JsonRpc, Binding::Rest]
                .into_iter()
                .find(|b| b.card_name() == interface.binding);
            if let Some(binding) = known.filter(|b| wanted.is_none_or(|w| w == *b)) {
                return Ok(Selected { interface, binding, codec });
            }
        }
    }
    let mut offers: Vec<Interface> = codec("1.0").interfaces(card);
    offers.extend(codec("0.3").interfaces(card));
    let mut offers: Vec<String> =
        offers.iter().map(|i| format!("{} {}", i.binding, major_minor(&i.version))).collect();
    offers.dedup();
    let binding = wanted.map_or("JSONRPC or HTTP+JSON", Binding::card_name);
    let hint = if offers.is_empty() {
        "The card lists no address that actl can use.".to_owned()
    } else {
        format!("The card offers: {}.", offers.join(", "))
    };
    Err(Error::protocol(
        "no_interface",
        format!("the card has no {binding} address of version {}", versions.join(" or ")),
    )
    .hint(hint))
}

/// Refuses to send credentials to a host that the user did not name.
pub fn may_send_credentials(target: &Target, options: &ClientOptions, url: &str) -> Result<()> {
    let has_credentials = target.bearer.is_some() || !target.headers.is_empty();
    let parse = |url: &str| {
        Url::parse(url).map_err(|e| Error::protocol("bad_card_url", format!("`{url}`: {e}")))
    };
    let (from, to) = (parse(target.as_url()?)?, parse(url)?);
    if !matches!(to.scheme(), "http" | "https") {
        return Err(Error::protocol("bad_card_url", format!("`{url}` is no HTTP address")));
    }
    if !has_credentials {
        return Ok(());
    }
    let host = to.host_str().unwrap_or_default();
    let downgrade = from.scheme() == "https" && to.scheme() == "http";
    let same = from.host_str() == Some(host) && !downgrade;
    if same || options.trusted_hosts.iter().any(|h| h == host) {
        return Ok(());
    }
    let why = if downgrade { "without TLS" } else { "on another host" };
    Err(Error::protocol(
        "other_host",
        format!("the card names an address {why}, {url}, and it would get the token"),
    )
    .hint(format!("Use `--trust-host {host}` where that is correct.")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_target_is_the_agent_or_its_card() {
        for (target, url) in [
            ("http://a", "http://a/.well-known/agent-card.json"),
            ("http://a/x/", "http://a/x/.well-known/agent-card.json"),
            ("http://a/card.json", "http://a/card.json"),
            ("http://a/card.json?v=1", "http://a/card.json?v=1"),
        ] {
            assert_eq!(card_url(target), url);
        }
    }

    #[test]
    fn a_token_stays_on_the_host_of_the_user() {
        let options = ClientOptions::default();
        let trusts = ClientOptions { trusted_hosts: vec!["b".into()], ..ClientOptions::default() };
        let open = Target::url("https://a/x");
        let with_token = open.clone().with_bearer("t");
        let code = |target: &Target, options: &ClientOptions, url: &str| {
            may_send_credentials(target, options, url).err().map(|e| e.code)
        };
        assert_eq!(code(&with_token, &options, "https://a:8443/rpc"), None);
        assert_eq!(code(&with_token, &options, "https://b/rpc"), Some("other_host"));
        assert_eq!(code(&with_token, &options, "http://a/rpc"), Some("other_host"));
        assert_eq!(code(&with_token, &trusts, "https://b/rpc"), None);
        assert_eq!(code(&open, &options, "https://b/rpc"), None);
        assert_eq!(code(&open, &options, "file:///etc/passwd"), Some("bad_card_url"));
    }
}
