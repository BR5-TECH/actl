//! The test agent of the official ACP SDK. It speaks both versions, on stdio or
//! with `--http` on a free port.

use agent_client_protocol::{ConnectTo, Stdio};
use agent_client_protocol_http::AcpHttpServer;
use agent_client_protocol_test::testy::protocol_router;

#[tokio::main]
async fn main() {
    if std::env::args().nth(1).as_deref() != Some("--http") {
        protocol_router().connect_to(Stdio::new()).await.expect("the agent runs");
        return;
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("a free port");
    println!("http://{}/acp", listener.local_addr().expect("the address"));
    let app = AcpHttpServer::new(protocol_router).into_router();
    axum::serve(listener, app).await.expect("the server runs");
}
