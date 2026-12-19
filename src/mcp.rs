//! MCP server at /mcp: AI clients (Claude, ChatGPT, Cursor, VS Code...) send mail and read activity.
//! Streamable HTTP, stateless, plain JSON replies. Every tool is a call into the /v1 API with the caller's
//! own credential, so auth, quotas, rate limits, validation and idempotency are exactly the API's.
//!
//! Clients that can hold an API key send it as `Authorization: Bearer`. Clients that can't (claude.ai,
//! ChatGPT connectors) sign in with OAuth 2.1: discovery (RFC 9728/8414), dynamic client registration
//! (RFC 7591, stateless signed client ids), authorization code + PKCE S256 against the dashboard session.
//! The access token is an ordinary API key named after the client, revocable on the API keys page.

use std::sync::LazyLock;

use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Form, Query, State};
use axum::http::{HeaderMap, HeaderValue, Method, Request, StatusCode, Uri, header};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64URL;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tower::ServiceExt;
use uuid::Uuid;

use crate::api::{AppState, tenant_by_key};
use crate::{Config, constant_time_eq, new_api_key, users};

const PROTOCOL_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const CODE_MINUTES: i32 = 5;

#[derive(Clone)]
struct Mcp {
    state: AppState,
    /// The /v1 API every tool calls into.
    api: Router,
}

pub fn routes(state: AppState, api: Router) -> Router {
    Router::new()
        .route("/mcp", post(handle).get(no_stream).delete(no_stream))
        .route("/.well-known/oauth-protected-resource", get(resource_metadata))
        .route("/.well-known/oauth-protected-resource/mcp", get(resource_metadata))
        .route("/.well-known/oauth-authorization-server", get(server_metadata))
        .route("/oauth/register", post(register))
        .route("/oauth/authorize", get(authorize_page).post(authorize))
        .route("/oauth/token", post(token))
        .layer(DefaultBodyLimit::max(16 << 20))
        .with_state(Mcp { state, api })
}

// ---------- MCP over HTTP ----------

/// No server-initiated stream and no sessions: GET and DELETE are 405, as the transport allows.
async fn no_stream() -> StatusCode {
    StatusCode::METHOD_NOT_ALLOWED
}

async fn handle(State(m): State<Mcp>, headers: HeaderMap, body: Bytes) -> Response {
    let cfg = &m.state.cfg;
    let key = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.get(..7).filter(|p| p.eq_ignore_ascii_case("bearer ")).map(|_| v[7..].trim()))
        .unwrap_or_default();
    match tenant_by_key(&m.state.pool, key).await {
        Ok(_) => {}
        Err(e) if e.0 == StatusCode::UNAUTHORIZED => return challenge(cfg),
        Err(e) => return e.into_response(),
    }
    let auth = HeaderValue::from_str(&format!("Bearer {key}")).expect("key was a header value");

    let Ok(msg) = serde_json::from_slice::<Value>(&body) else { return rpc_error(Value::Null, -32700, "parse error") };
    if msg.is_array() {
        return rpc_error(Value::Null, -32600, "batched requests are not supported");
    }
    // Notifications (no id) and replies to us (no method) need no answer.
    let (Some(id), Some(method)) = (msg.get("id").cloned(), msg.get("method").and_then(Value::as_str)) else {
        return StatusCode::ACCEPTED.into_response();
    };
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    let result = match method {
        "initialize" => Ok(initialize(&params)),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": TOOLS.iter().map(Tool::describe).collect::<Vec<_>>() })),
        "tools/call" => call_tool(&m, auth, &params).await,
        _ => Err((-32601, format!("method not found: {method}"))),
    };
    match result {
        Ok(r) => Json(json!({ "jsonrpc": "2.0", "id": id, "result": r })).into_response(),
        Err((code, message)) => rpc_error(id, code, &message),
    }
}

fn rpc_error(id: Value, code: i64, message: &str) -> Response {
    Json(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })).into_response()
}

/// 401 that points OAuth-capable clients at our sign-in.
fn challenge(cfg: &Config) -> Response {
    let mut resp = (StatusCode::UNAUTHORIZED, Json(json!({ "error": "missing or invalid API key" }))).into_response();
    let v = format!("Bearer resource_metadata=\"{}/.well-known/oauth-protected-resource\"", cfg.public_base_url);
    resp.headers_mut().insert(header::WWW_AUTHENTICATE, HeaderValue::from_str(&v).expect("ascii base url"));
    resp
}

