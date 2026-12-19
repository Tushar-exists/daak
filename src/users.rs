//! Dashboard accounts: sessions (HttpOnly cookie), signup with vetting, invites, password resets, team.
//! Sessions resolve to the same Tenant an API key does, so the dashboard uses the public /v1 API.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

use crate::api::{ApiError, AppState, bad};
use crate::{Config, Lane, domain_of};

const COOKIE: &str = "sq_session";
const SESSION_DAYS: i64 = 14;
const INVITE_DAYS: i64 = 7;
const RESET_HOURS: i64 = 2;
const VERIFY_HOURS: i64 = 48;
const MAX_LOGIN_FAILURES: u32 = 10;
const LOCKOUT: Duration = Duration::from_secs(15 * 60);

#[derive(sqlx::FromRow, Clone)]
pub struct User {
    pub id: Uuid,
    pub tenant_id: Option<Uuid>,
    pub email: String,
    pub name: Option<String>,
    pub role: String,
    pub is_operator: bool,
}

fn sha(s: &str) -> Vec<u8> {
    Sha256::digest(s.as_bytes()).to_vec()
}

pub(crate) fn random_token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

fn cookie_value(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|c| c.trim().strip_prefix(&format!("{COOKIE}=")).map(str::to_string))
}

pub fn has_session_cookie(headers: &HeaderMap) -> bool {
    cookie_value(headers).is_some()
}

/// The signed-in user behind the request's session cookie, if any.
pub async fn session_user(pool: &PgPool, headers: &HeaderMap) -> Result<Option<User>, ApiError> {
    let Some(token) = cookie_value(headers) else { return Ok(None) };
    Ok(sqlx::query_as(
        "select u.id, u.tenant_id, u.email, u.name, u.role, u.is_operator
         from sessions s join users u on u.id = s.user_id
         where s.token_hash = $1 and s.expires_at > now()",
    )
    .bind(sha(&token))
    .fetch_optional(pool)
    .await?)
}

pub async fn require_user(state: &AppState, headers: &HeaderMap) -> Result<User, ApiError> {
    session_user(&state.pool, headers)
        .await?
        .ok_or_else(|| ApiError(StatusCode::UNAUTHORIZED, "sign in to the dashboard first".into()))
}

pub async fn require_operator(state: &AppState, headers: &HeaderMap) -> Result<User, ApiError> {
    let u = require_user(state, headers).await?;
    if !u.is_operator {
        return Err(ApiError(StatusCode::FORBIDDEN, "operators only".into()));
    }
    Ok(u)
}

fn session_cookie(cfg: &Config, token: &str, max_age: i64) -> HeaderValue {
    let secure = if cfg.public_base_url.starts_with("https://") { "; Secure" } else { "" };
    HeaderValue::from_str(&format!("{COOKIE}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}{secure}")).expect("ascii cookie")
}

async fn start_session(state: &AppState, user_id: Uuid) -> Result<HeaderValue, ApiError> {
    let token = random_token();
    sqlx::query("insert into sessions (token_hash, user_id, expires_at) values ($1, $2, now() + make_interval(days => $3))")
        .bind(sha(&token))
        .bind(user_id)
        .bind(SESSION_DAYS as i32)
        .execute(&state.pool)
        .await?;
    sqlx::query("update users set last_login_at = now() where id = $1").bind(user_id).execute(&state.pool).await?;
    Ok(session_cookie(&state.cfg, &token, SESSION_DAYS * 86400))
}

async fn hash_password(pw: String) -> Result<String, ApiError> {
    tokio::task::spawn_blocking(move || {
        let salt = SaltString::encode_b64(Uuid::new_v4().as_bytes()).expect("16-byte salt");
        Argon2::default().hash_password(pw.as_bytes(), &salt).map(|h| h.to_string())
    })
    .await
    .map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "internal error".into()))?
    .map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "internal error".into()))
}

