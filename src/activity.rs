//! Read side: message log, message detail, event feed (for reconciliation), daily stats, broadcast list.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::api::{ApiError, AppState, auth, bad};

type Ts = chrono::DateTime<chrono::Utc>;

const MESSAGE_STATES: [&str; 9] = ["queued", "sending", "deferred", "sent", "bounced", "dropped", "expired", "cancelled", "held"];

#[derive(Deserialize)]
pub struct MessageQuery {
    state: Option<String>,
    to: Option<String>,
    /// Part of a recipient address (case-insensitive).
    q: Option<String>,
    broadcast_id: Option<Uuid>,
    since: Option<Ts>,
    until: Option<Ts>,
    before: Option<Uuid>,
    limit: Option<i64>,
}

#[derive(sqlx::FromRow)]
struct MessageRow {
    id: Uuid,
    rcpt: String,
    mail_from: String,
    subject: Option<String>,
    state: String,
    lane: String,
    broadcast_id: Option<Uuid>,
    attempts: i32,
    last_reply: Option<String>,
    metadata: Value,
    source: String,
    test: bool,
    created_at: Ts,
    updated_at: Ts,
}

impl MessageRow {
    fn json(self) -> Value {
        json!({
            "id": self.id, "to": self.rcpt, "from": self.mail_from, "subject": self.subject, "state": self.state,
            "lane": self.lane, "broadcast_id": self.broadcast_id, "attempts": self.attempts, "last_reply": self.last_reply,
            "metadata": self.metadata, "source": self.source, "test": self.test, "created_at": self.created_at,
            "updated_at": self.updated_at,
        })
    }
}