fn initialize(params: &Value) -> Value {
    let asked = params["protocolVersion"].as_str().unwrap_or_default();
    let version = PROTOCOL_VERSIONS.iter().find(|v| **v == asked).unwrap_or(&PROTOCOL_VERSIONS[0]);
    json!({
        "protocolVersion": version,
        "capabilities": { "tools": { "listChanged": false } },
        "serverInfo": { "name": "daak", "title": "Daak", "version": env!("CARGO_PKG_VERSION") },
        "instructions": "Daak sends email from the user's own verified domains. Before the first send, call \
            get_account (status must be active) and list_domains (the `from` address must be on a verified domain). \
            Sends are queued: replies carry message ids; follow delivery with get_message or list_messages. \
            Use send_broadcast for one message to many recipients, with {{vars}} for personalisation. \
            Only email addresses the user gave you, and pass an idempotency_key when you retry a send.",
    })
}

struct Tool {
    name: &'static str,
    method: Method,
    path: &'static str,
    description: &'static str,
    properties: Value,
    required: &'static [&'static str],
}

impl Tool {
    fn describe(&self) -> Value {
        let read_only = self.method == Method::GET;
        json!({
            "name": self.name,
            "description": self.description,
            "inputSchema": { "type": "object", "properties": self.properties, "required": self.required },
            "annotations": { "readOnlyHint": read_only, "destructiveHint": self.method == Method::DELETE, "openWorldHint": !read_only },
        })
    }
}

/// Fields shared by every send: what the message is, not who gets it.
fn content(extra: Value) -> Value {
    let addrs = json!({ "description": "One address or a list", "anyOf": [{ "type": "string" }, { "type": "array", "items": { "type": "string" } }] });
    let mut p = json!({
        "from": { "type": "string", "description": "\"Name <you@your-verified-domain>\" or a bare address" },
        "subject": { "type": "string", "description": "Required unless template_id is given. Supports {{vars}}." },
        "text": { "type": "string", "description": "Plain-text body" },
        "html": { "type": "string", "description": "HTML body. {{unsubscribe_url}} becomes the recipient's unsubscribe link." },
        "template_id": { "type": "string", "description": "A saved template's id, instead of subject/text/html" },
        "reply_to": addrs,
        "headers": { "type": "object", "description": "Extra headers, e.g. {\"X-Campaign\": \"spring\"}" },
        "attachments": { "type": "array", "items": { "type": "object", "properties": {
            "filename": { "type": "string" }, "content": { "type": "string", "description": "base64" },
            "content_type": { "type": "string" }, "content_id": { "type": "string", "description": "Set for inline images (cid:)" } },
            "required": ["filename", "content"] } },
        "lane": { "type": "string", "enum": ["transactional", "bulk"], "description": "transactional for one-to-one mail (receipts, sign-in links), bulk for marketing" },
        "send_at": { "type": "string", "format": "date-time", "description": "Schedule for later (ISO 8601)" },
        "metadata": { "type": "object", "description": "Your own data, echoed on events and webhooks" },
        "track": { "type": "object", "properties": { "opens": { "type": "boolean" }, "clicks": { "type": "boolean" } } },
        "idempotency_key": { "type": "string", "description": "Reuse the same key when retrying so nothing is sent twice" },
    });
    p.as_object_mut().expect("object").extend(extra.as_object().cloned().unwrap_or_default());
    p
}

fn id_prop(what: &str) -> Value {
    json!({ "id": { "type": "string", "description": format!("The {what}'s id") } })
}

