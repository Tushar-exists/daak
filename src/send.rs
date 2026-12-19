//! Intake: validates what a tenant asks to send and turns it into queued message rows.
//! One row per envelope recipient; content is shared, rendered and signed per row at delivery.

use std::collections::HashSet;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::api::{ApiError, AppState, Tenant, auth, bad, sending_domain, take_quota};
use crate::{Lane, domain_of};

pub const MAX_BODY_BYTES: usize = 1 << 20;
const MAX_SUBJECT: usize = 998;
pub const MAX_RECIPIENTS: usize = 100_000;
const MAX_ENVELOPE: usize = 50;
const MAX_BATCH: usize = 500;
const MAX_ATTACHMENT_BYTES: usize = 10 << 20;
const MAX_HEADERS: usize = 30;
const MAX_SCHEDULE_DAYS: i64 = 30;

/// Headers we write ourselves (or that would break signing, threading or bounce handling).
const RESERVED_HEADERS: [&str; 16] = [
    "from", "to", "cc", "bcc", "subject", "date", "message-id", "mime-version", "content-type",
    "content-transfer-encoding", "dkim-signature", "feedback-id", "x-smtpiq-id", "return-path", "received", "sender",
];

type Ts = chrono::DateTime<chrono::Utc>;

/// "a@x.com" or "Name <a@x.com>" → (display name, address). None if malformed.
pub fn parse_mailbox(s: &str) -> Option<(Option<String>, String)> {
    let s = s.trim();
    let (name, addr) = match s.rfind('<') {
        Some(i) if s.ends_with('>') => (s[..i].trim().trim_matches('"').trim(), s[i + 1..s.len() - 1].trim()),
        _ => ("", s),
    };
    domain_of(addr)?;
    if name.contains(['\r', '\n', '<', '>']) || name.len() > 200 {
        return None;
    }
    Some(((!name.is_empty()).then(|| name.to_string()), addr.to_string()))
}

