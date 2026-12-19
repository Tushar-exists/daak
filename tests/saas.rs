//! Self-serve SaaS: test-mode keys, email confirmation and lifecycle mail, usage alerts, export, closing
//! an account and its purge.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{H, setup};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use smtp_iq::{retention, users};
use tower::ServiceExt;

/// A call with an API key (`key`) or a session cookie (`cookie`), CSRF header included.
async fn call(h: &H, method: &str, uri: &str, body: Option<Value>, key: Option<&str>, cookie: Option<&str>) -> (StatusCode, Value, Option<String>) {
    let mut req = Request::builder().method(method).uri(uri).header("content-type", "application/json").header("x-smtpiq-csrf", "1");
    if let Some(k) = key {
        req = req.header("authorization", format!("Bearer {k}"));
    }
    if let Some(c) = cookie {
        req = req.header("cookie", format!("sq_session={c}"));
    }
    let body = body.map(|b| Body::from(b.to_string())).unwrap_or_else(Body::empty);
    let resp = h.app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
    let status = resp.status();
    let set = resp.headers().get("set-cookie").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("sq_session="))
        .map(|v| v.split(';').next().unwrap().to_string());
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null), set)
}

fn token_of(link: &str) -> String {
    link.split("token=").nth(1).unwrap().to_string()
}

/// A user with a password, signed in; returns the session.
async fn login_user(h: &H, email: &str, tenant: Option<uuid::Uuid>, operator: bool) -> String {
    let link = users::create_user(&h.pool, &h.worker.cfg, email, tenant, operator).await.unwrap();
    let (code, me, cookie) = call(h, "POST", "/auth/accept", Some(json!({ "token": token_of(&link), "password": "a long enough password" })), None, None).await;
    assert_eq!(code, StatusCode::OK, "{me}");
    cookie.unwrap()
}

