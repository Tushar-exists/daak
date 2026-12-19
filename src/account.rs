//! Account API: who am I, API keys, and the tenant's suppression list.
//! Global bad-mailbox suppressions are shared by every tenant, so they are never listed in bulk
//! (that would leak other tenants' recipients); a tenant can look up a single address instead.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::{ApiError, AppState, auth, bad};
use crate::{domain_of, new_api_key_for};

type Ts = chrono::DateTime<chrono::Utc>;

pub async fn me(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    let tenant = auth(&state, &headers).await?;
    let (name, status, pool, transactional): (String, String, String, bool) =
        sqlx::query_as("select name, status, pool, transactional_allowed from tenants where id = $1")
            .bind(tenant.id)
            .fetch_one(&state.pool)
            .await?;
    let today: Vec<(String, i64)> = sqlx::query_as(
        "select type, count(*) from events where tenant_id = $1 and not test
             and at >= date_trunc('day', now() at time zone 'utc') at time zone 'utc' group by type",
    )
    .bind(tenant.id)
    .fetch_all(&state.pool)
    .await?;
    let today: serde_json::Map<String, Value> = today.into_iter().map(|(k, v)| (k, json!(v))).collect();
    Ok(Json(json!({
        "id": tenant.id, "name": name, "status": status, "pool": pool,
        "transactional_allowed": transactional, "today": today,
    })))
}

// ---------- API keys ----------

#[derive(Deserialize, Default)]
#[serde(default)]
struct NewKey {
    name: Option<String>,
    /// Test keys simulate sends: nothing is delivered or counted, and they work before approval and verification.
    test: bool,
}

pub async fn create_key(State(state): State<AppState>, headers: HeaderMap, body: axum::body::Bytes) -> Result<(StatusCode, Json<Value>), ApiError> {
    let tenant = auth(&state, &headers).await?;
    let req: NewKey = if body.is_empty() { NewKey::default() } else { serde_json::from_slice(&body).map_err(|_| bad("body must be JSON"))? };
    let name = req.name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty());
    if name.as_ref().is_some_and(|n| n.len() > 60) {
        return Err(bad("`name` is at most 60 characters"));
    }
    let active: i64 = sqlx::query_scalar("select count(*) from api_keys where tenant_id = $1 and revoked_at is null")
        .bind(tenant.id)
        .fetch_one(&state.pool)
        .await?;
    if active >= 20 {
        return Err(bad("at most 20 active API keys"));
    }
    let (key, hash, prefix) = new_api_key_for(req.test);
    let id = Uuid::new_v4();
    sqlx::query("insert into api_keys (id, tenant_id, key_hash, prefix, name, test) values ($1, $2, $3, $4, $5, $6)")
        .bind(id)
        .bind(tenant.id)
        .bind(hash)
        .bind(&prefix)
        .bind(&name)
        .bind(req.test)
        .execute(&state.pool)
        .await?;
    Ok((StatusCode::CREATED, Json(json!({ "id": id, "prefix": prefix, "name": name, "test": req.test, "key": key }))))
}

pub async fn list_keys(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    let tenant = auth(&state, &headers).await?;
    let rows: Vec<(Uuid, String, Option<String>, bool, Ts, Option<Ts>)> =
        sqlx::query_as("select id, prefix, name, test, created_at, revoked_at from api_keys where tenant_id = $1 order by created_at")
            .bind(tenant.id)
            .fetch_all(&state.pool)
            .await?;
    let data: Vec<Value> = rows
        .into_iter()
        .map(|(id, prefix, name, test, created_at, revoked_at)| {
            json!({ "id": id, "prefix": prefix, "name": name, "test": test, "created_at": created_at, "revoked_at": revoked_at })
        })
        .collect();
    Ok(Json(json!({ "data": data })))
}

