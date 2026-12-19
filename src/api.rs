//! Public HTTP API: send, status, and the RFC 8058 one-click unsubscribe endpoint.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use crate::{Config, account, domain_of, domains, hash_api_key, mail, send, templates, webhooks};

const MAX_BROADCAST_BYTES: usize = 64 << 20;
/// Attachments (10 MB, base64-encoded) plus bodies.
const MAX_MESSAGE_BYTES: usize = 16 << 20;

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub cfg: Arc<Config>,
    pub resolver: Arc<crate::mx::Resolver>,
}

pub fn router(state: AppState) -> Router {
    use crate::{activity, operator, users};
    use axum::routing::{any, delete, patch};
    let big = || axum::extract::DefaultBodyLimit::max(MAX_BROADCAST_BYTES);
    let api = Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/metrics", get(crate::health::metrics))
        .route("/internal/tls-ask", get(domains::tls_ask))
        // Sending
        .route("/v1/messages", post(send::send).get(activity::list_messages))
        .route("/v1/messages/batch", post(send::batch).layer(big()))
        .route("/v1/messages/{id}", get(activity::get_message))
        .route("/v1/broadcasts", post(send::broadcast).layer(big()).get(activity::list_broadcasts))
        .route("/v1/broadcasts/{id}", get(send::broadcast_status).delete(send::broadcast_cancel))
        .route("/v1/events", get(activity::list_events))
        .route("/v1/stats", get(activity::stats))
        // Account
        .route("/v1/me", get(account::me))
        .route("/v1/account", delete(account::close))
        .route("/v1/account/export", get(account::export))
        .route("/v1/api-keys", post(account::create_key).get(account::list_keys))
        .route("/v1/api-keys/{id}", delete(account::revoke_key))
        .route("/v1/suppressions", post(account::add_suppression).get(account::list_suppressions))
        .route("/v1/suppressions/{email}", get(account::get_suppression).delete(account::delete_suppression))
        .route("/v1/domains", post(domains::create).get(domains::list))
        .route("/v1/domains/{id}", get(domains::get).delete(domains::delete).patch(domains::update))
        .route("/v1/domains/{id}/verify", post(domains::verify))
        .route("/v1/templates", post(templates::create).get(templates::list))
        .route("/v1/templates/{id}", get(templates::get).put(templates::update).delete(templates::delete))
        .route("/v1/templates/preview", post(templates::preview_draft))
        .route("/v1/templates/{id}/preview", post(templates::preview))
        .route("/v1/webhooks", post(webhooks::create).get(webhooks::list))
        .route("/v1/webhooks/{id}", delete(webhooks::delete).patch(webhooks::update))
        .route("/v1/webhooks/{id}/rotate", post(webhooks::rotate))
        .route("/v1/webhooks/{id}/test", post(webhooks::test))
        .route("/v1/webhooks/{id}/deliveries", get(activity::webhook_deliveries))
        .route("/v1/team", get(users::team).post(users::invite))
        .route("/v1/team/{id}", delete(users::remove))
        .route("/v1/team/{id}/invite", post(users::reinvite))
        .route("/v1/billing", get(crate::billing::summary))
        .route("/v1/billing/checkout", post(crate::billing::checkout))
        .route("/v1/billing/cancel", post(crate::billing::cancel))
        // Payment provider callbacks (signed; outside /v1 so CSRF and rate limits don't apply)
        .route("/billing/razorpay/webhook", post(crate::billing::webhook))
        // Dashboard sign-in
        .route("/auth/config", get(users::config))
        .route("/auth/signup", post(users::signup))
        .route("/auth/login", post(users::login))
        .route("/auth/logout", post(users::logout))
        .route("/auth/me", get(users::me))
        .route("/auth/link", get(users::link_info))
        .route("/auth/accept", post(users::accept))
        .route("/auth/verify", post(users::verify))
        .route("/auth/verify/resend", post(users::resend_verification))
        .route("/auth/forgot", post(users::forgot))
        .route("/auth/password", post(users::change_password))
        .route("/auth/profile", post(users::profile))
        // Operator console
        .route("/admin/overview", get(operator::overview))
        .route("/admin/tenants", get(operator::tenants).post(operator::create_tenant))
        .route("/admin/tenants/{id}", get(operator::tenant).patch(operator::update_tenant))
        .route("/admin/reviews", get(operator::reviews))
        .route("/admin/broadcasts/{id}/approve", post(operator::approve_broadcast))
        .route("/admin/broadcasts/{id}/reject", post(operator::reject_broadcast))
        .route("/admin/ips", get(operator::ips).post(operator::add_ip))
        .route("/admin/ips/{id}", patch(operator::update_ip))
        .route("/admin/ips/{id}/sites/{site}/resume", post(operator::resume_site))
        .route("/admin/queue", get(operator::queue))
        .route("/admin/abuse", get(operator::abuse))
        .route("/admin/abuse/{id}/handled", post(operator::abuse_handled))
        // Unknown API paths answer JSON, never the dashboard's HTML.
        .route("/v1/{*rest}", any(api_not_found))
        .route("/auth/{*rest}", any(api_not_found))
        .route("/admin/{*rest}", any(api_not_found))
        .route("/billing/{*rest}", any(api_not_found))
        // Links in mail
        .route("/u/{token}", get(unsubscribe_page).post(unsubscribe))
        .route("/o/{token}", get(crate::tracking::open))
        .route("/c/{token}", get(crate::tracking::click))
        .layer(axum::middleware::from_fn_with_state(state.clone(), crate::guard::rate_limit))
        .layer(axum::middleware::from_fn(csrf_guard))
        .layer(axum::middleware::from_fn(json_errors))
        .layer(axum::extract::DefaultBodyLimit::max(MAX_MESSAGE_BYTES));
    let api = api.with_state(state.clone());
    // MCP tools call back into the API above, so they get its auth, limits and validation.
    let app = api.clone().merge(crate::mcp::routes(state.clone(), api));
    match &state.cfg.web_dir {
        Some(dir) => app.fallback_service(dashboard(dir)),
        None => app,
    }
}