#[derive(Deserialize, Default)]
pub struct Track {
    opens: Option<bool>,
    clicks: Option<bool>,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub enum OneOrMany {
    One(String),
    Many(Vec<String>),
}

impl OneOrMany {
    fn into_vec(self) -> Vec<String> {
        match self {
            OneOrMany::One(s) => vec![s],
            OneOrMany::Many(v) => v,
        }
    }
}

#[derive(Deserialize)]
struct Attachment {
    filename: String,
    content: String,
    content_type: Option<String>,
    content_id: Option<String>,
}

/// Everything about a message except who gets it.
#[derive(Deserialize)]
pub(crate) struct ContentReq {
    from: String,
    subject: Option<String>,
    text: Option<String>,
    html: Option<String>,
    template_id: Option<Uuid>,
    reply_to: Option<OneOrMany>,
    #[serde(default)]
    headers: Map<String, Value>,
    #[serde(default)]
    attachments: Vec<Attachment>,
    lane: Option<Lane>,
    #[serde(default)]
    metadata: Value,
    send_at: Option<Ts>,
    #[serde(default)]
    track: Track,
}

/// Validated content, ready to insert.
pub(crate) struct Content {
    from: String,
    domain_id: Uuid,
    subject: String,
    text: Option<String>,
    html: Option<String>,
    template_id: Option<Uuid>,
    reply_to: Option<Vec<String>>,
    headers: Option<Value>,
    attachments: Option<Value>,
    pub lane: Lane,
    start: Ts,
    metadata: Value,
    track_opens: bool,
    track_clicks: bool,
}

pub(crate) async fn check_content(state: &AppState, tenant: &Tenant, req: ContentReq) -> Result<Content, ApiError> {
    tenant.require_active()?;
    let (subject, text, html) = match req.template_id {
        Some(tid) => {
            if req.subject.is_some() || req.text.is_some() || req.html.is_some() {
                return Err(bad("give either `template_id` or `subject`/`text`/`html`, not both"));
            }
            let t: Option<(String, Option<String>, Option<String>)> =
                sqlx::query_as("select subject, text_body, html_body from templates where id = $1 and tenant_id = $2")
                    .bind(tid)
                    .bind(tenant.id)
                    .fetch_optional(&state.pool)
                    .await?;
            t.ok_or_else(|| bad("`template_id` not found"))?
        }
        None => (req.subject.ok_or_else(|| bad("`subject` is required"))?, req.text, req.html),
    };
    if subject.is_empty() || subject.len() > MAX_SUBJECT || subject.contains(['\r', '\n']) {
        return Err(bad("`subject` must be 1-998 characters on one line"));
    }
    if text.is_none() && html.is_none() {
        return Err(bad("give `text`, `html`, or both"));
    }
    if text.as_ref().map_or(0, String::len) + html.as_ref().map_or(0, String::len) > MAX_BODY_BYTES {
        return Err(bad("body larger than 1 MB"));
    }
    if !(req.metadata.is_null() || req.metadata.is_object()) {
        return Err(bad("`metadata` must be an object"));
    }
    crate::guard::check_links(state, &[text.as_deref(), html.as_deref()]).await?;
    let now = chrono::Utc::now();
    let start = req.send_at.unwrap_or(now).max(now);
    if start > now + chrono::Duration::days(MAX_SCHEDULE_DAYS) {
        return Err(bad("`send_at` can be at most 30 days ahead"));
    }
    // Transactional is opt-in per tenant; everything else is bulk.
    let lane = match req.lane {
        Some(Lane::Transactional) if tenant.transactional_allowed => Lane::Transactional,
        _ => Lane::Bulk,
    };
    if parse_mailbox(&req.from).is_none() {
        return Err(bad("`from` is not a valid address"));
    }
    let reply_to = match req.reply_to.map(OneOrMany::into_vec) {
        Some(list) => {
            if list.len() > 5 || list.iter().any(|a| parse_mailbox(a).is_none()) {
                return Err(bad("`reply_to` must be up to 5 valid addresses"));
            }
            Some(list)
        }
        None => None,
    };
    let headers = check_headers(req.headers)?;
    let attachments = check_attachments(req.attachments)?;
    let domain_id = sending_domain(state, tenant, &req.from).await?;
    Ok(Content {
        from: req.from,
        domain_id,
        subject,
        text,
        html,
        template_id: req.template_id,
        reply_to,
        headers,
        attachments,
        lane,
        start,
        metadata: if req.metadata.is_null() { json!({}) } else { req.metadata },
        track_opens: req.track.opens.unwrap_or(tenant.track_opens),
        track_clicks: req.track.clicks.unwrap_or(tenant.track_clicks),
    })
}

fn check_headers(headers: Map<String, Value>) -> Result<Option<Value>, ApiError> {
    if headers.is_empty() {
        return Ok(None);
    }
    if headers.len() > MAX_HEADERS {
        return Err(bad(format!("at most {MAX_HEADERS} custom headers")));
    }
    for (name, value) in &headers {
        let ok_name = !name.is_empty() && name.len() <= 76 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
        if !ok_name {
            return Err(bad(format!("header name {name:?} is not valid")));
        }
        if RESERVED_HEADERS.contains(&name.to_ascii_lowercase().as_str()) {
            return Err(bad(format!("header {name} is set by Daak and can't be overridden")));
        }
        match value.as_str() {
            Some(v) if v.len() <= 998 && !v.contains(['\r', '\n']) => {}
            _ => return Err(bad(format!("header {name} must be a string of up to 998 characters on one line"))),
        }
    }
    Ok(Some(Value::Object(headers)))
}

fn check_attachments(list: Vec<Attachment>) -> Result<Option<Value>, ApiError> {
    if list.is_empty() {
        return Ok(None);
    }
    let mut total = 0;
    let mut out = Vec::with_capacity(list.len());
    for a in list {
        let bytes = B64.decode(a.content.as_bytes()).map_err(|_| bad(format!("attachment {:?}: `content` is not base64", a.filename)))?;
        total += bytes.len();
        if a.filename.is_empty() || a.filename.len() > 255 || a.filename.contains(['\r', '\n', '/', '\\', '"']) {
            return Err(bad(format!("attachment filename {:?} is not valid", a.filename)));
        }
        let ct = a.content_type.unwrap_or_else(|| guess_type(&a.filename).into());
        let ct_ok = ct.split_once('/').is_some_and(|(t, s)| !t.is_empty() && !s.is_empty())
            && ct.bytes().all(|b| b.is_ascii_alphanumeric() || b"/.+-".contains(&b));
        if !ct_ok {
            return Err(bad(format!("attachment {:?}: `content_type` is not valid", a.filename)));
        }
        if let Some(cid) = &a.content_id
            && (cid.is_empty() || cid.len() > 100 || !cid.bytes().all(|b| b.is_ascii_graphic() && b != b'<' && b != b'>'))
        {
            return Err(bad(format!("attachment {:?}: `content_id` is not valid", a.filename)));
        }
        out.push(json!({ "filename": a.filename, "content_type": ct, "content": a.content, "content_id": a.content_id }));
    }
    if total > MAX_ATTACHMENT_BYTES {
        return Err(bad("attachments larger than 10 MB in total"));
    }
    Ok(Some(Value::Array(out)))
}

fn guess_type(filename: &str) -> &'static str {
    let ext = filename.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "txt" => "text/plain",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "ics" => "text/calendar",
        "zip" => "application/zip",
        "json" => "application/json",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        _ => "application/octet-stream",
    }
}