static TOOLS: LazyLock<Vec<Tool>> = LazyLock::new(|| {
    let addrs = json!({ "description": "One address or a list", "anyOf": [{ "type": "string" }, { "type": "array", "items": { "type": "string" } }] });
    let vars = json!({ "type": "object", "description": "Values for {{placeholders}} in subject and body" });
    vec![
        Tool { name: "get_account", method: Method::GET, path: "/v1/me", required: &[], properties: json!({}),
            description: "The account: status (only active accounts can send), sending pool, and today's counts by event type." },
        Tool { name: "send_email", method: Method::POST, path: "/v1/messages", required: &["from", "to"],
            properties: content(json!({ "to": addrs, "cc": addrs, "bcc": addrs, "vars": vars })),
            description: "Send one email (up to 50 recipients across to/cc/bcc). Returns a message id per recipient; mail is queued and delivered in seconds." },
        Tool { name: "send_batch", method: Method::POST, path: "/v1/messages/batch", required: &["messages"],
            properties: json!({ "messages": { "type": "array", "maxItems": 500, "description": "Up to 500 different emails, each shaped like send_email's arguments",
                "items": { "type": "object", "properties": content(json!({ "to": addrs, "cc": addrs, "bcc": addrs, "vars": vars })), "required": ["from", "to"] } },
                "idempotency_key": { "type": "string" } }),
            description: "Send up to 500 different emails in one call." },
        Tool { name: "send_broadcast", method: Method::POST, path: "/v1/broadcasts", required: &["from", "recipients"],
            properties: content(json!({ "recipients": { "type": "array", "description": "Up to 100,000 recipients, each with its own vars",
                "items": { "type": "object", "properties": { "to": { "type": "string" }, "vars": vars }, "required": ["to"] } } })),
            description: "One message to many recipients (up to 100,000), personalised per recipient with {{vars}}. Returns a broadcast id; new accounts' broadcasts may wait for review." },
        Tool { name: "get_broadcast", method: Method::GET, path: "/v1/broadcasts/{id}", required: &["id"], properties: id_prop("broadcast"),
            description: "A broadcast's progress: counts by state and review status." },
        Tool { name: "cancel_broadcast", method: Method::DELETE, path: "/v1/broadcasts/{id}", required: &["id"], properties: id_prop("broadcast"),
            description: "Cancel a broadcast's messages that haven't been sent yet." },
        Tool { name: "list_messages", method: Method::GET, path: "/v1/messages", required: &[],
            properties: json!({
                "state": { "type": "string", "enum": ["queued", "held", "sending", "deferred", "sent", "bounced", "dropped", "expired", "cancelled"], "description": "sent = accepted by the recipient's server; dropped = suppressed or refused before sending" },
                "to": { "type": "string", "description": "Exact recipient address" },
                "q": { "type": "string", "description": "Search recipient and subject" },
                "broadcast_id": { "type": "string" },
                "since": { "type": "string", "format": "date-time" }, "until": { "type": "string", "format": "date-time" },
                "before": { "type": "string", "description": "Page cursor: the last id of the previous page" },
                "limit": { "type": "integer", "minimum": 1, "maximum": 500 } }),
            description: "Recent messages, newest first, with filters." },
        Tool { name: "get_message", method: Method::GET, path: "/v1/messages/{id}", required: &["id"], properties: id_prop("message"),
            description: "One message with its full event history (delivered, bounced with the receiver's reply, opened, clicked...)." },
        Tool { name: "get_stats", method: Method::GET, path: "/v1/stats", required: &[],
            properties: json!({ "days": { "type": "integer", "minimum": 1, "maximum": 90, "description": "Default 30" } }),
            description: "Daily counts per event type, totals, and delivery, bounce, complaint, open and click rates." },
        Tool { name: "list_events", method: Method::GET, path: "/v1/events", required: &[],
            properties: json!({ "after": { "type": "integer", "description": "Return events after this id (use next_after to page)" },
                "type": { "type": "string" }, "limit": { "type": "integer", "minimum": 1, "maximum": 1000 } }),
            description: "Every delivery event in order, for reconciling or catching up." },
        Tool { name: "list_domains", method: Method::GET, path: "/v1/domains", required: &[], properties: json!({}),
            description: "Sending domains, whether each is verified, and the DNS records each needs." },
        Tool { name: "add_domain", method: Method::POST, path: "/v1/domains", required: &["name"],
            properties: json!({ "name": { "type": "string", "description": "e.g. mail.example.com" } }),
            description: "Add a sending domain. Returns the DNS records (DKIM, SPF, DMARC, return path) to publish before verify_domain." },
        Tool { name: "verify_domain", method: Method::POST, path: "/v1/domains/{id}/verify", required: &["id"], properties: id_prop("domain"),
            description: "Check a domain's DNS records now and report which pass." },
        Tool { name: "list_templates", method: Method::GET, path: "/v1/templates", required: &[], properties: json!({}),
            description: "Saved templates." },
        Tool { name: "create_template", method: Method::POST, path: "/v1/templates", required: &["name", "subject"],
            properties: json!({ "name": { "type": "string" }, "subject": { "type": "string" }, "text": { "type": "string" }, "html": { "type": "string" } }),
            description: "Save a reusable template with {{placeholders}}." },
        Tool { name: "preview_template", method: Method::POST, path: "/v1/templates/{id}/preview", required: &["id"],
            properties: json!({ "id": { "type": "string" }, "vars": vars }),
            description: "Render a saved template with sample vars, without sending." },
        Tool { name: "list_suppressions", method: Method::GET, path: "/v1/suppressions", required: &[],
            properties: json!({ "before": { "type": "string", "format": "date-time" }, "limit": { "type": "integer", "minimum": 1, "maximum": 1000 } }),
            description: "Addresses this account won't send to (unsubscribes, bounces, complaints, manual)." },
        Tool { name: "check_suppression", method: Method::GET, path: "/v1/suppressions/{email}", required: &["email"],
            properties: json!({ "email": { "type": "string" } }),
            description: "Whether one address is suppressed, and why." },
        Tool { name: "add_suppression", method: Method::POST, path: "/v1/suppressions", required: &["email"],
            properties: json!({ "email": { "type": "string" }, "reason": { "type": "string", "enum": ["manual", "unsubscribe", "complaint"], "description": "Default manual" },
                "scope": { "type": "string", "enum": ["all", "bulk"], "description": "bulk still allows transactional mail" } }),
            description: "Stop sending to an address." },
        Tool { name: "remove_suppression", method: Method::DELETE, path: "/v1/suppressions/{email}", required: &["email"],
            properties: json!({ "email": { "type": "string" } }),
            description: "Allow sending to an address again. Only when its owner asked to receive mail." },
    ]
});

