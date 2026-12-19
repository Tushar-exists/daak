//! The SMTP client's connection reuse and PIPELINING against the fake MX: one connection carries many
//! messages, refusals keep the session (RSET), stale pooled sessions are replaced without failing a send,
//! and a 421 never gets reused.

mod common;

use std::sync::atomic::Ordering;

use common::setup;
use smtp_iq::sink::Script;

#[tokio::test]
async fn reuse_and_pipelining() {
    let Some(h) = setup().await else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    let conns = || h.sink.connections.load(Ordering::SeqCst);

    // 30 messages, one connection.
    let mut ids = Vec::new();
    for i in 0..30 {
        ids.push(h.send(&format!("u{i}@gmail.test"), "bulk").await.1["id"].as_str().unwrap().to_string());
    }
    h.drain().await;
    assert_eq!(h.received(), 30);
    assert_eq!(conns(), 1, "every message rode the same connection");
    for id in &ids {
        assert_eq!(h.state(id).await, "sent");
    }
    assert_eq!(h.worker.conns.idle_count(), 1);

    // A refused recipient (pipelined MAIL/RCPT/DATA): bounced, and the session survives via RSET.
    h.script("550 5.1.1 no such user", "250 ok");
    let (_, b) = h.send("nobody@gmail.test", "bulk").await;
    h.drain().await;
    assert_eq!(h.state(b["id"].as_str().unwrap()).await, "bounced");
    assert_eq!(conns(), 1, "refusal didn't cost the connection");
    *h.sink.script.lock().unwrap() = Script::default();

    // The receiver closes the connection after a message: the next send finds the pooled session dead
    // and goes out on a fresh one, without a deferral.
    *h.sink.script.lock().unwrap() = Script { close_after_data: true, ..Script::default() };
    let (_, a) = h.send("closer@gmail.test", "bulk").await;
    h.drain().await;
    assert_eq!(h.state(a["id"].as_str().unwrap()).await, "sent");
    *h.sink.script.lock().unwrap() = Script::default();
    let (_, c) = h.send("after-close@gmail.test", "bulk").await;
    h.drain().await;
    assert_eq!(h.state(c["id"].as_str().unwrap()).await, "sent", "stale session replaced transparently");
    let attempts: i32 = sqlx::query_scalar("select attempts from messages where id = $1::uuid")
        .bind(c["id"].as_str().unwrap())
        .fetch_one(&h.pool)
        .await
        .unwrap();
    assert_eq!(attempts, 1);
    assert_eq!(conns(), 2);

    // 421 at RCPT: deferred, and that session is never reused.
    h.script("421 4.7.0 try again later", "250 ok");
    let (_, d) = h.send("busy@gmail.test", "bulk").await;
    h.drain().await;
    assert_eq!(h.state(d["id"].as_str().unwrap()).await, "deferred");
    assert_eq!(h.worker.conns.idle_count(), 0, "a closing session is dropped");

    // MTA-STS enforce: a receiver without STARTTLS gets nothing.
    let env = smtp_iq::smtp::Envelope {
        ehlo: "mta1.smtpiq.test", source_ip: None, mail_from: "b@bounce.example.test", rcpt: "sts@x.test",
        data: b"Subject: x\r\n\r\nx\r\n", require_tls: true,
    };
    let before = h.received();
    match smtp_iq::smtp::deliver(&smtp_iq::smtp::ConnPool::default(), h.sink.addr, "localhost", &env).await {
        smtp_iq::smtp::Outcome::Failed(why) => assert!(why.contains("STARTTLS"), "{why}"),
        other => panic!("delivered without TLS: {other:?}"),
    }
    assert_eq!(h.received(), before);

    h.cleanup().await;
}
