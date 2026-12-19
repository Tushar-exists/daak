//! Inbound SMTP: late bounces via VERP, forged bounce rejection, ARF complaints, abuse desk.

mod common;

use common::setup;
use serde_json::json;
use smtp_iq::smtp::{self, Envelope, Outcome};
use smtp_iq::{inbound, mail};
use uuid::Uuid;

async fn send_to(addr: std::net::SocketAddr, rcpt: &str, data: &str) -> u16 {
    let env = Envelope { ehlo: "mx.receiver.test", source_ip: None, mail_from: "", rcpt, data: data.as_bytes(), require_tls: false };
    match smtp::deliver(&smtp::ConnPool::default(), addr, "localhost", &env).await {
        Outcome::Replied { reply, .. } => reply.code,
        Outcome::Failed(e) => panic!("{e}"),
    }
}

#[tokio::test]
async fn bounces_and_complaints() {
    let Some(h) = setup().await else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    let cfg = h.worker.cfg.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(inbound::serve(listener, cfg.clone(), h.pool.clone(), None));

    let send = |to: &str| json!({ "from": "news@example.test", "to": to, "subject": "S", "text": "t" });
    let (_, m) = h.call("POST", "/v1/messages", Some(send("late@x.test")), None).await;
    let (_, m2) = h.call("POST", "/v1/messages", Some(send("angry@x.test")), None).await;
    h.drain().await;
    let id: Uuid = m["id"].as_str().unwrap().parse().unwrap();
    let id2: Uuid = m2["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(h.state(&id.to_string()).await, "sent");

    // Late bounce to the VERP address -> bounced + global suppression.
    let verp = mail::verp(&cfg, id, "bounce.example.test");
    let dsn = "Content-Type: multipart/report; report-type=delivery-status; boundary=b\r\n\r\n--b\r\n\
               Content-Type: message/delivery-status\r\n\r\nReporting-MTA: dns; mx.x.test\r\n\r\n\
               Final-Recipient: rfc822; late@x.test\r\nAction: failed\r\nStatus: 5.1.1\r\n\
               Diagnostic-Code: smtp; 550 5.1.1 user unknown\r\n--b--\r\n";
    assert_eq!(send_to(addr, &verp, dsn).await, 250);
    assert_eq!(h.state(&id.to_string()).await, "bounced");
    let suppressed: bool = sqlx::query_scalar("select exists (select 1 from suppressions where email = 'late@x.test' and tenant_id is null)")
        .fetch_one(&h.pool)
        .await
        .unwrap();
    assert!(suppressed);

    // Forged VERP tag: refused at RCPT; unknown mailbox too.
    let forged = format!("b-{}-0000000000000000000@bounce.example.test", id2.simple());
    assert_eq!(send_to(addr, &forged, dsn).await, 550);
    assert_eq!(send_to(addr, "random@bounce.example.test", dsn).await, 550);
    assert_eq!(h.state(&id2.to_string()).await, "sent");

    // ARF complaint to fbl@ -> tenant suppression + 'complained' event (once, even if reported twice).
    let arf = format!(
        "Message-ID: <r1@fbl.yahoo.test>\r\nContent-Type: multipart/report; report-type=feedback-report; boundary=b\r\n\r\n\
         --b\r\nContent-Type: message/feedback-report\r\n\r\nFeedback-Type: abuse\r\nUser-Agent: Yahoo!-Mail-Feedback/2.0\r\n\
         --b\r\nContent-Type: text/rfc822-headers\r\n\r\nFrom: news@example.test\r\nMessage-ID: <{}@example.test>\r\n--b--\r\n",
        id2.simple()
    );
    assert_eq!(send_to(addr, "fbl@mx.smtpiq.test", &arf).await, 250);
    assert_eq!(send_to(addr, "fbl@mx.smtpiq.test", &arf).await, 250);
    let (reason, tenant_scoped): (String, bool) =
        sqlx::query_as("select reason, tenant_id is not null from suppressions where email = 'angry@x.test'")
            .fetch_one(&h.pool)
            .await
            .unwrap();
    assert_eq!((reason.as_str(), tenant_scoped), ("complaint", true));
    let complaints: i64 = sqlx::query_scalar("select count(*) from events where message_id = $1 and type = 'complained'")
        .bind(id2)
        .fetch_one(&h.pool)
        .await
        .unwrap();
    assert_eq!(complaints, 1);
    let (_, b) = h.call("POST", "/v1/messages", Some(json!({ "from": "news@example.test", "to": "angry@x.test", "subject": "S", "text": "t", "lane": "transactional" })), None).await;
    assert_eq!(b["state"], "dropped", "a complaint blocks every lane for that tenant");

    // A human abuse report lands in the abuse desk table.
    assert_eq!(send_to(addr, "abuse@mx.smtpiq.test", "Subject: you spammed me\r\n\r\nstop it\r\n").await, 250);
    let open: i64 = sqlx::query_scalar("select count(*) from abuse_reports where handled_at is null").fetch_one(&h.pool).await.unwrap();
    assert_eq!(open, 1);

    h.cleanup().await;
}
