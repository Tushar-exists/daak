//! Tenant sending domains: the DNS records to publish, and checks that they are live.
//! A domain sends only once DKIM, the bounce subdomain (MX + SPF) and DMARC check out
//! (dev mode excepted). Verified domains are re-checked daily; a removed record unverifies.
// ponytail: DKIM is a TXT the tenant publishes. CNAME-delegated selectors (we host and rotate keys)
// need our own authoritative DNS; add with the operator DNS setup.

use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use crate::api::{ApiError, AppState, auth, bad};
use crate::mx::Resolver;
use crate::{Config, admin};

const MAX_DOMAINS: i64 = 20;

#[derive(sqlx::FromRow)]
struct DomainRow {
    id: Uuid,
    name: String,
    dkim_selector: String,
    dkim_public: String,
    return_path_host: String,
    verified_at: Option<chrono::DateTime<chrono::Utc>>,
    checks: Value,
    last_checked_at: Option<chrono::DateTime<chrono::Utc>>,
    tracking_host: Option<String>,
    tracking_verified_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// Our public host (from PUBLIC_BASE_URL): tracking hosts CNAME to it.
pub fn public_host(cfg: &Config) -> String {
    cfg.public_base_url.split("://").nth(1).unwrap_or("").split(['/', ':']).next().unwrap_or("").to_ascii_lowercase()
}

async fn spf_value(cfg: &Config, pool: &PgPool) -> sqlx::Result<String> {
    if let Some(inc) = &cfg.spf_include {
        return Ok(format!("v=spf1 {inc} -all"));
    }
    let ips: Vec<String> = sqlx::query_scalar("select ip from egress_ips where active order by ip").fetch_all(pool).await?;
    let mechs: String = ips.iter().map(|ip| format!("ip4:{ip} ")).collect();
    Ok(format!("v=spf1 {mechs}-all"))
}

/// The records a tenant publishes.
fn records(cfg: &Config, d: &DomainRow, spf: &str) -> Value {
    let mut r = json!([
        { "purpose": "dkim", "type": "TXT", "host": format!("{}._domainkey.{}", d.dkim_selector, d.name),
          "value": format!("v=DKIM1; k=rsa; p={}", d.dkim_public) },
        { "purpose": "return_path", "type": "MX", "host": d.return_path_host, "value": cfg.bounce_mx_host, "priority": 10 },
        { "purpose": "return_path_spf", "type": "TXT", "host": d.return_path_host, "value": spf },
        { "purpose": "dmarc", "type": "TXT", "host": format!("_dmarc.{}", d.name),
          "value": format!("v=DMARC1; p=none; rua=mailto:dmarc@{}", d.name),
          "note": "only if the domain (or its parent) has no DMARC record yet" },
    ]);
    if let (Some(host), Value::Array(list)) = (&d.tracking_host, &mut r) {
        list.push(json!({ "purpose": "tracking", "type": "CNAME", "host": host, "value": public_host(cfg),
                          "note": "optional: open, click and unsubscribe links use this host once it resolves to us" }));
    }
    r
}

fn view(cfg: &Config, d: &DomainRow, spf: &str) -> Value {
    json!({
        "id": d.id, "name": d.name, "verified": d.verified_at.is_some(), "verified_at": d.verified_at,
        "checks": d.checks, "last_checked_at": d.last_checked_at, "records": records(cfg, d, spf),
        "tracking_host": d.tracking_host, "tracking_verified": d.tracking_verified_at.is_some(),
    })
}

// ---------- checks (pure) ----------

fn tag<'a>(record: &'a str, name: &str) -> Option<&'a str> {
    record.split(';').map(str::trim).find_map(|kv| kv.split_once('=').filter(|(k, _)| k.trim().eq_ignore_ascii_case(name)).map(|(_, v)| v.trim()))
}

pub fn dkim_ok(txts: &[String], public: &str) -> bool {
    txts.iter().any(|t| tag(t, "p").is_some_and(|p| p.replace(char::is_whitespace, "") == public))
}

pub fn spf_ok(txts: &[String], expected: &str) -> bool {
    let mechs: Vec<&str> = expected.split_whitespace().filter(|m| m.starts_with("include:") || m.starts_with("ip4:")).collect();
    txts.iter()
        .filter(|t| t.trim_start().to_ascii_lowercase().starts_with("v=spf1"))
        .any(|t| mechs.iter().all(|m| t.split_whitespace().any(|w| w.trim_start_matches('+').eq_ignore_ascii_case(m))))
}

