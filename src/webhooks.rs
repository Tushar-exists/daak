//! Event webhooks: an outbox (filled by a DB trigger on `events`) drained to tenant endpoints,
//! signed per the Standard Webhooks spec (webhook-id / webhook-timestamp / webhook-signature).
//!
//! - At-least-once: consumers dedupe on `webhook-id`, which stays the same across retries.
//! - Retries 5 s, 5 m, 30 m, 2 h, 5 h, 10 h, 10 h; then the delivery is marked failed.
//! - An endpoint failing for 5 days straight is disabled.
//! - Each endpoint gets its own share per round, so a slow one never holds up the others.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use hmac::{Hmac, KeyInit, Mac};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Sha256;
use sqlx::PgPool;
use tokio::sync::Semaphore;
use uuid::Uuid;

use crate::Config;
use crate::api::{ApiError, AppState, auth, bad};

pub const EVENT_TYPES: [&str; 11] =
    ["queued", "sent", "deferred", "bounced", "dropped", "expired", "cancelled", "unsubscribed", "complained", "opened", "clicked"];
const RETRY_SECS: [u64; 7] = [5, 300, 1800, 7200, 18000, 36000, 36000];
const TIMEOUT: Duration = Duration::from_secs(10);
const PER_ENDPOINT: i64 = 20;

/// New signing secret: ("whsec_<base64>", raw bytes).
pub fn new_secret() -> (String, Vec<u8>) {
    let raw: Vec<u8> = [Uuid::new_v4().into_bytes(), Uuid::new_v4().into_bytes()].concat();
    (format!("whsec_{}", B64.encode(&raw)), raw)
}

/// Standard Webhooks signature over "{id}.{timestamp}.{body}".
pub fn sign(secret: &[u8], msg_id: &str, timestamp: i64, body: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).expect("hmac key");
    mac.update(format!("{msg_id}.{timestamp}.").as_bytes());
    mac.update(body.as_bytes());
    format!("v1,{}", B64.encode(mac.finalize().into_bytes()))
}

/// Blocks requests into our own network (SSRF). https only, no private or loopback literals.
// ponytail: checks the URL, not the resolved address; a DNS name pointing at a private IP gets
// through. Add a resolve-and-pin step before opening self-serve signup.
pub fn validate_url(url: &str, allow_insecure: bool) -> Result<reqwest::Url, String> {
    let u = reqwest::Url::parse(url).map_err(|e| format!("invalid URL: {e}"))?;
    if allow_insecure {
        return matches!(u.scheme(), "http" | "https").then_some(u).ok_or("URL must be http(s)".into());
    }
    if u.scheme() != "https" {
        return Err("webhook URL must use https".into());
    }
    let host = u.host_str().ok_or("URL has no host")?.trim_matches(['[', ']']).to_ascii_lowercase();
    let private_ip = host.parse::<IpAddr>().is_ok_and(|ip| !is_public(ip));
    if private_ip || host == "localhost" || host.ends_with(".localhost") || host.ends_with(".internal") {
        return Err("webhook URL must point to a public host".into());
    }
    Ok(u)
}

/// Globally routable unicast: not private, loopback, link-local, CGNAT, documentation, benchmarking or multicast.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_multicast()
                || o[0] == 0
                || (o[0] == 100 && (o[1] & 0xc0) == 64)
                || (o[0] == 192 && o[1] == 0 && o[2] == 0)
                || (o[0] == 198 && (o[1] & 0xfe) == 18)
                || o[0] >= 240)
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public(IpAddr::V4(v4));
            }
            let s0 = v6.segments()[0];
            !(v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() || (s0 & 0xfe00) == 0xfc00 || (s0 & 0xffc0) == 0xfe80 || s0 == 0x2001 && v6.segments()[1] == 0xdb8)
        }
    }
}

/// Resolves webhook hosts and keeps only public addresses, so a hostname can't be pointed at
/// internal services after it passed validation (DNS rebinding). The connection uses the checked addresses.
struct PublicOnly(hickory_resolver::TokioResolver);

