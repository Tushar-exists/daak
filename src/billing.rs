//! Subscription billing: plans and their daily quotas, Razorpay checkout and cancel, and the webhook that
//! moves a tenant between plans. Billing is off unless the Razorpay keys are set.

use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::RazorpayConfig;
use crate::api::{self, ApiError, AppState, bad};

pub struct Plan {
    pub id: &'static str,
    pub name: &'static str,
    pub price_inr: u32,
    pub daily_quota: i32,
}

/// Prices are placeholders: the operator keeps them equal to the plans created in Razorpay.
pub const PLANS: &[Plan] = &[
    Plan { id: "free", name: "Free", price_inr: 0, daily_quota: 100 },
    Plan { id: "starter", name: "Starter", price_inr: 799, daily_quota: 2_000 },
    Plan { id: "growth", name: "Growth", price_inr: 2_499, daily_quota: 10_000 },
    Plan { id: "scale", name: "Scale", price_inr: 7_999, daily_quota: 50_000 },
];

const FREE_QUOTA: i32 = PLANS[0].daily_quota;

/// The Razorpay plan id behind one of our paid plans, when configured.
fn razorpay_plan<'a>(rp: &'a RazorpayConfig, plan: &str) -> Option<&'a str> {
    rp.plan_ids.iter().find(|(id, _)| *id == plan).map(|(_, v)| v.as_str())
}

/// GET /v1/billing: current plan and the plans on offer.
pub async fn summary(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    let tenant = api::auth(&state, &headers).await?;
    let (plan, status, quota): (String, Option<String>, i32) =
        sqlx::query_as("select plan, billing_status, daily_quota from tenants where id = $1").bind(tenant.id).fetch_one(&state.pool).await?;
    let rp = state.cfg.razorpay.as_ref();
    let plans: Vec<Value> = PLANS
        .iter()
        .map(|p| {
            let available = p.price_inr == 0 || rp.is_some_and(|rp| razorpay_plan(rp, p.id).is_some());
            json!({ "id": p.id, "name": p.name, "price_inr": p.price_inr, "daily_quota": p.daily_quota, "available": available })
        })
        .collect();
    Ok(Json(json!({ "enabled": rp.is_some(), "plan": plan, "status": status, "daily_quota": quota, "plans": plans })))
}

/// Plan changes need a signed-in owner: an API key or a member must not change what the account pays.
async fn require_owner<'a>(state: &'a AppState, headers: &HeaderMap) -> Result<(Uuid, &'a RazorpayConfig), ApiError> {
    let user = crate::users::require_user(state, headers).await?;
    let tenant_id = user.tenant_id.ok_or_else(|| ApiError(StatusCode::FORBIDDEN, "this login has no sending account".into()))?;
    if user.role != "owner" {
        return Err(ApiError(StatusCode::FORBIDDEN, "only account owners can change the plan".into()));
    }
    let rp = state.cfg.razorpay.as_ref().ok_or_else(|| ApiError(StatusCode::CONFLICT, "billing is not set up on this server".into()))?;
    Ok((tenant_id, rp))
}

async fn subscription(state: &AppState, tenant_id: Uuid) -> Result<(Option<String>, Option<String>), ApiError> {
    Ok(sqlx::query_as("select billing_status, razorpay_subscription_id from tenants where id = $1")
        .bind(tenant_id)
        .fetch_one(&state.pool)
        .await?)
}

#[derive(Deserialize)]
pub struct CheckoutReq {
    plan: String,
}

