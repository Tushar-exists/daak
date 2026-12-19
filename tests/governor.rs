//! Broadcasts, tenant fairness, warmup caps, throttle pauses and warmup review.

mod common;

use axum::http::StatusCode;
use common::setup;
use serde_json::{Value, json};
use smtp_iq::admin;

fn ids_of(v: &Value) -> String {
    v["id"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn broadcasts_and_governor() {
    let Some(h) = setup().await else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    let pool = h.pool.clone();

    // --- Broadcast: templates, de-duplication, suppression at intake (no egress IPs yet = dev mode).
    sqlx::query("insert into suppressions (tenant_id, email, reason, scope) values (null, 'gone@x.test', 'hard_bounce', 'all')")
        .execute(&pool)
        .await
        .unwrap();
    let req = json!({
        "from": "news@example.test",
        "subject": "Hi {{name}}",
        "html": "<p>Hello {{name}} from {{city}}</p>",
        "recipients": [
            { "to": "asha@x.test", "vars": { "name": "Asha <3", "city": "Pune" } },
            { "to": "ravi@x.test", "vars": { "name": "Ravi" } },
            { "to": "ASHA@x.test", "vars": { "name": "dup" } },
            { "to": "gone@x.test" }
        ]
    });
    let (code, b) = h.call("POST", "/v1/broadcasts", Some(req), None).await;
    assert_eq!(code, StatusCode::ACCEPTED, "{b}");
    assert_eq!(b["total"], 3);
    assert_eq!(b["counts"], json!({ "queued": 2, "dropped": 1 }));
    h.drain().await;
    let got = h.sink.received.lock().unwrap().clone();
    assert_eq!(got.len(), 2);
    let asha = got.iter().find(|m| m.rcpt == "asha@x.test").unwrap();
    let text = String::from_utf8_lossy(&asha.data);
    assert!(text.contains("Subject: Hi Asha <3"), "subject rendered unescaped");
    assert!(text.contains("Asha &lt;3 from Pune"), "html vars escaped");
    let (_, s) = h.call("GET", &format!("/v1/broadcasts/{}", ids_of(&b)), None, None).await;
    assert_eq!(s["counts"], json!({ "sent": 2, "dropped": 1 }));

    let bad = json!({ "from": "news@example.test", "subject": "S", "text": "t", "recipients": [{ "to": "nope" }] });
    assert_eq!(h.call("POST", "/v1/broadcasts", Some(bad), None).await.0, StatusCode::UNPROCESSABLE_ENTITY);

    // --- Scheduling and cancel.
    let later = (chrono::Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
    let req = json!({ "from": "news@example.test", "subject": "S", "text": "t", "send_at": later,
                      "recipients": [{ "to": "a@x.test" }, { "to": "b@x.test" }] });
    let (_, b) = h.call("POST", "/v1/broadcasts", Some(req), None).await;
    assert!(h.worker.claim(10).await.unwrap().is_empty(), "scheduled mail is not due yet");
    let (code, c) = h.call("DELETE", &format!("/v1/broadcasts/{}", ids_of(&b)), None, None).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(c["counts"], json!({ "cancelled": 2 }));

    // --- Fairness: a big broadcast from tenant A doesn't starve tenant B.
    let recipients: Vec<Value> = (0..300).map(|i| json!({ "to": format!("r{i}@big.test") })).collect();
    let req = json!({ "from": "news@example.test", "subject": "S", "text": "t", "recipients": recipients });
    assert_eq!(h.call("POST", "/v1/broadcasts", Some(req), None).await.0, StatusCode::ACCEPTED);
    let b_tenant = h.other_tenant("beta", "beta.test").await;
    let (_, m) = b_tenant
        .call("POST", "/v1/messages", Some(json!({ "from": "hi@beta.test", "to": "z@x.test", "subject": "S", "text": "t" })), None)
        .await;
    let claimed = h.worker.claim(20).await.unwrap();
    assert!(claimed.iter().any(|(id, _)| id.to_string() == ids_of(&m)), "tenant B gets a share of the first claim");
    assert!(claimed.len() <= 20);
    sqlx::query("update messages set state = 'cancelled' where state in ('queued', 'deferred', 'sending')")
        .execute(&pool)
        .await
        .unwrap();

    // --- Governor: real egress IP rows switch off dev mode.
    let ip = admin::add_ip(&pool, "127.0.0.1", "mta1.smtpiq.test", "probation", 10).await.unwrap();
    sqlx::query("insert into ip_sites (ip_id, site, daily_cap) values ($1, 'capped.test', 2)")
        .bind(ip)
        .execute(&pool)
        .await
        .unwrap();
    let recipients: Vec<Value> = (0..3).map(|i| json!({ "to": format!("u{i}@capped.test") })).collect();
    let req = json!({ "from": "news@example.test", "subject": "S", "text": "t", "recipients": recipients });
    let (_, b) = h.call("POST", "/v1/broadcasts", Some(req), None).await;
    h.drain().await;
    let (_, s) = h.call("GET", &format!("/v1/broadcasts/{}", ids_of(&b)), None, None).await;
    assert_eq!(s["counts"], json!({ "sent": 2, "deferred": 1 }), "third message waits for tomorrow's cap");
    let (attempts, reply, tomorrow): (i32, String, bool) = sqlx::query_as(
        "select attempts, last_reply, next_attempt_at >= date_trunc('day', now()) + interval '1 day'
         from messages where broadcast_id = $1::uuid and state = 'deferred'",
    )
    .bind(ids_of(&b))
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(attempts, 0, "waiting for capacity doesn't spend an attempt");
    assert!(reply.contains("daily cap"), "{reply}");
    assert!(tomorrow);
    let ehlo_ok: bool = sqlx::query_scalar("select count(*) = 2 from messages where egress_ip_id = $1 and site = 'capped.test'")
        .bind(ip)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(ehlo_ok, "sent messages record their IP and site");

    // Transactional mail needs a transactional IP once real IPs exist.
    let (_, m) = h.call("POST", "/v1/messages",
        Some(json!({ "from": "news@example.test", "to": "otp@x.test", "subject": "Code", "text": "123", "lane": "transactional" })), None).await;
    h.drain().await;
    let reply: String = sqlx::query_scalar("select last_reply from messages where id = $1::uuid").bind(ids_of(&m)).fetch_one(&pool).await.unwrap();
    assert!(reply.contains("no IPs in pool transactional"), "{reply}");

    // Throttle reply pauses the (IP, site) pair; the next message to that site waits instead of hammering.
    h.script("421 4.7.28 Our system has detected an unusual rate of unsolicited mail", "250 ok");
    let (_, m1) = h.call("POST", "/v1/messages", Some(json!({ "from": "news@example.test", "to": "t1@slow.test", "subject": "S", "text": "t" })), None).await;
    h.drain().await;
    let paused: bool = sqlx::query_scalar("select paused_until > now() from ip_sites where ip_id = $1 and site = 'slow.test'")
        .bind(ip)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(paused);
    assert_eq!(h.state(&ids_of(&m1)).await, "deferred");
    h.script("250 ok", "250 ok");
    let (_, m2) = h.call("POST", "/v1/messages", Some(json!({ "from": "news@example.test", "to": "t2@slow.test", "subject": "S", "text": "t" })), None).await;
    h.drain().await;
    let reply: String = sqlx::query_scalar("select last_reply from messages where id = $1::uuid").bind(ids_of(&m2)).fetch_one(&pool).await.unwrap();
    assert!(reply.contains("paused"), "{reply}");

    // Warmup review: a recent pause fails the gate (cap held, failure counted); a clean, busy pair advances.
    sqlx::query("update ip_sites set reviewed_at = now() - interval '25 hours'").execute(&pool).await.unwrap();
    sqlx::query("update ip_sites set daily_cap = 2 where site = 'capped.test'").execute(&pool).await.unwrap();
    h.worker.governor.review().await.unwrap();
    let rows: Vec<(String, i32, i32)> = sqlx::query_as("select site, daily_cap, gate_failures from ip_sites order by site")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert!(rows.contains(&("capped.test".into(), 3, 0)), "2 sent of cap 2, clean -> x1.5: {rows:?}");
    assert!(rows.contains(&("slow.test".into(), 200, 1)), "paused recently -> hold, one failure: {rows:?}");

    // --- Intake speed (LOAD_SIZE env, default 10k recipients in one call).
    let recipients: Vec<Value> = (0..load_size()).map(|i| json!({ "to": format!("p{i}@load.test"), "vars": { "n": i } })).collect();
    let req = json!({ "from": "news@example.test", "subject": "S {{n}}", "text": "t", "recipients": recipients });
    let t = std::time::Instant::now();
    let (code, b) = h.call("POST", "/v1/broadcasts", Some(req), None).await;
    let took = t.elapsed();
    assert_eq!(code, StatusCode::ACCEPTED);
    assert_eq!(b["counts"]["queued"], load_size());
    eprintln!("{}-recipient broadcast accepted in {took:?}", load_size());

    h.cleanup().await;
}

fn load_size() -> usize {
    std::env::var("LOAD_SIZE").ok().and_then(|v| v.parse().ok()).unwrap_or(10_000)
}
