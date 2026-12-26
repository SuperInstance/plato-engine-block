//! Server — tokio-based TCP multi-client server with broadcast.
//!
//! The server ticks the engine at `tick_hz` and sends each tick and alarm to
//! subscribed clients. It accepts an address that other machines can reach only
//! when a token is set. A connection is not encrypted.

use crate::protocol::escape;
use crate::PlatoEngine;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, Mutex};

/// Environment variable that holds the connection token.
pub const TOKEN_VAR: &str = "PLATO_ENGINE_TOKEN";
/// The shortest token that is accepted.
const TOKEN_LENGTH: usize = 16;
/// The longest line that is read from a client.
const MAX_LINE: usize = 4096;

type Error = Box<dyn std::error::Error + Send + Sync>;

/// A handle to the running server's broadcast channel.
pub struct ServerHandle {
    tx: broadcast::Sender<String>,
}

impl ServerHandle {
    /// Broadcast a message to all subscribers.
    pub fn broadcast(&self, msg: String) {
        let _ = self.tx.send(msg);
    }
}

/// Start the Plato Engine Block TCP server, with the token taken from
/// `PLATO_ENGINE_TOKEN` if it is set. Use `127.0.0.1` to serve this machine.
///
/// Returns a tuple of (ServerHandle, join handle) so the caller can
/// broadcast messages and shut down when done.
pub async fn run_server(
    engine: PlatoEngine,
    addr: &str,
) -> Result<(ServerHandle, tokio::task::JoinHandle<()>), Error> {
    let token = std::env::var(TOKEN_VAR).ok().filter(|t| !t.is_empty());
    run_server_with_token(engine, addr, token).await
}

/// [`run_server`] with the token given in code. With a token, the first line of
/// every connection must be `AUTH <token>`.
pub async fn run_server_with_token(
    engine: PlatoEngine,
    addr: &str,
    token: Option<String>,
) -> Result<(ServerHandle, tokio::task::JoinHandle<()>), Error> {
    if let Some(token) = &token {
        if token.len() < TOKEN_LENGTH || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(format!(
                "{TOKEN_VAR} needs at least {TOKEN_LENGTH} visible ASCII characters"
            )
            .into());
        }
    }
    let addrs: Vec<_> = tokio::net::lookup_host(addr).await?.collect();
    if token.is_none() && !addrs.iter().all(|a| a.ip().is_loopback()) {
        return Err(
            format!("{addr} can be reached from other machines, so set {TOKEN_VAR}").into(),
        );
    }
    let listener = TcpListener::bind(addrs.as_slice()).await?;

    let hz = engine.tick_hz;
    let period = if hz.is_finite() && hz > 0.0 {
        Duration::from_secs_f64((1.0 / hz).clamp(0.001, 86_400.0))
    } else {
        Duration::from_secs(1)
    };
    let engine = Arc::new(Mutex::new(engine));
    let token: Option<Arc<str>> = token.map(Into::into);
    let (tx, _) = broadcast::channel(256);
    let handle = ServerHandle { tx: tx.clone() };

    let join = tokio::spawn(async move {
        let mut clock = tokio::time::interval(period);
        clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = clock.tick() => {
                    let mut eng = engine.lock().await;
                    let tick = eng.handle_command("tick");
                    let _ = tx.send(tick);
                    for name in std::mem::take(&mut eng.alarm_fires) {
                        let _ = tx.send(format!(
                            "{{\"type\":\"alarm\",\"id\":\"{}\"}}",
                            escape(&name)
                        ));
                    }
                }
                accepted = listener.accept() => match accepted {
                    Ok((socket, _)) => {
                        tokio::spawn(serve_client(
                            socket,
                            engine.clone(),
                            tx.subscribe(),
                            token.clone(),
                        ));
                    }
                    Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
                }
            }
        }
    });

    Ok((handle, join))
}

/// Compare without stopping at the first difference.
fn same_token(given: &[u8], token: &[u8]) -> bool {
    let mut difference = given.len() ^ token.len();
    for (i, &expected) in token.iter().enumerate() {
        difference |= usize::from(given.get(i).copied().unwrap_or(0) ^ expected);
    }
    std::hint::black_box(difference) == 0
}

/// Read up to the end of a line into `line`. Safe to cancel: what has been read
/// stays in `line`. `false` means the connection is done or the line too long.
async fn read_line<R: AsyncBufRead + Unpin>(reader: &mut R, line: &mut Vec<u8>) -> bool {
    let room = (MAX_LINE + 1).saturating_sub(line.len()) as u64;
    let read = reader.take(room).read_until(b'\n', line).await;
    read.is_ok() && !line.is_empty() && (line.ends_with(b"\n") || line.len() <= MAX_LINE)
}

async fn send<W: AsyncWriteExt + Unpin>(writer: &mut W, message: &str) -> bool {
    writer
        .write_all(format!("{message}\n").as_bytes())
        .await
        .is_ok()
        && writer.flush().await.is_ok()
}

async fn serve_client(
    mut socket: TcpStream,
    engine: Arc<Mutex<PlatoEngine>>,
    mut rx: broadcast::Receiver<String>,
    token: Option<Arc<str>>,
) {
    let (reader, mut writer) = socket.split();
    let mut reader = BufReader::new(reader);
    let mut line = Vec::new();

    if let Some(token) = token {
        let wait = Duration::from_secs(10);
        let read = tokio::time::timeout(wait, read_line(&mut reader, &mut line)).await;
        let given = line.strip_suffix(b"\n").unwrap_or(&line);
        let given = given.strip_suffix(b"\r").unwrap_or(given);
        let right = given
            .strip_prefix(b"AUTH ")
            .is_some_and(|g| same_token(g, token.as_bytes()));
        if read != Ok(true) || !right {
            return;
        }
        line.clear();
    }

    let welcome = {
        let eng = engine.lock().await;
        let sensors: Vec<String> = eng
            .sensors
            .iter()
            .map(|s| format!("\"{}\"", escape(&s.name)))
            .collect();
        let hz = if eng.tick_hz.is_finite() {
            eng.tick_hz
        } else {
            1.0
        };
        format!(
            "{{\"type\":\"welcome\",\"room_id\":\"engine_room\",\"tick_hz\":{hz},\"sensors\":[{}]}}",
            sensors.join(",")
        )
    };
    if !send(&mut writer, &welcome).await {
        return;
    }

    let mut subscribed = false;
    loop {
        tokio::select! {
            more = read_line(&mut reader, &mut line) => {
                if !more {
                    break;
                }
                let text = String::from_utf8_lossy(&line).trim().to_string();
                line.clear();
                if text.is_empty() {
                    continue;
                }
                let response = engine.lock().await.handle_command(&text);
                let verb = text.split(' ').next().unwrap_or("");
                if verb == "subscribe" && !subscribed {
                    subscribed = true;
                    rx = rx.resubscribe();
                } else if verb == "unsubscribe" {
                    subscribed = false;
                }
                if !send(&mut writer, &response).await || verb == "quit" {
                    break;
                }
            }
            message = rx.recv() => match message {
                Ok(message) => {
                    if subscribed && !send(&mut writer, &message).await {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    }
}
