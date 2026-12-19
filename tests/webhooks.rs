//! Webhooks: filtering, Standard Webhooks signatures, retries with a stable id, rotation, management API.

mod common;

use std::sync::{Arc, Mutex};

use axum::http::{HeaderMap, StatusCode};
use base64::Engine as _;
use common::setup;
use serde_json::{Value, json};
use smtp_iq::webhooks::{self, Dispatcher};

#[derive(Clone, Default)]
struct Receiver {
    status: Arc<Mutex<u16>>,
    got: Arc<Mutex<Vec<(HeaderMap, String)>>>,
}

async fn start_receiver() -> (String, Receiver) {
    let r = Receiver { status: Arc::new(Mutex::new(200)), ..Default::default() };
    let r2 = r.clone();
    let app = axum::Router::new().route(
        "/hook",
        axum::routing::post(move |headers: HeaderMap, body: String| {
            let r = r2.clone();
            async move {
                r.got.lock().unwrap().push((headers, body));
                StatusCode::from_u16(*r.status.lock().unwrap()).unwrap()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/hook", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, r)
}

fn verify(secret: &str, headers: &HeaderMap, body: &str) -> bool {
    let raw = base64::engine::general_purpose::STANDARD.decode(secret.strip_prefix("whsec_").unwrap()).unwrap();
    let id = headers["webhook-id"].to_str().unwrap();
    let ts: i64 = headers["webhook-timestamp"].to_str().unwrap().parse().unwrap();
    let expected = webhooks::sign(&raw, id, ts, body);
    headers["webhook-signature"].to_str().unwrap().split(' ').any(|s| s == expected)
}

#[tokio::test]
async fn webhook_delivery() {
    let Some(h) = setup().await else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    let (url, rx) = start_receiver().await;
    let dispatcher = Arc::new(Dispatcher { pool: h.pool.clone(), cfg: h.worker.cfg.clone(), http: webhooks::http_client(true) });
    let sem = Arc::new(tokio::sync::Semaphore::new(8));

    let (code, _) = h.call("POST", "/v1/webhooks", Some(json!({ "url": url, "events": ["opened_maybe"] })), None).await;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
    let (code, w) = h.call("POST", "/v1/webhooks", Some(json!({ "url": url, "events": ["sent", "bounced"] }))
        , None).await;
    assert_eq!(code, StatusCode::CREATED, "{w}");
    let secret = w["secret"].as_str().unwrap().to_string();
    let hook_id = w["id"].as_str().unwrap().to_string();
    assert!(secret.starts_with("whsec_"));

    // Delivered: only 'sent' (queued is filtered out), correctly signed, carrying metadata.
    let send = |to: &str| json!({ "from": "news@example.test", "to": to, "subject": "S", "text": "t", "metadata": { "campaign": "c1" } });
    let (_, m) = h.call("POST", "/v1/messages", Some(send("w1@x.test")), None).await;
    h.drain().await;
    dispatcher.round(&sem).await.unwrap();
    {
        let got = rx.got.lock().unwrap();
        assert_eq!(got.len(), 1);
        let (headers, body) = &got[0];
        assert!(verify(&secret, headers, body), "signature verifies");
        let v: Value = serde_json::from_str(body).unwrap();
        assert_eq!(v["type"], "message.sent");
        assert_eq!(v["data"]["message_id"], m["id"]);
        assert_eq!(v["data"]["metadata"]["campaign"], "c1");
    }

    // Endpoint failure: retried later with the same webhook-id.
    *rx.status.lock().unwrap() = 500;
    h.call("POST", "/v1/messages", Some(send("w2@x.test")), None).await;
    h.drain().await;
    dispatcher.round(&sem).await.unwrap();
    let (status, attempts, later): (String, i32, bool) =
        sqlx::query_as("select status, attempts, next_try_at > now() from webhook_deliveries order by id desc limit 1")
            .fetch_one(&h.pool)
            .await
            .unwrap();
    assert_eq!((status.as_str(), attempts, later), ("pending", 1, true));
    let failing: bool = sqlx::query_scalar("select failing_since is not null from webhooks").fetch_one(&h.pool).await.unwrap();
    assert!(failing);
    *rx.status.lock().unwrap() = 200;
    sqlx::query("update webhook_deliveries set next_try_at = now() where status = 'pending'").execute(&h.pool).await.unwrap();
    dispatcher.round(&sem).await.unwrap();
    {
        let got = rx.got.lock().unwrap();
        assert_eq!(got.len(), 3);
        assert_eq!(got[1].0["webhook-id"], got[2].0["webhook-id"], "retry keeps the id so receivers can dedupe");
    }
    let failing: bool = sqlx::query_scalar("select failing_since is not null from webhooks").fetch_one(&h.pool).await.unwrap();
    assert!(!failing, "a success clears the failing flag");

    // Rotation: for 24 h both secrets sign.
    let (_, r) = h.call("POST", &format!("/v1/webhooks/{hook_id}/rotate"), None, None).await;
    let new_secret = r["secret"].as_str().unwrap().to_string();
    h.call("POST", "/v1/messages", Some(send("w3@x.test")), None).await;
    h.drain().await;
    dispatcher.round(&sem).await.unwrap();
    {
        let got = rx.got.lock().unwrap();
        let (headers, body) = got.last().unwrap();
        assert!(verify(&new_secret, headers, body) && verify(&secret, headers, body));
    }

    // Edit: event filter, disable, re-enable; bad input refused.
    let (code, u) = h.call("PATCH", &format!("/v1/webhooks/{hook_id}"), Some(json!({ "events": ["bounced", "cancelled"], "enabled": false })), None).await;
    assert_eq!(code, StatusCode::OK, "{u}");
    assert_eq!(u["events"], json!(["bounced", "cancelled"]));
    assert!(u["disabled_at"].is_string());
    let (_, u) = h.call("PATCH", &format!("/v1/webhooks/{hook_id}"), Some(json!({ "enabled": true })), None).await;
    assert!(u["disabled_at"].is_null() && u["failing_since"].is_null());
    assert_eq!(h.call("PATCH", &format!("/v1/webhooks/{hook_id}"), Some(json!({ "events": ["nope"] })), None).await.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(h.call("PATCH", &format!("/v1/webhooks/{hook_id}"), Some(json!({ "url": "ftp://x" })), None).await.0, StatusCode::UNPROCESSABLE_ENTITY);

    // Test ping, list and delete.
    let (_, t) = h.call("POST", &format!("/v1/webhooks/{hook_id}/test"), None, None).await;
    assert_eq!(t["delivered"], true);
    let (_, l) = h.call("GET", "/v1/webhooks", None, None).await;
    assert_eq!(l["data"].as_array().unwrap().len(), 1);
    assert_eq!(h.call("DELETE", &format!("/v1/webhooks/{hook_id}"), None, None).await.0, StatusCode::NO_CONTENT);

    h.cleanup().await;
}