#[derive(Deserialize)]
pub(crate) struct SendRequest {
    to: OneOrMany,
    cc: Option<OneOrMany>,
    bcc: Option<OneOrMany>,
    vars: Option<Value>,
    #[serde(flatten)]
    content: ContentReq,
}

/// One message ready to insert: shared content plus its envelope recipients.
struct Planned {
    content: Content,
    header_to: Vec<String>,
    header_cc: Option<Vec<String>>,
    vars: Option<Value>,
    rcpts: Vec<String>,
}

async fn plan(state: &AppState, tenant: &Tenant, req: SendRequest) -> Result<Planned, ApiError> {
    let header_to = req.to.into_vec();
    let cc = req.cc.map(OneOrMany::into_vec).unwrap_or_default();
    let bcc = req.bcc.map(OneOrMany::into_vec).unwrap_or_default();
    let mut rcpts = Vec::new();
    let mut seen = HashSet::new();
    for a in header_to.iter().chain(&cc).chain(&bcc) {
        let (_, addr) = parse_mailbox(a).ok_or_else(|| bad(format!("{a:?} is not a valid address")))?;
        if seen.insert(addr.to_ascii_lowercase()) {
            rcpts.push(addr);
        }
    }
    if header_to.is_empty() || rcpts.len() > MAX_ENVELOPE {
        return Err(bad(format!("give 1 to {MAX_ENVELOPE} recipients across `to`, `cc` and `bcc`")));
    }
    let content = check_content(state, tenant, req.content).await?;
    let vars = match (req.vars, content.template_id) {
        (Some(v), _) if !v.is_object() => return Err(bad("`vars` must be an object")),
        (Some(v), _) => Some(v),
        (None, Some(_)) => Some(json!({})), // render the template's placeholders even without vars
        (None, None) => None,
    };
    Ok(Planned { content, header_to, header_cc: (!cc.is_empty()).then_some(cc), vars, rcpts })
}

/// A queued (or dropped) row as reported back to the caller.
struct Row {
    id: Uuid,
    to: String,
    state: String,
    detail: Option<String>,
    key: Option<String>,
}

impl Row {
    fn json(&self) -> Value {
        json!({ "id": self.id, "to": self.to, "state": self.state, "detail": self.detail })
    }
}