type RpcResult = Result<Value, (i64, String)>;

async fn call_tool(m: &Mcp, auth: HeaderValue, params: &Value) -> RpcResult {
    let name = params["name"].as_str().unwrap_or_default();
    let tool = TOOLS.iter().find(|t| t.name == name).ok_or((-32602, format!("unknown tool: {name}")))?;
    let mut args = match params.get("arguments") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(o)) => o.clone(),
        Some(_) => return Err((-32602, "arguments must be an object".into())),
    };
    let fail = |msg: String| Ok(json!({ "content": [{ "type": "text", "text": msg }], "isError": true }));

    let mut path = tool.path.to_string();
    for p in ["id", "email"] {
        let slot = format!("{{{p}}}");
        if path.contains(&slot) {
            match args.remove(p) {
                Some(Value::String(v)) if !v.is_empty() => path = path.replace(&slot, &pct(&v)),
                _ => return fail(format!("`{p}` is required")),
            }
        }
    }
    let mut req = Request::builder().method(tool.method.clone()).header(header::AUTHORIZATION, auth);
    if let Some(k) = args.remove("idempotency_key") {
        let Some(k) = k.as_str().and_then(|k| HeaderValue::from_str(k).ok()) else { return fail("`idempotency_key` must be plain text".into()) };
        req = req.header("idempotency-key", k);
    }
    let body = if tool.method == Method::GET {
        let query: Vec<String> = args
            .iter()
            .filter(|(_, v)| !v.is_null())
            .map(|(k, v)| format!("{}={}", pct(k), pct(&v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()))))
            .collect();
        if !query.is_empty() {
            path = format!("{path}?{}", query.join("&"));
        }
        Body::empty()
    } else if tool.method == Method::DELETE {
        Body::empty()
    } else {
        req = req.header(header::CONTENT_TYPE, "application/json");
        Body::from(Value::Object(args).to_string())
    };
    let Ok(req) = req.uri(path).body(body) else { return fail("invalid arguments".into()) };
    let resp = match m.api.clone().oneshot(req).await {
        Ok(r) => r,
        Err(never) => match never {},
    };
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 8 << 20).await.unwrap_or_default();
    let text = if bytes.is_empty() {
        format!("{} {}", status.as_u16(), status.canonical_reason().unwrap_or_default())
    } else {
        String::from_utf8_lossy(&bytes).into_owned()
    };
    Ok(json!({ "content": [{ "type": "text", "text": text }], "isError": !status.is_success() }))
}

