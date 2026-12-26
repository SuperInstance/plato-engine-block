//! Alarms and commands must not say "fine" when they cannot know that.
use plato_engine_block::{AlarmState, HistoryBuffer, PlatoEngine, Tick};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// An engine with one settable sensor and an alarm above 80.
fn engine(cooldown: u64) -> (PlatoEngine, Arc<AtomicU64>) {
    let value = Arc::new(AtomicU64::new(20.0f64.to_bits()));
    let read = value.clone();
    let engine = PlatoEngine::builder()
        .sensor(
            "temp",
            Box::new(move || f64::from_bits(read.load(Ordering::SeqCst))),
        )
        .actuator("heater", Box::new(|_| true))
        .alarm(
            "hot",
            Box::new(|data| data.iter().any(|(_, v)| *v > 80.0)),
            cooldown,
        )
        .build();
    (engine, value)
}

fn set(value: &AtomicU64, v: f64) {
    value.store(v.to_bits(), Ordering::SeqCst);
}

#[test]
fn a_reading_that_is_not_a_number_fires_the_alarm() {
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let (mut engine, value) = engine(5);
        set(&value, bad);
        engine.tick();
        assert_eq!(engine.alarm_fires, ["hot"], "{bad}");
        assert!(engine.handle_command("alarm list").contains("\"unknown\""));
        let tick = engine.handle_command("tick");
        assert!(tick.contains("\"temp\":null"), "{tick}");
    }
}

#[test]
fn an_alarm_never_evaluated_is_not_idle() {
    let (mut engine, _) = engine(5);
    assert!(engine.handle_command("alarm list").contains("\"unknown\""));
}

#[test]
fn cooldown_does_not_hide_a_breach() {
    let (mut engine, value) = engine(5);
    set(&value, 90.0);
    engine.tick(); // fires at tick 0
    set(&value, 20.0);
    engine.tick();
    set(&value, 90.0);
    engine.tick(); // breach again at tick 2
    assert!(matches!(engine.alarms[0].state, AlarmState::Active { .. }));
    assert_eq!(engine.alarm_fires.len(), 1);
    for _ in 0..3 {
        engine.tick(); // the breach lasts past the cooldown
    }
    assert_eq!(engine.alarm_fires.len(), 2);
    for _ in 0..20 {
        engine.tick();
    }
    assert_eq!(engine.alarm_fires.len(), 2);
}

#[test]
fn commands_that_do_nothing_say_so() {
    let (mut engine, _) = engine(5);
    for command in ["actuator heater nan", "heater inf", "alarm set x t>1 5"] {
        let reply = engine.handle_command(command);
        assert!(reply.contains("\"error\""), "{command}: {reply}");
    }
    let reply = engine.handle_command("actuator");
    assert!(reply.starts_with("{\"type\""), "{reply}");
    let reply = engine.handle_command("a\"b\\c");
    assert!(reply.contains("a\\\"b\\\\c"), "{reply}");
}

#[test]
fn an_empty_history_buffer_does_not_panic() {
    let mut history = HistoryBuffer::new(0);
    history.push(Tick::from_sensors(0, 0.0, &[]));
    history.latest();
    history.query(3);
}

#[test]
fn unread_alarm_fires_stay_bounded() {
    let (mut engine, value) = engine(0);
    for i in 0..5000 {
        set(&value, if i % 2 == 0 { 90.0 } else { 20.0 });
        engine.tick();
    }
    assert!(engine.alarm_fires.len() <= 1000);
}

#[cfg(feature = "server")]
mod server {
    use super::*;
    use plato_engine_block::server::{run_server, ServerHandle};
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpStream;

    async fn start() -> (ServerHandle, std::net::SocketAddr) {
        let (mut engine, value) = engine(5);
        engine.tick_hz = 20.0;
        set(&value, 90.0);
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        let (handle, _) = run_server(engine, &addr.to_string()).await.unwrap();
        (handle, addr)
    }

    /// All lines that arrive within half a second.
    async fn read_for_a_while(reader: &mut BufReader<TcpStream>) -> String {
        // `read_until` keeps what it has read when it is cancelled.
        let mut all = Vec::new();
        let _ = tokio::time::timeout(Duration::from_millis(500), async {
            while reader.read_until(b'\n', &mut all).await.unwrap_or(0) > 0 {}
        })
        .await;
        String::from_utf8_lossy(&all).into_owned()
    }

    async fn connect(addr: std::net::SocketAddr) -> BufReader<TcpStream> {
        BufReader::new(TcpStream::connect(addr).await.unwrap())
    }

    #[tokio::test]
    async fn subscribers_get_ticks_and_others_get_nothing() {
        let (handle, addr) = start().await;
        let mut quiet = connect(addr).await;
        let mut keen = connect(addr).await;
        keen.write_all(b"subscribe\n").await.unwrap();
        read_for_a_while(&mut keen).await;
        handle.broadcast("note".to_string());
        let got = read_for_a_while(&mut keen).await;
        assert!(got.contains("\"type\":\"tick\""), "{got}");
        assert!(got.contains("note"), "{got}");
        let got = read_for_a_while(&mut quiet).await;
        assert_eq!(got.lines().count(), 1, "welcome only: {got}");
        assert!(got.contains("\"temp\""), "{got}");
    }

    #[tokio::test]
    async fn half_a_line_is_not_lost() {
        let (handle, addr) = start().await;
        let mut client = connect(addr).await;
        client.write_all(b"subscribe\nhe").await.unwrap();
        read_for_a_while(&mut client).await;
        handle.broadcast("note".to_string());
        read_for_a_while(&mut client).await;
        client.write_all(b"lp\n").await.unwrap();
        let got = read_for_a_while(&mut client).await;
        assert!(got.contains("\"type\":\"help\""), "{got}");
    }

    #[tokio::test]
    async fn an_open_address_needs_a_token() {
        let (engine, _) = engine(5);
        assert!(run_server(engine, "0.0.0.0:0").await.is_err());
    }

    #[tokio::test]
    async fn long_lines_close_the_connection() {
        let (_handle, addr) = start().await;
        let mut client = connect(addr).await;
        let _ = client.write_all(&[b'a'; 20_000]).await;
        let _ = client.write_all(b"\nhelp\n").await;
        let got = read_for_a_while(&mut client).await;
        assert!(!got.contains("\"type\":\"help\""), "{got}");
    }
}