pub async fn revoke_key(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Result<StatusCode, ApiError> {
    let tenant = auth(&state, &headers).await?;
    let n = sqlx::query("update api_keys set revoked_at = coalesce(revoked_at, now()) where id = $1 and tenant_id = $2")
        .bind(id)
        .bind(tenant.id)
        .execute(&state.pool)
        .await?
        .rows_affected();
    if n == 0 { Err(ApiError(StatusCode::NOT_FOUND, "API key not found".into())) } else { Ok(StatusCode::NO_CONTENT) }
}

// ---------- suppressions ----------

#[derive(Deserialize)]
pub struct ListQuery {
    /// Return rows created before this time (cursor from the previous page).
    before: Option<Ts>,
    limit: Option<i64>,
}

pub async fn list_suppressions(State(state): State<AppState>, headers: HeaderMap, Query(q): Query<ListQuery>) -> Result<Json<Value>, ApiError> {
    let tenant = auth(&state, &headers).await?;
    let limit = q.limit.unwrap_or(100).clamp(1, 1000);
    let rows: Vec<(String, String, String, Ts)> = sqlx::query_as(
        "select email, reason, scope, created_at from suppressions
         where tenant_id = $1 and created_at < coalesce($2, 'infinity'::timestamptz)
         order by created_at desc limit $3",
    )
    .bind(tenant.id)
    .bind(q.before)
    .bind(limit)
    .fetch_all(&state.pool)
    .await?;
    let next = (rows.len() as i64 == limit).then(|| rows.last().map(|r| r.3)).flatten();
    let data: Vec<Value> = rows
        .into_iter()
        .map(|(email, reason, scope, created_at)| json!({ "email": email, "reason": reason, "scope": scope, "created_at": created_at }))
        .collect();
    Ok(Json(json!({ "data": data, "next_before": next })))
}

/// Every suppression that applies to this address for this tenant, global ones included.
pub async fn get_suppression(State(state): State<AppState>, headers: HeaderMap, Path(email): Path<String>) -> Result<Json<Value>, ApiError> {
    let tenant = auth(&state, &headers).await?;
    let rows: Vec<(Option<Uuid>, String, String, Ts)> = sqlx::query_as(
        "select tenant_id, reason, scope, created_at from suppressions where email = $1 and (tenant_id is null or tenant_id = $2)",
    )
    .bind(email.to_ascii_lowercase())
    .bind(tenant.id)
    .fetch_all(&state.pool)
    .await?;
    let data: Vec<Value> = rows
        .into_iter()
        .map(|(t, reason, scope, created_at)| json!({ "global": t.is_none(), "reason": reason, "scope": scope, "created_at": created_at }))
        .collect();
    Ok(Json(json!({ "email": email.to_ascii_lowercase(), "suppressed": !data.is_empty(), "entries": data })))
}

#[derive(Deserialize)]
pub struct AddSuppression {
    email: String,
    reason: Option<String>,
    /// "all" (default) or "bulk" (still allows transactional mail).
    scope: Option<String>,
}

pub async fn add_suppression(State(state): State<AppState>, headers: HeaderMap, Json(req): Json<AddSuppression>) -> Result<StatusCode, ApiError> {
    let tenant = auth(&state, &headers).await?;
    domain_of(&req.email).ok_or_else(|| bad("`email` is not a valid address"))?;
    let reason = req.reason.as_deref().unwrap_or("manual");
    if !["manual", "unsubscribe", "complaint"].contains(&reason) {
        return Err(bad("`reason` must be manual, unsubscribe or complaint"));
    }
    let scope = req.scope.as_deref().unwrap_or("all");
    if !["all", "bulk"].contains(&scope) {
        return Err(bad("`scope` must be all or bulk"));
    }
    sqlx::query(
        "insert into suppressions (tenant_id, email, reason, scope) values ($1, $2, $3, $4)
         on conflict (coalesce(tenant_id, '00000000-0000-0000-0000-000000000000'::uuid), email)
         do update set reason = excluded.reason, scope = excluded.scope",
    )
    .bind(tenant.id)
    .bind(req.email.to_ascii_lowercase())
    .bind(reason)
    .bind(scope)
    .execute(&state.pool)
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Removes this tenant's own entry. Global bad-mailbox entries can't be removed by a tenant.
pub async fn delete_suppression(State(state): State<AppState>, headers: HeaderMap, Path(email): Path<String>) -> Result<StatusCode, ApiError> {
    let tenant = auth(&state, &headers).await?;
    let n = sqlx::query("delete from suppressions where tenant_id = $1 and email = $2")
        .bind(tenant.id)
        .bind(email.to_ascii_lowercase())
        .execute(&state.pool)
        .await?
        .rows_affected();
    if n == 1 {
        return Ok(StatusCode::NO_CONTENT);
    }
    let global: Option<String> = sqlx::query_scalar("select reason from suppressions where tenant_id is null and email = $1")
        .bind(email.to_ascii_lowercase())
        .fetch_optional(&state.pool)
        .await?;
    if let Some(reason) = global {
        let why = if reason == "mailbox_full" { "its mailbox stayed full" } else { "it hard-bounced" };
        Err(ApiError(StatusCode::CONFLICT, format!("this address is blocked for every sender because {why}; it can't be removed")))
    } else {
        Err(ApiError(StatusCode::NOT_FOUND, "no suppression for this address".into()))
    }
}

// ---------- Export and closing the account (owners, dashboard session only) ----------

async fn require_owner(state: &AppState, headers: &HeaderMap) -> Result<(crate::users::User, Uuid), ApiError> {
    let user = crate::users::require_user(state, headers).await?;
    let tenant_id = user.tenant_id.ok_or_else(|| ApiError(StatusCode::FORBIDDEN, "this login has no sending account".into()))?;
    if user.role != "owner" {
        return Err(ApiError(StatusCode::FORBIDDEN, "only an owner can do this".into()));
    }
    Ok((user, tenant_id))
}

/// GET /v1/account/export: everything we hold about the account except message history (that's the
/// /v1/messages and /v1/events API). Secrets are never included.
pub async fn export(State(state): State<AppState>, headers: HeaderMap) -> Result<axum::response::Response, ApiError> {
    use axum::response::IntoResponse;
    let (_, tid) = require_owner(&state, &headers).await?;
    let p = &state.pool;
    let rows = |sql: &'static str| async move {
        sqlx::query_scalar::<_, Value>(sql).bind(tid).fetch_all(p).await
    };
    let account: Value = sqlx::query_scalar(
        "select to_jsonb(t) from (select id, name, status, plan, daily_quota, website, use_case, created_at, approved_at
                                  from tenants where id = $1) t",
    )
    .bind(tid)
    .fetch_one(p)
    .await?;
    let body = json!({
        "exported_at": chrono::Utc::now(),
        "account": account,
        "team": rows("select jsonb_build_object('email', email, 'name', name, 'role', role, 'created_at', created_at,
                      'last_login_at', last_login_at) from users where tenant_id = $1 order by created_at").await?,
        "domains": rows("select jsonb_build_object('name', name, 'verified_at', verified_at, 'tracking_host', tracking_host,
                         'created_at', created_at) from domains where tenant_id = $1 order by name").await?,
        "api_keys": rows("select jsonb_build_object('prefix', prefix, 'name', name, 'test', test, 'created_at', created_at,
                          'revoked_at', revoked_at) from api_keys where tenant_id = $1 order by created_at").await?,
        "templates": rows("select jsonb_build_object('id', id, 'name', name, 'subject', subject, 'text', text_body, 'html', html_body)
                           from templates where tenant_id = $1 order by created_at").await?,
        "webhooks": rows("select jsonb_build_object('url', url, 'events', events, 'disabled_at', disabled_at)
                          from webhooks where tenant_id = $1 order by created_at").await?,
        "suppressions": rows("select jsonb_build_object('email', email, 'reason', reason, 'scope', scope, 'created_at', created_at)
                              from suppressions where tenant_id = $1 order by created_at").await?,
    });
    let mut resp = Json(body).into_response();
    resp.headers_mut().insert(
        axum::http::header::CONTENT_DISPOSITION,
        axum::http::HeaderValue::from_static("attachment; filename=\"daak-account-export.json\""),
    );
    Ok(resp)
}

#[derive(Deserialize)]
pub struct CloseReq {
    /// The account name, typed to confirm.
    confirm: String,
}

/// DELETE /v1/account: closes the account now (keys revoked, sign-ins disabled, unsent mail cancelled,
/// subscription stopped); the retention job deletes its data 30 days later.
pub async fn close(State(state): State<AppState>, headers: HeaderMap, Json(r): Json<CloseReq>) -> Result<Json<Value>, ApiError> {
    let (user, tid) = require_owner(&state, &headers).await?;
    let name: String = sqlx::query_scalar("select name from tenants where id = $1").bind(tid).fetch_one(&state.pool).await?;
    if r.confirm.trim() != name {
        return Err(bad(format!("type the account name ({name}) to confirm")));
    }
    crate::billing::cancel_on_close(&state, tid).await;
    let mut tx = state.pool.begin().await?;
    sqlx::query("update tenants set status = 'closed', closed_at = now(), pause_reason = 'closed by owner' where id = $1")
        .bind(tid)
        .execute(&mut *tx)
        .await?;
    sqlx::query("update api_keys set revoked_at = coalesce(revoked_at, now()) where tenant_id = $1").bind(tid).execute(&mut *tx).await?;
    sqlx::query("update webhooks set disabled_at = coalesce(disabled_at, now()) where tenant_id = $1").bind(tid).execute(&mut *tx).await?;
    sqlx::query(
        "with c as (
             update messages set state = 'cancelled', updated_at = now()
             where tenant_id = $1 and state in ('queued', 'deferred', 'held') returning id
         )
         insert into events (tenant_id, message_id, type, detail) select $1, id, 'cancelled', 'account closed' from c",
    )
    .bind(tid)
    .execute(&mut *tx)
    .await?;
    sqlx::query("delete from sessions where user_id in (select id from users where tenant_id = $1)").bind(tid).execute(&mut *tx).await?;
    sqlx::query("update users set password_hash = null where tenant_id = $1").bind(tid).execute(&mut *tx).await?;
    tx.commit().await?;
    tracing::info!(tenant = %tid, by = %user.email, "account closed by its owner");
    let purge_on = (chrono::Utc::now() + chrono::Duration::days(30)).date_naive();
    let _ = crate::users::system_mail(&state.pool, &state.cfg, &user.email, "Your Daak account is closed", &format!(
        "Your Daak account {name} is closed. API keys no longer work and nothing more will be sent.\n\n\
         We delete the account's data on {purge_on}. Reply to this email before then if this was a mistake."
    )).await;
    Ok(Json(json!({ "closed": true, "purge_on": purge_on })))
}
