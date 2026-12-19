//! Read APIs, dashboard accounts (sessions, signup with vetting, invites, CSRF), the operator console,
//! and human review of broadcasts.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{H, setup};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use smtp_iq::users;
use tower::ServiceExt;

/// A browser-style call: optional session cookie, the CSRF header unless `csrf` is false.
async fn web(h: &H, method: &str, uri: &str, body: Option<Value>, cookie: Option<&str>, csrf: bool) -> (StatusCode, Option<String>, Value) {
    let mut req = Request::builder().method(method).uri(uri).header("content-type", "application/json");
    if let Some(c) = cookie {
        req = req.header("cookie", format!("sq_session={c}"));
    }
    if csrf {
        req = req.header("x-smtpiq-csrf", "1");
    }
    let body = body.map(|b| Body::from(b.to_string())).unwrap_or_else(Body::empty);
    let resp = h.app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
    let status = resp.status();
    let cookie = resp
        .headers()
        .get("set-cookie")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("sq_session="))
        .map(|v| v.split(';').next().unwrap().to_string());
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, cookie, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn token_of(link: &str) -> String {
    link.split("token=").nth(1).unwrap().to_string()
}

#[tokio::test]
async fn dashboard_and_operator() {
    // SAFETY: before setup() reads the environment; one test per binary.
    unsafe { std::env::set_var("SIGNUP_OPEN", "yes") };
    let Some(h) = setup().await else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };

    // --- Read APIs over some real traffic.
    for i in 0..5 {
        let (c, _) = h.send(&format!("r{i}@x.test"), "bulk").await;
        assert_eq!(c, StatusCode::ACCEPTED);
    }
    h.drain().await;
    h.script("550 5.1.1 no such user", "250 ok");
    h.send("gone@x.test", "bulk").await;
    h.drain().await;
    h.script("250 ok", "250 ok");
    let (_, page1) = h.call("GET", "/v1/messages?limit=4", None, None).await;
    assert_eq!(page1["data"].as_array().unwrap().len(), 4);
    assert_eq!(page1["data"][0]["to"], "gone@x.test", "newest first");
    let next = page1["next_before"].as_str().unwrap();
    let (_, page2) = h.call("GET", &format!("/v1/messages?limit=4&before={next}"), None, None).await;
    assert_eq!(page2["data"].as_array().unwrap().len(), 2);
    let (_, bounced) = h.call("GET", "/v1/messages?state=bounced", None, None).await;
    assert_eq!(bounced["data"].as_array().unwrap().len(), 1);
    let (_, by_to) = h.call("GET", "/v1/messages?to=R3@X.TEST", None, None).await;
    assert_eq!(by_to["data"][0]["to"], "r3@x.test");
    assert_eq!(h.call("GET", "/v1/messages?state=bogus", None, None).await.0, StatusCode::UNPROCESSABLE_ENTITY);
    let id = by_to["data"][0]["id"].as_str().unwrap();
    let (_, detail) = h.call("GET", &format!("/v1/messages/{id}"), None, None).await;
    assert_eq!(detail["state"], "sent");
    assert_eq!(detail["source"], "api");
    let types: Vec<&str> = detail["events"].as_array().unwrap().iter().map(|e| e["type"].as_str().unwrap()).collect();
    assert_eq!(types, ["queued", "sent"]);

    let (_, ev) = h.call("GET", "/v1/events?limit=3", None, None).await;
    assert_eq!(ev["data"].as_array().unwrap().len(), 3);
    let after = ev["next_after"].as_i64().unwrap();
    let (_, ev2) = h.call("GET", &format!("/v1/events?after={after}&limit=100"), None, None).await;
    assert_eq!(ev2["data"].as_array().unwrap().len(), 12 - 3, "6 queued + 5 sent + 1 bounced, in order");
    assert!(ev2["data"].as_array().unwrap().iter().all(|e| e["id"].as_i64().unwrap() > after));
    let (_, empty) = h.call("GET", &format!("/v1/events?after={}", ev2["next_after"]), None, None).await;
    assert!(empty["data"].as_array().unwrap().is_empty());
    assert_eq!(empty["next_after"], ev2["next_after"], "cursor stays put when nothing is new");
    let (_, only_bounces) = h.call("GET", "/v1/events?type=bounced", None, None).await;
    assert_eq!(only_bounces["data"][0]["to"], "gone@x.test");

    let (_, stats) = h.call("GET", "/v1/stats?days=7", None, None).await;
    assert_eq!(stats["days"].as_array().unwrap().len(), 7);
    assert_eq!(stats["totals"]["sent"], 5);
    assert_eq!(stats["rates"]["bounce"], json!(0.1667));
    assert_eq!(stats["days"][6]["sent"], 5, "today is last");

    let (_, part) = h.call("GET", "/v1/messages?q=R3%40X", None, None).await;
    assert_eq!(part["data"].as_array().unwrap().len(), 1, "partial, case-insensitive recipient search");
    let (_, none) = h.call("GET", "/v1/messages?q=%25", None, None).await;
    assert!(none["data"].as_array().unwrap().is_empty(), "% is a literal, not a wildcard");
    assert_eq!(stats["totals"]["accepted"], 6, "accepted comes from the quota ledger");
    let (_, pv) = h.call("POST", "/v1/templates/preview", Some(json!({ "subject": "Hi {{n}}", "html": "<a href='{{unsubscribe_url}}'>{{n}}</a>", "vars": { "n": "<b>" } })), None).await;
    assert_eq!(pv["subject"], "Hi <b>");
    assert_eq!(pv["html"], "<a href='https://smtpiq.test/u/preview'>&lt;b&gt;</a>");

    // --- Unknown API path: JSON 404, never HTML.
    let (code, _, body) = web(&h, "GET", "/v1/nope/nope", None, None, false).await;
    assert_eq!(code, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "no such endpoint");

    // --- Operator login made from the CLI path; invite link sets the password.
    let link = users::create_user(&h.pool, &h.worker.cfg, "ops@smtpiq.test", None, true).await.unwrap();
    let (code, _, info) = web(&h, "GET", &format!("/auth/link?token={}", token_of(&link)), None, None, false).await;
    assert_eq!((code, info["purpose"].as_str()), (StatusCode::OK, Some("invite")));
    let (code, _, _) = web(&h, "POST", "/auth/accept", Some(json!({ "token": token_of(&link), "password": "short" })), None, true).await;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
    let (code, ops, me) = web(&h, "POST", "/auth/accept", Some(json!({ "token": token_of(&link), "password": "correct horse battery", "name": "Ops" })), None, true).await;
    assert_eq!(code, StatusCode::OK, "{me}");
    let ops = ops.unwrap();
    assert_eq!(me["user"]["is_operator"], true);
    assert!(me["tenant"].is_null());
    let (code, _, _) = web(&h, "POST", "/auth/accept", Some(json!({ "token": token_of(&link), "password": "another password" })), None, true).await;
    assert_eq!(code, StatusCode::NOT_FOUND, "links work once");

    let (_, _, me) = web(&h, "POST", "/auth/profile", Some(json!({ "name": "Ops Lead" })), Some(&ops), true).await;
    assert_eq!(me["user"]["name"], "Ops Lead");
    let (_, _, cfg) = web(&h, "GET", "/auth/config", None, None, false).await;
    assert_eq!(cfg["smtp"]["host"], "smtpiq.test");

    // --- Self-serve signup: pending, can look around, can't send.
    let signup = json!({ "name": "Pat", "email": "Pat@Shop.test", "password": "a long enough pw", "company": "Shop",
                         "website": "https://shop.test", "use_case": "Order confirmations and a monthly newsletter to customers who opted in." });
    let (code, pat, me) = web(&h, "POST", "/auth/signup", Some(signup.clone()), None, true).await;
    assert_eq!(code, StatusCode::OK, "{me}");
    let pat = pat.unwrap();
    assert_eq!(me["tenant"]["status"], "pending");
    let shop_id = me["tenant"]["id"].as_str().unwrap().to_string();
    assert_eq!(web(&h, "POST", "/auth/signup", Some(signup), None, true).await.0, StatusCode::CONFLICT);
    let (code, _, _) = web(&h, "POST", "/v1/domains", Some(json!({ "name": "shop.test" })), Some(&pat), true).await;
    assert_eq!(code, StatusCode::CREATED, "pending accounts can prepare their domain");
    let (code, _, err) = web(&h, "POST", "/v1/messages", Some(json!({ "from": "hi@shop.test", "to": "c@x.test", "subject": "S", "text": "t" })), Some(&pat), true).await;
    assert_eq!(code, StatusCode::FORBIDDEN);
    assert!(err["error"].as_str().unwrap().contains("under review"));

    // CSRF: a cookie-authenticated write without the header is refused; API-key writes are not affected.
    let (code, _, _) = web(&h, "POST", "/v1/templates", Some(json!({ "name": "x", "subject": "s", "text": "t" })), Some(&pat), false).await;
    assert_eq!(code, StatusCode::FORBIDDEN);
    assert_eq!(h.call("POST", "/v1/templates", Some(json!({ "name": "x", "subject": "s", "text": "t" })), None).await.0, StatusCode::CREATED);
    // Tenants never see operator pages.
    assert_eq!(web(&h, "GET", "/admin/tenants", None, Some(&pat), false).await.0, StatusCode::FORBIDDEN);
    assert_eq!(web(&h, "GET", "/admin/tenants", None, None, false).await.0, StatusCode::UNAUTHORIZED);

    // --- Operator vets and approves; broadcasts still go through review until the tenant is trusted.
    let (_, _, list) = web(&h, "GET", "/admin/tenants", None, Some(&ops), false).await;
    assert_eq!(list["data"][0]["status"], "pending", "pending accounts sort first");
    assert_eq!(list["data"][0]["owner_email"], "pat@shop.test");
    let approve = json!({ "status": "active", "daily_quota": 5000 });
    let (code, _, err) = web(&h, "PATCH", &format!("/admin/tenants/{shop_id}"), Some(approve.clone()), Some(&ops), true).await;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY, "no approval before the owner confirms their email: {err}");
    let verify = me["verify_url"].as_str().expect("dev mode shows the confirmation link");
    let (code, _, v) = web(&h, "POST", "/auth/verify", Some(json!({ "token": token_of(verify) })), None, true).await;
    assert_eq!((code, v["verified"].as_bool()), (StatusCode::OK, Some(true)));
    let (code, _, t) = web(&h, "PATCH", &format!("/admin/tenants/{shop_id}"), Some(approve), Some(&ops), true).await;
    assert_eq!(code, StatusCode::OK, "{t}");
    assert_eq!((t["status"].as_str(), t["daily_quota"].as_i64()), (Some("active"), Some(5000)));
    assert_eq!(t["domains"][0]["name"], "shop.test");
    sqlx::query("update domains set verified_at = now() where name = 'shop.test'").execute(&h.pool).await.unwrap();
    let (code, _, b) = web(&h, "POST", "/v1/broadcasts", Some(json!({
        "from": "news@shop.test", "subject": "Sale", "text": "50% off",
        "recipients": [{ "to": "c1@x.test" }, { "to": "c2@x.test" }]
    })), Some(&pat), true).await;
    assert_eq!(code, StatusCode::ACCEPTED, "{b}");
    assert_eq!(b["counts"]["held"], 2);
    let bid = b["id"].as_str().unwrap().to_string();
    h.drain().await;
    assert_eq!(h.received(), 5, "held mail is not sent");
    let (_, _, ov) = web(&h, "GET", "/admin/overview", None, Some(&ops), false).await;
    assert_eq!(ov["pending_reviews"], 1);
    assert_eq!(ov["queue"]["held"], 2);
    let (_, _, rv) = web(&h, "GET", "/admin/reviews", None, Some(&ops), false).await;
    assert_eq!(rv["data"][0]["text"], "50% off");
    let (code, _, ok) = web(&h, "POST", &format!("/admin/broadcasts/{bid}/approve"), Some(json!({ "trust_tenant": true })), Some(&ops), true).await;
    assert_eq!((code, ok["released"].as_i64()), (StatusCode::OK, Some(2)));
    h.drain().await;
    assert_eq!(h.received(), 7, "approved mail goes out");
    let (_, _, me) = web(&h, "GET", "/auth/me", None, Some(&pat), false).await;
    assert_eq!(me["tenant"]["review_broadcasts"], false, "trusted after approval");
    let (_, _, bl) = web(&h, "GET", "/v1/broadcasts", None, Some(&pat), false).await;
    assert_eq!(bl["data"][0]["review_state"], "approved");
    assert_eq!(bl["data"][0]["counts"]["sent"], 2);

    // Cancelling a broadcast under review cancels its held mail (with events), and it can't be approved after.
    sqlx::query("update tenants set review_broadcasts = true where id = $1::uuid").bind(&shop_id).execute(&h.pool).await.unwrap();
    let (_, _, b2) = web(&h, "POST", "/v1/broadcasts", Some(json!({
        "from": "news@shop.test", "subject": "Oops", "text": "x", "recipients": [{ "to": "c3@x.test" }]
    })), Some(&pat), true).await;
    let b2id = b2["id"].as_str().unwrap().to_string();
    let (_, _, cancelled) = web(&h, "DELETE", &format!("/v1/broadcasts/{b2id}"), None, Some(&pat), true).await;
    assert_eq!(cancelled["counts"]["cancelled"], 1, "{cancelled}");
    assert_eq!(web(&h, "POST", &format!("/admin/broadcasts/{b2id}/approve"), None, Some(&ops), true).await.0, StatusCode::NOT_FOUND);
    let (_, _, evs) = web(&h, "GET", "/v1/events?type=cancelled", None, Some(&pat), false).await;
    assert_eq!(evs["data"].as_array().unwrap().len(), 1);
    sqlx::query("update tenants set review_broadcasts = false where id = $1::uuid").bind(&shop_id).execute(&h.pool).await.unwrap();

    // Operator onboarding from the console: active account + owner invite.
    let (code, _, nt) = web(&h, "POST", "/admin/tenants", Some(json!({ "name": "Engage", "owner_email": "owner@engage.test", "transactional_allowed": true })), Some(&ops), true).await;
    assert_eq!(code, StatusCode::CREATED, "{nt}");
    let (_, owner, me) = web(&h, "POST", "/auth/accept", Some(json!({ "token": token_of(nt["invite_url"].as_str().unwrap()), "password": "engage owner pw" })), None, true).await;
    assert_eq!(me["tenant"]["status"], "active");
    assert_eq!(me["tenant"]["transactional_allowed"], true);
    let owner = owner.unwrap();
    let (code, _, key) = web(&h, "POST", "/v1/api-keys", None, Some(&owner), true).await;
    assert_eq!(code, StatusCode::CREATED, "owners make their own API keys: {key}");

    // --- Team: invite, accept, roles, removal.
    let (code, _, inv) = web(&h, "POST", "/v1/team", Some(json!({ "email": "dev@shop.test" })), Some(&pat), true).await;
    assert_eq!(code, StatusCode::CREATED, "{inv}");
    assert_eq!(inv["mailed"], false, "no SYSTEM_FROM: the owner shares the link");
    let (_, dev, _) = web(&h, "POST", "/auth/accept", Some(json!({ "token": token_of(inv["invite_url"].as_str().unwrap()), "password": "developer password" })), None, true).await;
    let dev = dev.unwrap();
    let (_, _, team) = web(&h, "GET", "/v1/team", None, Some(&dev), false).await;
    assert_eq!(team["data"].as_array().unwrap().len(), 2);
    assert_eq!(web(&h, "POST", "/v1/team", Some(json!({ "email": "x@shop.test" })), Some(&dev), true).await.0, StatusCode::FORBIDDEN, "members can't invite");
    let (_, _, msgs) = web(&h, "GET", "/v1/messages", None, Some(&dev), false).await;
    assert_eq!(msgs["data"].as_array().unwrap().len(), 3, "members see their account's mail only (2 sent, 1 cancelled)");
    let dev_id = inv["id"].as_str().unwrap();
    assert_eq!(web(&h, "DELETE", &format!("/v1/team/{dev_id}"), None, Some(&pat), true).await.0, StatusCode::NO_CONTENT);
    assert_eq!(web(&h, "GET", "/auth/me", None, Some(&dev), false).await.0, StatusCode::UNAUTHORIZED, "removed users lose their session");

    // --- Sign in/out, password change, lockout.
    let (code, pat2, _) = web(&h, "POST", "/auth/login", Some(json!({ "email": "PAT@shop.test", "password": "a long enough pw" })), None, true).await;
    assert_eq!(code, StatusCode::OK);
    let pat2 = pat2.unwrap();
    let (code, pat3, _) = web(&h, "POST", "/auth/password", Some(json!({ "current_password": "a long enough pw", "new_password": "an even longer pw" })), Some(&pat2), true).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(web(&h, "GET", "/auth/me", None, Some(&pat), false).await.0, StatusCode::UNAUTHORIZED, "other sessions end on password change");
    let pat3 = pat3.unwrap();
    assert_eq!(web(&h, "POST", "/auth/logout", None, Some(&pat3), true).await.0, StatusCode::OK);
    assert_eq!(web(&h, "GET", "/auth/me", None, Some(&pat3), false).await.0, StatusCode::UNAUTHORIZED);
    for _ in 0..10 {
        let (code, _, _) = web(&h, "POST", "/auth/login", Some(json!({ "email": "pat@shop.test", "password": "wrong password!" })), None, true).await;
        assert_eq!(code, StatusCode::UNAUTHORIZED);
    }
    let (code, _, _) = web(&h, "POST", "/auth/login", Some(json!({ "email": "pat@shop.test", "password": "an even longer pw" })), None, true).await;
    assert_eq!(code, StatusCode::TOO_MANY_REQUESTS, "locked out after 10 failures, even with the right password");
    let (code, _, _) = web(&h, "POST", "/auth/login", Some(json!({ "email": "nobody@x.test", "password": "whatever pw" })), None, true).await;
    assert_eq!(code, StatusCode::UNAUTHORIZED);

    // Operator pauses a tenant: it can still sign in and read, but not send.
    let (code, _, _) = web(&h, "PATCH", &format!("/admin/tenants/{}", h.tenant_id), Some(json!({ "status": "paused", "reason": "complaint spike" })), Some(&ops), true).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(h.send("p@x.test", "bulk").await.0, StatusCode::FORBIDDEN);
    assert_eq!(h.call("GET", "/v1/messages", None, None).await.0, StatusCode::OK);

    h.cleanup().await;
}