pub fn dmarc_ok(txts: &[String]) -> bool {
    txts.iter().any(|t| t.trim_start().to_ascii_uppercase().starts_with("V=DMARC1"))
}

pub fn mx_ok(hosts: &[String], expected: &str) -> bool {
    hosts.iter().any(|h| h.eq_ignore_ascii_case(expected.trim_end_matches('.')))
}

/// `a.b.example.com` -> [a.b.example.com, b.example.com, example.com]. Naive about public suffixes,
/// which only means one wasted lookup (e.g. `_dmarc.co.in`).
fn self_and_parents(domain: &str) -> Vec<String> {
    let labels: Vec<&str> = domain.split('.').collect();
    (0..labels.len().saturating_sub(1)).map(|i| labels[i..].join(".")).collect()
}

async fn run_checks(cfg: &Config, pool: &PgPool, resolver: &Resolver, id: Uuid) -> anyhow::Result<DomainRow> {
    let d: DomainRow = sqlx::query_as("select * from domains where id = $1").bind(id).fetch_one(pool).await?;
    let spf = spf_value(cfg, pool).await?;
    let dkim = dkim_ok(&resolver.txt(&format!("{}._domainkey.{}", d.dkim_selector, d.name)).await?, &d.dkim_public);
    let rp_mx = mx_ok(&resolver.mx_hosts(&d.return_path_host).await?, &cfg.bounce_mx_host);
    let rp_spf = spf_ok(&resolver.txt(&d.return_path_host).await?, &spf);
    let mut dmarc = false;
    for name in self_and_parents(&d.name) {
        if dmarc_ok(&resolver.txt(&format!("_dmarc.{name}")).await?) {
            dmarc = true;
            break;
        }
    }
    let all = dkim && rp_mx && rp_spf && dmarc;
    let mut checks = json!({ "dkim": dkim, "return_path_mx": rp_mx, "return_path_spf": rp_spf, "dmarc": dmarc });
    // Tracking host: resolves (CNAME or A) to the same addresses as our public host. Doesn't gate sending.
    let tracking = match &d.tracking_host {
        Some(host) => {
            let ours = resolver.ipv4s(&public_host(cfg)).await.unwrap_or_default();
            let theirs = resolver.ipv4s(host).await.unwrap_or_default();
            let ok = !theirs.is_empty() && theirs.iter().all(|ip| ours.contains(ip));
            checks["tracking"] = json!(ok);
            ok
        }
        None => false,
    };
    if !all && d.verified_at.is_some() {
        tracing::warn!(domain = %d.name, %checks, "verified domain failed its DNS re-check; sending paused for it");
    }
    Ok(sqlx::query_as(
        "update domains set checks = $2, last_checked_at = now(),
             verified_at = case when $3 then coalesce(verified_at, now()) end,
             tracking_verified_at = case when $4 then coalesce(tracking_verified_at, now()) end
         where id = $1 returning *",
    )
    .bind(id)
    .bind(checks)
    .bind(all)
    .bind(tracking)
    .fetch_one(pool)
    .await?)
}

/// Re-checks every verified domain once a day.
pub async fn reverify_loop(cfg: Arc<Config>, pool: PgPool, resolver: Arc<Resolver>) {
    loop {
        let due: Vec<Uuid> = sqlx::query_scalar(
            "select id from domains where verified_at is not null and (last_checked_at is null or last_checked_at < now() - interval '24 hours')",
        )
        .fetch_all(&pool)
        .await
        .unwrap_or_default();
        for id in due {
            match run_checks(&cfg, &pool, &resolver, id).await {
                // Only verified domains are re-checked, so an unverified result means its DNS just broke.
                Ok(d) if d.verified_at.is_none() => {
                    let tenant: Option<Uuid> =
                        sqlx::query_scalar("select tenant_id from domains where id = $1").bind(id).fetch_optional(&pool).await.unwrap_or(None);
                    if let Some(tid) = tenant {
                        let text = format!(
                            "The DNS records for {} no longer check out (results: {}), so mail from it is refused until \
                             they're fixed.\n\nSee what's missing and check again: {}/domains/{id}",
                            d.name, d.checks, cfg.public_base_url
                        );
                        crate::users::mail_owners(&pool, &cfg, tid, &format!("Action needed: {} stopped verifying", d.name), &text).await;
                    }
                }
                Ok(_) => {}
                Err(e) => tracing::warn!(%id, error = %format!("{e:#}"), "domain re-check failed (DNS error); will retry"),
            }
        }
        tokio::time::sleep(Duration::from_secs(3600)).await;
    }
}

