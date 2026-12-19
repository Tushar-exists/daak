//! MCP endpoint: JSON-RPC over HTTP with an API key, tools that call the real API, and OAuth sign-in
//! (discovery, registration, consent, PKCE, single-use codes) ending in a working, named API key.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use common::{H, setup};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use smtp_iq::users;
use tower::ServiceExt;

struct Resp {
    status: StatusCode,
    location: String,
    www_auth: String,
    text: String,
}

impl Resp {
    fn json(&self) -> Value {
        serde_json::from_str(&self.text).unwrap_or(Value::Null)
    }
}

async fn raw(h: &H, method: &str, uri: &str, headers: &[(&str, &str)], body: String) -> Resp {
    let mut req = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let resp = h.app.clone().oneshot(req.body(Body::from(body)).unwrap()).await.unwrap();
    let get = |n: &str| resp.headers().get(n).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
    let (status, location, www_auth) = (resp.status(), get("location"), get("www-authenticate"));
    let text = String::from_utf8(resp.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    Resp { status, location, www_auth, text }
}

async fn rpc(h: &H, key: &str, method: &str, params: Value) -> Value {
    let auth = format!("Bearer {key}");
    let body = json!({ "jsonrpc": "2.0", "id": 7, "method": method, "params": params }).to_string();
    let r = raw(h, "POST", "/mcp", &[("authorization", &auth), ("content-type", "application/json"), ("accept", "application/json, text/event-stream")], body).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text);
    let v = r.json();
    assert_eq!(v["id"], 7);
    v
}

/// tools/call → (isError, the API's JSON reply).
async fn tool(h: &H, key: &str, name: &str, args: Value) -> (bool, Value) {
    let v = rpc(h, key, "tools/call", json!({ "name": name, "arguments": args })).await;
    let text = v["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("no content: {v}"));
    (v["result"]["isError"].as_bool().unwrap(), serde_json::from_str(text).unwrap_or(Value::String(text.into())))
}

fn query_param(url: &str, name: &str) -> Option<String> {
    let q = url.split_once('?')?.1;
    q.split('&').find_map(|kv| kv.strip_prefix(&format!("{name}="))).map(|v| {
        // Values here are ours: alphanumerics, or %-escapes of ASCII.
        let mut out = String::new();
        let b = v.as_bytes();
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'%' {
                out.push(u8::from_str_radix(&v[i + 1..i + 3], 16).unwrap() as char);
                i += 3;
            } else {
                out.push(b[i] as char);
                i += 1;
            }
        }
        out
    })
}

fn form(pairs: &[(&str, &str)]) -> String {
    let enc = |s: &str| s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect::<String>();
    pairs.iter().map(|(k, v)| format!("{k}={}", enc(v))).collect::<Vec<_>>().join("&")
}