/// POST /v1/billing/checkout: a Razorpay subscription for `plan`; the owner pays on its hosted page.
pub async fn checkout(State(state): State<AppState>, headers: HeaderMap, Json(r): Json<CheckoutReq>) -> Result<Json<Value>, ApiError> {
    let (tenant_id, rp) = require_owner(&state, &headers).await?;
    let plan = PLANS.iter().find(|p| p.id == r.plan).ok_or_else(|| bad("unknown plan"))?;
    if plan.price_inr == 0 {
        return Err(bad("the free plan needs no checkout; cancel your paid plan to return to it"));
    }
    let rp_plan = razorpay_plan(rp, plan.id).ok_or_else(|| bad(format!("the {} plan isn't available yet", plan.name)))?;
    let (status, old) = subscription(&state, tenant_id).await?;
    if matches!(status.as_deref(), Some("active" | "past_due")) {
        return Err(ApiError(StatusCode::CONFLICT, "this account already has a subscription; cancel it before choosing another plan".into()));
    }
    let client = crate::webhooks::http_client(state.cfg.allow_insecure_webhooks);
    // An abandoned checkout's link could still be paid, and its webhooks would no longer match this account.
    if let Some(old) = old
        && let Err(e) = razorpay::cancel(rp, &client, &old, false).await
    {
        tracing::warn!(tenant = %tenant_id, subscription = %old, error = %e.1, "could not cancel abandoned subscription");
    }
    let (id, short_url) = razorpay::create_subscription(rp, &client, rp_plan, tenant_id).await?;
    sqlx::query("update tenants set razorpay_subscription_id = $2, billing_status = 'created' where id = $1")
        .bind(tenant_id)
        .bind(&id)
        .execute(&state.pool)
        .await?;
    tracing::info!(tenant = %tenant_id, plan = plan.id, subscription = %id, "checkout started");
    Ok(Json(json!({ "short_url": short_url, "subscription_id": id })))
}

/// POST /v1/billing/cancel: an active plan runs to the end of the paid cycle; the webhook then moves the account to free.
pub async fn cancel(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    let (tenant_id, rp) = require_owner(&state, &headers).await?;
    let (status, sub) = subscription(&state, tenant_id).await?;
    let sub = sub.ok_or_else(|| ApiError(StatusCode::CONFLICT, "this account has no subscription to cancel".into()))?;
    let at_cycle_end = status.as_deref() == Some("active");
    razorpay::cancel(rp, &crate::webhooks::http_client(state.cfg.allow_insecure_webhooks), &sub, at_cycle_end).await?;
    tracing::info!(tenant = %tenant_id, subscription = %sub, at_cycle_end, "subscription cancel requested");
    Ok(Json(json!({ "cancelled": true, "at_cycle_end": at_cycle_end })))
}

/// Closing an account: stop any subscription right away. Best effort; a failure is logged for the operator.
pub async fn cancel_on_close(state: &AppState, tenant_id: Uuid) {
    let Some(rp) = state.cfg.razorpay.as_ref() else { return };
    let Ok((_, Some(sub))) = subscription(state, tenant_id).await else { return };
    let client = crate::webhooks::http_client(state.cfg.allow_insecure_webhooks);
    if let Err(e) = razorpay::cancel(rp, &client, &sub, false).await {
        tracing::error!(tenant = %tenant_id, subscription = %sub, error = ?e, "couldn't cancel the subscription of a closed account; cancel it in Razorpay");
    }
}

/// POST /billing/razorpay/webhook: signed subscription events. Each event id is applied once.
pub async fn webhook(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Result<StatusCode, ApiError> {
    let rp = state.cfg.razorpay.as_ref().ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "billing is not set up on this server".into()))?;
    let header = |n: &str| headers.get(n).and_then(|v| v.to_str().ok()).map(str::trim).filter(|v| !v.is_empty());
    if !razorpay::verify(&rp.webhook_secret, &body, header("x-razorpay-signature").unwrap_or_default()) {
        return Err(ApiError(StatusCode::BAD_REQUEST, "invalid signature".into()));
    }
    let event_id = header("x-razorpay-event-id").ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "missing X-Razorpay-Event-Id".into()))?;
    let v: Value = serde_json::from_slice(&body).map_err(|_| ApiError(StatusCode::BAD_REQUEST, "body is not JSON".into()))?;
    let kind = v["event"].as_str().unwrap_or_default();
    let sub = &v["payload"]["subscription"]["entity"];

    let mut tx = state.pool.begin().await?;
    let tenant: Option<Uuid> = match sub["id"].as_str() {
        Some(id) => {
            sqlx::query_scalar("select id from tenants where razorpay_subscription_id = $1 for update").bind(id).fetch_optional(&mut *tx).await?
        }
        None => None,
    };
    let fresh = sqlx::query("insert into billing_events (event_id, type, tenant_id, payload) values ($1, $2, $3, $4) on conflict do nothing")
        .bind(event_id)
        .bind(kind)
        .bind(tenant)
        .bind(&v)
        .execute(&mut *tx)
        .await?
        .rows_affected()
        == 1;
    if !fresh {
        return Ok(StatusCode::OK);
    }
    if let Some(tenant_id) = tenant {
        apply(&mut tx, rp, tenant_id, kind, sub).await?;
    }
    tx.commit().await?;
    Ok(StatusCode::OK)
}