// ---------- API ----------

#[derive(Deserialize)]
pub struct CreateDomain {
    name: String,
}

fn valid_domain(name: &str) -> bool {
    let labels: Vec<&str> = name.split('.').collect();
    name.len() <= 253
        && labels.len() >= 2
        && labels.iter().all(|l| {
            !l.is_empty() && l.len() <= 63 && !l.starts_with('-') && !l.ends_with('-') && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

pub async fn create(State(state): State<AppState>, headers: HeaderMap, Json(req): Json<CreateDomain>) -> Result<(StatusCode, Json<Value>), ApiError> {
    let tenant = auth(&state, &headers).await?;
    let name = req.name.trim().trim_end_matches('.').to_ascii_lowercase();
    if !valid_domain(&name) {
        return Err(bad("`name` is not a valid domain"));
    }
    let count: i64 = sqlx::query_scalar("select count(*) from domains where tenant_id = $1").bind(tenant.id).fetch_one(&state.pool).await?;
    if count >= MAX_DOMAINS {
        return Err(bad(format!("at most {MAX_DOMAINS} domains per account")));
    }
    let taken: bool = sqlx::query_scalar("select exists (select 1 from domains where name = $1)").bind(&name).fetch_one(&state.pool).await?;
    if taken {
        return Err(ApiError(StatusCode::CONFLICT, "domain is already registered".into()));
    }
    let created = admin::add_domain(&state.cfg, &state.pool, tenant.id, &name)
        .await
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, format!("could not create domain: {e}")))?;
    let d: DomainRow = sqlx::query_as("select * from domains where name = $1").bind(&created.name).fetch_one(&state.pool).await?;
    let spf = spf_value(&state.cfg, &state.pool).await?;
    Ok((StatusCode::CREATED, Json(view(&state.cfg, &d, &spf))))
}

pub async fn list(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    let tenant = auth(&state, &headers).await?;
    let rows: Vec<DomainRow> = sqlx::query_as("select * from domains where tenant_id = $1 order by created_at")
        .bind(tenant.id)
        .fetch_all(&state.pool)
        .await?;
    let spf = spf_value(&state.cfg, &state.pool).await?;
    Ok(Json(json!({ "data": rows.iter().map(|d| view(&state.cfg, d, &spf)).collect::<Vec<_>>() })))
}

async fn owned(state: &AppState, tenant_id: Uuid, id: Uuid) -> Result<DomainRow, ApiError> {
    sqlx::query_as("select * from domains where id = $1 and tenant_id = $2")
        .bind(id)
        .bind(tenant_id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "domain not found".into()))
}

