//! The sending API's message features: display names, cc/bcc, Reply-To, custom headers, attachments,
//! stored templates, batch sends, and DKIM that still verifies over all of it.

mod common;

use axum::http::StatusCode;
use common::{dkim_pass, setup};
use serde_json::json;

fn mime(h: &common::H, rcpt: &str) -> String {
    let got = h.sink.received.lock().unwrap();
    let r = got.iter().find(|r| r.rcpt == rcpt).unwrap_or_else(|| panic!("nothing delivered to {rcpt}"));
    String::from_utf8_lossy(&r.data).into_owned()
}

#[tokio::test]
async fn message_features() {
    let Some(h) = setup().await else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    let key = h.dkim_key("example.test").await;

    // cc/bcc: one row per envelope recipient, headers show To/Cc but never Bcc.
    let (code, body) = h
        .call("POST", "/v1/messages", Some(json!({
            "from": "Acme Billing <billing@example.test>",
            "to": ["Ann Lee <ann@x.test>", "bo@x.test"],
            "cc": ["cy@x.test"],
            "bcc": ["dee@x.test", "ANN@x.test"],
            "reply_to": "Support <help@example.test>",
            "subject": "Your invoice",
            "text": "See attached.",
            "html": "<p>See attached. <img src=\"cid:logo\"></p>",
            "headers": { "X-Campaign": "q1", "X-Note": "naïve café" },
            "attachments": [
                { "filename": "invoice.pdf", "content": "JVBERi0xLjQKJcfsj6IK" },
                { "filename": "logo.png", "content": "iVBORw0KGgo=", "content_id": "logo" }
            ],
            "lane": "transactional"
        })), None)
        .await;
    assert_eq!(code, StatusCode::ACCEPTED, "{body}");
    assert_eq!(body["messages"].as_array().unwrap().len(), 4, "duplicate ANN@ collapses: {body}");
    assert_eq!(body["lane"], "transactional", "{body}");
    h.drain().await;
    assert_eq!(h.received(), 4);
    let m = mime(&h, "dee@x.test");
    assert!(m.contains("From: \"Acme Billing\" <billing@example.test>") || m.contains("From: Acme Billing <billing@example.test>"), "{m}");
    assert!(m.contains("Ann Lee") && m.contains("<bo@x.test>") || m.contains("bo@x.test"));
    assert!(m.contains("Cc: <cy@x.test>") || m.contains("Cc: cy@x.test"), "{m}");
    assert!(!m.to_ascii_lowercase().contains("dee@x.test\r\n") && !m.contains("Bcc:"), "Bcc never appears in headers");
    assert!(m.contains("Reply-To: \"Support\" <help@example.test>") || m.contains("Reply-To: Support <help@example.test>"), "{m}");
    assert!(m.contains("X-Campaign: q1"));
    assert!(m.contains("X-Note: =?utf-8?"), "non-ASCII header is encoded: {m}");
    assert!(m.contains("filename=\"invoice.pdf\"") && m.contains("application/pdf"));
    assert!(m.contains("Content-ID: <logo>"));
    assert!(!m.contains("\nList-Unsubscribe:"), "transactional mail carries no unsubscribe header: {m}");
    assert!(dkim_pass(m.as_bytes(), std::slice::from_ref(&key)).await, "DKIM verifies over the full MIME");
    let left: Option<serde_json::Value> = sqlx::query_scalar("select attachments from messages where rcpt = 'dee@x.test'")
        .fetch_one(&h.pool)
        .await
        .unwrap();
    assert!(left.is_none(), "attachments are deleted once final");
    h.sink.received.lock().unwrap().clear();

    // A tenant's own List-Unsubscribe wins over ours on bulk mail.
    let (code, _) = h
        .call("POST", "/v1/messages", Some(json!({
            "from": "news@example.test", "to": "own@x.test", "subject": "S", "text": "t",
            "headers": { "List-Unsubscribe": "<https://acme.test/u/1>", "List-Unsubscribe-Post": "List-Unsubscribe=One-Click" }
        })), None)
        .await;
    assert_eq!(code, StatusCode::ACCEPTED);
    h.drain().await;
    let m = mime(&h, "own@x.test");
    assert_eq!(m.matches("\nList-Unsubscribe:").count(), 1, "{m}");
    assert!(m.contains("<https://acme.test/u/1>"));
    assert!(dkim_pass(m.as_bytes(), std::slice::from_ref(&key)).await);

    // {{unsubscribe_url}} becomes the recipient's one-click link (also in bulk mail without vars).
    let (code, _) = h
        .call("POST", "/v1/messages", Some(json!({ "from": "news@example.test", "to": "unsub@x.test", "subject": "S",
            "text": "Leave: {{unsubscribe_url}}", "html": "<a href=\"{{unsubscribe_url}}\">leave</a>", "track": { "clicks": true } })), None)
        .await;
    assert_eq!(code, StatusCode::ACCEPTED);
    h.drain().await;
    let m = mime(&h, "unsub@x.test");
    assert!(m.contains("Leave: https://smtpiq.test/u/"), "{m}");
    assert!(m.contains("href=3D\"https://smtpiq.test/u/") || m.contains("href=\"https://smtpiq.test/u/"), "unsubscribe link isn't click-tracked: {m}");

    // Framework rejections still answer JSON.
    let (code, body) = h.call("GET", "/v1/messages/not-a-uuid", None, None).await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    assert!(body["error"].is_string(), "{body}");

    // Validation at the trust boundary.
    for (bad, why) in [
        (json!({ "from": "a@example.test", "to": "b@x.test", "subject": "S", "text": "t", "headers": { "Bcc": "evil@x.test" } }), "reserved header"),
        (json!({ "from": "a@example.test", "to": "b@x.test", "subject": "S", "text": "t", "headers": { "X-A": "a\r\nBcc: e@x" } }), "header injection"),
        (json!({ "from": "a@example.test", "to": "b@x.test", "subject": "S", "text": "t", "attachments": [{ "filename": "a", "content": "%%%" }] }), "bad base64"),
        (json!({ "from": "a@example.test", "to": "Bad\r\nBcc: <b@x.test>", "subject": "S", "text": "t" }), "address injection"),
        (json!({ "from": "a@example.test", "to": [], "subject": "S", "text": "t" }), "no recipients"),
        (json!({ "from": "Name <a@notmine.test>", "to": "b@x.test", "subject": "S", "text": "t" }), "foreign from domain"),
    ] {
        let (code, body) = h.call("POST", "/v1/messages", Some(bad), None).await;
        assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY, "{why}: {body}");
    }
    let many: Vec<String> = (0..51).map(|i| format!("r{i}@x.test")).collect();
    let (code, _) = h.call("POST", "/v1/messages", Some(json!({ "from": "a@example.test", "to": many, "subject": "S", "text": "t" })), None).await;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY, "51 envelope recipients");

    // Templates: CRUD, preview, send by template_id (content copied at intake).
    let (code, t) = h
        .call("POST", "/v1/templates", Some(json!({
            "name": "welcome", "subject": "Hi {{name}}", "text": "Hello {{name}}, code {{code}}", "html": "<b>{{name}}</b>"
        })), None)
        .await;
    assert_eq!(code, StatusCode::CREATED, "{t}");
    let tid = t["id"].as_str().unwrap().to_string();
    let (code, _) = h.call("POST", "/v1/templates", Some(json!({ "name": "welcome", "subject": "x", "text": "y" })), None).await;
    assert_eq!(code, StatusCode::CONFLICT);
    let (_, p) = h.call("POST", &format!("/v1/templates/{tid}/preview"), Some(json!({ "vars": { "name": "<Ann>", "code": 42 } })), None).await;
    assert_eq!(p["subject"], "Hi <Ann>");
    assert_eq!(p["html"], "<b>&lt;Ann&gt;</b>");
    let (code, body) = h
        .call("POST", "/v1/messages", Some(json!({ "from": "a@example.test", "to": "t1@x.test", "template_id": tid, "vars": { "name": "Tia", "code": 7 } })), None)
        .await;
    assert_eq!(code, StatusCode::ACCEPTED, "{body}");
    h.call("PUT", &format!("/v1/templates/{tid}"), Some(json!({ "name": "welcome", "subject": "Changed", "text": "changed" })), None).await;
    h.drain().await;
    let m = mime(&h, "t1@x.test");
    assert!(m.contains("Subject: Hi Tia") && m.contains("Hello Tia, code 7"), "sent the template as it was at intake: {m}");
    let (code, _) = h
        .call("POST", "/v1/messages", Some(json!({ "from": "a@example.test", "to": "t2@x.test", "template_id": tid, "subject": "x" })), None)
        .await;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY, "template_id excludes subject/text/html");
    let (_, list) = h.call("GET", "/v1/templates", None, None).await;
    assert_eq!(list["data"].as_array().unwrap().len(), 1);
    assert_eq!(h.call("DELETE", &format!("/v1/templates/{tid}"), None, None).await.0, StatusCode::NO_CONTENT);
    assert_eq!(h.call("GET", &format!("/v1/templates/{tid}"), None, None).await.0, StatusCode::NOT_FOUND);

    // Batch: different messages in one call, all-or-nothing validation, idempotent replay.
    let batch = json!({ "messages": [
        { "from": "a@example.test", "to": "b1@x.test", "subject": "One", "text": "1" },
        { "from": "a@example.test", "to": ["b2@x.test", "b3@x.test"], "subject": "Two {{n}}", "text": "2", "vars": { "n": "!" } }
    ]});
    let (code, b1) = h.call("POST", "/v1/messages/batch", Some(batch.clone()), Some("batch-1")).await;
    assert_eq!(code, StatusCode::ACCEPTED, "{b1}");
    let data = b1["data"].as_array().unwrap();
    assert_eq!(data.len(), 3);
    assert_eq!(data.iter().map(|d| d["index"].as_u64().unwrap()).collect::<Vec<_>>(), vec![0, 1, 1]);
    let (code, b2) = h.call("POST", "/v1/messages/batch", Some(batch), Some("batch-1")).await;
    assert_eq!(code, StatusCode::OK);
    let ids = |b: &serde_json::Value| b["data"].as_array().unwrap().iter().map(|d| (d["index"].clone(), d["id"].clone())).collect::<Vec<_>>();
    assert_eq!(ids(&b1), ids(&b2), "replay returns the same messages");
    let (code, body) = h
        .call("POST", "/v1/messages/batch", Some(json!({ "messages": [
            { "from": "a@example.test", "to": "ok@x.test", "subject": "S", "text": "t" },
            { "from": "a@example.test", "to": "nope", "subject": "S", "text": "t" }
        ]})), None)
        .await;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(body["error"].as_str().unwrap().starts_with("messages[1]"), "{body}");
    let n: i64 = sqlx::query_scalar("select count(*) from messages where rcpt = 'ok@x.test'").fetch_one(&h.pool).await.unwrap();
    assert_eq!(n, 0, "a bad entry rejects the whole batch");
    h.drain().await;
    assert!(mime(&h, "b3@x.test").contains("Subject: Two !"));

    // Broadcast: names in recipients become the To header; attachments and headers shared.
    let (code, b) = h
        .call("POST", "/v1/broadcasts", Some(json!({
            "from": "News <news@example.test>", "subject": "Hello {{first}}", "text": "Hi {{first}}",
            "headers": { "X-Campaign": "launch" },
            "attachments": [{ "filename": "a.txt", "content": "aGk=" }],
            "recipients": [{ "to": "Zed Q <zed@x.test>", "vars": { "first": "Zed" } }, { "to": "yo@x.test" }]
        })), None)
        .await;
    assert_eq!(code, StatusCode::ACCEPTED, "{b}");
    h.drain().await;
    let m = mime(&h, "zed@x.test");
    assert!(m.contains("Zed Q") && m.contains("Subject: Hello Zed") && m.contains("X-Campaign: launch") && m.contains("a.txt"), "{m}");
    assert!(m.contains("List-Unsubscribe-Post"));
    assert!(dkim_pass(m.as_bytes(), &[key]).await);
    assert!(mime(&h, "yo@x.test").contains("To: <yo@x.test>") || mime(&h, "yo@x.test").contains("To: yo@x.test"));

    h.cleanup().await;
}
