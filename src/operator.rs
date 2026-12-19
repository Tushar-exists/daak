//! Operator console API (/admin, operator logins only): vet and manage tenants, review broadcasts,
//! watch the queue, IPs and warmup, and work the abuse desk.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::{ApiError, AppState, bad};
use crate::users::require_operator;

type Ts = chrono::DateTime<chrono::Utc>;

fn not_found(what: &str) -> ApiError {
    ApiError(StatusCode::NOT_FOUND, format!("{what} not found"))
}

/// GET /admin/overview: the numbers an operator checks first.
pub async fn overview(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    require_operator(&state, &headers).await?;
    let tenants: Vec<(String, i64)> = sqlx::query_as("select status, count(*) from tenants group by status").fetch_all(&state.pool).await?;
    let queue: Vec<(String, i64)> = sqlx::query_as(
        "select state, count(*) from messages where state in ('queued', 'deferred', 'sending', 'held') group by state",
    )
    .fetch_all(&state.pool)
    .await?;
    let oldest_due: Option<f64> = sqlx::query_scalar(
        "select extract(epoch from now() - min(next_attempt_at))::float8 from messages
         where state in ('queued', 'deferred') and next_attempt_at <= now()",
    )
    .fetch_one(&state.pool)
    .await?;
    let day: Vec<(String, i64)> =
        sqlx::query_as("select type, count(*) from events where at > now() - interval '24 hours' group by type").fetch_all(&state.pool).await?;
    let pending_reviews: i64 =
        sqlx::query_scalar("select count(*) from broadcasts where review_state = 'pending'").fetch_one(&state.pool).await?;
    let open_abuse: i64 = sqlx::query_scalar("select count(*) from abuse_reports where handled_at is null").fetch_one(&state.pool).await?;
    let paused_pairs: i64 = sqlx::query_scalar("select count(*) from ip_sites where paused_until > now()").fetch_one(&state.pool).await?;
    let ips: i64 = sqlx::query_scalar("select count(*) from egress_ips where active").fetch_one(&state.pool).await?;
    let map = |v: Vec<(String, i64)>| v.into_iter().map(|(k, n)| (k, json!(n))).collect::<serde_json::Map<_, _>>();
    Ok(Json(json!({
        "tenants": map(tenants), "queue": map(queue), "oldest_due_seconds": oldest_due.map(|s| s.max(0.0).round()),
        "last_24h": map(day), "pending_reviews": pending_reviews, "open_abuse_reports": open_abuse,
        "paused_ip_sites": paused_pairs, "active_ips": ips,
    })))
}

#[derive(Deserialize)]
pub struct TenantQuery {
    status: Option<String>,
}

#[derive(sqlx::FromRow)]
struct TenantRow {
    id: Uuid,
    name: String,
    status: String,
    pool: String,
    daily_quota: i32,
    used_today: i32,
    transactional_allowed: bool,
    review_broadcasts: bool,
    track_opens: bool,
    track_clicks: bool,
    website: Option<String>,
    use_case: Option<String>,
    pause_reason: Option<String>,
    owner_email: Option<String>,
    created_at: Ts,
    approved_at: Option<Ts>,
    sent_7d: i64,
    bounced_7d: i64,
    complained_7d: i64,
}

impl TenantRow {
    fn json(self) -> Value {
        json!({
            "id": self.id, "name": self.name, "status": self.status, "pool": self.pool, "daily_quota": self.daily_quota,
            "used_today": self.used_today, "transactional_allowed": self.transactional_allowed,
            "review_broadcasts": self.review_broadcasts, "track_opens": self.track_opens, "track_clicks": self.track_clicks,
            "website": self.website, "use_case": self.use_case, "pause_reason": self.pause_reason, "owner_email": self.owner_email,
            "created_at": self.created_at, "approved_at": self.approved_at,
            "last_7d": { "sent": self.sent_7d, "bounced": self.bounced_7d, "complained": self.complained_7d },
        })
    }
}

