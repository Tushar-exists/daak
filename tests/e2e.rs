//! End to end against a real Postgres and the fake MX: API -> queue -> sign -> SMTP -> outcome.
//! One test function per file on purpose: the harness sets process env vars.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{H, clone_h, setup};
use serde_json::json;
use smtp_iq::mail;
use tower::ServiceExt;
use uuid::Uuid;

#[tokio::test]
async fn delivery_lifecycle() {
    let Some(h) = setup().await else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };

    // Auth
    let (code, _) = H { key: "sq_wrong".into(), ..clone_h(&h) }.send("a@x.test", "bulk").await;
    assert_eq!(code, StatusCode::UNAUTHORIZED);

    // Happy path: queued -> sent, signed, VERP envelope, bulk unsubscribe headers.
    let (code, body) = h.send("alice@gmail.test", "bulk").await;
    assert_eq!(code, StatusCode::ACCEPTED, "{body}");
    let id = body["id"].as_str().unwrap().to_string();
    h.drain().await;
    assert_eq!(h.state(&id).await, "sent");
    let got = h.sink.received.lock().unwrap()[0].clone();
    let text = String::from_utf8_lossy(&got.data);
    assert!(text.starts_with("DKIM-Signature:"), "DKIM signature must lead the message");
    assert!(text.contains("d=example.test"));
    assert!(text.contains("List-Unsubscribe-Post: List-Unsubscribe=One-Click"));
    assert!(text.contains("\r\n..dot line") || text.contains("\r\n.dot line"), "body line survives dot handling");
    assert!(got.mail_from.starts_with("b-") && got.mail_from.ends_with("@bounce.example.test"));
    let cfg = h.worker.cfg.clone();
    let local = got.mail_from.split('@').next().unwrap();
    assert_eq!(mail::parse_verp(&cfg, local).map(|u| u.to_string()), Some(id.clone()));
    let last = if local.ends_with('0') { '1' } else { '0' };
    assert!(mail::parse_verp(&cfg, &format!("{}{last}", &local[..local.len() - 1])).is_none(), "forged VERP rejected");
    let raw_left: Option<Vec<u8>> = sqlx::query_scalar("select raw from messages where id = $1::uuid").bind(&id).fetch_one(&h.pool).await.unwrap();
    assert!(raw_left.is_none(), "stored bytes are deleted once final");

    // Idempotency
    let req = json!({ "from": "news@example.test", "to": "bob@x.test", "subject": "S", "text": "t" });
    let (c1, b1) = h.call("POST", "/v1/messages", Some(req.clone()), Some("k1")).await;
    let (c2, b2) = h.call("POST", "/v1/messages", Some(req), Some("k1")).await;
    assert_eq!((c1, c2), (StatusCode::ACCEPTED, StatusCode::OK));
    assert_eq!(b1["id"], b2["id"]);
    let other = json!({ "from": "news@example.test", "to": "carol@x.test", "subject": "S", "text": "t" });
    assert_eq!(h.call("POST", "/v1/messages", Some(other), Some("k1")).await.0, StatusCode::CONFLICT);
    h.drain().await;

    // Unknown sending domain
    let bad = json!({ "from": "x@notmine.test", "to": "bob@x.test", "subject": "S", "text": "t" });
    assert_eq!(h.call("POST", "/v1/messages", Some(bad), None).await.0, StatusCode::UNPROCESSABLE_ENTITY);

    // Bad mailbox: bounced, suppressed globally, next send dropped at intake.
    h.script("550 5.1.1 no such user", "250 ok");
    let (_, b) = h.send("ghost@x.test", "bulk").await;
    h.drain().await;
    assert_eq!(h.state(b["id"].as_str().unwrap()).await, "bounced");
    let (_, b) = h.send("ghost@x.test", "transactional").await;
    assert_eq!(b["state"], "dropped", "global hard bounce blocks every lane");

    // Policy block: bounced, but the address is NOT suppressed.
    h.script("250 ok", "550 5.7.515 Access denied, sending domain does not meet authentication requirements");
    let (_, b) = h.send("dave@outlook.test", "bulk").await;
    h.drain().await;
    assert_eq!(h.state(b["id"].as_str().unwrap()).await, "bounced");
    let n: i64 = sqlx::query_scalar("select count(*) from suppressions where email = 'dave@outlook.test'").fetch_one(&h.pool).await.unwrap();
    assert_eq!(n, 0);

    // 4xx: deferred into the future, not claimable now; past expiry it becomes expired.
    h.script("451 4.7.1 greylisted, try later", "250 ok");
    let (_, b) = h.send("erin@x.test", "bulk").await;
    let deferred_id = b["id"].as_str().unwrap().to_string();
    h.drain().await;
    assert_eq!(h.state(&deferred_id).await, "deferred");
    assert!(h.worker.claim(10).await.unwrap().is_empty());
    sqlx::query("update messages set next_attempt_at = now(), expires_at = now() + interval '1 minute' where id = $1::uuid")
        .bind(&deferred_id)
        .execute(&h.pool)
        .await
        .unwrap();
    h.drain().await;
    assert_eq!(h.state(&deferred_id).await, "expired");

    // One-click unsubscribe: blocks bulk, never transactional.
    h.script("250 ok", "250 ok");
    let token = mail::unsubscribe_token(&cfg, Uuid::parse_str(&id).unwrap());
    let resp = h.app.clone().oneshot(Request::post(format!("/u/{token}")).body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(h.send("alice@gmail.test", "bulk").await.1["state"], "dropped");
    assert_eq!(h.send("alice@gmail.test", "transactional").await.1["state"], "queued");
    let resp = h.app.clone().oneshot(Request::post("/u/abc.def").body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND, "forged token rejected");
    h.drain().await;

    // Crash rule: in flight at the crash (stored bytes, expired lease) -> resent byte-for-byte;
    // a message with a recorded 250 is never resent.
    let (_, b) = h.send("frank@x.test", "bulk").await;
    let crash_id = b["id"].as_str().unwrap().to_string();
    let frozen = b"DKIM-Signature: frozen\r\nSubject: frozen\r\n\r\nsame bytes\r\n".to_vec();
    sqlx::query("update messages set state = 'sending', raw = $2, lease_until = now() - interval '1 minute' where id = $1::uuid")
        .bind(&crash_id)
        .bind(&frozen)
        .execute(&h.pool)
        .await
        .unwrap();
    let before = h.received();
    h.drain().await;
    assert_eq!(h.state(&crash_id).await, "sent");
    assert_eq!(h.received(), before + 1);
    assert_eq!(h.sink.received.lock().unwrap().last().unwrap().data, frozen);
    h.drain().await;
    assert_eq!(h.received(), before + 1, "sent messages are never claimed again");

    // Status endpoint shows the event trail.
    let (code, s) = h.call("GET", &format!("/v1/messages/{id}"), None, None).await;
    assert_eq!(code, StatusCode::OK);
    let types: Vec<&str> = s["events"].as_array().unwrap().iter().map(|e| e["type"].as_str().unwrap()).collect();
    assert_eq!(types, ["queued", "sent", "unsubscribed"]);

    h.cleanup().await;
}