/// Constant work whether or not the user exists (a dummy hash stands in for a missing one).
async fn verify_password(hash: Option<String>, pw: String) -> bool {
    static DUMMY: LazyLock<String> = LazyLock::new(|| {
        let salt = SaltString::encode_b64(&[7u8; 16]).expect("salt");
        Argon2::default().hash_password(b"dummy password", &salt).expect("hash").to_string()
    });
    tokio::task::spawn_blocking(move || {
        let real = hash.is_some();
        let h = hash.unwrap_or_else(|| DUMMY.clone());
        let ok = PasswordHash::new(&h).is_ok_and(|parsed| Argon2::default().verify_password(pw.as_bytes(), &parsed).is_ok());
        ok && real
    })
    .await
    .unwrap_or(false)
}

fn check_password(pw: &str) -> Result<(), ApiError> {
    if pw.chars().count() < 10 || pw.len() > 200 {
        return Err(bad("password must be 10 to 200 characters"));
    }
    Ok(())
}

fn normalize_email(e: &str) -> Result<String, ApiError> {
    let e = e.trim().to_ascii_lowercase();
    domain_of(&e).ok_or_else(|| bad("not a valid email address"))?;
    Ok(e)
}

// ponytail: per-process lockout map; move to Postgres when there is more than one API node.
static FAILURES: LazyLock<Mutex<HashMap<String, (u32, Instant)>>> = LazyLock::new(Default::default);

fn locked_out(email: &str) -> bool {
    let mut m = FAILURES.lock().expect("failures lock");
    m.retain(|_, (_, at)| at.elapsed() < LOCKOUT);
    m.get(email).is_some_and(|(n, _)| *n >= MAX_LOGIN_FAILURES)
}

fn record_failure(email: &str) {
    let mut m = FAILURES.lock().expect("failures lock");
    let e = m.entry(email.to_string()).or_insert((0, Instant::now()));
    e.0 += 1;
    e.1 = Instant::now();
}

async fn me_json(state: &AppState, user: &User) -> Result<Value, ApiError> {
    let tenant = match user.tenant_id {
        Some(tid) => {
            let row: (String, String, String, bool, i32, Option<i32>, bool, bool, bool, Option<String>) = sqlx::query_as(
                "select t.name, t.status, t.pool, t.transactional_allowed, t.daily_quota, u.accepted, t.track_opens, t.track_clicks,
                        t.review_broadcasts, t.pause_reason
                 from tenants t left join tenant_usage u on u.tenant_id = t.id and u.day = current_date where t.id = $1",
            )
            .bind(tid)
            .fetch_one(&state.pool)
            .await?;
            json!({
                "id": tid, "name": row.0, "status": row.1, "pool": row.2, "transactional_allowed": row.3,
                "daily_quota": row.4, "used_today": row.5.unwrap_or(0), "track_opens": row.6, "track_clicks": row.7,
                "review_broadcasts": row.8, "pause_reason": row.9,
            })
        }
        None => Value::Null,
    };
    let verified: bool = sqlx::query_scalar("select email_verified_at is not null from users where id = $1")
        .bind(user.id)
        .fetch_one(&state.pool)
        .await?;
    Ok(json!({
        "user": { "id": user.id, "email": user.email, "name": user.name, "role": user.role, "is_operator": user.is_operator,
                  "email_verified": verified },
        "tenant": tenant,
    }))
}

fn with_cookie(cookie: HeaderValue, body: Value) -> Response {
    let mut resp = Json(body).into_response();
    resp.headers_mut().insert(header::SET_COOKIE, cookie);
    resp
}

/// GET /auth/config: what the sign-in screens should offer.
pub async fn config(State(state): State<AppState>) -> Json<Value> {
    let c = &state.cfg;
    let host = c.public_base_url.split("://").nth(1).unwrap_or("").split(['/', ':']).next().unwrap_or("").to_string();
    Json(json!({
        "signup_open": c.signup_open,
        "password_reset": c.system_from.is_some(),
        "smtp": {
            "host": host,
            "starttls_port": c.submission_addr.map(|a| a.port()),
            "tls_port": c.submission_tls_addr.map(|a| a.port()),
        },
    }))
}