async fn api_not_found() -> ApiError {
    ApiError(StatusCode::NOT_FOUND, "no such endpoint".into())
}

/// Framework rejections (bad JSON, bad path id, missing content type) come back as plain text; API clients
/// get `{"error": ...}` for every failure instead.
async fn json_errors(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let api = ["/v1/", "/auth/", "/admin/", "/billing/"].iter().any(|p| req.uri().path().starts_with(p));
    let resp = next.run(req).await;
    let is_json = resp
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("application/json"));
    if !api || is_json || !(resp.status().is_client_error() || resp.status().is_server_error()) {
        return resp;
    }
    let (parts, body) = resp.into_parts();
    let text = axum::body::to_bytes(body, 64 * 1024).await.unwrap_or_default();
    let msg = String::from_utf8_lossy(&text).trim().to_string();
    let msg = if msg.is_empty() { parts.status.canonical_reason().unwrap_or("error").to_lowercase() } else { msg };
    let mut out = ApiError(parts.status, msg).into_response();
    for (k, v) in parts.headers.iter().filter(|(k, _)| *k != axum::http::header::CONTENT_TYPE && *k != axum::http::header::CONTENT_LENGTH) {
        out.headers_mut().insert(k.clone(), v.clone());
    }
    out
}

/// Cookie-authenticated writes must carry `X-SMTPIQ-CSRF` (the dashboard always sends it). Browsers can't add
/// custom headers cross-site without a CORS preflight we never grant. API-key calls are unaffected.
async fn csrf_guard(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let path = req.uri().path();
    let guarded = path.starts_with("/v1/") || path.starts_with("/auth/") || path.starts_with("/admin/");
    let safe = matches!(*req.method(), axum::http::Method::GET | axum::http::Method::HEAD | axum::http::Method::OPTIONS);
    let h = req.headers();
    if guarded && !safe && !h.contains_key(axum::http::header::AUTHORIZATION) && !h.contains_key("x-smtpiq-csrf") {
        return ApiError(StatusCode::FORBIDDEN, "missing X-SMTPIQ-CSRF header".into()).into_response();
    }
    next.run(req).await
}