pub async fn get(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Result<Json<Value>, ApiError> {
    let tenant = auth(&state, &headers).await?;
    let d = owned(&state, tenant.id, id).await?;
    let spf = spf_value(&state.cfg, &state.pool).await?;
    Ok(Json(view(&state.cfg, &d, &spf)))
}

pub async fn verify(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Result<Json<Value>, ApiError> {
    let tenant = auth(&state, &headers).await?;
    owned(&state, tenant.id, id).await?;
    let d = run_checks(&state.cfg, &state.pool, &state.resolver, id)
        .await
        .map_err(|e| ApiError(StatusCode::BAD_GATEWAY, format!("DNS lookup failed, try again: {e}")))?;
    let spf = spf_value(&state.cfg, &state.pool).await?;
    Ok(Json(view(&state.cfg, &d, &spf)))
}

#[derive(Deserialize)]
pub struct UpdateDomain {
    /// e.g. "links.acme.com"; must be under the domain. Null removes it.
    tracking_host: Option<String>,
}

/// PATCH /v1/domains/{id}: set or clear the tracking host, then re-check DNS.
pub async fn update(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(req): Json<UpdateDomain>,
) -> Result<Json<Value>, ApiError> {
    let tenant = auth(&state, &headers).await?;
    let d = owned(&state, tenant.id, id).await?;
    let host = req.tracking_host.map(|h| h.trim().trim_end_matches('.').to_ascii_lowercase()).filter(|h| !h.is_empty());
    if let Some(h) = &host
        && (!valid_domain(h) || !h.ends_with(&format!(".{}", d.name)))
    {
        return Err(bad(format!("`tracking_host` must be a subdomain of {}, e.g. links.{}", d.name, d.name)));
    }
    sqlx::query("update domains set tracking_host = $2, tracking_verified_at = null where id = $1")
        .bind(id)
        .bind(&host)
        .execute(&state.pool)
        .await
        .map_err(|e| match &e {
            sqlx::Error::Database(db) if db.is_unique_violation() => ApiError(StatusCode::CONFLICT, "this tracking host is already in use".into()),
            _ => e.into(),
        })?;
    let d = run_checks(&state.cfg, &state.pool, &state.resolver, id).await.map_err(|e| {
        tracing::warn!(error = %e, "DNS check after tracking host change failed");
        ApiError(StatusCode::BAD_GATEWAY, "saved, but the DNS check failed; try verify again".into())
    })?;
    let spf = spf_value(&state.cfg, &state.pool).await?;
    Ok(Json(view(&state.cfg, &d, &spf)))
}

#[derive(Deserialize)]
pub struct TlsAsk {
    domain: String,
}

/// GET /internal/tls-ask?domain=: Caddy's on-demand TLS asks before getting a certificate for a host.
/// Yes only for our public host and verified tracking hosts, so nobody can make us request certificates.
pub async fn tls_ask(State(state): State<AppState>, axum::extract::Query(q): axum::extract::Query<TlsAsk>) -> Result<StatusCode, ApiError> {
    let host = q.domain.trim().trim_end_matches('.').to_ascii_lowercase();
    if host == public_host(&state.cfg) {
        return Ok(StatusCode::OK);
    }
    let ok: bool = sqlx::query_scalar("select exists (select 1 from domains where tracking_host = $1 and tracking_verified_at is not null)")
        .bind(&host)
        .fetch_one(&state.pool)
        .await?;
    Ok(if ok { StatusCode::OK } else { StatusCode::NOT_FOUND })
}

pub async fn delete(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Result<StatusCode, ApiError> {
    let tenant = auth(&state, &headers).await?;
    owned(&state, tenant.id, id).await?;
    let used: bool = sqlx::query_scalar("select exists (select 1 from messages where domain_id = $1)").bind(id).fetch_one(&state.pool).await?;
    if used {
        return Err(ApiError(StatusCode::CONFLICT, "domain has sent mail; its history is kept, so it can't be deleted".into()));
    }
    sqlx::query("delete from domains where id = $1").bind(id).execute(&state.pool).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn record_checks() {
        assert!(dkim_ok(&v(&["v=DKIM1; k=rsa; p=MIIB AQAB"]), "MIIBAQAB"), "split TXT strings rejoin");
        assert!(!dkim_ok(&v(&["v=DKIM1; k=rsa; p=OTHER"]), "MIIBAQAB"));
        assert!(spf_ok(&v(&["v=spf1 include:_spf.sq.example -all"]), "v=spf1 include:_spf.sq.example -all"));
        assert!(spf_ok(&v(&["v=spf1 ip4:1.2.3.4 ip4:5.6.7.8 ~all"]), "v=spf1 ip4:1.2.3.4 ip4:5.6.7.8 -all"));
        assert!(!spf_ok(&v(&["v=spf1 ip4:1.2.3.4 -all"]), "v=spf1 ip4:1.2.3.4 ip4:5.6.7.8 -all"), "every egress IP must be listed");
        assert!(!spf_ok(&v(&["google-site-verification=x"]), "v=spf1 include:a -all"));
        assert!(dmarc_ok(&v(&["v=DMARC1; p=none"])) && !dmarc_ok(&v(&["v=spf1 -all"])));
        assert!(mx_ok(&v(&["mx.sq.example"]), "MX.sq.example."));
        assert_eq!(self_and_parents("mail.acme.co.in"), ["mail.acme.co.in", "acme.co.in", "co.in"]);
        assert!(valid_domain("mail.acme.com") && !valid_domain("acme") && !valid_domain("-a.com") && !valid_domain("a..com"));
    }
}