#[derive(Deserialize)]
pub struct SignupReq {
    name: String,
    email: String,
    password: String,
    company: String,
    website: Option<String>,
    use_case: String,
}

/// POST /auth/signup: a pending account (probation pool, broadcasts reviewed) and its owner, signed in.
pub async fn signup(State(state): State<AppState>, Json(r): Json<SignupReq>) -> Result<Response, ApiError> {
    if !state.cfg.signup_open {
        return Err(ApiError(StatusCode::FORBIDDEN, "signup is invite-only for now".into()));
    }
    let email = normalize_email(&r.email)?;
    check_password(&r.password)?;
    if r.company.trim().is_empty() || r.company.len() > 100 || r.name.trim().is_empty() || r.name.len() > 100 {
        return Err(bad("name and company are required (up to 100 characters)"));
    }
    if r.use_case.trim().len() < 20 || r.use_case.len() > 2000 {
        return Err(bad("tell us what you will send and to whom (20 to 2000 characters)"));
    }
    let hash = hash_password(r.password).await?;
    let (tenant_id, user_id) = (Uuid::new_v4(), Uuid::new_v4());
    let mut tx = state.pool.begin().await?;
    sqlx::query(
        "insert into tenants (id, name, status, website, use_case, review_broadcasts, daily_quota)
         values ($1, $2, 'pending', $3, $4, true, 100)",
    )
    .bind(tenant_id)
    .bind(r.company.trim())
    .bind(r.website.as_deref().map(str::trim))
    .bind(r.use_case.trim())
    .execute(&mut *tx)
    .await?;
    let inserted = sqlx::query(
        "insert into users (id, tenant_id, email, name, password_hash, role) values ($1, $2, $3, $4, $5, 'owner')
         on conflict (email) do nothing",
    )
    .bind(user_id)
    .bind(tenant_id)
    .bind(&email)
    .bind(r.name.trim())
    .bind(&hash)
    .execute(&mut *tx)
    .await?;
    if inserted.rows_affected() == 0 {
        return Err(ApiError(StatusCode::CONFLICT, "an account with this email exists; sign in instead".into()));
    }
    tx.commit().await?;
    tracing::info!(tenant = %tenant_id, "new signup awaiting review");
    let verify_url = send_verification(&state, user_id, &email).await;
    let user = User { id: user_id, tenant_id: Some(tenant_id), email, name: Some(r.name), role: "owner".into(), is_operator: false };
    let cookie = start_session(&state, user_id).await?;
    let mut body = me_json(&state, &user).await?;
    if state.cfg.dev_mode() {
        body["verify_url"] = json!(verify_url);
    }
    Ok(with_cookie(cookie, body))
}

#[derive(Deserialize)]
pub struct LoginReq {
    email: String,
    password: String,
}

pub async fn login(State(state): State<AppState>, Json(r): Json<LoginReq>) -> Result<Response, ApiError> {
    let email = r.email.trim().to_ascii_lowercase();
    if locked_out(&email) {
        return Err(ApiError(StatusCode::TOO_MANY_REQUESTS, "too many failed sign-ins; try again in 15 minutes".into()));
    }
    let row: Option<(Uuid, Option<String>)> = sqlx::query_as("select id, password_hash from users where email = $1")
        .bind(&email)
        .fetch_optional(&state.pool)
        .await?;
    let (id, hash) = match row {
        Some((id, hash)) => (Some(id), hash),
        None => (None, None),
    };
    if !verify_password(hash, r.password).await {
        record_failure(&email);
        return Err(ApiError(StatusCode::UNAUTHORIZED, "wrong email or password".into()));
    }
    let id = id.expect("verified user exists");
    let user: User = sqlx::query_as("select id, tenant_id, email, name, role, is_operator from users where id = $1")
        .bind(id)
        .fetch_one(&state.pool)
        .await?;
    let cookie = start_session(&state, id).await?;
    Ok(with_cookie(cookie, me_json(&state, &user).await?))
}

pub async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Result<Response, ApiError> {
    if let Some(token) = cookie_value(&headers) {
        sqlx::query("delete from sessions where token_hash = $1").bind(sha(&token)).execute(&state.pool).await?;
    }
    Ok(with_cookie(session_cookie(&state.cfg, "", 0), json!({ "ok": true })))
}