#[tokio::test]
async fn mcp_tools_and_oauth() {
    let Some(h) = setup().await else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    let key = h.key.clone();

    // --- No credential: 401 that points at OAuth discovery.
    let r = raw(&h, "POST", "/mcp", &[("content-type", "application/json")], json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" }).to_string()).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert!(r.www_auth.contains("resource_metadata=\"https://smtpiq.test/.well-known/oauth-protected-resource\""), "{}", r.www_auth);
    let r = raw(&h, "POST", "/mcp", &[("authorization", "Bearer sq_wrong")], "{}".into()).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert_eq!(raw(&h, "GET", "/mcp", &[("authorization", &format!("Bearer {key}"))], String::new()).await.status, StatusCode::METHOD_NOT_ALLOWED);

    // --- Handshake.
    let init = rpc(&h, &key, "initialize", json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "t", "version": "1" } })).await;
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(init["result"]["serverInfo"]["name"], "daak");
    let unknown_version = rpc(&h, &key, "initialize", json!({ "protocolVersion": "1999-01-01" })).await;
    assert_eq!(unknown_version["result"]["protocolVersion"], "2025-11-25");
    let auth = format!("Bearer {key}");
    let note = raw(&h, "POST", "/mcp", &[("authorization", &auth)], json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string()).await;
    assert_eq!(note.status, StatusCode::ACCEPTED);
    assert_eq!(rpc(&h, &key, "ping", json!({})).await["result"], json!({}));
    assert_eq!(rpc(&h, &key, "nope/nothing", json!({})).await["error"]["code"], -32601);

    let tools = rpc(&h, &key, "tools/list", json!({})).await["result"]["tools"].as_array().unwrap().clone();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    for n in ["send_email", "send_batch", "send_broadcast", "get_message", "list_messages", "get_stats", "list_domains", "add_suppression"] {
        assert!(names.contains(&n), "{n} missing from {names:?}");
    }
    assert!(!names.iter().any(|n| n.contains("key") || n.contains("webhook") || n.contains("team")), "no credential or team tools");
    let get_message = tools.iter().find(|t| t["name"] == "get_message").unwrap();
    assert_eq!(get_message["annotations"]["readOnlyHint"], true);
    assert_eq!(get_message["inputSchema"]["required"], json!(["id"]));

    // --- Tools call the real API.
    let (err, me) = tool(&h, &key, "get_account", json!({})).await;
    assert!(!err);
    assert_eq!(me["name"], "acme");

    let send = json!({ "from": "Acme <hi@example.test>", "to": "ana@dest.test", "subject": "Hello {{name}}", "text": "Hi {{name}}",
                       "vars": { "name": "Ana" }, "idempotency_key": "mcp-1" });
    let (err, sent) = tool(&h, &key, "send_email", send.clone()).await;
    assert!(!err, "{sent}");
    let id = sent["messages"][0]["id"].as_str().unwrap_or_else(|| panic!("{sent}")).to_string();
    let (_, again) = tool(&h, &key, "send_email", send).await;
    assert_eq!(again["messages"][0]["id"], id.as_str(), "idempotency key reaches the API");
    h.drain().await;
    assert_eq!(h.received(), 1);
    let (err, msg) = tool(&h, &key, "get_message", json!({ "id": id })).await;
    assert!(!err);
    assert_eq!(msg["state"], "sent", "{msg}");

    let (err, refused) = tool(&h, &key, "send_email", json!({ "from": "x@unknown.test", "to": "a@dest.test", "subject": "s", "text": "t" })).await;
    assert!(err, "API errors come back as tool errors");
    assert!(refused["error"].as_str().unwrap().contains("not set up"), "{refused}");
    let (err, missing) = tool(&h, &key, "get_message", json!({})).await;
    assert!(err && missing.as_str().unwrap().contains("`id` is required"));
    assert_eq!(rpc(&h, &key, "tools/call", json!({ "name": "drop_tables" })).await["error"]["code"], -32602);

    // Path params are encoded; GET args become the query string.
    let (err, _) = tool(&h, &key, "add_suppression", json!({ "email": "a+b@dest.test", "reason": "unsubscribe" })).await;
    assert!(!err);
    let (err, s) = tool(&h, &key, "check_suppression", json!({ "email": "a+b@dest.test" })).await;
    assert!(!err, "{s}");
    let (err, list) = tool(&h, &key, "list_messages", json!({ "to": "ana@dest.test", "limit": 5 })).await;
    assert!(!err);
    assert_eq!(list["data"].as_array().unwrap().len(), 1, "{list}");

    // --- OAuth discovery.
    let meta = raw(&h, "GET", "/.well-known/oauth-protected-resource", &[], String::new()).await.json();
    assert_eq!(meta["resource"], "https://smtpiq.test/mcp");
    let asm = raw(&h, "GET", "/.well-known/oauth-authorization-server", &[], String::new()).await.json();
    assert_eq!(asm["code_challenge_methods_supported"], json!(["S256"]));
    assert_eq!(asm["registration_endpoint"], "https://smtpiq.test/oauth/register");

    // --- Registration.
    let bad = raw(&h, "POST", "/oauth/register", &[("content-type", "application/json")], json!({ "redirect_uris": ["http://evil.test/cb"] }).to_string()).await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    assert_eq!(bad.json()["error"], "invalid_redirect_uri");
    let cb = "https://app.test/callback";
    let reg = raw(&h, "POST", "/oauth/register", &[("content-type", "application/json")], json!({ "redirect_uris": [cb], "client_name": "Test <app>" }).to_string()).await;
    assert_eq!(reg.status, StatusCode::CREATED, "{}", reg.text);
    let client_id = reg.json()["client_id"].as_str().unwrap().to_string();

    let verifier = "v".repeat(20) + "erifier-0123456789-abcdefghijklmnop";
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let authorize_q = form(&[("response_type", "code"), ("client_id", &client_id), ("redirect_uri", cb), ("code_challenge", &challenge),
                             ("code_challenge_method", "S256"), ("state", "st4te"), ("resource", "https://smtpiq.test/mcp")]);

    // Signed out: off to the dashboard login, coming back here after.
    let r = raw(&h, "GET", &format!("/oauth/authorize?{authorize_q}"), &[], String::new()).await;
    assert!(r.status.is_redirection());
    assert!(r.location.starts_with("/login?next=%2Foauth%2Fauthorize%3F"), "{}", r.location);

    // A member of the tenant signs in.
    let link = users::create_user(&h.pool, &h.worker.cfg, "dev@acme.test", Some(h.tenant_id), false).await.unwrap();
    let token = link.split("token=").nth(1).unwrap();
    let acc = raw(&h, "POST", "/auth/accept", &[("content-type", "application/json"), ("x-smtpiq-csrf", "1")],
                  json!({ "token": token, "password": "a long enough password" }).to_string()).await;
    assert_eq!(acc.status, StatusCode::OK, "{}", acc.text);
    let set = acc_cookie(&h, token).await;
    let cookie = format!("sq_session={set}");

    // Tampered client id or unregistered redirect: an error page, never a redirect.
    let tampered = authorize_q.replace(&client_id[..10], "eyJuIjoiWCIs");
    let r = raw(&h, "GET", &format!("/oauth/authorize?{tampered}"), &[("cookie", &cookie)], String::new()).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    let other_cb = authorize_q.replace("app.test", "evil.test");
    let r = raw(&h, "GET", &format!("/oauth/authorize?{other_cb}"), &[("cookie", &cookie)], String::new()).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.location.is_empty());
    // No PKCE: back to the client with an error.
    let no_pkce = authorize_q.replace("S256", "plain");
    let r = raw(&h, "GET", &format!("/oauth/authorize?{no_pkce}"), &[("cookie", &cookie)], String::new()).await;
    assert!(r.location.starts_with("https://app.test/callback?error=invalid_request"), "{}", r.location);

    // Consent page: escaped client name, account, return host.
    let page = raw(&h, "GET", &format!("/oauth/authorize?{authorize_q}"), &[("cookie", &cookie)], String::new()).await;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page.text.contains("Connect Test &lt;app&gt; to Daak") && page.text.contains("<b>acme</b>") && page.text.contains("<b>app.test</b>"), "{}", page.text);
    assert!(!page.text.contains("<app>"));

    let post = |decision: &'static str, origin: &'static str| {
        let body = format!("{authorize_q}&decision={decision}");
        let cookie = cookie.clone();
        let h = &h;
        async move {
            raw(h, "POST", "/oauth/authorize", &[("cookie", &cookie), ("origin", origin), ("content-type", "application/x-www-form-urlencoded")], body).await
        }
    };
    assert_eq!(post("allow", "https://evil.test").await.status, StatusCode::FORBIDDEN, "cross-site post refused");
    let denied = post("deny", "https://smtpiq.test").await;
    assert!(denied.location.starts_with("https://app.test/callback?error=access_denied&state=st4te"), "{}", denied.location);

    let exchange = |code: String, verifier: String| {
        let body = form(&[("grant_type", "authorization_code"), ("code", &code), ("redirect_uri", cb), ("client_id", &client_id), ("code_verifier", &verifier)]);
        let h = &h;
        async move { raw(h, "POST", "/oauth/token", &[("content-type", "application/x-www-form-urlencoded")], body).await }
    };

    // A wrong verifier burns the code.
    let allowed = post("allow", "https://smtpiq.test").await;
    assert_eq!(query_param(&allowed.location, "state").as_deref(), Some("st4te"));
    assert_eq!(query_param(&allowed.location, "iss").as_deref(), Some("https://smtpiq.test"));
    let code = query_param(&allowed.location, "code").unwrap();
    let wrong = exchange(code.clone(), "w".repeat(50)).await;
    assert_eq!(wrong.json()["error"], "invalid_grant");
    assert_eq!(exchange(code, verifier.clone()).await.json()["error"], "invalid_grant", "codes are single use");

    // The real thing: a named API key that works on /mcp and the API.
    let code = query_param(&post("allow", "https://smtpiq.test").await.location, "code").unwrap();
    let tok = exchange(code.clone(), verifier.clone()).await;
    assert_eq!(tok.status, StatusCode::OK, "{}", tok.text);
    let access = tok.json()["access_token"].as_str().unwrap().to_string();
    assert_eq!(exchange(code, verifier).await.json()["error"], "invalid_grant", "replay refused");
    let (err, me) = tool(&h, &access, "get_account", json!({})).await;
    assert!(!err && me["name"] == "acme");
    let (_, keys) = h.call("GET", "/v1/api-keys", None, None).await;
    assert!(keys["data"].as_array().unwrap().iter().any(|k| k["name"] == "Test <app> (MCP)"), "{keys}");

    h.cleanup().await;
}

/// Signs in with the password set at accept and returns the session token.
async fn acc_cookie(h: &H, _token: &str) -> String {
    let resp = h
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/auth/login")
                .header("content-type", "application/json")
                .header("x-smtpiq-csrf", "1")
                .body(Body::from(json!({ "email": "dev@acme.test", "password": "a long enough password" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let set = resp.headers().get("set-cookie").unwrap().to_str().unwrap();
    set.strip_prefix("sq_session=").unwrap().split(';').next().unwrap().to_string()
}
