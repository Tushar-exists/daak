//! Stored templates: subject + text/html with `{{var}}` placeholders. Sends copy a template's content
//! at intake (`template_id`), so editing a template never changes mail already accepted.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::{ApiError, AppState, auth, bad};
use crate::template;

type Ts = chrono::DateTime<chrono::Utc>;
type Row = (Uuid, String, String, Option<String>, Option<String>, Ts, Ts);

#[derive(Deserialize)]
pub struct TemplateReq {
    name: String,
    subject: String,
    text: Option<String>,
    html: Option<String>,
}

fn check(t: &TemplateReq) -> Result<(), ApiError> {
    if t.name.trim().is_empty() || t.name.len() > 100 {
        return Err(bad("`name` must be 1-100 characters"));
    }
    if t.subject.is_empty() || t.subject.len() > 998 || t.subject.contains(['\r', '\n']) {
        return Err(bad("`subject` must be 1-998 characters on one line"));
    }
    if t.text.is_none() && t.html.is_none() {
        return Err(bad("give `text`, `html`, or both"));
    }
    if t.text.as_ref().map_or(0, String::len) + t.html.as_ref().map_or(0, String::len) > crate::send::MAX_BODY_BYTES {
        return Err(bad("body larger than 1 MB"));
    }
    Ok(())
}

fn to_json((id, name, subject, text, html, created_at, updated_at): Row) -> Value {
    json!({ "id": id, "name": name, "subject": subject, "text": text, "html": html, "created_at": created_at, "updated_at": updated_at })
}

fn not_found() -> ApiError {
    ApiError(StatusCode::NOT_FOUND, "template not found".into())
}

fn conflict(e: sqlx::Error) -> ApiError {
    match &e {
        sqlx::Error::Database(d) if d.is_unique_violation() => ApiError(StatusCode::CONFLICT, "a template with this name exists".into()),
        _ => e.into(),
    }
}

pub async fn create(State(state): State<AppState>, headers: HeaderMap, Json(t): Json<TemplateReq>) -> Result<(StatusCode, Json<Value>), ApiError> {
    let tenant = auth(&state, &headers).await?;
    check(&t)?;
    let row: Row = sqlx::query_as(
        "insert into templates (id, tenant_id, name, subject, text_body, html_body) values ($1, $2, $3, $4, $5, $6)
         returning id, name, subject, text_body, html_body, created_at, updated_at",
    )
    .bind(Uuid::new_v4())
    .bind(tenant.id)
    .bind(t.name.trim())
    .bind(&t.subject)
    .bind(&t.text)
    .bind(&t.html)
    .fetch_one(&state.pool)
    .await
    .map_err(conflict)?;
    Ok((StatusCode::CREATED, Json(to_json(row))))
}

pub async fn list(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    let tenant = auth(&state, &headers).await?;
    let rows: Vec<Row> = sqlx::query_as(
        "select id, name, subject, text_body, html_body, created_at, updated_at from templates where tenant_id = $1 order by name",
    )
    .bind(tenant.id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(json!({ "data": rows.into_iter().map(to_json).collect::<Vec<_>>() })))
}

pub async fn get(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Result<Json<Value>, ApiError> {
    let tenant = auth(&state, &headers).await?;
    let row: Option<Row> = sqlx::query_as(
        "select id, name, subject, text_body, html_body, created_at, updated_at from templates where id = $1 and tenant_id = $2",
    )
    .bind(id)
    .bind(tenant.id)
    .fetch_optional(&state.pool)
    .await?;
    Ok(Json(to_json(row.ok_or_else(not_found)?)))
}

pub async fn update(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(t): Json<TemplateReq>,
) -> Result<Json<Value>, ApiError> {
    let tenant = auth(&state, &headers).await?;
    check(&t)?;
    let row: Option<Row> = sqlx::query_as(
        "update templates set name = $3, subject = $4, text_body = $5, html_body = $6, updated_at = now()
         where id = $1 and tenant_id = $2
         returning id, name, subject, text_body, html_body, created_at, updated_at",
    )
    .bind(id)
    .bind(tenant.id)
    .bind(t.name.trim())
    .bind(&t.subject)
    .bind(&t.text)
    .bind(&t.html)
    .fetch_optional(&state.pool)
    .await
    .map_err(conflict)?;
    Ok(Json(to_json(row.ok_or_else(not_found)?)))
}

pub async fn delete(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Result<StatusCode, ApiError> {
    let tenant = auth(&state, &headers).await?;
    let n = sqlx::query("delete from templates where id = $1 and tenant_id = $2")
        .bind(id)
        .bind(tenant.id)
        .execute(&state.pool)
        .await?
        .rows_affected();
    if n == 0 {
        return Err(not_found());
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct PreviewReq {
    #[serde(default)]
    vars: Value,
}

/// Renders a template with sample vars, exactly as delivery would (minus tracking and signing).
pub async fn preview(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(p): Json<PreviewReq>,
) -> Result<Json<Value>, ApiError> {
    let tenant = auth(&state, &headers).await?;
    let row: Option<(String, Option<String>, Option<String>)> =
        sqlx::query_as("select subject, text_body, html_body from templates where id = $1 and tenant_id = $2")
            .bind(id)
            .bind(tenant.id)
            .fetch_optional(&state.pool)
            .await?;
    let (subject, text, html) = row.ok_or_else(not_found)?;
    Ok(Json(render_preview(&state, &subject, text, html, p.vars)))
}

fn render_preview(state: &AppState, subject: &str, text: Option<String>, html: Option<String>, vars: Value) -> Value {
    let vars = if vars.is_null() { json!({}) } else { vars };
    let unsub = format!("{}/u/preview", state.cfg.public_base_url);
    let fill = |s: String| s.replace("{{unsubscribe_url}}", &unsub);
    json!({
        "subject": template::render_subject(subject, &vars),
        "text": text.map(fill).map(|t| template::render(&t, &vars, false)),
        "html": html.map(fill).map(|h| template::render(&h, &vars, true)),
    })
}

#[derive(Deserialize)]
pub struct DraftPreviewReq {
    subject: String,
    text: Option<String>,
    html: Option<String>,
    #[serde(default)]
    vars: Value,
}

/// POST /v1/templates/preview: render unsaved content, exactly as delivery would.
pub async fn preview_draft(State(state): State<AppState>, headers: HeaderMap, Json(p): Json<DraftPreviewReq>) -> Result<Json<Value>, ApiError> {
    auth(&state, &headers).await?;
    if p.text.as_ref().map_or(0, String::len) + p.html.as_ref().map_or(0, String::len) > crate::send::MAX_BODY_BYTES {
        return Err(bad("body larger than 1 MB"));
    }
    Ok(Json(render_preview(&state, &p.subject, p.text, p.html, p.vars)))
}