/// The built dashboard: static files, index.html for client-side routes, strict security headers.
fn dashboard(dir: &str) -> Router {
    use axum::http::{HeaderValue, header};
    use tower_http::services::{ServeDir, ServeFile};
    use tower_http::set_header::SetResponseHeaderLayer;
    let index = std::path::Path::new(dir).join("index.html");
    let csp = "default-src 'self'; img-src * data: blob:; style-src 'self' 'unsafe-inline'; font-src 'self' data:; \
               connect-src 'self'; frame-src 'self'; frame-ancestors 'none'; base-uri 'self'; form-action 'self'";
    Router::new()
        .fallback_service(ServeDir::new(dir).fallback(ServeFile::new(index)))
        .layer(SetResponseHeaderLayer::overriding(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(csp)))
        .layer(SetResponseHeaderLayer::overriding(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY")))
        .layer(SetResponseHeaderLayer::overriding(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")))
        .layer(SetResponseHeaderLayer::overriding(header::REFERRER_POLICY, HeaderValue::from_static("same-origin")))
}

#[derive(Debug)]
pub struct ApiError(pub StatusCode, pub String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(e: sqlx::Error) -> Self {
        tracing::error!(error = %e, "database error");
        ApiError(StatusCode::INTERNAL_SERVER_ERROR, "internal error".into())
    }
}

pub(crate) fn bad(msg: impl Into<String>) -> ApiError {
    ApiError(StatusCode::UNPROCESSABLE_ENTITY, msg.into())
}


pub(crate) struct Tenant {
    pub id: Uuid,
    pub status: String,
    pub transactional_allowed: bool,
    pub track_opens: bool,
    pub track_clicks: bool,
    /// Broadcasts wait for an operator's review (new self-signups until trusted).
    pub review_broadcasts: bool,
    /// Authenticated with a test key: sends are simulated, never delivered or counted.
    pub test: bool,
}

impl Tenant {
    /// Sending needs an active account; pending (under review) and paused accounts can still sign in and look around.
    pub fn require_active(&self) -> Result<(), ApiError> {
        match self.status.as_str() {
            "active" => Ok(()),
            // Test keys work while an account waits for review: nothing leaves our servers.
            "pending" if self.test => Ok(()),
            "pending" => Err(ApiError(
                StatusCode::FORBIDDEN,
                "account under review; sending opens once it is approved (test keys work meanwhile)".into(),
            )),
            "closed" => Err(ApiError(StatusCode::FORBIDDEN, "this account is closed".into())),
            _ => {
                tracing::info!(tenant = %self.id, status = %self.status, "send refused for inactive tenant");
                Err(ApiError(StatusCode::FORBIDDEN, "account paused; contact support".into()))
            }
        }
    }
}

/// The calling tenant: an API key (`Authorization: Bearer`) or a dashboard session cookie.
pub(crate) async fn auth(state: &AppState, headers: &HeaderMap) -> Result<Tenant, ApiError> {
    if let Some(v) = headers.get("authorization").and_then(|v| v.to_str().ok()) {
        let key = v.strip_prefix("Bearer ").ok_or_else(unauthorized)?;
        return tenant_by_key(&state.pool, key).await;
    }
    let user = crate::users::session_user(&state.pool, headers).await?.ok_or_else(unauthorized)?;
    let tenant_id = user.tenant_id.ok_or_else(|| ApiError(StatusCode::FORBIDDEN, "this login has no sending account".into()))?;
    tenant_by_id(&state.pool, tenant_id).await?.ok_or_else(unauthorized)
}

fn unauthorized() -> ApiError {
    ApiError(StatusCode::UNAUTHORIZED, "missing or invalid API key".into())
}

type TenantRow = (Uuid, String, bool, bool, bool, bool, bool);

fn tenant_from((id, status, transactional_allowed, track_opens, track_clicks, review_broadcasts, test): TenantRow) -> Tenant {
    Tenant { id, status, transactional_allowed, track_opens, track_clicks, review_broadcasts, test }
}

/// The tenant owning `key`, whatever its status. Shared by the HTTP API and SMTP submission.
pub(crate) async fn tenant_by_key(pool: &PgPool, key: &str) -> Result<Tenant, ApiError> {
    let row: Option<TenantRow> = sqlx::query_as(
        "select t.id, t.status, t.transactional_allowed, t.track_opens, t.track_clicks, t.review_broadcasts, k.test
         from api_keys k join tenants t on t.id = k.tenant_id
         where k.key_hash = $1 and k.revoked_at is null",
    )
    .bind(hash_api_key(key.trim()))
    .fetch_optional(pool)
    .await?;
    row.map(tenant_from).ok_or_else(unauthorized)
}

pub(crate) async fn tenant_by_id(pool: &PgPool, id: Uuid) -> Result<Option<Tenant>, ApiError> {
    let row: Option<TenantRow> =
        sqlx::query_as("select id, status, transactional_allowed, track_opens, track_clicks, review_broadcasts, false from tenants where id = $1")
            .bind(id)
            .fetch_optional(pool)
            .await?;
    Ok(row.map(tenant_from))
}

pub(crate) async fn sending_domain(state: &AppState, tenant: &Tenant, from: &str) -> Result<Uuid, ApiError> {
    let from_domain = send::parse_mailbox(from)
        .and_then(|(_, addr)| domain_of(&addr))
        .ok_or_else(|| bad("`from` is not a valid address"))?;
    let row: Option<(Uuid, bool)> =
        sqlx::query_as("select id, verified_at is not null from domains where tenant_id = $1 and name = $2")
            .bind(tenant.id)
            .bind(&from_domain)
            .fetch_optional(&state.pool)
            .await?;
    match row {
        None => Err(bad(format!("sending domain {from_domain} is not set up for this account"))),
        Some((_, false)) if !state.cfg.dev_mode() && !tenant.test => {
            Err(bad(format!("sending domain {from_domain} is not verified yet; publish its DNS records and call verify")))
        }
        Some((id, _)) => Ok(id),
    }
}

/// Takes `n` from today's quota atomically; `Err(429)` when it would go over.
pub(crate) async fn take_quota(state: &AppState, tenant_id: Uuid, n: i64) -> Result<(), ApiError> {
    let ok: Option<(i32, i32)> = sqlx::query_as(
        "insert into tenant_usage (tenant_id, day, accepted)
         select id, current_date, $2 from tenants where id = $1 and $2 <= daily_quota
         on conflict (tenant_id, day) do update set accepted = tenant_usage.accepted + excluded.accepted
         where tenant_usage.accepted + excluded.accepted <= (select daily_quota from tenants where id = $1)
         returning accepted, (select daily_quota from tenants where id = $1)",
    )
    .bind(tenant_id)
    .bind(n as i32)
    .fetch_optional(&state.pool)
    .await?;
    if let Some((now, quota)) = ok {
        let before = now - n as i32;
        if quota > 0 && before * 5 < quota * 4 && now * 5 >= quota * 4 {
            usage_mail(state, tenant_id, "You've used 80% of today's Daak limit", format!(
                "Your Daak account has sent {now} of its {quota} emails for today (UTC). Requests over the limit are refused \
                 until midnight UTC.\n\nNeed more? Upgrade your plan: {}/settings", state.cfg.public_base_url));
        }
        return Ok(());
    }
    let first_refusal: Option<bool> = sqlx::query_scalar(
        "update tenant_usage set limit_notified = true where tenant_id = $1 and day = current_date and not limit_notified returning true",
    )
    .bind(tenant_id)
    .fetch_optional(&state.pool)
    .await?;
    if first_refusal.is_some() {
        usage_mail(state, tenant_id, "Your Daak account reached today's limit", format!(
            "Your Daak account reached its daily sending limit, so new requests are refused until midnight UTC.\n\n\
             Upgrade your plan to send more: {}/settings", state.cfg.public_base_url));
    }
    let (quota, used): (i32, Option<i32>) = sqlx::query_as(
        "select t.daily_quota, u.accepted from tenants t left join tenant_usage u on u.tenant_id = t.id and u.day = current_date where t.id = $1",
    )
    .bind(tenant_id)
    .fetch_one(&state.pool)
    .await?;
    Err(ApiError(
        StatusCode::TOO_MANY_REQUESTS,
        format!("daily quota reached: {} of {quota} used today, this request needs {n}", used.unwrap_or(0)),
    ))
}

/// Usage emails go out in the background so the request that crossed the line isn't slowed.
fn usage_mail(state: &AppState, tenant_id: Uuid, subject: &'static str, text: String) {
    let (pool, cfg) = (state.pool.clone(), state.cfg.clone());
    tokio::spawn(async move { crate::users::mail_owners(&pool, &cfg, tenant_id, subject, &text).await });
}

async fn unsubscribe_page(State(state): State<AppState>, Path(token): Path<String>) -> Response {
    if mail::parse_unsubscribe_token(&state.cfg, &token).is_none() {
        return (StatusCode::NOT_FOUND, "Unknown link").into_response();
    }
    Html(format!(
        "<!doctype html><meta name=viewport content='width=device-width'><title>Unsubscribe</title>\
         <body style='font-family:system-ui;max-width:28rem;margin:4rem auto'>\
         <h1 style='font-size:1.25rem'>Unsubscribe from these emails?</h1>\
         <form method=post action='/u/{token}'><button style='padding:.5rem 1rem'>Unsubscribe</button></form>"
    ))
    .into_response()
}

/// RFC 8058 one-click: a POST with no further interaction suppresses the address for this tenant's bulk mail.
async fn unsubscribe(State(state): State<AppState>, Path(token): Path<String>) -> Result<Response, ApiError> {
    let Some(id) = mail::parse_unsubscribe_token(&state.cfg, &token) else {
        return Ok((StatusCode::NOT_FOUND, "Unknown link").into_response());
    };
    let row: Option<(Uuid, String)> = sqlx::query_as("select tenant_id, rcpt from messages where id = $1")
        .bind(id)
        .fetch_optional(&state.pool)
        .await?;
    let Some((tenant_id, rcpt)) = row else {
        return Ok((StatusCode::NOT_FOUND, "Unknown link").into_response());
    };
    let added = sqlx::query(
        "insert into suppressions (tenant_id, email, reason, scope) values ($1, $2, 'unsubscribe', 'bulk')
         on conflict do nothing",
    )
    .bind(tenant_id)
    .bind(rcpt.to_ascii_lowercase())
    .execute(&state.pool)
    .await?;
    if added.rows_affected() == 1 {
        sqlx::query("insert into events (tenant_id, message_id, type) values ($1, $2, 'unsubscribed')")
            .bind(tenant_id)
            .bind(id)
            .execute(&state.pool)
            .await?;
    }
    Ok(Html("<!doctype html><title>Unsubscribed</title><body style='font-family:system-ui;max-width:28rem;margin:4rem auto'>\
             <h1 style='font-size:1.25rem'>You're unsubscribed.</h1>")
        .into_response())
}