/// Test mode: messages just inserted are finished on the spot and never delivered. A recipient whose address
/// starts with "bounce" hard-bounces, one starting with "complain" is sent and then complains, anything else is
/// sent. Suppressed recipients stay dropped. Events are flagged as test, so stats leave them out and webhooks say so.
async fn simulate(tx: &mut Transaction<'_, Postgres>, tenant_id: Uuid, ids: &[Uuid]) -> Result<(), ApiError> {
    sqlx::query(
        "with m as (
             update messages set test = true, updated_at = now(),
                 state = case when state = 'dropped' then state when lower(rcpt) like 'bounce%' then 'bounced' else 'sent' end,
                 last_reply = case when state = 'dropped' then last_reply when lower(rcpt) like 'bounce%'
                                   then '550 5.1.1 Test mode: simulated bounce' else '250 2.0.0 Test mode: simulated delivery' end
             where id = any($2) returning id, state, rcpt
         ), earlier as (
             update events set test = true where message_id = any($2)
         )
         insert into events (tenant_id, message_id, type, smtp_code, bounce_kind, detail, test)
         select $1, id, state, case when state = 'bounced' then 550 else 250 end,
                case when state = 'bounced' then 'hard' end, 'test mode', true
         from m where state <> 'dropped'
         union all
         select $1, id, 'complained', null, null, 'test mode', true from m where state = 'sent' and lower(rcpt) like 'complain%'",
    )
    .bind(tenant_id)
    .bind(ids)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Inserts one planned message (one row per recipient), with suppression applied and a queued/dropped event each.
/// Returns None if an Idempotency-Key collided with a concurrent request.
async fn insert(
    tx: &mut Transaction<'_, Postgres>,
    tenant_id: Uuid,
    p: &Planned,
    keys: Vec<Option<String>>,
    request_hash: &[u8],
) -> Result<Option<Vec<Row>>, ApiError> {
    let ids: Vec<Uuid> = p.rcpts.iter().map(|_| Uuid::now_v7()).collect();
    let domains: Vec<String> = p.rcpts.iter().map(|r| domain_of(r).unwrap_or_default()).collect();
    let header_to = if p.header_to.len() == 1 && parse_mailbox(&p.header_to[0]).is_some_and(|(n, _)| n.is_none()) {
        None // a lone bare address: the recipient is the header
    } else {
        Some(p.header_to.clone())
    };
    let c = &p.content;
    let rows: Vec<(Uuid, String, String, Option<String>, Option<String>)> = sqlx::query_as(
        "with u as (
             select u.*, (select s.reason from suppressions s
                          where s.email = lower(u.rcpt) and (s.tenant_id is null or s.tenant_id = $1)
                            and (s.scope = 'all' or $4 = 'bulk') limit 1) as reason
             from unnest($20::uuid[], $21::text[], $22::text[], $23::text[]) as u(id, idem, rcpt, dom)
         ), ins as (
             insert into messages (id, tenant_id, domain_id, idempotency_key, request_hash, lane, mail_from, rcpt, rcpt_domain,
                 subject, text_body, html_body, metadata, state, next_attempt_at, expires_at, track_opens, track_clicks,
                 vars, reply_to, header_to, header_cc, headers, attachments, template_id)
             select u.id, $1, $2, u.idem, $3, $4, $5, u.rcpt, u.dom, $6, $7, $8, $9,
                    case when u.reason is null then 'queued' else 'dropped' end, $10, $11, $12, $13,
                    $14, $15, $16, $17, $18, $19, $24
             from u
             on conflict (tenant_id, idempotency_key) where idempotency_key is not null do nothing
             returning id, rcpt, state, idempotency_key
         ), ev as (
             insert into events (tenant_id, message_id, type, detail)
             select $1, ins.id, ins.state, case when u.reason is not null then 'suppressed: ' || u.reason end
             from ins join u using (id)
         )
         select ins.id, ins.rcpt, ins.state, case when u.reason is not null then 'suppressed: ' || u.reason end, ins.idempotency_key
         from ins join u using (id) order by ins.id",
    )
    .bind(tenant_id)
    .bind(c.domain_id)
    .bind(request_hash)
    .bind(c.lane.as_str())
    .bind(&c.from)
    .bind(&c.subject)
    .bind(&c.text)
    .bind(&c.html)
    .bind(&c.metadata)
    .bind(c.start)
    .bind(c.start + c.lane.lifetime())
    .bind(c.track_opens)
    .bind(c.track_clicks)
    .bind(&p.vars)
    .bind(&c.reply_to)
    .bind(&header_to)
    .bind(&p.header_cc)
    .bind(&c.headers)
    .bind(&c.attachments)
    .bind(&ids)
    .bind(&keys)
    .bind(&p.rcpts)
    .bind(&domains)
    .bind(c.template_id)
    .fetch_all(&mut **tx)
    .await?;
    if rows.len() < ids.len() {
        return Ok(None);
    }
    Ok(Some(rows.into_iter().map(|(id, to, state, detail, key)| Row { id, to, state, detail, key }).collect()))
}

