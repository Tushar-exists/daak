//! Account API: /v1/me, API keys, suppressions, domains.

mod common;

use axum::http::StatusCode;
use common::{H, clone_h, setup};
use serde_json::json;

#[tokio::test]
async fn account_api() {
    let Some(h) = setup().await else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };

    let (code, me) = h.call("GET", "/v1/me", None, None).await;
    assert_eq!(code, StatusCode::OK);
    assert_eq!(me["name"], "acme");
    assert_eq!(me["pool"], "probation");

    // API keys: a new key works, a revoked key stops working.
    let (code, k) = h.call("POST", "/v1/api-keys", None, None).await;
    assert_eq!(code, StatusCode::CREATED);
    let h2 = H { key: k["key"].as_str().unwrap().to_string(), ..clone_h(&h) };
    assert_eq!(h2.call("GET", "/v1/me", None, None).await.0, StatusCode::OK);
    let (_, l) = h.call("GET", "/v1/api-keys", None, None).await;
    assert_eq!(l["data"].as_array().unwrap().len(), 2);
    assert!(l.to_string().find(k["key"].as_str().unwrap()).is_none(), "keys are never listed");
    let path = format!("/v1/api-keys/{}", k["id"].as_str().unwrap());
    assert_eq!(h.call("DELETE", &path, None, None).await.0, StatusCode::NO_CONTENT);
    assert_eq!(h2.call("GET", "/v1/me", None, None).await.0, StatusCode::UNAUTHORIZED);

    // Suppressions: tenant entries are listed and removable; global hard bounces are visible per address only.
    assert_eq!(h.call("POST", "/v1/suppressions", Some(json!({ "email": "Opt@Out.test", "scope": "bulk" })), None).await.0, StatusCode::NO_CONTENT);
    assert_eq!(h.call("POST", "/v1/suppressions", Some(json!({ "email": "x", })), None).await.0, StatusCode::UNPROCESSABLE_ENTITY);
    sqlx::query("insert into suppressions (tenant_id, email, reason, scope) values (null, 'dead@x.test', 'hard_bounce', 'all')")
        .execute(&h.pool)
        .await
        .unwrap();
    let (_, l) = h.call("GET", "/v1/suppressions", None, None).await;
    assert_eq!(l["data"].as_array().unwrap().len(), 1, "global entries are not listed in bulk");
    assert_eq!(l["data"][0]["email"], "opt@out.test");
    let (_, g) = h.call("GET", "/v1/suppressions/dead@x.test", None, None).await;
    assert_eq!((g["suppressed"].clone(), g["entries"][0]["global"].clone()), (json!(true), json!(true)));
    let (_, b) = h.call("POST", "/v1/messages", Some(json!({ "from": "a@example.test", "to": "opt@out.test", "subject": "S", "text": "t" })), None).await;
    assert_eq!(b["state"], "dropped");
    assert_eq!(h.call("DELETE", "/v1/suppressions/opt@out.test", None, None).await.0, StatusCode::NO_CONTENT);
    assert_eq!(h.call("DELETE", "/v1/suppressions/dead@x.test", None, None).await.0, StatusCode::CONFLICT);

    // Domains: records to publish, DNS verification (nothing published for .test, so all checks fail), delete rules.
    let (code, d) = h.call("POST", "/v1/domains", Some(json!({ "name": "Mail.Newco.test." })), None).await;
    assert_eq!(code, StatusCode::CREATED, "{d}");
    assert_eq!(d["name"], "mail.newco.test");
    assert_eq!(d["verified"], false);
    let purposes: Vec<&str> = d["records"].as_array().unwrap().iter().map(|r| r["purpose"].as_str().unwrap()).collect();
    assert_eq!(purposes, ["dkim", "return_path", "return_path_spf", "dmarc"]);
    assert_eq!(d["records"][1]["host"], "bounce.mail.newco.test");
    let id = d["id"].as_str().unwrap().to_string();
    let (code, v) = h.call("POST", &format!("/v1/domains/{id}/verify"), None, None).await;
    assert_eq!(code, StatusCode::OK, "{v}");
    assert_eq!(v["checks"], json!({ "dkim": false, "return_path_mx": false, "return_path_spf": false, "dmarc": false }));
    assert_eq!(h.call("POST", "/v1/domains", Some(json!({ "name": "mail.newco.test" })), None).await.0, StatusCode::CONFLICT);
    assert_eq!(h.call("POST", "/v1/domains", Some(json!({ "name": "not a domain" })), None).await.0, StatusCode::UNPROCESSABLE_ENTITY);
    let (_, l) = h.call("GET", "/v1/domains", None, None).await;
    assert_eq!(l["data"].as_array().unwrap().len(), 2);
    assert_eq!(h.call("DELETE", &format!("/v1/domains/{id}"), None, None).await.0, StatusCode::NO_CONTENT);
    let used = l["data"].as_array().unwrap().iter().find(|d| d["name"] == "example.test").unwrap()["id"].as_str().unwrap().to_string();
    assert_eq!(h.call("DELETE", &format!("/v1/domains/{used}"), None, None).await.0, StatusCode::CONFLICT);

    // Another tenant can't see or touch this tenant's domain.
    let other = h.other_tenant("beta", "beta.test").await;
    assert_eq!(other.call("GET", &format!("/v1/domains/{used}"), None, None).await.0, StatusCode::NOT_FOUND);

    h.cleanup().await;
}