impl reqwest::dns::Resolve for PublicOnly {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let resolver = self.0.clone();
        Box::pin(async move {
            let ips = resolver.lookup_ip(name.as_str()).await?;
            let addrs: Vec<std::net::SocketAddr> = ips.iter().filter(|ip| is_public(*ip)).map(|ip| std::net::SocketAddr::new(ip, 0)).collect();
            if addrs.is_empty() {
                return Err(format!("{} resolves only to non-public addresses", name.as_str()).into());
            }
            Ok(Box::new(addrs.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// `allow_private`: dev only (ALLOW_INSECURE_WEBHOOKS), lets webhooks reach local receivers.
pub fn http_client(allow_private: bool) -> reqwest::Client {
    let provider = Arc::new({
        #[allow(deprecated)] // ring keeps the build pure Rust (no aws-lc C toolchain)
        rustls::crypto::ring::default_provider()
    });
    let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    let tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("tls versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    let mut b = reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(TIMEOUT)
        .user_agent("Daak-Webhooks/1");
    if !allow_private {
        let resolver = hickory_resolver::TokioResolver::builder_tokio().and_then(|b| b.build()).expect("system DNS config");
        b = b.dns_resolver(PublicOnly(resolver));
    }
    b.build().expect("http client")
}

#[derive(sqlx::FromRow)]
struct Delivery {
    id: i64,
    attempts: i32,
    webhook_id: Uuid,
    url: String,
    secret_enc: Vec<u8>,
    secret_prev_enc: Option<Vec<u8>>,
    prev_valid: bool,
    event_id: i64,
    event_type: String,
    at: chrono::DateTime<chrono::Utc>,
    smtp_code: Option<i32>,
    enhanced: Option<String>,
    bounce_kind: Option<String>,
    detail: Option<String>,
    message_id: Uuid,
    rcpt: String,
    metadata: Value,
    broadcast_id: Option<Uuid>,
    test: bool,
}

pub struct Dispatcher {
    pub pool: PgPool,
    pub cfg: Arc<Config>,
    pub http: reqwest::Client,
}

impl Dispatcher {
    pub async fn run(self: Arc<Self>) {
        let sem = Arc::new(Semaphore::new(32));
        loop {
            match self.round(&sem).await {
                Ok(0) => tokio::time::sleep(Duration::from_millis(500)).await,
                Ok(_) => {}
                Err(e) => {
                    tracing::error!(error = %e, "webhook round failed");
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }
        }
    }

    /// Claims due deliveries (a share per endpoint) and sends them; returns how many were claimed.
    pub async fn round(self: &Arc<Self>, sem: &Arc<Semaphore>) -> anyhow::Result<usize> {
        let ids: Vec<i64> = sqlx::query_scalar(
            "update webhook_deliveries set attempts = attempts + 1, next_try_at = now() + interval '2 minutes'
             where id in (
                 select due.id from webhooks w cross join lateral (
                     select d.id from webhook_deliveries d
                     where d.webhook_id = w.id and d.status = 'pending' and d.next_try_at <= now()
                     order by d.id limit $1 for update skip locked
                 ) due where w.disabled_at is null limit 500)
             returning id",
        )
        .bind(PER_ENDPOINT)
        .fetch_all(&self.pool)
        .await?;
        if ids.is_empty() {
            return Ok(0);
        }
        let jobs: Vec<Delivery> = sqlx::query_as(
            "select d.id, d.attempts, w.id as webhook_id, w.url, w.secret_enc, w.secret_prev_enc,
                    coalesce(w.rotated_at > now() - interval '24 hours', false) as prev_valid,
                    e.id as event_id, e.type as event_type, e.at, e.smtp_code, e.enhanced, e.bounce_kind, e.detail, e.test,
                    m.id as message_id, m.rcpt, m.metadata, m.broadcast_id
             from webhook_deliveries d
             join webhooks w on w.id = d.webhook_id
             join events e on e.id = d.event_id
             join messages m on m.id = e.message_id
             where d.id = any($1)",
        )
        .bind(&ids)
        .fetch_all(&self.pool)
        .await?;
        let mut tasks = Vec::with_capacity(jobs.len());
        for job in jobs {
            let permit = sem.clone().acquire_owned().await?;
            let me = self.clone();
            tasks.push(tokio::spawn(async move {
                if let Err(e) = me.deliver(job).await {
                    tracing::error!(error = %e, "webhook delivery bookkeeping failed");
                }
                drop(permit);
            }));
        }
        for t in tasks {
            let _ = t.await;
        }
        Ok(ids.len())
    }

    async fn deliver(&self, d: Delivery) -> anyhow::Result<()> {
        let body = json!({
            "type": format!("message.{}", d.event_type),
            "created_at": d.at,
            "data": {
                "message_id": d.message_id,
                "to": d.rcpt,
                "broadcast_id": d.broadcast_id,
                "metadata": d.metadata,
                "smtp_code": d.smtp_code,
                "enhanced_status": d.enhanced,
                "bounce_kind": d.bounce_kind,
                "detail": d.detail,
                "test": d.test,
            }
        })
        .to_string();
        let msg_id = format!("evt_{}", d.event_id);
        let mut secrets = vec![self.cfg.decrypt(&d.secret_enc)?];
        if let (Some(prev), true) = (&d.secret_prev_enc, d.prev_valid) {
            secrets.push(self.cfg.decrypt(prev)?);
        }
        let result = post(&self.http, &d.url, &msg_id, &body, &secrets).await;

        match result {
            Ok(()) => {
                sqlx::query("update webhook_deliveries set status = 'delivered', last_error = null where id = $1")
                    .bind(d.id)
                    .execute(&self.pool)
                    .await?;
                sqlx::query("update webhooks set failing_since = null where id = $1 and failing_since is not null")
                    .bind(d.webhook_id)
                    .execute(&self.pool)
                    .await?;
            }
            Err(why) => {
                let next = RETRY_SECS.get(d.attempts as usize - 1).copied();
                sqlx::query(
                    "update webhook_deliveries set last_error = $2,
                         status = case when $3::float8 is null then 'failed' else 'pending' end,
                         next_try_at = now() + make_interval(secs => coalesce($3::float8, 0))
                     where id = $1",
                )
                .bind(d.id)
                .bind(&why)
                .bind(next.map(|s| s as f64))
                .execute(&self.pool)
                .await?;
                sqlx::query(
                    "update webhooks set failing_since = coalesce(failing_since, now()),
                         disabled_at = case when failing_since < now() - interval '5 days' then now() end
                     where id = $1",
                )
                .bind(d.webhook_id)
                .execute(&self.pool)
                .await?;
                tracing::info!(webhook = %d.webhook_id, attempt = d.attempts, error = %why, "webhook delivery failed");
            }
        }
        Ok(())
    }
}

async fn post(http: &reqwest::Client, url: &str, msg_id: &str, body: &str, secrets: &[Vec<u8>]) -> Result<(), String> {
    let ts = chrono::Utc::now().timestamp();
    let signature = secrets.iter().map(|s| sign(s, msg_id, ts, body)).collect::<Vec<_>>().join(" ");
    let resp = http
        .post(url)
        .header("content-type", "application/json")
        .header("webhook-id", msg_id)
        .header("webhook-timestamp", ts.to_string())
        .header("webhook-signature", signature)
        .body(body.to_string())
        .send()
        .await
        .map_err(|e| format!("request failed: {e}"))?;
    if resp.status().is_success() { Ok(()) } else { Err(format!("endpoint answered {}", resp.status())) }
}

// ---------- API ----------

#[derive(Deserialize)]
pub struct CreateWebhook {
    url: String,
    #[serde(default)]
    events: Vec<String>,
}

pub async fn create(State(state): State<AppState>, headers: HeaderMap, Json(req): Json<CreateWebhook>) -> Result<(StatusCode, Json<Value>), ApiError> {
    let tenant = auth(&state, &headers).await?;
    validate_url(&req.url, state.cfg.allow_insecure_webhooks).map_err(bad)?;
    if let Some(e) = req.events.iter().find(|e| !EVENT_TYPES.contains(&e.as_str())) {
        return Err(bad(format!("unknown event type {e}; use {}", EVENT_TYPES.join(", "))));
    }
    let count: i64 = sqlx::query_scalar("select count(*) from webhooks where tenant_id = $1 and disabled_at is null")
        .bind(tenant.id)
        .fetch_one(&state.pool)
        .await?;
    if count >= 10 {
        return Err(bad("at most 10 active webhooks per account"));
    }
    let (secret, raw) = new_secret();
    let id = Uuid::new_v4();
    sqlx::query("insert into webhooks (id, tenant_id, url, events, secret_enc) values ($1, $2, $3, $4, $5)")
        .bind(id)
        .bind(tenant.id)
        .bind(&req.url)
        .bind(&req.events)
        .bind(state.cfg.encrypt(&raw))
        .execute(&state.pool)
        .await?;
    Ok((StatusCode::CREATED, Json(json!({ "id": id, "url": req.url, "events": req.events, "secret": secret }))))
}

pub async fn list(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    let tenant = auth(&state, &headers).await?;
    type Row = (Uuid, String, Vec<String>, Option<chrono::DateTime<chrono::Utc>>, Option<chrono::DateTime<chrono::Utc>>);
    let rows: Vec<Row> = sqlx::query_as(
        "select id, url, events, failing_since, disabled_at from webhooks where tenant_id = $1 order by created_at",
    )
    .bind(tenant.id)
    .fetch_all(&state.pool)
    .await?;
    let data: Vec<Value> = rows
        .into_iter()
        .map(|(id, url, events, failing_since, disabled_at)| json!({ "id": id, "url": url, "events": events, "failing_since": failing_since, "disabled_at": disabled_at }))
        .collect();
    Ok(Json(json!({ "data": data })))
}

#[derive(Deserialize)]
pub struct UpdateWebhook {
    url: Option<String>,
    events: Option<Vec<String>>,
    /// true re-enables an endpoint that was disabled after failing for days.
    enabled: Option<bool>,
}

/// PATCH /v1/webhooks/{id}: change the URL or event types, or re-enable a disabled endpoint.
/// Events that happened while it was disabled are not replayed; backfill them from GET /v1/events.
pub async fn update(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(req): Json<UpdateWebhook>,
) -> Result<Json<Value>, ApiError> {
    let tenant = auth(&state, &headers).await?;
    if let Some(url) = &req.url {
        validate_url(url, state.cfg.allow_insecure_webhooks).map_err(bad)?;
    }
    if let Some(e) = req.events.iter().flatten().find(|e| !EVENT_TYPES.contains(&e.as_str())) {
        return Err(bad(format!("unknown event type {e}; use {}", EVENT_TYPES.join(", "))));
    }
    if req.enabled == Some(true) {
        let others: i64 = sqlx::query_scalar("select count(*) from webhooks where tenant_id = $1 and disabled_at is null and id <> $2")
            .bind(tenant.id)
            .bind(id)
            .fetch_one(&state.pool)
            .await?;
        if others >= 10 {
            return Err(bad("at most 10 active webhooks per account"));
        }
    }
    type Row = (String, Vec<String>, Option<chrono::DateTime<chrono::Utc>>, Option<chrono::DateTime<chrono::Utc>>);
    let row: Option<Row> = sqlx::query_as(
        "update webhooks set url = coalesce($3, url), events = coalesce($4, events),
             disabled_at = case when $5 = true then null when $5 = false then coalesce(disabled_at, now()) else disabled_at end,
             failing_since = case when $5 = true then null else failing_since end
         where id = $1 and tenant_id = $2
         returning url, events, failing_since, disabled_at",
    )
    .bind(id)
    .bind(tenant.id)
    .bind(&req.url)
    .bind(&req.events)
    .bind(req.enabled)
    .fetch_optional(&state.pool)
    .await?;
    let (url, events, failing_since, disabled_at) = row.ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "webhook not found".into()))?;
    Ok(Json(json!({ "id": id, "url": url, "events": events, "failing_since": failing_since, "disabled_at": disabled_at })))
}

pub async fn delete(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Result<StatusCode, ApiError> {
    let tenant = auth(&state, &headers).await?;
    let n = sqlx::query("delete from webhooks where id = $1 and tenant_id = $2")
        .bind(id)
        .bind(tenant.id)
        .execute(&state.pool)
        .await?
        .rows_affected();
    if n == 0 { Err(ApiError(StatusCode::NOT_FOUND, "webhook not found".into())) } else { Ok(StatusCode::NO_CONTENT) }
}

/// New secret; the old one keeps signing alongside for 24 hours so receivers can switch over.
pub async fn rotate(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Result<Json<Value>, ApiError> {
    let tenant = auth(&state, &headers).await?;
    let (secret, raw) = new_secret();
    let n = sqlx::query(
        "update webhooks set secret_prev_enc = secret_enc, secret_enc = $3, rotated_at = now(), disabled_at = null, failing_since = null
         where id = $1 and tenant_id = $2",
    )
    .bind(id)
    .bind(tenant.id)
    .bind(state.cfg.encrypt(&raw))
    .execute(&state.pool)
    .await?
    .rows_affected();
    if n == 0 {
        return Err(ApiError(StatusCode::NOT_FOUND, "webhook not found".into()));
    }
    Ok(Json(json!({ "id": id, "secret": secret })))
}

/// Sends a signed `webhook.test` event right now and reports what the endpoint answered.
pub async fn test(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Result<Json<Value>, ApiError> {
    let tenant = auth(&state, &headers).await?;
    let row: Option<(String, Vec<u8>)> = sqlx::query_as("select url, secret_enc from webhooks where id = $1 and tenant_id = $2")
        .bind(id)
        .bind(tenant.id)
        .fetch_optional(&state.pool)
        .await?;
    let (url, secret_enc) = row.ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "webhook not found".into()))?;
    let secret = state.cfg.decrypt(&secret_enc).map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "internal error".into()))?;
    let msg_id = format!("test_{}", Uuid::new_v4().simple());
    let body = json!({ "type": "webhook.test", "created_at": chrono::Utc::now(), "data": {} }).to_string();
    let result = post(&http_client(state.cfg.allow_insecure_webhooks), &url, &msg_id, &body, &[secret]).await;
    Ok(Json(json!({ "delivered": result.is_ok(), "error": result.err() })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_addresses() {
        for ip in ["8.8.8.8", "1.1.1.1", "2606:4700::1111", "100.128.0.1"] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["10.0.0.1", "127.0.0.1", "169.254.169.254", "100.64.0.1", "192.168.1.1", "172.16.0.1", "0.0.0.0",
                   "224.0.0.1", "198.18.0.1", "::1", "fd00::1", "fe80::1", "::ffff:10.0.0.1", "2001:db8::1"] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn standard_webhooks_signature() {
        // Test vector from the Standard Webhooks spec.
        let secret = B64.decode("MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw").unwrap();
        let sig = sign(&secret, "msg_p5jXN8AQM9LWM0D4loKWxJek", 1614265330, r#"{"test": 2432232314}"#);
        assert_eq!(sig, "v1,g0hM9SsE+OTPJTGt/tmIKtSyZlE3uFJELVlNIOLJ1OE=");
    }

    #[test]
    fn blocks_internal_urls() {
        assert!(validate_url("https://hooks.example.com/x", false).is_ok());
        for bad in ["http://hooks.example.com", "https://127.0.0.1/x", "https://10.1.2.3", "https://localhost:8080",
                    "https://[::1]/", "https://169.254.169.254/latest", "https://100.64.0.1", "https://db.internal/"] {
            assert!(validate_url(bad, false).is_err(), "{bad}");
        }
        assert!(validate_url("http://127.0.0.1:9000/hook", true).is_ok(), "dev flag allows local endpoints");
    }
}