fn idempotency(headers: &HeaderMap) -> Option<String> {
    headers.get("idempotency-key").and_then(|v| v.to_str().ok()).map(|k| k.chars().filter(|c| *c != '#').collect())
}

/// Rows already stored under an Idempotency-Key: the key itself and its `key#...` children.
async fn replay(pool: &PgPool, tenant_id: Uuid, key: &str, request_hash: &[u8]) -> Result<Option<(Vec<Row>, Lane)>, ApiError> {
    let rows: Vec<(Uuid, String, String, Option<String>, Vec<u8>, String)> = sqlx::query_as(
        r#"select id, rcpt, state, idempotency_key, request_hash, lane from messages
           where tenant_id = $1 and idempotency_key collate "C" >= $2 and idempotency_key collate "C" < $2 || '$'
             and (idempotency_key = $2 or idempotency_key collate "C" > $2 || '#')
           order by id"#,
    )
    .bind(tenant_id)
    .bind(key)
    .fetch_all(pool)
    .await?;
    if rows.is_empty() {
        return Ok(None);
    }
    if rows.iter().any(|r| r.4 != request_hash) {
        return Err(ApiError(StatusCode::CONFLICT, "Idempotency-Key reused with a different request".into()));
    }
    let lane = Lane::parse(&rows[0].5);
    Ok(Some((rows.into_iter().map(|(id, to, state, key, _, _)| Row { id, to, state, detail: None, key }).collect(), lane)))
}

fn in_progress() -> ApiError {
    ApiError(StatusCode::CONFLICT, "request with this Idempotency-Key is in progress".into())
}

fn parse_json<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, ApiError> {
    serde_json::from_slice(body).map_err(|e| bad(format!("invalid JSON: {e}")))
}

fn send_response(status: StatusCode, lane: Lane, rows: &[Row]) -> Response {
    let first = &rows[0];
    let body = json!({
        "id": first.id, "state": first.state, "lane": lane, "detail": first.detail,
        "messages": rows.iter().map(Row::json).collect::<Vec<_>>(),
    });
    (status, Json(body)).into_response()
}

/// POST /v1/messages: one message to up to 50 recipients (to, cc, bcc); one row each.
pub async fn send(State(state): State<AppState>, headers: HeaderMap, body: axum::body::Bytes) -> Result<Response, ApiError> {
    let tenant = auth(&state, &headers).await?;
    let idem = idempotency(&headers);
    let hash = Sha256::digest(&body).to_vec();
    // A replay answers from what was stored, even if the account or domain has changed since.
    if let Some(key) = &idem
        && let Some((rows, lane)) = replay(&state.pool, tenant.id, key, &hash).await?
    {
        return Ok(send_response(StatusCode::OK, lane, &rows));
    }
    let req: SendRequest = parse_json(&body)?;
    let p = plan(&state, &tenant, req).await?;
    if !tenant.test {
        take_quota(&state, tenant.id, p.rcpts.len() as i64).await?;
    }
    let keys = (0..p.rcpts.len()).map(|i| idem.as_ref().map(|k| if i == 0 { k.clone() } else { format!("{k}#{i}") })).collect();
    let mut tx = state.pool.begin().await?;
    let rows = insert(&mut tx, tenant.id, &p, keys, &hash).await?.ok_or_else(in_progress)?;
    if tenant.test {
        simulate(&mut tx, tenant.id, &rows.iter().map(|r| r.id).collect::<Vec<_>>()).await?;
    }
    tx.commit().await?;
    Ok(send_response(StatusCode::ACCEPTED, p.content.lane, &rows))
}

#[derive(Deserialize)]
struct BatchRequest {
    messages: Vec<SendRequest>,
}

