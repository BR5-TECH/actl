//! An agent on the official A2A SDK, with JSON-RPC and REST on a free port.

use std::sync::Arc;

use a2a::event::StreamResponse;
use a2a::*;
use a2a_server::*;
use futures::StreamExt;
use futures::stream::{self, BoxStream};

struct Echo;

fn status(ctx: &ExecutorContext, state: TaskState, text: Option<String>) -> StreamResponse {
    let message = text.map(|text| Message {
        role: Role::Agent,
        message_id: new_message_id(),
        task_id: Some(ctx.task_id.clone()),
        context_id: Some(ctx.context_id.clone()),
        parts: vec![Part::text(text)],
        metadata: None,
        extensions: None,
        reference_task_ids: None,
    });
    StreamResponse::StatusUpdate(TaskStatusUpdateEvent {
        task_id: ctx.task_id.clone(),
        context_id: ctx.context_id.clone(),
        status: TaskStatus { state, message, timestamp: None },
        metadata: None,
    })
}

impl AgentExecutor for Echo {
    fn execute(
        &self,
        ctx: ExecutorContext,
    ) -> BoxStream<'static, Result<StreamResponse, A2AError>> {
        let parts = ctx.message.iter().flat_map(|m| m.parts.iter());
        let text: String = parts
            .filter_map(|part| match &part.content {
                PartContent::Text(text) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        let working = Ok(status(&ctx, TaskState::Working, None));
        // The check of a cancel sends a long task, which never ends by itself.
        if text.starts_with("Count") {
            return stream::once(async { working }).chain(stream::pending()).boxed();
        }
        let answer = status(&ctx, TaskState::Working, Some(format!("Echo: {text}")));
        let done = status(&ctx, TaskState::Completed, None);
        stream::iter([working, Ok(answer), Ok(done)]).boxed()
    }

    fn cancel(&self, ctx: ExecutorContext) -> BoxStream<'static, Result<StreamResponse, A2AError>> {
        stream::iter([Ok(status(&ctx, TaskState::Canceled, None))]).boxed()
    }
}

#[tokio::main]
async fn main() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a free port");
    let base = format!("http://{}", listener.local_addr().expect("the address"));
    let handler = Arc::new(DefaultRequestHandler::new(Echo, InMemoryTaskStore::new()));
    let card = AgentCard {
        name: "Echo".into(),
        description: "Repeats the message".into(),
        version: "1.0.0".into(),
        provider: None,
        capabilities: AgentCapabilities {
            streaming: Some(true),
            push_notifications: Some(false),
            extensions: None,
            extended_agent_card: None,
        },
        skills: vec![AgentSkill {
            id: "echo".into(),
            name: "Echo".into(),
            description: "Repeats the message".into(),
            tags: vec!["test".into()],
            examples: None,
            input_modes: None,
            output_modes: None,
            security_requirements: None,
        }],
        default_input_modes: vec!["text/plain".into()],
        default_output_modes: vec!["text/plain".into()],
        supported_interfaces: vec![
            AgentInterface::new(format!("{base}/rpc"), TRANSPORT_PROTOCOL_JSONRPC),
            AgentInterface::new(format!("{base}/rest"), TRANSPORT_PROTOCOL_HTTP_JSON),
        ],
        security_schemes: None,
        security_requirements: None,
        documentation_url: None,
        icon_url: None,
        signatures: None,
    };
    let app = axum::Router::new()
        .nest("/rpc", a2a_server::jsonrpc::jsonrpc_router(handler.clone()))
        .nest("/rest", a2a_server::rest::rest_router(handler))
        .merge(a2a_server::agent_card::agent_card_router(Arc::new(StaticAgentCard::new(card))));
    println!("{base}");
    axum::serve(listener, app).await.expect("the server runs");
}
