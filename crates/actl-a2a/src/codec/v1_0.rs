use serde_json::Value;

use super::{Binding, Codec, Interface, Op, major_minor};

/// Version 1.0 is the form that this crate works with, so nothing changes.
pub struct V1_0;

impl Codec for V1_0 {
    fn version(&self) -> &'static str {
        "1.0"
    }

    fn method(&self, op: Op) -> Option<&'static str> {
        Some(match op {
            Op::SendMessage => "SendMessage",
            Op::SendStreamingMessage => "SendStreamingMessage",
            Op::GetTask => "GetTask",
            Op::ListTasks => "ListTasks",
            Op::CancelTask => "CancelTask",
            Op::SubscribeToTask => "SubscribeToTask",
            Op::ListPushConfigs => "ListTaskPushNotificationConfigs",
            Op::GetExtendedCard => "GetExtendedAgentCard",
        })
    }

    fn rest_prefix(&self) -> &'static str {
        ""
    }

    fn interfaces(&self, card: &Value) -> Vec<Interface> {
        listed(card).filter(|i| major_minor(&i.version) == "1.0").collect()
    }

    fn message_out(&self, message: &Value, _: Binding) -> Value {
        message.clone()
    }

    fn message_in(&self, message: &Value, _: Binding) -> Value {
        message.clone()
    }

    fn result_out(&self, _: Op, result: &Value, _: Binding) -> Value {
        result.clone()
    }

    fn result_in(&self, _: Op, result: &Value, _: Binding) -> Value {
        result.clone()
    }
}

/// The `supportedInterfaces` of a card of version 1.0. It can list addresses of
/// other versions too.
pub fn listed(card: &Value) -> impl Iterator<Item = Interface> {
    let items = card["supportedInterfaces"].as_array().map(Vec::as_slice).unwrap_or_default();
    items.iter().filter_map(|item| {
        let text = |name: &str| item[name].as_str().map(str::to_owned);
        Some(Interface {
            binding: text("protocolBinding")?,
            version: text("protocolVersion")?,
            url: text("url")?,
            tenant: text("tenant").filter(|t| !t.is_empty()),
        })
    })
}