/// GET /admin/tenants: every account with today's usage and 7-day outcomes.
pub async fn tenants(State(state): State<AppState>, headers: HeaderMap, Query(q): Query<TenantQuery>) -> Result<Json<Value>, ApiError> {
    require_operator(&state, &headers).await?;
    let rows: Vec<TenantRow> = sqlx::query_as(
        "select t.id, t.name, t.status, t.pool, t.daily_quota, coalesce(u.accepted, 0) as used_today, t.transactional_allowed,
                t.review_broadcasts, t.track_opens, t.track_clicks, t.website, t.use_case, t.pause_reason,
                (select email from users where tenant_id = t.id and role = 'owner' order by created_at limit 1) as owner_email,
                t.created_at, t.approved_at,
                count(e.id) filter (where e.type = 'sent') as sent_7d,
                count(e.id) filter (where e.type = 'bounced') as bounced_7d,
                count(e.id) filter (where e.type = 'complained') as complained_7d
         from tenants t
         left join tenant_usage u on u.tenant_id = t.id and u.day = current_date
         left join events e on e.tenant_id = t.id and e.at > now() - interval '7 days' and e.type in ('sent', 'bounced', 'complained')
         where ($1::text is null or t.status = $1)
         group by t.id, u.accepted
         order by (t.status = 'pending') desc, t.created_at desc",
    )
    .bind(&q.status)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": rows.into_iter().map(TenantRow::json).collect::<Vec<_>>() })))
}