/// POST /v1/messages/batch: up to 500 different messages in one call, all or nothing.
pub async fn batch(State(state): State<AppState>, headers: HeaderMap, body: axum::body::Bytes) -> Result<Response, ApiError> {
    let tenant = auth(&state, &headers).await?;
    let idem = idempotency(&headers);
    let hash = Sha256::digest(&body).to_vec();
    let index_of = |key: &Option<String>| -> usize {
        key.as_deref().and_then(|k| k.rsplit_once('#')).and_then(|(_, n)| n.split_once('.')).and_then(|(i, _)| i.parse().ok()).unwrap_or(0)
    };
    let respond = |status: StatusCode, rows: Vec<(usize, Row)>| {
        let data: Vec<Value> = rows
            .iter()
            .map(|(i, r)| {
                let mut v = r.json();
                v["index"] = json!(i);
                v
            })
            .collect();
        (status, Json(json!({ "data": data }))).into_response()
    };
    if let Some(key) = &idem
        && let Some((rows, _)) = replay(&state.pool, tenant.id, key, &hash).await?
    {
        return Ok(respond(StatusCode::OK, rows.into_iter().map(|r| (index_of(&r.key), r)).collect()));
    }
    let req: BatchRequest = parse_json(&body)?;
    if req.messages.is_empty() || req.messages.len() > MAX_BATCH {
        return Err(bad(format!("`messages` must have 1 to {MAX_BATCH} entries")));
    }
    let mut planned = Vec::with_capacity(req.messages.len());
    for (i, m) in req.messages.into_iter().enumerate() {
        planned.push(plan(&state, &tenant, m).await.map_err(|ApiError(s, e)| ApiError(s, format!("messages[{i}]: {e}")))?);
    }
    if !tenant.test {
        take_quota(&state, tenant.id, planned.iter().map(|p| p.rcpts.len() as i64).sum()).await?;
    }
    let mut tx = state.pool.begin().await?;
    let mut out = Vec::new();
    for (i, p) in planned.iter().enumerate() {
        let keys = (0..p.rcpts.len()).map(|j| idem.as_ref().map(|k| format!("{k}#{i}.{j}"))).collect();
        let rows = insert(&mut tx, tenant.id, p, keys, &hash).await?.ok_or_else(in_progress)?;
        out.extend(rows.into_iter().map(|r| (i, r)));
    }
    if tenant.test {
        simulate(&mut tx, tenant.id, &out.iter().map(|(_, r)| r.id).collect::<Vec<_>>()).await?;
    }
    tx.commit().await?;
    Ok(respond(StatusCode::ACCEPTED, out))
}

#[derive(Deserialize)]
struct Recipient {
    to: String,
    #[serde(default)]
    vars: Value,
}

#[derive(Deserialize)]
struct BroadcastRequest {
    recipients: Vec<Recipient>,
    #[serde(flatten)]
    content: ContentReq,
}

