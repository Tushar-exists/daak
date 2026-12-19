//! Open and click tracking end to end: rewritten links in the delivered mail, events, redirects.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::setup;
use serde_json::json;
use tower::ServiceExt;

/// Undo quoted-printable soft breaks and the escapes that matter for finding URLs.
fn qp(s: &str) -> String {
    s.replace("=\r\n", "").replace("=3D", "=").replace("=26", "&")
}

#[tokio::test]
async fn opens_and_clicks() {
    let Some(h) = setup().await else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    let html = r#"<html><body><p>Hi</p><a href="https://shop.test/sale?a=1">Sale</a></body></html>"#;
    let req = json!({ "from": "news@example.test", "to": "t@x.test", "subject": "S", "html": html,
                      "track": { "opens": true, "clicks": true } });
    let (_, m) = h.call("POST", "/v1/messages", Some(req), None).await;
    let plain = json!({ "from": "news@example.test", "to": "u@x.test", "subject": "S", "html": html });
    h.call("POST", "/v1/messages", Some(plain), None).await;
    h.drain().await;

    let got = h.sink.received.lock().unwrap().clone();
    let tracked = qp(&String::from_utf8_lossy(&got.iter().find(|r| r.rcpt == "t@x.test").unwrap().data));
    let untracked = qp(&String::from_utf8_lossy(&got.iter().find(|r| r.rcpt == "u@x.test").unwrap().data));
    assert!(untracked.contains("https://shop.test/sale?a=1") && !untracked.contains("/o/"), "tracking is opt-in");
    assert!(!tracked.contains("href=\"https://shop.test"), "link rewritten");
    let path_of = |marker: &str| {
        let start = tracked.find(marker).unwrap_or_else(|| panic!("{marker} missing in {tracked}"));
        let rest = &tracked[start + "https://smtpiq.test".len()..];
        rest[..rest.find('"').unwrap()].to_string()
    };
    let click = path_of("https://smtpiq.test/c/");
    let pixel = path_of("https://smtpiq.test/o/");

    let get = |uri: String| {
        let app = h.app.clone();
        async move { app.oneshot(Request::get(uri).header("user-agent", "TestMail/1").body(Body::empty()).unwrap()).await.unwrap() }
    };
    assert_eq!(get(pixel.clone()).await.status(), StatusCode::OK);
    assert_eq!(get(pixel).await.status(), StatusCode::OK);
    let resp = get(click.clone()).await;
    assert_eq!(resp.status(), StatusCode::FOUND);
    assert_eq!(resp.headers()["location"], "https://shop.test/sale?a=1");
    assert_eq!(get(format!("{click}x")).await.status(), StatusCode::NOT_FOUND, "tampered link refused, no open redirect");

    let counts: Vec<(String, i64)> = sqlx::query_as(
        "select type, count(*) from events where message_id = $1::uuid and type in ('opened', 'clicked') group by type order by type",
    )
    .bind(m["id"].as_str().unwrap())
    .fetch_all(&h.pool)
    .await
    .unwrap();
    assert_eq!(counts, vec![("clicked".to_string(), 1), ("opened".to_string(), 1)], "first open only; every click");

    // Tracking host: must sit under the domain; once verified, links and List-Unsubscribe use it,
    // and Caddy's on-demand TLS ask says yes only for it.
    let dom_id: String = sqlx::query_scalar("select id::text from domains where name = 'example.test'").fetch_one(&h.pool).await.unwrap();
    let (code, _) = h.call("PATCH", &format!("/v1/domains/{dom_id}"), Some(json!({ "tracking_host": "links.other.test" })), None).await;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
    let (code, d) = h.call("PATCH", &format!("/v1/domains/{dom_id}"), Some(json!({ "tracking_host": "Links.Example.test" })), None).await;
    assert_eq!(code, StatusCode::OK, "{d}");
    assert_eq!(d["tracking_host"], "links.example.test");
    assert_eq!(d["tracking_verified"], false, "no DNS for .test");
    assert!(d["records"].as_array().unwrap().iter().any(|r| r["purpose"] == "tracking" && r["value"] == "smtpiq.test"));
    let ask = |host: &str| {
        let app = h.app.clone();
        let uri = format!("/internal/tls-ask?domain={host}");
        async move { app.oneshot(Request::get(uri).body(Body::empty()).unwrap()).await.unwrap().status() }
    };
    assert_eq!(ask("links.example.test").await, StatusCode::NOT_FOUND, "unverified: no certificate");
    assert_eq!(ask("smtpiq.test").await, StatusCode::OK);
    sqlx::query("update domains set tracking_verified_at = now() where name = 'example.test'").execute(&h.pool).await.unwrap();
    assert_eq!(ask("links.example.test").await, StatusCode::OK);
    assert_eq!(ask("random.example").await, StatusCode::NOT_FOUND);
    let (_, m2) = h
        .call("POST", "/v1/messages", Some(json!({ "from": "news@example.test", "to": "t2@x.test", "subject": "S",
            "html": "<a href=\"https://shop.test/\">go</a>", "track": { "opens": true, "clicks": true } })), None)
        .await;
    h.drain().await;
    let raw = h.sink.received.lock().unwrap().iter().find(|r| r.rcpt == "t2@x.test").map(|r| String::from_utf8_lossy(&r.data).into_owned()).unwrap();
    let unfolded = raw.replace("=\r\n", "");
    assert!(unfolded.contains("https://links.example.test/c/") && unfolded.contains("https://links.example.test/o/"), "{unfolded}");
    assert!(raw.contains("List-Unsubscribe: <https://links.example.test/u/"), "{raw}");
    let _ = m2;

    h.cleanup().await;
}