/// GET /v1/messages: newest first, filtered; `next_before` pages backwards.
pub async fn list_messages(State(state): State<AppState>, headers: HeaderMap, Query(q): Query<MessageQuery>) -> Result<Json<Value>, ApiError> {
    let tenant = auth(&state, &headers).await?;
    if let Some(s) = &q.state
        && !MESSAGE_STATES.contains(&s.as_str())
    {
        return Err(bad(format!("`state` must be one of {}", MESSAGE_STATES.join(", "))));
    }
    let limit = q.limit.unwrap_or(50).clamp(1, 500);
    let rows: Vec<MessageRow> = sqlx::query_as(
        "select m.id, m.rcpt, m.mail_from, coalesce(m.subject, b.subject) as subject, m.state, m.lane, m.broadcast_id,
                m.attempts, m.last_reply, m.metadata, m.origin as source, m.test,
                m.created_at, m.updated_at
         from messages m left join broadcasts b on b.id = m.broadcast_id
         where m.tenant_id = $1
           and ($2::uuid is null or m.id < $2)
           and ($3::text is null or m.state = $3)
           and ($4::text is null or lower(m.rcpt) = lower($4))
           and ($5::uuid is null or m.broadcast_id = $5)
           and ($6::timestamptz is null or m.created_at >= $6)
           and ($7::timestamptz is null or m.created_at < $7)
           and ($9::text is null or m.rcpt ilike '%' || $9 || '%')
         order by m.id desc limit $8",
    )
    .bind(tenant.id)
    .bind(q.before)
    .bind(&q.state)
    .bind(q.to.as_deref().map(str::trim))
    .bind(q.broadcast_id)
    .bind(q.since)
    .bind(q.until)
    .bind(limit)
    .bind(q.q.as_deref().map(|s| s.trim().replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")).filter(|s| !s.is_empty()))
    .fetch_all(&state.pool)
    .await?;
    let next = (rows.len() as i64 == limit).then(|| rows.last().map(|r| r.id)).flatten();
    Ok(Json(json!({ "data": rows.into_iter().map(MessageRow::json).collect::<Vec<_>>(), "next_before": next })))
}

type EventRow = (i64, String, Option<i32>, Option<String>, Option<String>, Option<String>, Ts);

/// GET /v1/messages/{id}: the message and its event trail.
pub async fn get_message(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Result<Json<Value>, ApiError> {
    let tenant = auth(&state, &headers).await?;
    let row: Option<MessageRow> = sqlx::query_as(
        "select m.id, m.rcpt, m.mail_from, coalesce(m.subject, b.subject) as subject, m.state, m.lane, m.broadcast_id,
                m.attempts, m.last_reply, m.metadata, m.origin as source, m.test,
                m.created_at, m.updated_at
         from messages m left join broadcasts b on b.id = m.broadcast_id
         where m.id = $1 and m.tenant_id = $2",
    )
    .bind(id)
    .bind(tenant.id)
    .fetch_optional(&state.pool)
    .await?;
    let row = row.ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "message not found".into()))?;
    let events: Vec<EventRow> = sqlx::query_as(
        "select id, type, smtp_code, enhanced, bounce_kind, detail, at from events where message_id = $1 and tenant_id = $2 order by id",
    )
    .bind(id)
    .bind(tenant.id)
    .fetch_all(&state.pool)
    .await?;
    let mut out = row.json();
    out["events"] = events.into_iter().map(event_json).collect();
    Ok(Json(out))
}

fn event_json((id, t, code, enhanced, kind, detail, at): EventRow) -> Value {
    json!({ "id": id, "type": t, "smtp_code": code, "enhanced_code": enhanced, "bounce_kind": kind, "detail": detail, "at": at })
}

#[derive(Deserialize)]
pub struct EventQuery {
    after: Option<i64>,
    #[serde(rename = "type")]
    kind: Option<String>,
    limit: Option<i64>,
}

/// GET /v1/events: every event in order, from `after` (exclusive). Poll with `next_after` to
/// reconcile without webhooks, or to backfill after an outage. Each event carries the message's metadata.
pub async fn list_events(State(state): State<AppState>, headers: HeaderMap, Query(q): Query<EventQuery>) -> Result<Json<Value>, ApiError> {
    let tenant = auth(&state, &headers).await?;
    let limit = q.limit.unwrap_or(100).clamp(1, 1000);
    let rows: Vec<(i64, Uuid, String, Option<i32>, Option<String>, Option<String>, Option<String>, Ts, Option<String>, Option<Value>, bool)> =
        sqlx::query_as(
            "select e.id, e.message_id, e.type, e.smtp_code, e.enhanced, e.bounce_kind, e.detail, e.at, m.rcpt, m.metadata, e.test
             from events e left join messages m on m.id = e.message_id
             where e.tenant_id = $1 and e.id > $2 and ($3::text is null or e.type = $3)
             order by e.id limit $4",
        )
        .bind(tenant.id)
        .bind(q.after.unwrap_or(0))
        .bind(&q.kind)
        .bind(limit)
        .fetch_all(&state.pool)
        .await?;
    let next = rows.last().map(|r| r.0).or(q.after);
    let data: Vec<Value> = rows
        .into_iter()
        .map(|(id, mid, t, code, enhanced, kind, detail, at, to, metadata, test)| {
            json!({
                "id": id, "message_id": mid, "type": t, "to": to, "metadata": metadata, "smtp_code": code,
                "enhanced_code": enhanced, "bounce_kind": kind, "detail": detail, "at": at, "test": test,
            })
        })
        .collect();
    Ok(Json(json!({ "data": data, "next_after": next })))
}

#[derive(Deserialize)]
pub struct StatsQuery {
    days: Option<i32>,
}

/// GET /v1/stats: events per UTC day and type over the last `days` (1-90), with totals and rates.
pub async fn stats(State(state): State<AppState>, headers: HeaderMap, Query(q): Query<StatsQuery>) -> Result<Json<Value>, ApiError> {
    let tenant = auth(&state, &headers).await?;
    let days = q.days.unwrap_or(30).clamp(1, 90);
    let rows: Vec<(chrono::NaiveDate, String, i64)> = sqlx::query_as(
        "select (at at time zone 'utc')::date as day, type, count(*) from events
         where tenant_id = $1 and not test
           and at >= date_trunc('day', now() at time zone 'utc') at time zone 'utc' - make_interval(days => $2 - 1)
         group by 1, 2",
    )
    .bind(tenant.id)
    .bind(days)
    .fetch_all(&state.pool)
    .await?;
    // Accepted per day (every recipient taken at intake, broadcasts included) comes from the quota ledger.
    let accepted: Vec<(chrono::NaiveDate, i32)> =
        sqlx::query_as("select day, accepted from tenant_usage where tenant_id = $1 and day > current_date - $2")
            .bind(tenant.id)
            .bind(days)
            .fetch_all(&state.pool)
            .await?;
    let today = chrono::Utc::now().date_naive();
    let mut series: Vec<(chrono::NaiveDate, Map<String, Value>)> =
        (0..days).rev().map(|d| (today - chrono::Duration::days(d as i64), Map::new())).collect();
    let mut totals: Map<String, Value> = Map::new();
    for (day, t, n) in rows {
        if let Some((_, m)) = series.iter_mut().find(|(d, _)| *d == day) {
            m.insert(t.clone(), json!(n));
        }
        let prev = totals.get(&t).and_then(Value::as_i64).unwrap_or(0);
        totals.insert(t, json!(prev + n));
    }
    for (day, n) in accepted {
        if let Some((_, m)) = series.iter_mut().find(|(d, _)| *d == day) {
            m.insert("accepted".into(), json!(n));
        }
        let prev = totals.get("accepted").and_then(Value::as_i64).unwrap_or(0);
        totals.insert("accepted".into(), json!(prev + n as i64));
    }
    let n = |k: &str| totals.get(k).and_then(Value::as_i64).unwrap_or(0) as f64;
    let rate = |num: f64, den: f64| if den > 0.0 { json!((num / den * 10000.0).round() / 10000.0) } else { Value::Null };
    let attempted = n("sent") + n("bounced");
    Ok(Json(json!({
        "days": series.into_iter().map(|(d, mut m)| { m.insert("day".into(), json!(d)); Value::Object(m) }).collect::<Vec<_>>(),
        "totals": totals,
        "rates": {
            "delivery": rate(n("sent"), attempted),
            "bounce": rate(n("bounced"), attempted),
            "complaint": rate(n("complained"), n("sent")),
            "open": rate(n("opened"), n("sent")),
            "click": rate(n("clicked"), n("sent")),
            "unsubscribe": rate(n("unsubscribed"), n("sent")),
        },
    })))
}

#[derive(Deserialize)]
pub struct PageQuery {
    before: Option<Ts>,
    limit: Option<i64>,
}

/// GET /v1/broadcasts: newest first, with counts by state.
pub async fn list_broadcasts(State(state): State<AppState>, headers: HeaderMap, Query(q): Query<PageQuery>) -> Result<Json<Value>, ApiError> {
    let tenant = auth(&state, &headers).await?;
    let limit = q.limit.unwrap_or(20).clamp(1, 100);
    let rows: Vec<(Uuid, String, String, i32, Ts, Option<Ts>, Ts, Option<String>)> = sqlx::query_as(
        "select id, subject, mail_from, total, send_at, cancelled_at, created_at, review_state from broadcasts
         where tenant_id = $1 and created_at < coalesce($2, 'infinity'::timestamptz)
         order by created_at desc limit $3",
    )
    .bind(tenant.id)
    .bind(q.before)
    .bind(limit)
    .fetch_all(&state.pool)
    .await?;
    let ids: Vec<Uuid> = rows.iter().map(|r| r.0).collect();
    let counts: Vec<(Uuid, String, i64)> =
        sqlx::query_as("select broadcast_id, state, count(*) from messages where broadcast_id = any($1) group by 1, 2")
            .bind(&ids)
            .fetch_all(&state.pool)
            .await?;
    let next = (rows.len() as i64 == limit).then(|| rows.last().map(|r| r.6)).flatten();
    let data: Vec<Value> = rows
        .into_iter()
        .map(|(id, subject, from, total, send_at, cancelled_at, created_at, review)| {
            let c: Map<String, Value> = counts.iter().filter(|c| c.0 == id).map(|c| (c.1.clone(), json!(c.2))).collect();
            json!({
                "id": id, "subject": subject, "from": from, "total": total, "send_at": send_at, "cancelled_at": cancelled_at,
                "created_at": created_at, "review_state": review, "counts": c,
            })
        })
        .collect();
    Ok(Json(json!({ "data": data, "next_before": next })))
}

/// GET /v1/webhooks/{id}/deliveries: the latest deliveries to one endpoint, for debugging receivers.
pub async fn webhook_deliveries(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Result<Json<Value>, ApiError> {
    let tenant = auth(&state, &headers).await?;
    let owned: bool = sqlx::query_scalar("select exists (select 1 from webhooks where id = $1 and tenant_id = $2)")
        .bind(id)
        .bind(tenant.id)
        .fetch_one(&state.pool)
        .await?;
    if !owned {
        return Err(ApiError(StatusCode::NOT_FOUND, "webhook not found".into()));
    }
    let rows: Vec<(i64, i64, String, String, i32, Option<String>, Ts, Ts)> = sqlx::query_as(
        "select d.id, d.event_id, e.type, d.status, d.attempts, d.last_error, d.next_try_at, d.created_at
         from webhook_deliveries d join events e on e.id = d.event_id
         where d.webhook_id = $1 order by d.id desc limit 100",
    )
    .bind(id)
    .fetch_all(&state.pool)
    .await?;
    let data: Vec<Value> = rows
        .into_iter()
        .map(|(id, event_id, t, status, attempts, err, next, created)| {
            json!({ "id": id, "event_id": event_id, "event_type": t, "status": status, "attempts": attempts,
                    "last_error": err, "next_try_at": next, "created_at": created })
        })
        .collect();
    Ok(Json(json!({ "data": data })))
}
