//! Quotas, auto-pause and metrics.

mod common;

use axum::http::StatusCode;
use common::{H, clone_h, setup};
use serde_json::{Value, json};
use smtp_iq::health;

#[tokio::test]
async fn quotas_pause_metrics() {
    let Some(h) = setup().await else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    let pool = h.pool.clone();
    sqlx::query("update tenants set daily_quota = 5").execute(&pool).await.unwrap();
    let send = |to: &str| json!({ "from": "news@example.test", "to": to, "subject": "S", "text": "t" });

    // Quota: 3 + a broadcast of 2 = 5 fits; the 6th message is refused with 429.
    for i in 0..3 {
        assert_eq!(h.call("POST", "/v1/messages", Some(send(&format!("q{i}@x.test"))), None).await.0, StatusCode::ACCEPTED);
    }
    let recipients: Vec<Value> = (0..2).map(|i| json!({ "to": format!("b{i}@x.test") })).collect();
    let b = json!({ "from": "news@example.test", "subject": "S", "text": "t", "recipients": recipients });
    assert_eq!(h.call("POST", "/v1/broadcasts", Some(b.clone()), None).await.0, StatusCode::ACCEPTED);
    let (code, e) = h.call("POST", "/v1/messages", Some(send("over@x.test")), None).await;
    assert_eq!(code, StatusCode::TOO_MANY_REQUESTS, "{e}");
    assert!(e["error"].as_str().unwrap().contains("5 of 5"));
    assert_eq!(h.call("POST", "/v1/broadcasts", Some(b), None).await.0, StatusCode::TOO_MANY_REQUESTS);
    sqlx::query("update tenants set daily_quota = 100000").execute(&pool).await.unwrap();
    h.drain().await;

    // Auto-pause: 2 complaints on few sends -> paused; API refuses; worker leaves its mail waiting.
    let ids: Vec<(uuid::Uuid, uuid::Uuid)> = sqlx::query_as("select id, tenant_id from messages where state = 'sent' limit 2")
        .fetch_all(&pool)
        .await
        .unwrap();
    for (id, t) in &ids {
        sqlx::query("insert into events (tenant_id, message_id, type) values ($1, $2, 'complained')").bind(t).bind(id).execute(&pool).await.unwrap();
    }
    let paused = health::auto_pause_once(&pool).await.unwrap();
    assert_eq!(paused.len(), 1, "{paused:?}");
    assert!(paused[0].1.contains("complaints"));
    assert_eq!(h.call("POST", "/v1/messages", Some(send("p@x.test")), None).await.0, StatusCode::FORBIDDEN);

    // Metrics: token required; text exposes the queue and outcomes.
    let anon = H { key: "nope".into(), ..clone_h(&h) };
    assert_eq!(anon.call("GET", "/metrics", None, None).await.0, StatusCode::UNAUTHORIZED);
    let ok = H { key: "test-metrics-token".into(), ..clone_h(&h) };
    let req = axum::http::Request::get("/metrics").header("authorization", "Bearer test-metrics-token").body(axum::body::Body::empty()).unwrap();
    let resp = tower::ServiceExt::oneshot(ok.app.clone(), req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = http_body_util::BodyExt::collect(resp.into_body()).await.unwrap().to_bytes();
    let text = String::from_utf8_lossy(&body);
    assert!(text.contains("smtpiq_events_5m{type=\"sent\"} 5"), "{text}");
    assert!(text.contains("smtpiq_tenants_paused 1"));

    h.cleanup().await;
}