/// Percent-encodes everything but RFC 3986 unreserved characters.
fn pct(s: &str) -> String {
    s.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

// ---------- OAuth: discovery and registration ----------

async fn resource_metadata(State(m): State<Mcp>) -> Json<Value> {
    let base = &m.state.cfg.public_base_url;
    Json(json!({
        "resource": format!("{base}/mcp"),
        "authorization_servers": [base],
        "bearer_methods_supported": ["header"],
        "scopes_supported": ["mail"],
        "resource_name": "Daak",
    }))
}

async fn server_metadata(State(m): State<Mcp>) -> Json<Value> {
    let base = &m.state.cfg.public_base_url;
    Json(json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/oauth/authorize"),
        "token_endpoint": format!("{base}/oauth/token"),
        "registration_endpoint": format!("{base}/oauth/register"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
        "scopes_supported": ["mail"],
        "authorization_response_iss_parameter_supported": true,
    }))
}

fn oauth_error(status: StatusCode, error: &str, description: &str) -> Response {
    let mut resp = (status, Json(json!({ "error": error, "error_description": description }))).into_response();
    resp.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

/// https anywhere, http only to the loopback (desktop apps), or an app's own scheme (cursor://, vscode://).
fn valid_redirect(u: &str) -> bool {
    if u.len() > 300 || u.contains('#') || u.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let Some((scheme, rest)) = u.split_once("://") else { return false };
    let scheme = scheme.to_ascii_lowercase();
    let host_ok = !rest.is_empty() && !rest.starts_with('/');
    match scheme.as_str() {
        "https" => host_ok,
        "http" => ["localhost", "127.0.0.1", "[::1]"]
            .iter()
            .any(|h| rest.strip_prefix(h).is_some_and(|r| r.is_empty() || r.starts_with([':', '/']))),
        "javascript" | "data" | "file" | "vbscript" | "blob" | "about" => false,
        s => s.starts_with(|c: char| c.is_ascii_lowercase()) && s.chars().all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c)),
    }
}

#[derive(Deserialize)]
struct RegisterReq {
    #[serde(default)]
    redirect_uris: Vec<String>,
    client_name: Option<String>,
}

/// Dynamic client registration with nothing stored: the client id carries its name and redirect
/// addresses, signed, so open registration can't fill the database.
async fn register(State(m): State<Mcp>, body: Bytes) -> Response {
    let Ok(r) = serde_json::from_slice::<RegisterReq>(&body) else {
        return oauth_error(StatusCode::BAD_REQUEST, "invalid_client_metadata", "body must be JSON client metadata");
    };
    if r.redirect_uris.is_empty() || r.redirect_uris.len() > 5 || !r.redirect_uris.iter().all(|u| valid_redirect(u)) {
        return oauth_error(StatusCode::BAD_REQUEST, "invalid_redirect_uri", "1-5 redirect_uris: https, http on loopback, or an app scheme");
    }
    let name: String = r.client_name.unwrap_or_default().chars().filter(|c| !c.is_control()).take(80).collect();
    let name = if name.trim().is_empty() { "MCP client".to_string() } else { name.trim().to_string() };
    let payload = B64URL.encode(json!({ "n": name, "r": r.redirect_uris }).to_string());
    let client_id = format!("{payload}.{}", m.state.cfg.tag("oauth-client", &payload));
    (
        StatusCode::CREATED,
        Json(json!({
            "client_id": client_id,
            "client_id_issued_at": chrono::Utc::now().timestamp(),
            "client_name": name,
            "redirect_uris": r.redirect_uris,
            "grant_types": ["authorization_code"],
            "response_types": ["code"],
            "token_endpoint_auth_method": "none",
        })),
    )
        .into_response()
}

/// A client id we issued: its name and registered redirect addresses.
fn client(cfg: &Config, client_id: &str) -> Option<(String, Vec<String>)> {
    let (payload, tag) = client_id.rsplit_once('.')?;
    if !cfg.check_tag("oauth-client", payload, tag) {
        return None;
    }
    let v: Value = serde_json::from_slice(&B64URL.decode(payload).ok()?).ok()?;
    let uris = v["r"].as_array()?.iter().filter_map(|u| u.as_str().map(str::to_string)).collect();
    Some((v["n"].as_str()?.to_string(), uris))
}

