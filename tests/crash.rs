//! The crash rule, with a real process and SIGKILL: zero losses, and duplicates only among
//! messages that were in flight at the kill. Plus: a receiver that hangs up after DATA.

mod common;

use std::collections::{HashMap, HashSet};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use common::setup;
use serde_json::{Value, json};
use smtp_iq::sink::Script;

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// Kills the server on drop (SIGKILL), so a failing assert never leaves it running.
struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start_server() -> Server {
    Server(Command::new(env!("CARGO_BIN_EXE_smtp-iq"))
        .arg("serve")
        .env("BIND_ADDR", format!("127.0.0.1:{}", free_port()))
        .env("INBOUND_ADDR", format!("127.0.0.1:{}", free_port()))
        .env("LEASE_SECS", "3")
        .env("MAX_IN_FLIGHT", "20")
        .env("RUST_LOG", "warn")
        .spawn()
        .expect("start smtp-iq serve"))
}

#[tokio::test]
async fn crash_and_hangups() {
    let Some(h) = setup().await else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    let pool = h.pool.clone();

    // --- Receiver hangs up after DATA: the outcome is unknown, so we retry the same bytes.
    *h.sink.script.lock().unwrap() = Script { drop_after_data: true, ..Script::default() };
    let (_, m) = h.call("POST", "/v1/messages", Some(json!({ "from": "n@example.test", "to": "hang@x.test", "subject": "S", "text": "t" })), None).await;
    h.drain().await;
    assert_eq!(h.state(m["id"].as_str().unwrap()).await, "deferred");
    *h.sink.script.lock().unwrap() = Script::default();
    sqlx::query("update messages set next_attempt_at = now() where id = $1::uuid").bind(m["id"].as_str().unwrap()).execute(&pool).await.unwrap();
    h.drain().await;
    assert_eq!(h.state(m["id"].as_str().unwrap()).await, "sent");
    {
        let got = h.sink.received.lock().unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].data, got[1].data, "the retry resends identical bytes");
    }
    h.sink.received.lock().unwrap().clear();

    // --- SIGKILL in the middle of a broadcast.
    *h.sink.script.lock().unwrap() = Script { data_delay_ms: 150, ..Script::default() };
    let recipients: Vec<Value> = (0..200).map(|i| json!({ "to": format!("k{i}@crash.test") })).collect();
    let (_, b) = h.call("POST", "/v1/broadcasts", Some(json!({ "from": "n@example.test", "subject": "S", "text": "t", "recipients": recipients })), None).await;
    let bid = b["id"].as_str().unwrap().to_string();

    let server = start_server();
    let t = Instant::now();
    while h.sink.received.lock().unwrap().len() < 60 {
        assert!(t.elapsed() < Duration::from_secs(60), "server never got going");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    drop(server); // SIGKILL: no cleanup, no graceful shutdown
    let in_flight: HashSet<String> =
        sqlx::query_scalar::<_, String>("select rcpt from messages where broadcast_id = $1::uuid and state = 'sending'")
            .bind(&bid)
            .fetch_all(&pool)
            .await
            .unwrap()
            .into_iter()
            .collect();
    assert!(!in_flight.is_empty(), "the kill should catch some messages mid-send");

    let server = start_server();
    let t = Instant::now();
    loop {
        let open: i64 = sqlx::query_scalar("select count(*) from messages where broadcast_id = $1::uuid and state <> 'sent'")
            .bind(&bid)
            .fetch_one(&pool)
            .await
            .unwrap();
        if open == 0 {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(120), "{open} messages never finished after restart");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    drop(server);

    let mut per_rcpt: HashMap<String, usize> = HashMap::new();
    for r in h.sink.received.lock().unwrap().iter() {
        *per_rcpt.entry(r.rcpt.clone()).or_default() += 1;
    }
    assert_eq!(per_rcpt.len(), 200, "zero losses: every recipient got the message");
    let dupes: Vec<&String> = per_rcpt.iter().filter(|(_, n)| **n > 1).map(|(r, _)| r).collect();
    for d in &dupes {
        assert!(in_flight.contains(*d), "{d} was sent twice but was not in flight at the kill");
    }
    eprintln!("in flight at kill: {}, duplicated: {}", in_flight.len(), dupes.len());

    // Graceful stop: SIGTERM ends the process cleanly and promptly.
    let mut server = start_server();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let pid = server.0.id().to_string();
    assert!(Command::new("kill").args(["-TERM", &pid]).status().unwrap().success());
    let t = Instant::now();
    let status = loop {
        if let Some(s) = server.0.try_wait().unwrap() {
            break s;
        }
        assert!(t.elapsed() < Duration::from_secs(20), "SIGTERM did not stop the server");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert!(status.success(), "clean exit after SIGTERM: {status:?}");

    h.cleanup().await;
}