pub async fn me(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    let user = require_user(&state, &headers).await?;
    Ok(Json(me_json(&state, &user).await?))
}

/// A one-time link for `user_id`. Only its hash is stored.
pub async fn issue_link(pool: &PgPool, cfg: &Config, user_id: Uuid, purpose: &str) -> anyhow::Result<String> {
    let token = random_token();
    let ttl_hours = match purpose {
        "invite" => INVITE_DAYS * 24,
        "verify" => VERIFY_HOURS,
        _ => RESET_HOURS,
    };
    sqlx::query("update user_tokens set used_at = now() where user_id = $1 and purpose = $2 and used_at is null")
        .bind(user_id)
        .bind(purpose)
        .execute(pool)
        .await?;
    sqlx::query(
        "insert into user_tokens (token_hash, user_id, purpose, expires_at) values ($1, $2, $3, now() + make_interval(hours => $4))",
    )
    .bind(sha(&token))
    .bind(user_id)
    .bind(purpose)
    .bind(ttl_hours as i32)
    .execute(pool)
    .await?;
    let page = if purpose == "verify" { "verify" } else { "accept" };
    Ok(format!("{}/{page}?token={token}", cfg.public_base_url))
}

#[derive(Deserialize)]
pub struct TokenQuery {
    token: String,
}

/// GET /auth/link?token=: who a one-time link is for, so the page can greet them.
pub async fn link_info(State(state): State<AppState>, Query(q): Query<TokenQuery>) -> Result<Json<Value>, ApiError> {
    let row: Option<(String, String, Option<String>)> = sqlx::query_as(
        "select t.purpose, u.email, u.name from user_tokens t join users u on u.id = t.user_id
         where t.token_hash = $1 and t.used_at is null and t.expires_at > now()",
    )
    .bind(sha(&q.token))
    .fetch_optional(&state.pool)
    .await?;
    let (purpose, email, name) = row.ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "this link has expired or was already used".into()))?;
    Ok(Json(json!({ "purpose": purpose, "email": email, "name": name })))
}

#[derive(Deserialize)]
pub struct AcceptReq {
    token: String,
    password: String,
    name: Option<String>,
}

/// POST /auth/accept: set a password from an invite or reset link, end other sessions, sign in.
pub async fn accept(State(state): State<AppState>, Json(r): Json<AcceptReq>) -> Result<Response, ApiError> {
    check_password(&r.password)?;
    let hash = hash_password(r.password).await?;
    let mut tx = state.pool.begin().await?;
    let user_id: Option<Uuid> = sqlx::query_scalar(
        "update user_tokens set used_at = now()
         where token_hash = $1 and purpose in ('invite', 'reset') and used_at is null and expires_at > now() returning user_id",
    )
    .bind(sha(&r.token))
    .fetch_optional(&mut *tx)
    .await?;
    let user_id = user_id.ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "this link has expired or was already used".into()))?;
    let name = r.name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty() && n.len() <= 100);
    sqlx::query("update users set password_hash = $2, name = coalesce($3, name), email_verified_at = coalesce(email_verified_at, now()) where id = $1")
        .bind(user_id)
        .bind(&hash)
        .bind(&name)
        .execute(&mut *tx)
        .await?;
    sqlx::query("delete from sessions where user_id = $1").bind(user_id).execute(&mut *tx).await?;
    tx.commit().await?;
    let user: User = sqlx::query_as("select id, tenant_id, email, name, role, is_operator from users where id = $1")
        .bind(user_id)
        .fetch_one(&state.pool)
        .await?;
    let cookie = start_session(&state, user_id).await?;
    Ok(with_cookie(cookie, me_json(&state, &user).await?))
}

#[derive(Deserialize)]
pub struct ForgotReq {
    email: String,
}

