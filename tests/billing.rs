//! Razorpay billing against a fake Razorpay: owner-only checkout and cancel, signed and deduplicated
//! webhooks moving the plan and daily quota.

mod common;

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, Request, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use common::{H, setup};
use hmac::{Hmac, KeyInit, Mac};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sha2::Sha256;
use smtp_iq::users;
use tower::ServiceExt;

const KEY_ID: &str = "rzp_test_key";
const KEY_SECRET: &str = "rzp-test-secret";
const HOOK_SECRET: &str = "whsec-test";

type Log = Arc<Mutex<Vec<(String, Value)>>>;

/// Fake Razorpay: checks basic auth, records (path, body), answers like the subscriptions API.
async fn fake(State(log): State<Log>, uri: Uri, headers: HeaderMap, body: axum::body::Bytes) -> Response {
    let want = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{KEY_ID}:{KEY_SECRET}")));
    if headers.get("authorization").and_then(|v| v.to_str().ok()) != Some(want.as_str()) {
        return (StatusCode::UNAUTHORIZED, axum::Json(json!({ "error": { "description": "Authentication failed" } }))).into_response();
    }
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let mut log = log.lock().unwrap();
    log.push((uri.path().to_string(), body));
    let n = log.len();
    let reply = if uri.path() == "/v1/subscriptions" {
        json!({ "id": format!("sub_{n}"), "entity": "subscription", "status": "created", "short_url": format!("https://rzp.io/i/{n}") })
    } else {
        json!({ "id": uri.path().split('/').nth(3), "entity": "subscription", "status": "cancelled" })
    };
    axum::Json(reply).into_response()
}