// ---------- OAuth: consent and token ----------

#[derive(Deserialize, Default)]
#[serde(default)]
struct AuthorizeReq {
    response_type: String,
    client_id: String,
    redirect_uri: String,
    code_challenge: String,
    code_challenge_method: String,
    state: Option<String>,
    scope: Option<String>,
    resource: Option<String>,
    decision: Option<String>,
}

/// Validates a request. Until the redirect address is known good, errors are shown here, never redirected.
fn check(cfg: &Config, r: &AuthorizeReq) -> Result<String, Response> {
    let Some((name, uris)) = client(cfg, &r.client_id) else {
        return Err(page(StatusCode::BAD_REQUEST, "Unknown app", "<h1>This app isn't registered</h1><p>Remove the connector in your app and add it again.</p>".into()));
    };
    if !uris.contains(&r.redirect_uri) {
        return Err(page(StatusCode::BAD_REQUEST, "Unknown address", "<h1>This sign-in link is broken</h1><p>The return address doesn't match the app's registration. Remove the connector and add it again.</p>".into()));
    }
    if r.response_type != "code" {
        return Err(back(r, &[("error", "unsupported_response_type")], cfg));
    }
    let challenge_ok = (43..=128).contains(&r.code_challenge.len()) && r.code_challenge.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b));
    if r.code_challenge_method != "S256" || !challenge_ok {
        return Err(back(r, &[("error", "invalid_request"), ("error_description", "PKCE with S256 is required")], cfg));
    }
    Ok(name)
}

/// Sends the browser back to the client with `params`, its `state`, and our issuer.
fn back(r: &AuthorizeReq, params: &[(&str, &str)], cfg: &Config) -> Response {
    let mut url = r.redirect_uri.clone();
    let mut sep = if url.contains('?') { '&' } else { '?' };
    let state = r.state.as_deref().map(|s| ("state", s));
    for (k, v) in params.iter().copied().chain(state).chain([("iss", cfg.public_base_url.as_str())]) {
        url.push(sep);
        url.push_str(&format!("{k}={}", pct(v)));
        sep = '&';
    }
    Redirect::to(&url).into_response()
}

async fn authorize_page(State(m): State<Mcp>, headers: HeaderMap, uri: Uri, Query(r): Query<AuthorizeReq>) -> Response {
    let cfg = &m.state.cfg;
    let client_name = match check(cfg, &r) {
        Ok(n) => n,
        Err(resp) => return resp,
    };
    let user = match users::session_user(&m.state.pool, &headers).await {
        Ok(Some(u)) => u,
        Ok(None) => return Redirect::to(&format!("/login?next={}", pct(&uri.to_string()))).into_response(),
        Err(e) => return e.into_response(),
    };
    let Some(tenant_id) = user.tenant_id else {
        return page(StatusCode::FORBIDDEN, "No account", "<h1>This login has no sending account</h1><p>Sign in with an account that sends email.</p>".into());
    };
    let tenant: Option<String> = match sqlx::query_scalar("select name from tenants where id = $1").bind(tenant_id).fetch_optional(&m.state.pool).await {
        Ok(t) => t,
        Err(e) => return crate::api::ApiError::from(e).into_response(),
    };
    let host = r.redirect_uri.split_once("://").map_or("", |(_, rest)| rest.split(['/', '?']).next().unwrap_or(""));
    let hidden: String = [
        ("response_type", r.response_type.as_str()),
        ("client_id", &r.client_id),
        ("redirect_uri", &r.redirect_uri),
        ("code_challenge", &r.code_challenge),
        ("code_challenge_method", &r.code_challenge_method),
        ("state", r.state.as_deref().unwrap_or_default()),
        ("scope", r.scope.as_deref().unwrap_or_default()),
        ("resource", r.resource.as_deref().unwrap_or_default()),
    ]
    .iter()
    .map(|(k, v)| format!("<input type=hidden name={k} value=\"{}\">", esc(v)))
    .collect();
    let (app, account, email, host) = (esc(&client_name), esc(&tenant.unwrap_or_default()), esc(&user.email), esc(host));
    page(
        StatusCode::OK,
        "Connect an app",
        format!(
            "<h1>Connect {app} to Daak</h1>\
             <p>{app} is asking to use the <b>{account}</b> account, signed in as <b>{email}</b>. It will be able to:</p>\
             <ul><li>Send email from your verified domains</li><li>Read messages, delivery events and stats</li>\
             <li>Manage domains, templates and suppressions</li></ul>\
             <p>It gets its own API key, which you can revoke on the API keys page. You'll go back to <b>{host}</b>.</p>\
             <form method=post action=/oauth/authorize>{hidden}<div class=row>\
             <button name=decision value=deny>Cancel</button>\
             <button class=primary name=decision value=allow autofocus>Allow</button></div></form>"
        ),
    )
}