/// POST /auth/forgot: mails a reset link if the account exists. Always answers the same way.
pub async fn forgot(State(state): State<AppState>, Json(r): Json<ForgotReq>) -> Result<Json<Value>, ApiError> {
    let email = r.email.trim().to_ascii_lowercase();
    let id: Option<Uuid> = sqlx::query_scalar("select id from users where email = $1 and password_hash is not null")
        .bind(&email)
        .fetch_optional(&state.pool)
        .await?;
    if let (Some(id), Some(_)) = (id, &state.cfg.system_from) {
        let link = issue_link(&state.pool, &state.cfg, id, "reset").await.map_err(internal)?;
        let text = format!("Someone asked to reset the password for {email} on Daak.\n\nSet a new password (link valid for 2 hours):\n{link}\n\nIf it wasn't you, ignore this email.");
        if let Err(e) = system_mail(&state.pool, &state.cfg, &email, "Reset your Daak password", &text).await {
            tracing::error!(error = %format!("{e:#}"), "could not queue password reset mail");
        }
    }
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
pub struct ProfileReq {
    name: String,
}

/// POST /auth/profile: change your display name.
pub async fn profile(State(state): State<AppState>, headers: HeaderMap, Json(r): Json<ProfileReq>) -> Result<Json<Value>, ApiError> {
    let mut user = require_user(&state, &headers).await?;
    let name = r.name.trim();
    if name.is_empty() || name.len() > 100 {
        return Err(bad("`name` must be 1-100 characters"));
    }
    sqlx::query("update users set name = $2 where id = $1").bind(user.id).bind(name).execute(&state.pool).await?;
    user.name = Some(name.to_string());
    Ok(Json(me_json(&state, &user).await?))
}

#[derive(Deserialize)]
pub struct PasswordReq {
    current_password: String,
    new_password: String,
}

/// POST /auth/password: change your password; other sessions end.
pub async fn change_password(State(state): State<AppState>, headers: HeaderMap, Json(r): Json<PasswordReq>) -> Result<Response, ApiError> {
    let user = require_user(&state, &headers).await?;
    check_password(&r.new_password)?;
    let hash: Option<String> = sqlx::query_scalar("select password_hash from users where id = $1").bind(user.id).fetch_one(&state.pool).await?;
    if !verify_password(hash, r.current_password).await {
        return Err(ApiError(StatusCode::UNAUTHORIZED, "current password is wrong".into()));
    }
    let new_hash = hash_password(r.new_password).await?;
    sqlx::query("update users set password_hash = $2 where id = $1").bind(user.id).bind(new_hash).execute(&state.pool).await?;
    sqlx::query("delete from sessions where user_id = $1").bind(user.id).execute(&state.pool).await?;
    let cookie = start_session(&state, user.id).await?;
    Ok(with_cookie(cookie, json!({ "ok": true })))
}

fn internal(e: anyhow::Error) -> ApiError {
    tracing::error!(error = %format!("{e:#}"), "internal error");
    ApiError(StatusCode::INTERNAL_SERVER_ERROR, "internal error".into())
}

async fn require_tenant_user(state: &AppState, headers: &HeaderMap) -> Result<(User, Uuid), ApiError> {
    let user = require_user(state, headers).await?;
    let tid = user.tenant_id.ok_or_else(|| ApiError(StatusCode::FORBIDDEN, "this login has no sending account".into()))?;
    Ok((user, tid))
}

/// GET /v1/team: the account's dashboard users (invited ones have no password yet).
pub async fn team(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    let (_, tid) = require_tenant_user(&state, &headers).await?;
    let rows: Vec<(Uuid, String, Option<String>, String, bool, chrono::DateTime<chrono::Utc>, Option<chrono::DateTime<chrono::Utc>>)> =
        sqlx::query_as(
            "select id, email, name, role, password_hash is not null, created_at, last_login_at from users where tenant_id = $1 order by created_at",
        )
        .bind(tid)
        .fetch_all(&state.pool)
        .await?;
    let data: Vec<Value> = rows
        .into_iter()
        .map(|(id, email, name, role, active, created_at, last_login_at)| {
            json!({ "id": id, "email": email, "name": name, "role": role, "status": if active { "active" } else { "invited" },
                    "created_at": created_at, "last_login_at": last_login_at })
        })
        .collect();
    Ok(Json(json!({ "data": data })))
}

#[derive(Deserialize)]
pub struct InviteReq {
    email: String,
    role: Option<String>,
}

/// POST /v1/team: owners invite a teammate. Returns the invite link (and mails it when system mail is set up).
pub async fn invite(State(state): State<AppState>, headers: HeaderMap, Json(r): Json<InviteReq>) -> Result<(StatusCode, Json<Value>), ApiError> {
    let (user, tid) = require_tenant_user(&state, &headers).await?;
    if user.role != "owner" {
        return Err(ApiError(StatusCode::FORBIDDEN, "only owners can invite".into()));
    }
    let email = normalize_email(&r.email)?;
    let role = r.role.unwrap_or_else(|| "member".into());
    if !["owner", "member"].contains(&role.as_str()) {
        return Err(bad("`role` must be owner or member"));
    }
    let id = Uuid::new_v4();
    let inserted = sqlx::query("insert into users (id, tenant_id, email, role) values ($1, $2, $3, $4) on conflict (email) do nothing")
        .bind(id)
        .bind(tid)
        .bind(&email)
        .bind(&role)
        .execute(&state.pool)
        .await?;
    if inserted.rows_affected() == 0 {
        return Err(ApiError(StatusCode::CONFLICT, "this email already has a login".into()));
    }
    let link = issue_link(&state.pool, &state.cfg, id, "invite").await.map_err(internal)?;
    let mailed = send_invite(&state, &email, &user, &link).await;
    Ok((StatusCode::CREATED, Json(json!({ "id": id, "email": email, "role": role, "invite_url": link, "mailed": mailed }))))
}

async fn send_invite(state: &AppState, email: &str, by: &User, link: &str) -> bool {
    if state.cfg.system_from.is_none() {
        return false;
    }
    let who = by.name.clone().unwrap_or_else(|| by.email.clone());
    let text = format!("{who} invited you to their Daak account.\n\nSet your password and sign in (link valid for 7 days):\n{link}\n");
    match system_mail(&state.pool, &state.cfg, email, "You're invited to Daak", &text).await {
        Ok(_) => true,
        Err(e) => {
            tracing::error!(error = %format!("{e:#}"), "could not queue invite mail");
            false
        }
    }
}

/// POST /v1/team/{id}/invite: a fresh invite link for someone who hasn't accepted yet.
pub async fn reinvite(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Result<Json<Value>, ApiError> {
    let (user, tid) = require_tenant_user(&state, &headers).await?;
    if user.role != "owner" {
        return Err(ApiError(StatusCode::FORBIDDEN, "only owners can invite".into()));
    }
    let email: Option<String> =
        sqlx::query_scalar("select email from users where id = $1 and tenant_id = $2 and password_hash is null")
            .bind(id)
            .bind(tid)
            .fetch_optional(&state.pool)
            .await?;
    let email = email.ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "no pending invite for this user".into()))?;
    let link = issue_link(&state.pool, &state.cfg, id, "invite").await.map_err(internal)?;
    let mailed = send_invite(&state, &email, &user, &link).await;
    Ok(Json(json!({ "id": id, "email": email, "invite_url": link, "mailed": mailed })))
}

