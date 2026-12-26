//! The definitions of the official schema files, by method.

use std::sync::LazyLock;

use actl_core::schema::SchemaSet;

static V1: LazyLock<SchemaSet> =
    LazyLock::new(|| SchemaSet::new(include_str!("../../../schemas/acp/v1/schema.json")));
static V2: LazyLock<SchemaSet> =
    LazyLock::new(|| SchemaSet::new(include_str!("../../../schemas/acp/v2/schema.json")));

pub fn set(version: &str) -> &'static SchemaSet {
    if version == "2" { &V2 } else { &V1 }
}

/// The definition of the result of a request to the agent.
pub fn result_of(method: &str) -> Option<&'static str> {
    Some(match method {
        "initialize" => "InitializeResponse",
        "session/new" => "NewSessionResponse",
        "session/load" => "LoadSessionResponse",
        "session/resume" => "ResumeSessionResponse",
        "session/list" => "ListSessionsResponse",
        "session/close" => "CloseSessionResponse",
        "session/prompt" => "PromptResponse",
        "session/set_config_option" => "SetSessionConfigOptionResponse",
        _ => return None,
    })
}

/// The definition of the parameters of a message from the agent.
pub fn params_of(version: &str, method: &str) -> Option<&'static str> {
    Some(match (version, method) {
        ("1", "session/update") => "SessionNotification",
        ("2", "session/update") => "UpdateSessionNotification",
        (_, "session/request_permission") => "RequestPermissionRequest",
        (_, "elicitation/create") => "CreateElicitationRequest",
        ("1", "fs/read_text_file") => "ReadTextFileRequest",
        ("1", "fs/write_text_file") => "WriteTextFileRequest",
        ("1", "terminal/create") => "CreateTerminalRequest",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_name_exists_in_its_schema() {
        for version in ["1", "2"] {
            for method in ["initialize", "session/new", "session/resume", "session/prompt"] {
                assert!(set(version).has(result_of(method).unwrap()), "{version} {method}");
            }
            for method in ["session/update", "session/request_permission", "fs/read_text_file"] {
                if let Some(name) = params_of(version, method) {
                    assert!(set(version).has(name), "{version} {name}");
                }
            }
        }
    }
}
