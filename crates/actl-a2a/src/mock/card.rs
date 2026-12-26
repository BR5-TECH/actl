//! The card of the mock. One object is a valid card of both versions.

use actl_core::MockOptions;
use serde_json::{Value, json};

use super::tasks::INPUT_TYPES;

pub fn card(options: &MockOptions, base: &str) -> Value {
    let (rpc, rest) = (format!("{base}/rpc"), format!("{base}/rest"));
    let streaming = !options.has_fault("streams-undeclared");
    let mut card = json!({
        "name": "actl mock",
        "description": "A scripted agent for tests.",
        "version": env!("CARGO_PKG_VERSION"),
        "capabilities": { "streaming": streaming, "pushNotifications": false },
        "defaultInputModes": INPUT_TYPES,
        "defaultOutputModes": ["text/plain"],
        "skills": [{
            "id": "script",
            "name": "Script",
            "description": "Plays the turns of a script.",
            "tags": ["test"],
        }],
    });
    let mut interfaces = Vec::new();
    for version in ["1.0", "0.3"].into_iter().filter(|v| options.accepts(v)) {
        for (url, binding) in [(&rpc, "JSONRPC"), (&rest, "HTTP+JSON")] {
            interfaces.push(
                json!({ "url": url, "protocolBinding": binding, "protocolVersion": version }),
            );
        }
    }
    card["supportedInterfaces"] = interfaces.into();
    if options.accepts("0.3") {
        card["protocolVersion"] = json!("0.3.0");
        card["url"] = json!(rpc);
        card["preferredTransport"] = json!("JSONRPC");
        card["additionalInterfaces"] = json!([
            { "url": rpc, "transport": "JSONRPC" },
            { "url": rest, "transport": "HTTP+JSON" },
        ]);
    }
    if options.bearer.is_some() {
        // The two versions describe a scheme in different fields of one object.
        card["securitySchemes"] = json!({ "bearer": {
            "type": "http",
            "scheme": "bearer",
            "httpAuthSecurityScheme": { "scheme": "bearer" },
        } });
        card["securityRequirements"] = json!([{ "schemes": { "bearer": { "list": [] } } }]);
        card["security"] = json!([{ "bearer": [] }]);
    }
    if options.has_fault("bad-card") {
        card["skills"] = json!([{ "id": "script" }]);
    }
    card
}