/// DELETE /v1/team/{id}: owners remove a teammate (never themselves, never the last owner).
pub async fn remove(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Result<StatusCode, ApiError> {
    let (user, tid) = require_tenant_user(&state, &headers).await?;
    if user.role != "owner" {
        return Err(ApiError(StatusCode::FORBIDDEN, "only owners can remove teammates".into()));
    }
    if id == user.id {
        return Err(bad("you can't remove yourself"));
    }
    let n = sqlx::query("delete from users where id = $1 and tenant_id = $2").bind(id).bind(tid).execute(&state.pool).await?.rows_affected();
    if n == 0 {
        return Err(ApiError(StatusCode::NOT_FOUND, "no such teammate".into()));
    }
    Ok(StatusCode::NO_CONTENT)
}

// ---------- Email confirmation and account mail ----------

/// Issues a confirmation link and mails it. Returns the link (shown only in dev mode, where mail is fake).
async fn send_verification(state: &AppState, user_id: Uuid, email: &str) -> Option<String> {
    let link = match issue_link(&state.pool, &state.cfg, user_id, "verify").await {
        Ok(l) => l,
        Err(e) => {
            tracing::error!(error = %format!("{e:#}"), "couldn't issue a confirmation link");
            return None;
        }
    };
    let text = format!(
        "Confirm this email address to finish setting up your Daak account:\n{link}\n\nThe link works for 48 hours. \
         If you didn't sign up for Daak, ignore this email."
    );
    if let Err(e) = system_mail(&state.pool, &state.cfg, email, "Confirm your email for Daak", &text).await {
        tracing::warn!(error = %format!("{e:#}"), "confirmation email not sent");
    }
    Some(link)
}

/// POST /auth/verify {token}: confirms the email a link was sent to. Operators hear about the account
/// once its owner's email is confirmed, so they only review real signups.
pub async fn verify(State(state): State<AppState>, Json(r): Json<TokenQuery>) -> Result<Json<Value>, ApiError> {
    let row: Option<(Uuid, String, Option<Uuid>)> = sqlx::query_as(
        "with t as (
             update user_tokens set used_at = now()
             where token_hash = $1 and purpose = 'verify' and used_at is null and expires_at > now() returning user_id
         )
         update users u set email_verified_at = coalesce(u.email_verified_at, now()) from t where u.id = t.user_id
         returning u.id, u.email, u.tenant_id",
    )
    .bind(sha(&r.token))
    .fetch_optional(&state.pool)
    .await?;
    let (_, email, tenant_id) = row.ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "this link has expired or was already used".into()))?;
    if let Some(tid) = tenant_id {
        let t: Option<(String, Option<String>, Option<String>)> =
            sqlx::query_as("select name, website, use_case from tenants where id = $1 and status = 'pending'")
                .bind(tid)
                .fetch_optional(&state.pool)
                .await?;
        if let Some((name, website, use_case)) = t {
            let text = format!(
                "{name} ({email}) confirmed their email and is waiting for review.\n\nWebsite: {}\nWhat they'll send: {}\n\n\
                 Review: {}/operator/tenants",
                website.unwrap_or_else(|| "-".into()),
                use_case.unwrap_or_default(),
                state.cfg.public_base_url
            );
            mail_operators(&state.pool, &state.cfg, &format!("New Daak signup: {name}"), &text).await;
        }
    }
    Ok(Json(json!({ "verified": true, "email": email })))
}