/// GET /admin/tenants/{id}: one account with its domains and users.
pub async fn tenant(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Result<Json<Value>, ApiError> {
    require_operator(&state, &headers).await?;
    let row: Option<TenantRow> = sqlx::query_as(
        "select t.id, t.name, t.status, t.pool, t.daily_quota, coalesce(u.accepted, 0) as used_today, t.transactional_allowed,
                t.review_broadcasts, t.track_opens, t.track_clicks, t.website, t.use_case, t.pause_reason,
                (select email from users where tenant_id = t.id and role = 'owner' order by created_at limit 1) as owner_email,
                t.created_at, t.approved_at,
                (select count(*) from events where tenant_id = t.id and at > now() - interval '7 days' and type = 'sent') as sent_7d,
                (select count(*) from events where tenant_id = t.id and at > now() - interval '7 days' and type = 'bounced') as bounced_7d,
                (select count(*) from events where tenant_id = t.id and at > now() - interval '7 days' and type = 'complained') as complained_7d
         from tenants t left join tenant_usage u on u.tenant_id = t.id and u.day = current_date
         where t.id = $1",
    )
    .bind(id)
    .fetch_optional(&state.pool)
    .await?;
    let mut out = row.ok_or_else(|| not_found("tenant"))?.json();
    let domains: Vec<(String, Option<Ts>, Ts)> =
        sqlx::query_as("select name, verified_at, created_at from domains where tenant_id = $1 order by name")
            .bind(id)
            .fetch_all(&state.pool)
            .await?;
    let users: Vec<(String, Option<String>, String, bool, Option<Ts>)> = sqlx::query_as(
        "select email, name, role, password_hash is not null, last_login_at from users where tenant_id = $1 order by created_at",
    )
    .bind(id)
    .fetch_all(&state.pool)
    .await?;
    out["domains"] = domains.into_iter().map(|(n, v, c)| json!({ "name": n, "verified_at": v, "created_at": c })).collect();
    out["users"] = users
        .into_iter()
        .map(|(e, n, r, a, l)| json!({ "email": e, "name": n, "role": r, "status": if a { "active" } else { "invited" }, "last_login_at": l }))
        .collect();
    Ok(Json(out))
}

#[derive(Deserialize)]
pub struct NewTenant {
    name: String,
    owner_email: String,
    #[serde(default)]
    transactional_allowed: bool,
}

/// POST /admin/tenants: invite-only onboarding. Creates an active account and an owner invite link.
pub async fn create_tenant(State(state): State<AppState>, headers: HeaderMap, Json(r): Json<NewTenant>) -> Result<(StatusCode, Json<Value>), ApiError> {
    require_operator(&state, &headers).await?;
    if r.name.trim().is_empty() || r.name.len() > 100 {
        return Err(bad("`name` must be 1-100 characters"));
    }
    let email = r.owner_email.trim().to_ascii_lowercase();
    if crate::domain_of(&email).is_none() {
        return Err(bad("`owner_email` is not an email address"));
    }
    let taken: bool = sqlx::query_scalar("select exists (select 1 from users where email = $1)").bind(&email).fetch_one(&state.pool).await?;
    if taken {
        return Err(ApiError(StatusCode::CONFLICT, "this email already has a login".into()));
    }
    let (tenant_id, _key) = crate::admin::create_tenant(&state.pool, r.name.trim(), r.transactional_allowed).await.map_err(internal)?;
    // The CLI hands out an API key; here the owner creates their own from the dashboard.
    sqlx::query("update api_keys set revoked_at = now() where tenant_id = $1").bind(tenant_id).execute(&state.pool).await?;
    sqlx::query("update tenants set approved_at = now() where id = $1").bind(tenant_id).execute(&state.pool).await?;
    let user_id = Uuid::new_v4();
    sqlx::query("insert into users (id, tenant_id, email, role) values ($1, $2, $3, 'owner')")
        .bind(user_id)
        .bind(tenant_id)
        .bind(&email)
        .execute(&state.pool)
        .await?;
    let link = crate::users::issue_link(&state.pool, &state.cfg, user_id, "invite").await.map_err(internal)?;
    Ok((StatusCode::CREATED, Json(json!({ "id": tenant_id, "owner_email": email, "invite_url": link }))))
}

fn internal(e: anyhow::Error) -> ApiError {
    tracing::error!(error = %format!("{e:#}"), "internal error");
    ApiError(StatusCode::INTERNAL_SERVER_ERROR, "internal error".into())
}

#[derive(Deserialize)]
pub struct TenantPatch {
    status: Option<String>,
    pool: Option<String>,
    daily_quota: Option<i32>,
    transactional_allowed: Option<bool>,
    review_broadcasts: Option<bool>,
    reason: Option<String>,
}

/// PATCH /admin/tenants/{id}: approve/reject/pause/resume, move pools, change quota and lanes.
pub async fn update_tenant(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(p): Json<TenantPatch>,
) -> Result<Json<Value>, ApiError> {
    let op = require_operator(&state, &headers).await?;
    if let Some(s) = &p.status
        && !["active", "paused", "rejected"].contains(&s.as_str())
    {
        return Err(bad("`status` must be active, paused or rejected"));
    }
    if let Some(pool) = &p.pool
        && !["shared", "probation"].contains(&pool.as_str())
    {
        return Err(bad("`pool` must be shared or probation"));
    }
    if p.daily_quota.is_some_and(|q| q < 0) {
        return Err(bad("`daily_quota` must be zero or more"));
    }
    let before: Option<(String, bool)> = sqlx::query_as(
        "select t.status, exists (select 1 from users u where u.tenant_id = t.id and u.role = 'owner' and u.email_verified_at is not null)
         from tenants t where t.id = $1",
    )
    .bind(id)
    .fetch_optional(&state.pool)
    .await?;
    let (old_status, owner_verified) = before.ok_or_else(|| not_found("tenant"))?;
    if p.status.as_deref() == Some("active") && old_status == "pending" && !owner_verified {
        return Err(bad("the owner hasn't confirmed their email yet; approve after they do"));
    }
    if old_status == "closed" && p.status.is_some() {
        return Err(bad("this account was closed by its owner"));
    }
    let reason = p.reason.clone().unwrap_or_else(|| format!("by operator {}", op.email));
    let n = sqlx::query(
        "update tenants set
             status = coalesce($2, status),
             approved_at = case when $2 = 'active' and approved_at is null then now() else approved_at end,
             pause_reason = case when $2 = 'active' then null when $2 in ('paused', 'rejected') then $7 else pause_reason end,
             paused_at = case when $2 = 'active' then null when $2 = 'paused' then now() else paused_at end,
             pool = coalesce($3, pool),
             daily_quota = coalesce($4, daily_quota),
             transactional_allowed = coalesce($5, transactional_allowed),
             review_broadcasts = coalesce($6, review_broadcasts)
         where id = $1",
    )
    .bind(id)
    .bind(&p.status)
    .bind(&p.pool)
    .bind(p.daily_quota)
    .bind(p.transactional_allowed)
    .bind(p.review_broadcasts)
    .bind(&reason)
    .execute(&state.pool)
    .await?
    .rows_affected();
    if n == 0 {
        return Err(not_found("tenant"));
    }
    tracing::info!(tenant = %id, operator = %op.email, status = ?p.status, pool = ?p.pool, quota = ?p.daily_quota, "tenant updated");
    if let Some(new_status) = p.status.as_deref().filter(|s| *s != old_status) {
        let base = &state.cfg.public_base_url;
        let mail = match (old_status.as_str(), new_status) {
            ("pending", "active") => Some(("Your Daak account is approved", format!(
                "Good news: your Daak account is approved and can send now.\n\nNext steps:\n\
                 1. Add and verify your sending domain: {base}/domains\n2. Create an API key: {base}/api-keys\n\
                 3. Send your first email: {base}/quickstart\n\nNew accounts start on the Free plan (100 emails a day)."))),
            ("pending", "rejected") => Some(("About your Daak account", format!(
                "We reviewed your Daak signup and can't approve it.\n\nReason: {}\n\nIf you think this is a mistake, reply to this email.",
                p.reason.as_deref().unwrap_or("it doesn't fit our acceptable use policy")))),
            (_, "paused") => Some(("Sending is paused on your Daak account", format!(
                "We paused sending on your Daak account.\n\nReason: {reason}\n\nMessages already queued will wait. \
                 Reply to this email to sort it out; we'll resume sending once it's fixed."))),
            ("paused", "active") => Some(("Sending is back on for your Daak account", format!(
                "Sending is resumed on your Daak account. Queued messages are going out now.\n\n{base}/"))),
            _ => None,
        };
        if let Some((subject, text)) = mail {
            crate::users::mail_owners(&state.pool, &state.cfg, id, subject, &text).await;
        }
    }
    tenant(State(state), headers, Path(id)).await
}

/// GET /admin/reviews: broadcasts waiting for a human, with their content.
pub async fn reviews(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    require_operator(&state, &headers).await?;
    let rows: Vec<(Uuid, Uuid, String, String, String, Option<String>, Option<String>, i32, Ts, i64)> = sqlx::query_as(
        "select b.id, b.tenant_id, t.name, b.mail_from, b.subject, b.text_body, b.html_body, b.total, b.created_at,
                (select count(*) from messages m where m.broadcast_id = b.id and m.state = 'held')
         from broadcasts b join tenants t on t.id = b.tenant_id
         where b.review_state = 'pending' and b.cancelled_at is null order by b.created_at",
    )
    .fetch_all(&state.pool)
    .await?;
    let data: Vec<Value> = rows
        .into_iter()
        .map(|(id, tid, tname, from, subject, text, html, total, created_at, held)| {
            json!({ "id": id, "tenant_id": tid, "tenant_name": tname, "from": from, "subject": subject, "text": text,
                    "html": html, "total": total, "held": held, "created_at": created_at })
        })
        .collect();
    Ok(Json(json!({ "data": data })))
}

#[derive(Deserialize, Default)]
pub struct ReviewDecision {
    #[serde(default)]
    trust_tenant: bool,
}

/// POST /admin/broadcasts/{id}/approve: release held messages; `trust_tenant` stops future reviews.
pub async fn approve_broadcast(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    let op = require_operator(&state, &headers).await?;
    // The body is optional: empty means "approve once".
    let trust = if body.iter().all(u8::is_ascii_whitespace) {
        false
    } else {
        serde_json::from_slice::<ReviewDecision>(&body).map_err(|e| bad(format!("invalid JSON: {e}")))?.trust_tenant
    };
    let mut tx = state.pool.begin().await?;
    let row: Option<(Uuid, String)> = sqlx::query_as(
        "update broadcasts set review_state = 'approved' where id = $1 and review_state = 'pending' and cancelled_at is null
         returning tenant_id, lane",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let (tenant_id, lane) = row.ok_or_else(|| not_found("pending broadcast"))?;
    let lifetime_hours = crate::Lane::parse(&lane).lifetime().num_hours() as i32;
    let released = sqlx::query(
        "update messages m set state = 'queued', next_attempt_at = greatest(b.send_at, now()),
                expires_at = greatest(b.send_at, now()) + make_interval(hours => $2), updated_at = now()
         from broadcasts b where b.id = m.broadcast_id and m.broadcast_id = $1 and m.state = 'held'",
    )
    .bind(id)
    .bind(lifetime_hours)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if trust {
        sqlx::query("update tenants set review_broadcasts = false where id = $1").bind(tenant_id).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    tracing::info!(broadcast = %id, operator = %op.email, released, trust, "broadcast approved");
    Ok(Json(json!({ "id": id, "review_state": "approved", "released": released })))
}

/// POST /admin/broadcasts/{id}/reject: cancel everything held.
pub async fn reject_broadcast(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Result<Json<Value>, ApiError> {
    let op = require_operator(&state, &headers).await?;
    let mut tx = state.pool.begin().await?;
    let n = sqlx::query("update broadcasts set review_state = 'rejected', cancelled_at = now() where id = $1 and review_state = 'pending'")
        .bind(id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if n == 0 {
        return Err(not_found("pending broadcast"));
    }
    let cancelled = sqlx::query(
        "with c as (
             update messages set state = 'cancelled', attachments = null, updated_at = now() where broadcast_id = $1 and state = 'held'
             returning id, tenant_id
         )
         insert into events (tenant_id, message_id, type, detail) select tenant_id, id, 'cancelled', 'rejected in review' from c",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    tx.commit().await?;
    tracing::info!(broadcast = %id, operator = %op.email, cancelled, "broadcast rejected");
    Ok(Json(json!({ "id": id, "review_state": "rejected", "cancelled": cancelled })))
}

/// GET /admin/ips: sending IPs with warmup state per site.
pub async fn ips(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    require_operator(&state, &headers).await?;
    let ips: Vec<(Uuid, String, String, String, i32, bool, Ts, Vec<String>, bool, Option<Ts>)> = sqlx::query_as(
        "select id, ip, ehlo_name, pool, weight, active, created_at, listed_on, blocked, listed_checked_at from egress_ips order by pool, ip",
    )
            .fetch_all(&state.pool)
            .await?;
    let sites: Vec<(Uuid, String, i32, i32, chrono::NaiveDate, Option<Ts>, Option<String>, i32, Ts)> = sqlx::query_as(
        "select ip_id, site, daily_cap, sent_today, day, paused_until, pause_reason, gate_failures, reviewed_at from ip_sites order by site",
    )
    .fetch_all(&state.pool)
    .await?;
    let today = chrono::Utc::now().date_naive();
    let data: Vec<Value> = ips
        .into_iter()
        .map(|(id, ip, ehlo, pool, weight, active, created_at, listed_on, blocked, listed_checked_at)| {
            let s: Vec<Value> = sites
                .iter()
                .filter(|s| s.0 == id)
                .map(|(_, site, cap, sent, day, paused_until, reason, failures, reviewed_at)| {
                    let paused = paused_until.filter(|p| *p > chrono::Utc::now());
                    json!({ "site": site, "daily_cap": cap, "sent_today": if *day == today { *sent } else { 0 },
                            "paused_until": paused, "pause_reason": paused.and(reason.clone()), "gate_failures": failures,
                            "reviewed_at": reviewed_at })
                })
                .collect();
            json!({ "id": id, "ip": ip, "ehlo_name": ehlo, "pool": pool, "weight": weight, "active": active, "created_at": created_at,
                    "listed_on": listed_on, "blocked": blocked, "listed_checked_at": listed_checked_at, "sites": s })
        })
        .collect();
    Ok(Json(json!({ "data": data })))
}

#[derive(Deserialize)]
pub struct NewIp {
    ip: String,
    ehlo_name: String,
    pool: String,
    weight: Option<i32>,
}

/// POST /admin/ips: register a sending IP. Its PTR must match `ehlo_name` (forward-confirmed) outside dev mode.
pub async fn add_ip(State(state): State<AppState>, headers: HeaderMap, Json(r): Json<NewIp>) -> Result<(StatusCode, Json<Value>), ApiError> {
    require_operator(&state, &headers).await?;
    if !state.cfg.dev_mode()
        && let Err(e) = crate::admin::check_fcrdns(&state.resolver, &r.ip, &r.ehlo_name).await
    {
        return Err(bad(format!("{e:#}")));
    }
    let id = crate::admin::add_ip(&state.pool, &r.ip, &r.ehlo_name, &r.pool, r.weight.unwrap_or(10))
        .await
        .map_err(|e| bad(format!("{e:#}")))?;
    Ok((StatusCode::CREATED, Json(json!({ "id": id }))))
}

#[derive(Deserialize)]
pub struct IpPatch {
    active: Option<bool>,
    weight: Option<i32>,
}

/// PATCH /admin/ips/{id}: take an IP out of rotation, or change its share.
pub async fn update_ip(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>, Json(p): Json<IpPatch>) -> Result<Json<Value>, ApiError> {
    require_operator(&state, &headers).await?;
    if p.weight.is_some_and(|w| w < 1) {
        return Err(bad("`weight` must be at least 1"));
    }
    let n = sqlx::query("update egress_ips set active = coalesce($2, active), weight = coalesce($3, weight) where id = $1")
        .bind(id)
        .bind(p.active)
        .bind(p.weight)
        .execute(&state.pool)
        .await?
        .rows_affected();
    if n == 0 {
        return Err(not_found("IP"));
    }
    Ok(Json(json!({ "id": id, "updated": true })))
}

/// POST /admin/ips/{id}/sites/{site}/resume: lift a pause early (after a delisting, say).
pub async fn resume_site(State(state): State<AppState>, headers: HeaderMap, Path((id, site)): Path<(Uuid, String)>) -> Result<Json<Value>, ApiError> {
    let op = require_operator(&state, &headers).await?;
    let n = sqlx::query("update ip_sites set paused_until = null, pause_reason = null where ip_id = $1 and site = $2")
        .bind(id)
        .bind(&site)
        .execute(&state.pool)
        .await?
        .rows_affected();
    if n == 0 {
        return Err(not_found("IP/site pair"));
    }
    tracing::info!(ip = %id, site, operator = %op.email, "IP/site pause lifted");
    Ok(Json(json!({ "ip_id": id, "site": site, "paused_until": null })))
}

/// GET /admin/queue: what's waiting, by site and by tenant.
pub async fn queue(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    require_operator(&state, &headers).await?;
    let by_site: Vec<(Option<String>, i64, i64, Option<f64>)> = sqlx::query_as(
        "select coalesce(site, rcpt_domain), count(*) filter (where state = 'queued'), count(*) filter (where state = 'deferred'),
                extract(epoch from now() - min(created_at))::float8
         from messages where state in ('queued', 'deferred') group by 1 order by count(*) desc limit 50",
    )
    .fetch_all(&state.pool)
    .await?;
    let by_tenant: Vec<(Uuid, String, i64, i64, i64)> = sqlx::query_as(
        "select t.id, t.name, count(*) filter (where m.state = 'queued'), count(*) filter (where m.state = 'deferred'),
                count(*) filter (where m.state = 'held')
         from messages m join tenants t on t.id = m.tenant_id
         where m.state in ('queued', 'deferred', 'held') group by t.id, t.name order by count(*) desc limit 50",
    )
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({
        "by_site": by_site.into_iter().map(|(s, q, d, age)| json!({ "site": s, "queued": q, "deferred": d, "oldest_seconds": age.map(f64::round) })).collect::<Vec<_>>(),
        "by_tenant": by_tenant.into_iter().map(|(id, n, q, d, h)| json!({ "tenant_id": id, "name": n, "queued": q, "deferred": d, "held": h })).collect::<Vec<_>>(),
    })))
}

#[derive(Deserialize)]
pub struct AbuseQuery {
    #[serde(default)]
    all: bool,
}

/// GET /admin/abuse: reports to fbl@/abuse@/postmaster@ that weren't matched automatically.
pub async fn abuse(State(state): State<AppState>, headers: HeaderMap, Query(q): Query<AbuseQuery>) -> Result<Json<Value>, ApiError> {
    require_operator(&state, &headers).await?;
    let rows: Vec<(Uuid, String, bool, Vec<u8>, Option<Ts>, Ts)> = sqlx::query_as(
        "select id, rcpt, is_arf, raw, handled_at, received_at from abuse_reports
         where $1 or handled_at is null order by received_at desc limit 200",
    )
    .bind(q.all)
    .fetch_all(&state.pool)
    .await?;
    let data: Vec<Value> = rows
        .into_iter()
        .map(|(id, rcpt, arf, raw, handled, received)| {
            let text = String::from_utf8_lossy(&raw[..raw.len().min(64 * 1024)]).into_owned();
            let subject = text.lines().find_map(|l| l.strip_prefix("Subject:").map(|s| s.trim().to_string()));
            let from = text.lines().find_map(|l| l.strip_prefix("From:").map(|s| s.trim().to_string()));
            json!({ "id": id, "to": rcpt, "is_arf": arf, "from": from, "subject": subject, "raw": text,
                    "handled_at": handled, "received_at": received })
        })
        .collect();
    Ok(Json(json!({ "data": data })))
}

/// POST /admin/abuse/{id}/handled
pub async fn abuse_handled(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Result<Json<Value>, ApiError> {
    require_operator(&state, &headers).await?;
    let n = sqlx::query("update abuse_reports set handled_at = coalesce(handled_at, now()) where id = $1")
        .bind(id)
        .execute(&state.pool)
        .await?
        .rows_affected();
    if n == 0 {
        return Err(not_found("report"));
    }
    Ok(Json(json!({ "id": id, "handled": true })))
}
