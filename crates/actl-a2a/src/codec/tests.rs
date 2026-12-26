use serde_json::json;

use super::*;

/// Results that hold each kind of object, in the form of version 1.0.
fn results() -> Vec<(Op, Value)> {
    let message = json!({
        "messageId": "m", "role": "ROLE_AGENT", "contextId": "c", "taskId": "t",
        "parts": [
            { "text": "hi", "metadata": { "a": 1 } },
            { "data": { "data": { "x": 1 } } },
            { "url": "https://e.example/a.pdf", "mediaType": "application/pdf", "filename": "a" },
            { "raw": "aGk=", "mediaType": "text/plain" },
        ],
    });
    let status = json!({ "state": "TASK_STATE_INPUT_REQUIRED", "message": message });
    let artifact = json!({ "artifactId": "a", "parts": [{ "text": "x" }] });
    let task = json!({
        "id": "t", "contextId": "c", "status": status, "history": [message],
        "artifacts": [artifact],
    });
    let update = json!({ "taskId": "t", "contextId": "c", "status": status });
    let more = json!({ "taskId": "t", "contextId": "c", "artifact": artifact, "append": true });
    vec![
        (Op::GetTask, task.clone()),
        (Op::SendMessage, json!({ "task": task })),
        (Op::SendMessage, json!({ "message": message })),
        (Op::SendStreamingMessage, json!({ "statusUpdate": update })),
        (Op::SendStreamingMessage, json!({ "artifactUpdate": more })),
        (Op::GetExtendedCard, json!({ "name": "x", "url": "y" })),
        (Op::ListPushConfigs, json!({ "configs": [], "nextPageToken": "" })),
    ]
}

#[test]
fn each_object_survives_the_way_out_and_back() {
    for version in ["0.3", "1.0"] {
        let codec = codec(version);
        for binding in [Binding::JsonRpc, Binding::Rest] {
            for (op, result) in results() {
                let wire = codec.result_out(op, &result, binding);
                let mut back = codec.result_in(op, &wire, binding);
                // Version 0.3 adds this field to a status update.
                if let Some(update) = back.get_mut("statusUpdate").and_then(Value::as_object_mut) {
                    update.shift_remove("final");
                }
                assert_eq!(back, result, "{version} {binding:?} {op:?} {wire}");
            }
        }
    }
}

#[test]
fn version_0_3_has_its_own_names() {
    let (_, result) = results().swap_remove(3);
    let rpc = V0_3.result_out(Op::SendStreamingMessage, &result, Binding::JsonRpc);
    assert_eq!(rpc["kind"], "status-update");
    assert_eq!(rpc["final"], true);
    assert_eq!(rpc["status"]["state"], "input-required");
    assert_eq!(rpc["status"]["message"]["role"], "agent");
    assert_eq!(rpc["status"]["message"]["parts"][2]["file"]["uri"], "https://e.example/a.pdf");
    let rest = V0_3.result_out(Op::SendStreamingMessage, &result, Binding::Rest);
    let status = &rest["statusUpdate"]["status"];
    assert_eq!(status["state"], "TASK_STATE_INPUT_REQUIRED");
    assert_eq!(status["message"]["content"][1]["data"]["data"]["data"]["x"], 1);
}

#[test]
fn a_card_gives_the_addresses_of_one_version() {
    let old = json!({
        "protocolVersion": "0.3.0", "url": "http://a/rpc", "preferredTransport": "JSONRPC",
        "additionalInterfaces": [
            { "url": "http://a/rpc", "transport": "JSONRPC" },
            { "url": "http://a/rest", "transport": "HTTP+JSON" },
        ],
    });
    let new = json!({
        "supportedInterfaces": [
            { "url": "http://a/1", "protocolBinding": "JSONRPC", "protocolVersion": "1.0", "tenant": "x" },
            { "url": "http://a/0", "protocolBinding": "JSONRPC", "protocolVersion": "0.3" },
        ],
    });
    let urls = |codec: &dyn Codec, card: &Value| -> Vec<String> {
        codec.interfaces(card).into_iter().map(|i| i.url).collect()
    };
    assert_eq!(urls(&V0_3, &old), ["http://a/rpc", "http://a/rest"]);
    assert_eq!(urls(&V0_3, &new), ["http://a/0"]);
    assert_eq!(urls(&V1_0, &new), ["http://a/1"]);
    assert!(urls(&V1_0, &old).is_empty());
    assert_eq!(V1_0.interfaces(&new)[0].tenant.as_deref(), Some("x"));
}

#[test]
fn an_id_cannot_change_the_path() {
    assert_eq!(rest_route(Op::GetTask, "../a b?x").1, "/tasks/..%2Fa%20b%3Fx");
}

/// Servers of version 0.3 write some names in more than one way on REST.
#[test]
fn other_spellings_of_version_0_3_are_read() {
    let event = |value: Value| V0_3.result_in(Op::SendStreamingMessage, &value, Binding::Rest);
    let message = json!({ "messageId": "m", "content": [{ "text": "hi" }] });
    let read = json!({ "messageId": "m", "parts": [{ "text": "hi" }] });
    assert_eq!(event(json!({ "msg": message })), json!({ "message": read }));
    let status = json!({ "state": "TASK_STATE_CANCELLED", "update": message });
    let update = event(json!({ "statusUpdate": { "status": status } }));
    let status = &update["statusUpdate"]["status"];
    assert_eq!(status["state"], "TASK_STATE_CANCELED");
    assert_eq!(status["message"], read);
}