/// One template, up to 100k recipients, each with its own `{{vars}}`. Accepted in one insert;
/// rendering and signing happen per recipient at delivery time.
pub async fn broadcast(State(state): State<AppState>, headers: HeaderMap, body: axum::body::Bytes) -> Result<Response, ApiError> {
    let tenant = auth(&state, &headers).await?;
    let req: BroadcastRequest = parse_json(&body)?;
    if req.recipients.is_empty() || req.recipients.len() > MAX_RECIPIENTS {
        return Err(bad(format!("`recipients` must have 1 to {MAX_RECIPIENTS} entries")));
    }
    let c = check_content(&state, &tenant, req.content).await?;

    let idem = idempotency(&headers);
    let request_hash = Sha256::digest(&body).to_vec();
    if let Some(key) = &idem {
        let existing: Option<(Uuid, Vec<u8>)> =
            sqlx::query_as("select id, request_hash from broadcasts where tenant_id = $1 and idempotency_key = $2")
                .bind(tenant.id)
                .bind(key)
                .fetch_optional(&state.pool)
                .await?;
        if let Some((id, hash)) = existing {
            if hash != request_hash {
                return Err(ApiError(StatusCode::CONFLICT, "Idempotency-Key reused with a different request".into()));
            }
            return Ok((StatusCode::OK, Json(broadcast_counts(&state.pool, tenant.id, id).await?)).into_response());
        }
    }

    // Validate and de-duplicate recipients (first occurrence wins). "Name <addr>" sets the To header.
    let mut seen = HashSet::with_capacity(req.recipients.len());
    let (mut ids, mut rcpts, mut domains, mut vars, mut header_to) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut invalid = Vec::new();
    for (i, r) in req.recipients.into_iter().enumerate() {
        let Some((name, addr)) = parse_mailbox(&r.to) else {
            invalid.push(i);
            continue;
        };
        if !(r.vars.is_null() || r.vars.is_object()) {
            invalid.push(i);
            continue;
        }
        if seen.insert(addr.to_ascii_lowercase()) {
            ids.push(Uuid::now_v7());
            domains.push(domain_of(&addr).unwrap_or_default());
            header_to.push(name.map(|_| r.to.trim().to_string()));
            rcpts.push(addr);
            vars.push(if r.vars.is_null() { json!({}) } else { r.vars });
        }
    }
    if !invalid.is_empty() {
        invalid.truncate(20);
        return Err(bad(format!("invalid recipients at positions {invalid:?} (address or vars)")));
    }

    if !tenant.test {
        take_quota(&state, tenant.id, ids.len() as i64).await?;
    }
    // Test broadcasts are simulated on the spot, so there's nothing for a reviewer to hold.
    let review = tenant.review_broadcasts && !tenant.test;
    let id = Uuid::new_v4();
    let mut tx = state.pool.begin().await?;
    let inserted = sqlx::query(
        "insert into broadcasts (id, tenant_id, domain_id, idempotency_key, request_hash, lane, mail_from, subject,
             text_body, html_body, metadata, total, send_at, track_opens, track_clicks, reply_to, headers, attachments, template_id,
             review_state)
         values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19,
                 case when $20 then 'pending' end)
         on conflict (tenant_id, idempotency_key) do nothing",
    )
    .bind(id)
    .bind(tenant.id)
    .bind(c.domain_id)
    .bind(&idem)
    .bind(&request_hash)
    .bind(c.lane.as_str())
    .bind(&c.from)
    .bind(&c.subject)
    .bind(&c.text)
    .bind(&c.html)
    .bind(&c.metadata)
    .bind(ids.len() as i32)
    .bind(c.start)
    .bind(c.track_opens)
    .bind(c.track_clicks)
    .bind(&c.reply_to)
    .bind(&c.headers)
    .bind(&c.attachments)
    .bind(c.template_id)
    .bind(review)
    .execute(&mut *tx)
    .await?;
    if inserted.rows_affected() == 0 {
        return Err(in_progress());
    }
    // Under review: messages wait in 'held' until an operator approves the broadcast.
    let fresh_state = if review { "held" } else { "queued" };
    sqlx::query(
        "insert into messages (id, tenant_id, domain_id, broadcast_id, lane, mail_from, rcpt, rcpt_domain, vars,
             metadata, state, next_attempt_at, expires_at, header_to, origin)
         select u.id, $1, $2, $3, $4, $5, u.rcpt, u.dom, u.vars, $6,
                case when exists (
                    select 1 from suppressions s
                    where s.email = lower(u.rcpt) and (s.tenant_id is null or s.tenant_id = $1)
                      and (s.scope = 'all' or $4 = 'bulk')
                ) then 'dropped' else $14 end,
                $7, $8, case when u.hto is null then null else array[u.hto] end, 'broadcast'
         from unnest($9::uuid[], $10::text[], $11::text[], $12::jsonb[], $13::text[]) as u(id, rcpt, dom, vars, hto)",
    )
    .bind(tenant.id)
    .bind(c.domain_id)
    .bind(id)
    .bind(c.lane.as_str())
    .bind(&c.from)
    .bind(&c.metadata)
    .bind(c.start)
    .bind(c.start + c.lane.lifetime())
    .bind(&ids)
    .bind(&rcpts)
    .bind(&domains)
    .bind(&vars)
    .bind(&header_to)
    .bind(fresh_state)
    .execute(&mut *tx)
    .await?;
    if tenant.test {
        simulate(&mut tx, tenant.id, &ids).await?;
    }
    tx.commit().await?;

    Ok((StatusCode::ACCEPTED, Json(broadcast_counts(&state.pool, tenant.id, id).await?)).into_response())
}

