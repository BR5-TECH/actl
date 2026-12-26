//! Messages as text frames of a WebSocket.

use futures_util::{SinkExt, StreamExt};
use reqwest::header::{CONNECTION, HeaderMap, UPGRADE};
use reqwest::{Method, StatusCode};
use tokio::sync::mpsc;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::client::generate_key;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};

use crate::duplex::Duplex;
use crate::error::{Error, Result};
use crate::http::{HttpClient, lost};
use crate::target::Target;
use crate::trace::{Direction, Trace};

/// The largest message that the client reads.
const MAX_MESSAGE: usize = 64 * 1024 * 1024;

fn closed(why: &str) -> Error {
    Error::transport("connection_closed", format!("the WebSocket closed: {why}"))
}

/// Opens the connection. Returns it with the headers of the upgrade answer.
pub async fn connect(target: &Target, trace: Trace) -> Result<(Duplex, HeaderMap)> {
    let url = target.as_url()?;
    // The handshake is an HTTP request, so it uses the client, the TLS settings
    // and the headers of the other transports.
    let url = match url.split_once("://") {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("wss") => format!("https://{rest}"),
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("ws") => format!("http://{rest}"),
        _ => url.to_owned(),
    };
    let http = HttpClient::new(target, trace.clone(), true)?;
    let key = generate_key();
    let request = http
        .request(Method::GET, &url)
        .header(CONNECTION, "Upgrade")
        .header(UPGRADE, "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header("Sec-WebSocket-Key", &key);
    let response = http.send(request).await?;
    if response.status() != StatusCode::SWITCHING_PROTOCOLS {
        let status = response.status();
        let body = http.text(response).await.unwrap_or_default();
        if status.is_success() {
            return Err(Error::protocol("no_upgrade", "the server did not open a WebSocket"));
        }
        return Err(http.refused(status, &body));
    }
    let headers = response.headers().clone();
    let accept = headers.get("Sec-WebSocket-Accept").and_then(|v| v.to_str().ok());
    if accept != Some(derive_accept_key(key.as_bytes()).as_str()) {
        return Err(Error::protocol("bad_handshake", "the WebSocket handshake answer is wrong"));
    }
    let stream = response.upgrade().await.map_err(|e| lost(&e))?;
    let mut config = WebSocketConfig::default();
    config.max_message_size = Some(MAX_MESSAGE);
    config.max_frame_size = Some(MAX_MESSAGE);
    let socket = WebSocketStream::from_raw_socket(stream, Role::Client, Some(config)).await;

    let (tx, mut out) = mpsc::unbounded_channel::<String>();
    let (into, rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        let (mut write, mut read) = socket.split();
        loop {
            tokio::select! {
                text = out.recv() => {
                    let Some(text) = text else { break };
                    trace.message(Direction::Send, "websocket", &text);
                    if write.send(Message::text(text)).await.is_err() {
                        break;
                    }
                }
                frame = read.next() => match frame {
                    Some(Ok(Message::Text(text))) => {
                        trace.message(Direction::Receive, "websocket", &text);
                        if into.send(Ok(text.to_string())).is_err() {
                            break;
                        }
                    }
                    // The protocols that use this transport ignore binary frames,
                    // and the library answers a ping.
                    Some(Ok(Message::Close(Some(close)))) if close.code != CloseCode::Normal => {
                        let _ = into.send(Err(closed(&format!(
                            "code {}, {:?}",
                            u16::from(close.code),
                            close.reason.as_str()
                        ))));
                        return;
                    }
                    Some(Ok(Message::Close(_))) | None => return,
                    Some(Err(error)) => {
                        let _ = into.send(Err(closed(&error.to_string())));
                        return;
                    }
                    Some(Ok(_)) => {}
                },
            }
        }
        drop(into);
        let _ = write.send(Message::Close(None)).await;
        while let Some(Ok(_)) = read.next().await {}
    });
    Ok((Duplex::new(tx, rx, task), headers))
}