/// POST /auth/verify/resend: a fresh confirmation link for the signed-in user.
pub async fn resend_verification(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    let user = require_user(&state, &headers).await?;
    let verified: bool = sqlx::query_scalar("select email_verified_at is not null from users where id = $1")
        .bind(user.id)
        .fetch_one(&state.pool)
        .await?;
    if verified {
        return Ok(Json(json!({ "verified": true })));
    }
    let link = send_verification(&state, user.id, &user.email).await;
    let mut body = json!({ "verified": false, "mailed": state.cfg.system_from.is_some() });
    if state.cfg.dev_mode() {
        body["verify_url"] = json!(link);
    }
    Ok(Json(body))
}

/// Best effort: mail every owner of a tenant. Never fails the caller; without SYSTEM_FROM it does nothing.
pub async fn mail_owners(pool: &PgPool, cfg: &Config, tenant_id: Uuid, subject: &str, text: &str) {
    if cfg.system_from.is_none() {
        return;
    }
    let owners: Vec<String> =
        sqlx::query_scalar("select email from users where tenant_id = $1 and role = 'owner' and password_hash is not null")
            .bind(tenant_id)
            .fetch_all(pool)
            .await
            .unwrap_or_default();
    for to in owners {
        if let Err(e) = system_mail(pool, cfg, &to, subject, text).await {
            tracing::warn!(error = %format!("{e:#}"), %tenant_id, "account email not sent");
        }
    }
}