async fn authorize(State(m): State<Mcp>, headers: HeaderMap, Form(r): Form<AuthorizeReq>) -> Response {
    let cfg = &m.state.cfg;
    // The session cookie is SameSite=Lax, so cross-site posts arrive signed out anyway; this is belt and braces.
    let same_site = headers.get("sec-fetch-site").is_none_or(|v| v == "same-origin")
        && headers.get(header::ORIGIN).is_none_or(|v| v.to_str().is_ok_and(|o| o == cfg.public_base_url));
    if !same_site {
        return page(StatusCode::FORBIDDEN, "Blocked", "<h1>Request blocked</h1><p>This form must be sent from Daak itself.</p>".into());
    }
    if let Err(resp) = check(cfg, &r) {
        return resp;
    }
    let user = match users::session_user(&m.state.pool, &headers).await {
        Ok(Some(u)) => u,
        Ok(None) => return page(StatusCode::UNAUTHORIZED, "Signed out", "<h1>You're signed out</h1><p>Start connecting again from your app.</p>".into()),
        Err(e) => return e.into_response(),
    };
    let Some(tenant_id) = user.tenant_id else {
        return page(StatusCode::FORBIDDEN, "No account", "<h1>This login has no sending account</h1>".into());
    };
    if r.decision.as_deref() != Some("allow") {
        return back(&r, &[("error", "access_denied")], cfg);
    }
    let code = users::random_token();
    let stored = sqlx::query(
        "insert into oauth_codes (code_hash, tenant_id, user_id, client_id, redirect_uri, challenge, expires_at)
         values ($1, $2, $3, $4, $5, $6, now() + make_interval(mins => $7))",
    )
    .bind(Sha256::digest(code.as_bytes()).to_vec())
    .bind(tenant_id)
    .bind(user.id)
    .bind(&r.client_id)
    .bind(&r.redirect_uri)
    .bind(&r.code_challenge)
    .bind(CODE_MINUTES)
    .execute(&m.state.pool)
    .await;
    if let Err(e) = stored {
        return crate::api::ApiError::from(e).into_response();
    }
    back(&r, &[("code", &code)], cfg)
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct TokenReq {
    grant_type: String,
    code: String,
    redirect_uri: String,
    client_id: String,
    code_verifier: String,
}

/// Code + PKCE verifier in, API key out. Codes work once: the row is deleted as it's read.
async fn token(State(m): State<Mcp>, Form(r): Form<TokenReq>) -> Response {
    if r.grant_type != "authorization_code" {
        return oauth_error(StatusCode::BAD_REQUEST, "unsupported_grant_type", "only authorization_code");
    }
    let row: Result<Option<(Uuid, Uuid, String, String, String, bool)>, _> = sqlx::query_as(
        "delete from oauth_codes where code_hash = $1
         returning tenant_id, user_id, client_id, redirect_uri, challenge, expires_at > now()",
    )
    .bind(Sha256::digest(r.code.as_bytes()).to_vec())
    .fetch_optional(&m.state.pool)
    .await;
    let (tenant_id, user_id, client_id, redirect_uri, challenge, live) = match row {
        Ok(Some(row)) => row,
        Ok(None) => return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", "unknown or used code"),
        Err(e) => return crate::api::ApiError::from(e).into_response(),
    };
    let verified = B64URL.encode(Sha256::digest(r.code_verifier.as_bytes()));
    if !live || client_id != r.client_id || redirect_uri != r.redirect_uri || !(43..=128).contains(&r.code_verifier.len())
        || !constant_time_eq(verified.as_bytes(), challenge.as_bytes())
    {
        return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", "code expired or doesn't match this client, address or verifier");
    }
    match issue_key(&m.state, tenant_id, user_id, &client_id).await {
        Ok(Some(key)) => {
            let mut resp = Json(json!({ "access_token": key, "token_type": "Bearer", "scope": "mail" })).into_response();
            resp.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            resp
        }
        Ok(None) => oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", "the signed-in user left the account, or it has 20 active API keys"),
        Err(e) => crate::api::ApiError::from(e).into_response(),
    }
}

/// A new API key named after the client, if the user still belongs to the tenant and it has room for one.
async fn issue_key(state: &AppState, tenant_id: Uuid, user_id: Uuid, client_id: &str) -> Result<Option<String>, sqlx::Error> {
    let name = client(&state.cfg, client_id).map(|(n, _)| n).unwrap_or_else(|| "MCP client".into());
    let (key, hash, prefix) = new_api_key();
    let inserted = sqlx::query(
        "insert into api_keys (id, tenant_id, key_hash, prefix, name)
         select $1, $2, $3, $4, $5
         where exists (select 1 from users where id = $6 and tenant_id = $2)
           and (select count(*) from api_keys where tenant_id = $2 and revoked_at is null) < 20",
    )
    .bind(Uuid::new_v4())
    .bind(tenant_id)
    .bind(hash)
    .bind(prefix)
    .bind(format!("{name} (MCP)"))
    .bind(user_id)
    .execute(&state.pool)
    .await?;
    Ok((inserted.rows_affected() == 1).then_some(key))
}

// ---------- Pages ----------

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

const CSS: &str = ":root{color-scheme:light dark;--bg:#fafafa;--fg:#0a0a0a;--muted:#737373;--line:#e5e5e5;--card:#fff}\
@media(prefers-color-scheme:dark){:root{--bg:#0a0a0a;--fg:#fafafa;--muted:#a3a3a3;--line:#262626;--card:#111}}\
*{box-sizing:border-box}body{margin:0;background:var(--bg);color:var(--fg);font:14px/1.55 ui-sans-serif,system-ui,-apple-system,'Segoe UI',sans-serif}\
main{min-height:100vh;display:grid;place-items:center;padding:24px}\
.card{width:100%;max-width:420px;background:var(--card);border:1px solid var(--line);border-radius:12px;padding:24px}\
.brand{font-size:13px;font-weight:600;margin-bottom:20px}h1{font-size:16px;font-weight:600;margin:0 0 8px}\
p{margin:0 0 12px;color:var(--muted)}ul{margin:0 0 12px;padding-left:18px;color:var(--muted)}b{color:var(--fg);font-weight:500}\
.row{display:flex;gap:8px;justify-content:flex-end;margin-top:20px}\
button{font:inherit;font-weight:500;border-radius:8px;padding:7px 14px;cursor:pointer;border:1px solid var(--line);background:transparent;color:var(--fg)}\
button.primary{background:var(--fg);color:var(--bg);border-color:var(--fg)}button:focus-visible{outline:2px solid var(--fg);outline-offset:2px}";

fn page(status: StatusCode, title: &str, body: String) -> Response {
    let html = format!(
        "<!doctype html><html lang=en><meta charset=utf-8><meta name=viewport content=\"width=device-width,initial-scale=1\">\
         <title>{title} · Daak</title><style>{CSS}</style><main><div class=card><div class=brand>Daak</div>{body}</div></main>"
    );
    let mut resp = (status, Html(html)).into_response();
    let h = resp.headers_mut();
    // No form-action: Chrome applies it to the redirect back to the client after Allow.
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'"));
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("same-origin"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redirects() {
        for ok in ["https://claude.ai/api/mcp/auth_callback", "http://127.0.0.1:33418/callback", "http://localhost/cb", "cursor://anysphere.cursor-retrieval/oauth/callback"] {
            assert!(valid_redirect(ok), "{ok}");
        }
        for bad in ["http://evil.com/cb", "http://localhost.evil.com/cb", "javascript://x%0aalert(1)", "https:///path", "https://a.com/#frag", "data://x", "nope"] {
            assert!(!valid_redirect(bad), "{bad}");
        }
    }

    #[test]
    fn percent_encoding() {
        assert_eq!(pct("a b+c@d.com/é"), "a%20b%2Bc%40d.com%2F%C3%A9");
    }
}