/// Our own mail to `to` with this subject, waiting briefly for background sends.
async fn mailed(h: &H, to: &str, subject: &str) -> i64 {
    for _ in 0..100 {
        let n: i64 = sqlx::query_scalar("select count(*) from messages where rcpt = $1 and subject = $2 and metadata->>'system' = 'true'")
            .bind(to)
            .bind(subject)
            .fetch_one(&h.pool)
            .await
            .unwrap();
        if n > 0 {
            return n;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    0
}

#[tokio::test]
async fn saas_lifecycle() {
    // SAFETY: before setup() reads the environment; one test per binary.
    unsafe {
        std::env::set_var("SIGNUP_OPEN", "yes");
        std::env::set_var("SYSTEM_FROM", "Daak <no-reply@example.test>");
    }
    let Some(h) = setup().await else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    let ops = login_user(&h, "ops@daak.test", None, true).await;
    let owner = login_user(&h, "owner@acme.test", Some(h.tenant_id), false).await;

    // ---------- Test mode ----------
    let (code, k, _) = call(&h, "POST", "/v1/api-keys", Some(json!({ "name": "CI", "test": true })), Some(&h.key), None).await;
    assert_eq!(code, StatusCode::CREATED, "{k}");
    let test_key = k["key"].as_str().unwrap().to_string();
    assert!(test_key.starts_with("sq_test_") && k["prefix"].as_str().unwrap().starts_with("sq_test_"));
    // Works while the account is under review, and from a domain that isn't verified.
    sqlx::query("update tenants set status = 'pending', review_broadcasts = true where id = $1").bind(h.tenant_id).execute(&h.pool).await.unwrap();
    let send = |to: &str| json!({ "from": "hi@example.test", "to": to, "subject": "Test", "text": "t" });
    assert_eq!(call(&h, "POST", "/v1/messages", Some(send("a@x.test")), Some(&h.key), None).await.0, StatusCode::FORBIDDEN, "live key still waits for review");
    let mut ids = vec![];
    for to in ["ok@x.test", "bounce@x.test", "complain@x.test"] {
        let (code, r, _) = call(&h, "POST", "/v1/messages", Some(send(to)), Some(&test_key), None).await;
        assert_eq!(code, StatusCode::ACCEPTED, "{r}");
        ids.push(r["messages"][0]["id"].as_str().unwrap().to_string());
    }
    let (_, b, _) = call(&h, "POST", "/v1/broadcasts", Some(json!({ "from": "hi@example.test", "subject": "Hi {{n}}", "text": "t",
        "recipients": [{ "to": "b1@x.test", "vars": { "n": "1" } }, { "to": "b2@x.test", "vars": { "n": "2" } }] })), Some(&test_key), None).await;
    assert_eq!(b["review_state"], Value::Null, "test broadcasts are never held: {b}");
    h.drain().await;
    assert_eq!(h.received(), 0, "test mode never delivers");
    let state_of = |m: &Value| (m["state"].as_str().unwrap().to_string(), m["test"].as_bool().unwrap());
    let (_, m0, _) = call(&h, "GET", &format!("/v1/messages/{}", ids[0]), None, Some(&test_key), None).await;
    let (_, m1, _) = call(&h, "GET", &format!("/v1/messages/{}", ids[1]), None, Some(&test_key), None).await;
    let (_, m2, _) = call(&h, "GET", &format!("/v1/messages/{}", ids[2]), None, Some(&test_key), None).await;
    assert_eq!(state_of(&m0), ("sent".into(), true));
    assert_eq!(state_of(&m1), ("bounced".into(), true));
    assert!(m2["events"].as_array().unwrap().iter().any(|e| e["type"] == "complained"), "{m2}");
    let suppressed: i64 = sqlx::query_scalar("select count(*) from suppressions where email = 'bounce@x.test'").fetch_one(&h.pool).await.unwrap();
    assert_eq!(suppressed, 0, "simulated bounces don't touch the real suppression list");
    let used: Option<i32> = sqlx::query_scalar("select accepted from tenant_usage where tenant_id = $1").bind(h.tenant_id).fetch_optional(&h.pool).await.unwrap();
    assert_eq!(used, None, "test sends use no quota");
    let (_, stats, _) = call(&h, "GET", "/v1/stats", None, Some(&test_key), None).await;
    assert!(stats["totals"].get("sent").is_none(), "stats leave test traffic out: {stats}");
    let (_, feed, _) = call(&h, "GET", "/v1/events", None, Some(&test_key), None).await;
    assert!(feed["data"].as_array().unwrap().iter().all(|e| e["test"] == true));
    sqlx::query("update tenants set status = 'active', review_broadcasts = false where id = $1").bind(h.tenant_id).execute(&h.pool).await.unwrap();

    // ---------- Signup, confirmation, operator and owner mail ----------
    let signup = json!({ "name": "Pat", "email": "pat@shop.test", "password": "a long enough pw", "company": "Shop",
                         "use_case": "Receipts and a monthly newsletter to customers who opted in." });
    let (code, me, pat) = call(&h, "POST", "/auth/signup", Some(signup), None, None).await;
    assert_eq!(code, StatusCode::OK, "{me}");
    let (pat, shop) = (pat.unwrap(), me["tenant"]["id"].as_str().unwrap().to_string());
    assert_eq!(me["user"]["email_verified"], false);
    assert_eq!(mailed(&h, "pat@shop.test", "Confirm your email for Daak").await, 1);
    let verify = me["verify_url"].as_str().unwrap().to_string();
    assert!(verify.contains("/verify?token="));
    let (code, _, _) = call(&h, "POST", "/auth/accept", Some(json!({ "token": token_of(&verify), "password": "hijacked password" })), None, None).await;
    assert_eq!(code, StatusCode::NOT_FOUND, "a confirmation link can't set a password");
    let (_, again, _) = call(&h, "POST", "/auth/verify/resend", None, None, Some(&pat)).await;
    let verify = again["verify_url"].as_str().unwrap().to_string(); // the old link is replaced
    assert_eq!(call(&h, "POST", "/auth/verify", Some(json!({ "token": token_of(&verify) })), None, None).await.0, StatusCode::OK);
    assert_eq!(call(&h, "POST", "/auth/verify", Some(json!({ "token": token_of(&verify) })), None, None).await.0, StatusCode::NOT_FOUND);
    let (_, me, _) = call(&h, "GET", "/auth/me", None, None, Some(&pat)).await;
    assert_eq!(me["user"]["email_verified"], true);
    assert_eq!(mailed(&h, "ops@daak.test", "New Daak signup: Shop").await, 1, "operators hear about confirmed signups");
    let (code, _, _) = call(&h, "PATCH", &format!("/admin/tenants/{shop}"), Some(json!({ "status": "active" })), None, Some(&ops)).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(mailed(&h, "pat@shop.test", "Your Daak account is approved").await, 1);

    // ---------- Usage alerts ----------
    sqlx::query("update tenants set daily_quota = 10 where id = $1").bind(h.tenant_id).execute(&h.pool).await.unwrap();
    let many = |n: usize| json!({ "from": "hi@example.test", "to": (0..n).map(|i| format!("u{i}@x.test")).collect::<Vec<_>>(), "subject": "S", "text": "t" });
    assert_eq!(call(&h, "POST", "/v1/messages", Some(many(7)), Some(&h.key), None).await.0, StatusCode::ACCEPTED);
    assert_eq!(mailed(&h, "owner@acme.test", "You've used 80% of today's Daak limit").await, 0, "7 of 10 is under 80%");
    assert_eq!(call(&h, "POST", "/v1/messages", Some(many(1)), Some(&h.key), None).await.0, StatusCode::ACCEPTED);
    assert_eq!(mailed(&h, "owner@acme.test", "You've used 80% of today's Daak limit").await, 1);
    assert_eq!(call(&h, "POST", "/v1/messages", Some(many(5)), Some(&h.key), None).await.0, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(call(&h, "POST", "/v1/messages", Some(many(5)), Some(&h.key), None).await.0, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(mailed(&h, "owner@acme.test", "Your Daak account reached today's limit").await, 1);
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(mailed(&h, "owner@acme.test", "Your Daak account reached today's limit").await, 1, "once a day, not per refusal");

    // ---------- Export and closing ----------
    assert_eq!(call(&h, "GET", "/v1/account/export", None, Some(&h.key), None).await.0, StatusCode::UNAUTHORIZED, "owners in the dashboard only");
    let (code, export, _) = call(&h, "GET", "/v1/account/export", None, None, Some(&owner)).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(export["domains"][0]["name"], "example.test");
    assert!(export["api_keys"].as_array().unwrap().iter().any(|k| k["name"] == "CI" && k["test"] == true));
    assert!(!export.to_string().contains("key_hash") && !export.to_string().contains("password"));
    let (code, _, _) = call(&h, "DELETE", "/v1/account", Some(json!({ "confirm": "wrong" })), None, Some(&owner)).await;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
    let (code, closed, _) = call(&h, "DELETE", "/v1/account", Some(json!({ "confirm": "acme" })), None, Some(&owner)).await;
    assert_eq!(code, StatusCode::OK, "{closed}");
    assert_eq!(call(&h, "GET", "/v1/me", None, Some(&h.key), None).await.0, StatusCode::UNAUTHORIZED, "keys stop working at once");
    assert_eq!(call(&h, "GET", "/auth/me", None, None, Some(&owner)).await.0, StatusCode::UNAUTHORIZED, "sessions end");
    let (code, _, _) = call(&h, "POST", "/auth/login", Some(json!({ "email": "owner@acme.test", "password": "a long enough password" })), None, None).await;
    assert_eq!(code, StatusCode::UNAUTHORIZED, "and nobody can sign in");
    let (code, _, _) = call(&h, "PATCH", &format!("/admin/tenants/{}", h.tenant_id), Some(json!({ "status": "active" })), None, Some(&ops)).await;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY, "operators can't reopen a closed account");

    // 30 days on, the retention job deletes it.
    retention::purge_once(&h.pool, &h.worker.cfg).await.unwrap();
    let still: i64 = sqlx::query_scalar("select count(*) from tenants where id = $1").bind(h.tenant_id).fetch_one(&h.pool).await.unwrap();
    assert_eq!(still, 1, "not before 30 days");
    sqlx::query("update tenants set closed_at = now() - interval '31 days' where id = $1").bind(h.tenant_id).execute(&h.pool).await.unwrap();
    retention::purge_once(&h.pool, &h.worker.cfg).await.unwrap();
    let left: i64 = sqlx::query_scalar(
        "select (select count(*) from tenants where id = $1) + (select count(*) from messages where tenant_id = $1)
              + (select count(*) from users where tenant_id = $1) + (select count(*) from domains where tenant_id = $1)",
    )
    .bind(h.tenant_id)
    .fetch_one(&h.pool)
    .await
    .unwrap();
    assert_eq!(left, 0, "everything of the closed account is gone");

    h.cleanup().await;
}