pub async fn broadcast_counts(pool: &PgPool, tenant_id: Uuid, id: Uuid) -> Result<Value, ApiError> {
    let row: Option<(i32, Ts, Option<Ts>, String, String, Ts, Option<String>)> = sqlx::query_as(
        "select total, send_at, cancelled_at, subject, mail_from, created_at, review_state from broadcasts where id = $1 and tenant_id = $2",
    )
    .bind(id)
    .bind(tenant_id)
    .fetch_optional(pool)
    .await?;
    let (total, send_at, cancelled_at, subject, from, created_at, review_state) =
        row.ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "broadcast not found".into()))?;
    let counts: Vec<(String, i64)> =
        sqlx::query_as("select state, count(*) from messages where broadcast_id = $1 group by state")
            .bind(id)
            .fetch_all(pool)
            .await?;
    let counts: Map<String, Value> = counts.into_iter().map(|(k, v)| (k, json!(v))).collect();
    Ok(json!({
        "id": id, "subject": subject, "from": from, "total": total, "send_at": send_at,
        "cancelled_at": cancelled_at, "created_at": created_at, "review_state": review_state, "counts": counts,
    }))
}

pub async fn broadcast_status(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Result<Json<Value>, ApiError> {
    let tenant = auth(&state, &headers).await?;
    Ok(Json(broadcast_counts(&state.pool, tenant.id, id).await?))
}

/// Stops everything not yet handed to a receiving server. Messages already in flight finish.
pub async fn broadcast_cancel(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Result<Json<Value>, ApiError> {
    let tenant = auth(&state, &headers).await?;
    let mut tx = state.pool.begin().await?;
    let found = sqlx::query("update broadcasts set cancelled_at = coalesce(cancelled_at, now()) where id = $1 and tenant_id = $2")
        .bind(id)
        .bind(tenant.id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if found == 0 {
        return Err(ApiError(StatusCode::NOT_FOUND, "broadcast not found".into()));
    }
    sqlx::query(
        "with c as (
             update messages set state = 'cancelled', raw = null, source = null, attachments = null, updated_at = now()
             where broadcast_id = $1 and state in ('queued', 'deferred', 'held')
             returning id, tenant_id
         )
         insert into events (tenant_id, message_id, type, detail) select tenant_id, id, 'cancelled', 'broadcast cancelled' from c",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    sqlx::query("update broadcasts set review_state = 'rejected' where id = $1 and review_state = 'pending'").bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(broadcast_counts(&state.pool, tenant.id, id).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mailboxes() {
        assert_eq!(parse_mailbox("a@x.com"), Some((None, "a@x.com".into())));
        assert_eq!(parse_mailbox(" Acme Inc <hi@acme.com> "), Some((Some("Acme Inc".into()), "hi@acme.com".into())));
        assert_eq!(parse_mailbox("\"Doe, Jane\" <j@x.io>"), Some((Some("Doe, Jane".into()), "j@x.io".into())));
        assert_eq!(parse_mailbox("<j@x.io>"), Some((None, "j@x.io".into())));
        assert_eq!(parse_mailbox("Bad\r\nBcc: x <j@x.io>"), None);
        assert_eq!(parse_mailbox("nobody"), None);
        assert_eq!(parse_mailbox("A <b@c.d> <e@f.g>"), None);
    }

    #[test]
    fn headers_and_attachments() {
        let ok: Map<String, Value> = serde_json::from_value(json!({ "X-Campaign": "q1", "In-Reply-To": "<a@b>" })).unwrap();
        assert!(check_headers(ok).unwrap().is_some());
        for bad_h in [json!({ "From": "x" }), json!({ "X-A": "a\r\nBcc: b" }), json!({ "X A": "a" }), json!({ "X-A": 1 })] {
            assert!(check_headers(serde_json::from_value(bad_h).unwrap()).is_err());
        }
        let a = |name: &str, content: &str| Attachment { filename: name.into(), content: content.into(), content_type: None, content_id: None };
        let v = check_attachments(vec![a("r.pdf", "aGVsbG8=")]).unwrap().unwrap();
        assert_eq!(v[0]["content_type"], "application/pdf");
        assert!(check_attachments(vec![a("r.pdf", "not base64!")]).is_err());
        assert!(check_attachments(vec![a("../r.pdf", "aGVsbG8=")]).is_err());
    }
}