async fn web(h: &H, method: &str, uri: &str, body: Option<Value>, cookie: &str) -> (StatusCode, Value) {
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json")
        .header("x-smtpiq-csrf", "1")
        .header("cookie", format!("sq_session={cookie}"));
    let resp = h.app.clone().oneshot(req.body(body.map(|b| Body::from(b.to_string())).unwrap_or_else(Body::empty)).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// Signs in through an invite link; returns the session cookie.
async fn accept(h: &H, link: &str) -> String {
    let token = link.split("token=").nth(1).unwrap();
    let req = Request::builder()
        .method("POST")
        .uri("/auth/accept")
        .header("content-type", "application/json")
        .header("x-smtpiq-csrf", "1")
        .body(Body::from(json!({ "token": token, "password": "a long enough pw" }).to_string()))
        .unwrap();
    let resp = h.app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let c = resp.headers().get("set-cookie").unwrap().to_str().unwrap();
    c.strip_prefix("sq_session=").unwrap().split(';').next().unwrap().to_string()
}

fn event(kind: &str, sub: &str, plan: &str) -> Value {
    json!({ "entity": "event", "event": kind, "payload": { "subscription": { "entity": {
        "id": sub, "plan_id": plan, "status": "active", "notes": { "tenant_id": "ignored" } } } } })
}

async fn hook(h: &H, event_id: &str, body: &Value, secret: &str) -> (StatusCode, Value) {
    let raw = body.to_string();
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(raw.as_bytes());
    let req = Request::builder()
        .method("POST")
        .uri("/billing/razorpay/webhook")
        .header("content-type", "application/json")
        .header("x-razorpay-signature", hex::encode(mac.finalize().into_bytes()))
        .header("x-razorpay-event-id", event_id)
        .body(Body::from(raw))
        .unwrap();
    let resp = h.app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test]
async fn razorpay_billing() {
    let log: Log = Arc::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = Router::new().fallback(fake).with_state(log.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    // SAFETY: before setup() reads the environment; one test per binary.
    unsafe {
        std::env::set_var("RAZORPAY_KEY_ID", KEY_ID);
        std::env::set_var("RAZORPAY_KEY_SECRET", KEY_SECRET);
        std::env::set_var("RAZORPAY_WEBHOOK_SECRET", HOOK_SECRET);
        std::env::set_var("RAZORPAY_API_BASE", format!("http://{addr}/v1"));
        std::env::set_var("RAZORPAY_PLAN_STARTER", "plan_starter");
        std::env::set_var("RAZORPAY_PLAN_GROWTH", "plan_growth");
        std::env::remove_var("RAZORPAY_PLAN_SCALE");
    }
    let Some(h) = setup().await else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    let billing = async || h.call("GET", "/v1/billing", None, None).await.1;

    // Reads work with an API key; plans without a Razorpay plan id are not available.
    let b = billing().await;
    assert_eq!((b["enabled"].as_bool(), b["plan"].as_str(), b["status"].as_str()), (Some(true), Some("free"), None));
    let avail: Vec<(&str, bool)> = b["plans"].as_array().unwrap().iter().map(|p| (p["id"].as_str().unwrap(), p["available"].as_bool().unwrap())).collect();
    assert_eq!(avail, [("free", true), ("starter", true), ("growth", true), ("scale", false)]);
    assert_eq!(b["plans"][1]["price_inr"], 799);

    // Only a signed-in owner changes the plan.
    let owner = accept(&h, &users::create_user(&h.pool, &h.worker.cfg, "owner@acme.test", Some(h.tenant_id), false).await.unwrap()).await;
    let (code, inv) = web(&h, "POST", "/v1/team", Some(json!({ "email": "dev@acme.test" })), &owner).await;
    assert_eq!(code, StatusCode::CREATED);
    let member = accept(&h, inv["invite_url"].as_str().unwrap()).await;
    let starter = json!({ "plan": "starter" });
    assert_eq!(h.call("POST", "/v1/billing/checkout", Some(starter.clone()), None).await.0, StatusCode::UNAUTHORIZED, "API keys can't buy");
    assert_eq!(h.call("POST", "/v1/billing/cancel", None, None).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(web(&h, "POST", "/v1/billing/checkout", Some(starter.clone()), &member).await.0, StatusCode::FORBIDDEN, "members can't buy");
    for plan in ["scale", "free", "bogus"] {
        let (code, _) = web(&h, "POST", "/v1/billing/checkout", Some(json!({ "plan": plan })), &owner).await;
        assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY, "{plan}");
    }
    assert!(log.lock().unwrap().is_empty());

    let (code, co) = web(&h, "POST", "/v1/billing/checkout", Some(starter.clone()), &owner).await;
    assert_eq!(code, StatusCode::OK, "{co}");
    assert_eq!((co["subscription_id"].as_str(), co["short_url"].as_str()), (Some("sub_1"), Some("https://rzp.io/i/1")));
    {
        let log = log.lock().unwrap();
        assert_eq!(log[0].0, "/v1/subscriptions");
        assert_eq!(log[0].1, json!({ "plan_id": "plan_starter", "total_count": 120, "customer_notify": 1, "notes": { "tenant_id": h.tenant_id } }));
    }
    assert_eq!(billing().await["status"], "created");

    // Webhooks: signature checked over the raw body.
    let activated = event("subscription.activated", "sub_1", "plan_starter");
    let (code, err) = hook(&h, "evt_1", &activated, "wrong secret").await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    assert_eq!(err["error"], "invalid signature");
    assert_eq!(hook(&h, "evt_1", &activated, HOOK_SECRET).await.0, StatusCode::OK);
    let b = billing().await;
    assert_eq!((b["plan"].as_str(), b["status"].as_str(), b["daily_quota"].as_i64()), (Some("starter"), Some("active"), Some(2000)));
    let (code, _) = web(&h, "POST", "/v1/billing/checkout", Some(json!({ "plan": "growth" })), &owner).await;
    assert_eq!(code, StatusCode::CONFLICT, "cancel first");

    // A retried event id is not applied again.
    sqlx::query("update tenants set daily_quota = 5 where id = $1").bind(h.tenant_id).execute(&h.pool).await.unwrap();
    assert_eq!(hook(&h, "evt_1", &activated, HOOK_SECRET).await.0, StatusCode::OK);
    assert_eq!(billing().await["daily_quota"], 5);
    assert_eq!(hook(&h, "evt_2", &event("subscription.charged", "sub_1", "plan_starter"), HOOK_SECRET).await.0, StatusCode::OK);
    assert_eq!(billing().await["daily_quota"], 2000);

    // Someone else's subscription and unknown events: recorded, nothing changes.
    assert_eq!(hook(&h, "evt_3", &event("subscription.cancelled", "sub_other", "plan_starter"), HOOK_SECRET).await.0, StatusCode::OK);
    assert_eq!(hook(&h, "evt_4", &json!({ "event": "payment.captured", "payload": {} }), HOOK_SECRET).await.0, StatusCode::OK);
    assert_eq!(billing().await["plan"], "starter");
    let recorded: i64 = sqlx::query_scalar("select count(*) from billing_events").fetch_one(&h.pool).await.unwrap();
    assert_eq!(recorded, 4);

    // Failed renewal, then recovery.
    hook(&h, "evt_5", &event("subscription.pending", "sub_1", "plan_starter"), HOOK_SECRET).await;
    let b = billing().await;
    assert_eq!((b["status"].as_str(), b["daily_quota"].as_i64()), (Some("past_due"), Some(2000)));
    hook(&h, "evt_6", &event("subscription.charged", "sub_1", "plan_starter"), HOOK_SECRET).await;

    // Cancel: at cycle end; the plan stays until Razorpay says it's over.
    let (code, c) = web(&h, "POST", "/v1/billing/cancel", None, &owner).await;
    assert_eq!(code, StatusCode::OK, "{c}");
    assert_eq!(c["at_cycle_end"], true);
    assert_eq!(log.lock().unwrap()[1], ("/v1/subscriptions/sub_1/cancel".to_string(), json!({ "cancel_at_cycle_end": 1 })));
    assert_eq!(billing().await["plan"], "starter");
    hook(&h, "evt_7", &event("subscription.cancelled", "sub_1", "plan_starter"), HOOK_SECRET).await;
    let b = billing().await;
    assert_eq!((b["plan"].as_str(), b["status"].as_str(), b["daily_quota"].as_i64()), (Some("free"), Some("cancelled"), Some(100)));
    assert_eq!(web(&h, "POST", "/v1/billing/cancel", None, &owner).await.0, StatusCode::CONFLICT, "nothing left to cancel");
    hook(&h, "evt_8", &event("subscription.charged", "sub_1", "plan_starter"), HOOK_SECRET).await;
    assert_eq!(billing().await["plan"], "free", "a late event for the old subscription is ignored");

    // An abandoned checkout is cancelled at Razorpay before a new one starts.
    let growth = json!({ "plan": "growth" });
    assert_eq!(web(&h, "POST", "/v1/billing/checkout", Some(growth.clone()), &owner).await.1["subscription_id"], "sub_3");
    assert_eq!(web(&h, "POST", "/v1/billing/checkout", Some(growth), &owner).await.1["subscription_id"], "sub_5");
    assert_eq!(log.lock().unwrap()[3], ("/v1/subscriptions/sub_3/cancel".to_string(), json!({ "cancel_at_cycle_end": 0 })));
    hook(&h, "evt_9", &event("subscription.activated", "sub_5", "plan_growth"), HOOK_SECRET).await;
    assert_eq!(billing().await["daily_quota"], 10000);

    // Errors on the webhook path are JSON too.
    let resp = h.app.clone().oneshot(Request::builder().uri("/billing/razorpay/webhook").body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(resp.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert!(resp.headers()["content-type"].to_str().unwrap().starts_with("application/json"));

    h.cleanup().await;
}