/// Best effort: mail every operator.
pub async fn mail_operators(pool: &PgPool, cfg: &Config, subject: &str, text: &str) {
    if cfg.system_from.is_none() {
        return;
    }
    let ops: Vec<String> = sqlx::query_scalar("select email from users where is_operator and password_hash is not null")
        .fetch_all(pool)
        .await
        .unwrap_or_default();
    for to in ops {
        if let Err(e) = system_mail(pool, cfg, &to, subject, text).await {
            tracing::warn!(error = %format!("{e:#}"), "operator email not sent");
        }
    }
}

/// Queues a plain-text transactional message from SYSTEM_FROM through our own pipeline (dogfooding).
/// The sender's domain must belong to a tenant (the operator's account) and be verified outside dev mode.
pub async fn system_mail(pool: &PgPool, cfg: &Config, to: &str, subject: &str, text: &str) -> anyhow::Result<Uuid> {
    let from = cfg.system_from.as_deref().ok_or_else(|| anyhow::anyhow!("SYSTEM_FROM is not set"))?;
    let (_, addr) = crate::send::parse_mailbox(from).ok_or_else(|| anyhow::anyhow!("SYSTEM_FROM is not an address"))?;
    let from_domain = domain_of(&addr).unwrap_or_default();
    let rcpt_domain = domain_of(to).ok_or_else(|| anyhow::anyhow!("bad recipient"))?;
    let row: Option<(Uuid, Uuid, bool)> =
        sqlx::query_as("select id, tenant_id, verified_at is not null from domains where name = $1")
            .bind(&from_domain)
            .fetch_optional(pool)
            .await?;
    let (domain_id, tenant_id, verified) = row.ok_or_else(|| anyhow::anyhow!("SYSTEM_FROM domain {from_domain} is not set up"))?;
    anyhow::ensure!(verified || cfg.dev_mode(), "SYSTEM_FROM domain {from_domain} is not verified");
    let id = Uuid::now_v7();
    let lane = Lane::Transactional;
    sqlx::query(
        "insert into messages (id, tenant_id, domain_id, lane, mail_from, rcpt, rcpt_domain, subject, text_body, metadata, state, expires_at)
         values ($1, $2, $3, $4, $5, $6, $7, $8, $9, '{\"system\": true}', 'queued', now() + make_interval(hours => 24))",
    )
    .bind(id)
    .bind(tenant_id)
    .bind(domain_id)
    .bind(lane.as_str())
    .bind(from)
    .bind(to)
    .bind(&rcpt_domain)
    .bind(subject)
    .bind(text)
    .execute(pool)
    .await?;
    sqlx::query("insert into events (tenant_id, message_id, type) values ($1, $2, 'queued')").bind(tenant_id).bind(id).execute(pool).await?;
    Ok(id)
}

/// CLI: a user with a set-password link (operators may have no tenant).
pub async fn create_user(pool: &PgPool, cfg: &Config, email: &str, tenant_id: Option<Uuid>, operator: bool) -> anyhow::Result<String> {
    let email = email.trim().to_ascii_lowercase();
    anyhow::ensure!(domain_of(&email).is_some(), "{email} is not an email address");
    let existing: Option<Uuid> = sqlx::query_scalar("select id from users where email = $1").bind(&email).fetch_optional(pool).await?;
    let id = match existing {
        Some(id) => {
            sqlx::query("update users set is_operator = is_operator or $2, tenant_id = coalesce(tenant_id, $3) where id = $1")
                .bind(id)
                .bind(operator)
                .bind(tenant_id)
                .execute(pool)
                .await?;
            id
        }
        None => {
            let id = Uuid::new_v4();
            sqlx::query("insert into users (id, tenant_id, email, is_operator) values ($1, $2, $3, $4)")
                .bind(id)
                .bind(tenant_id)
                .bind(&email)
                .bind(operator)
                .execute(pool)
                .await?;
            id
        }
    };
    let purpose = if existing.is_some() { "reset" } else { "invite" };
    issue_link(pool, cfg, id, purpose).await
}