async fn apply(tx: &mut sqlx::PgConnection, rp: &RazorpayConfig, tenant_id: Uuid, kind: &str, sub: &Value) -> Result<(), ApiError> {
    match kind {
        "subscription.activated" | "subscription.charged" | "subscription.resumed" => {
            let plan = sub["plan_id"]
                .as_str()
                .and_then(|pid| rp.plan_ids.iter().find(|(_, v)| v == pid))
                .and_then(|(id, _)| PLANS.iter().find(|p| p.id == *id));
            let Some(plan) = plan else {
                tracing::warn!(tenant = %tenant_id, plan_id = ?sub["plan_id"], event = kind, "subscription for an unknown Razorpay plan; ignored");
                return Ok(());
            };
            sqlx::query("update tenants set plan = $2, daily_quota = $3, billing_status = 'active' where id = $1")
                .bind(tenant_id)
                .bind(plan.id)
                .bind(plan.daily_quota)
                .execute(&mut *tx)
                .await?;
        }
        "subscription.pending" => {
            sqlx::query("update tenants set billing_status = 'past_due' where id = $1").bind(tenant_id).execute(&mut *tx).await?;
        }
        "subscription.halted" | "subscription.cancelled" | "subscription.completed" | "subscription.paused" => {
            sqlx::query(
                "update tenants set plan = 'free', daily_quota = $2, billing_status = 'cancelled', razorpay_subscription_id = null where id = $1",
            )
            .bind(tenant_id)
            .bind(FREE_QUOTA)
            .execute(&mut *tx)
            .await?;
        }
        _ => return Ok(()),
    }
    tracing::info!(tenant = %tenant_id, event = kind, "billing event applied");
    Ok(())
}

/// The Razorpay HTTP calls; another provider would replace this module.
mod razorpay {
    use hmac::{Hmac, KeyInit, Mac};
    use sha2::Sha256;

    use super::*;

    /// `X-Razorpay-Signature`: hex HMAC-SHA256 of the raw body with the webhook secret.
    pub fn verify(secret: &str, body: &[u8], signature: &str) -> bool {
        let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("hmac key");
        mac.update(body);
        crate::constant_time_eq(hex::encode(mac.finalize().into_bytes()).as_bytes(), signature.to_ascii_lowercase().as_bytes())
    }

    async fn post(rp: &RazorpayConfig, client: &reqwest::Client, path: &str, body: Value) -> Result<Value, ApiError> {
        let resp = client
            .post(format!("{}{path}", rp.api_base))
            .basic_auth(&rp.key_id, Some(&rp.key_secret))
            .json(&body)
            .send()
            .await
            .map_err(|e| {
                tracing::warn!(error = %e, "razorpay unreachable");
                ApiError(StatusCode::BAD_GATEWAY, "payment provider unreachable; try again".into())
            })?;
        let status = resp.status();
        let v: Value = resp.json().await.unwrap_or(Value::Null);
        if !status.is_success() {
            let desc = v["error"]["description"].as_str().unwrap_or("request failed");
            tracing::warn!(%status, error = desc, path, "razorpay refused");
            return Err(ApiError(StatusCode::BAD_GATEWAY, format!("payment provider: {desc}")));
        }
        Ok(v)
    }

    /// (subscription id, hosted payment link).
    pub async fn create_subscription(rp: &RazorpayConfig, client: &reqwest::Client, plan_id: &str, tenant_id: Uuid) -> Result<(String, String), ApiError> {
        let body = json!({ "plan_id": plan_id, "total_count": 120, "customer_notify": 1, "notes": { "tenant_id": tenant_id } });
        let v = post(rp, client, "/subscriptions", body).await?;
        match (v["id"].as_str(), v["short_url"].as_str()) {
            (Some(id), Some(url)) => Ok((id.to_string(), url.to_string())),
            _ => Err(ApiError(StatusCode::BAD_GATEWAY, "payment provider sent an unexpected reply".into())),
        }
    }

    pub async fn cancel(rp: &RazorpayConfig, client: &reqwest::Client, id: &str, at_cycle_end: bool) -> Result<(), ApiError> {
        post(rp, client, &format!("/subscriptions/{id}/cancel"), json!({ "cancel_at_cycle_end": u8::from(at_cycle_end) })).await.map(drop)
    }
}
