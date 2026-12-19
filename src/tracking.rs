//! Open and click tracking (opt-in per tenant, overridable per message).
//!
//! Click links are stateless: the destination is inside the token, and an HMAC tag stops anyone
//! from minting redirects through us (no open redirect). Opens use a 1x1 pixel.
// ponytail: links use PUBLIC_BASE_URL; per-tenant tracking domains (CNAME + automatic ACME certs) come later.

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64URL;
use uuid::Uuid;

use crate::Config;
use crate::api::AppState;

/// 1x1 transparent GIF.
const PIXEL: [u8; 43] = [
    0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 0x01, 0x00, 0x01, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0x21, 0xf9, 0x04,
    0x01, 0x00, 0x00, 0x00, 0x00, 0x2c, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x02, 0x02, 0x44, 0x01, 0x00, 0x3b,
];

/// `base`: the link origin, the tenant's verified tracking host or PUBLIC_BASE_URL.
pub fn click_url(cfg: &Config, base: &str, id: Uuid, target: &str) -> String {
    let payload = B64URL.encode(format!("{}|{target}", id.simple()));
    format!("{base}/c/{payload}.{}", cfg.tag("click", &payload))
}

pub fn parse_click(cfg: &Config, token: &str) -> Option<(Uuid, String)> {
    let (payload, tag) = token.rsplit_once('.')?;
    if !cfg.check_tag("click", payload, tag) {
        return None;
    }
    let decoded = String::from_utf8(B64URL.decode(payload).ok()?).ok()?;
    let (id, url) = decoded.split_once('|')?;
    Some((Uuid::parse_str(id).ok()?, url.to_string()))
}

pub fn open_url(cfg: &Config, base: &str, id: Uuid) -> String {
    let id = id.simple().to_string();
    format!("{base}/o/{id}.{}.gif", cfg.tag("open", &id))
}

fn parse_open(cfg: &Config, token: &str) -> Option<Uuid> {
    let (id, tag) = token.strip_suffix(".gif")?.split_once('.')?;
    cfg.check_tag("open", id, tag).then(|| Uuid::parse_str(id).ok()).flatten()
}

/// Rewrites http(s) `href`s through the click tracker and appends the open pixel.
/// Leaves mailto:, tel:, anchors and our own unsubscribe link alone.
pub fn instrument(cfg: &Config, base: &str, id: Uuid, html: &str, opens: bool, clicks: bool) -> String {
    let mut out = String::with_capacity(html.len() + 256);
    if clicks {
        let lower = html.to_ascii_lowercase();
        let mut i = 0;
        while let Some(pos) = lower[i..].find("href=") {
            let at = i + pos + 5;
            out.push_str(&html[i..at]);
            let quote = html.as_bytes().get(at).copied();
            let (start, end) = match quote {
                Some(q @ (b'"' | b'\'')) => match html[at + 1..].find(q as char) {
                    Some(len) => (at + 1, at + 1 + len),
                    None => break,
                },
                _ => {
                    i = at;
                    continue;
                }
            };
            let url = &html[start..end];
            let trackable = (url.starts_with("http://") || url.starts_with("https://")) && !url.starts_with(&format!("{base}/u/"))
                && !url.starts_with(&format!("{}/u/", cfg.public_base_url));
            out.push(quote.unwrap() as char);
            if trackable {
                out.push_str(&click_url(cfg, base, id, &url.replace("&amp;", "&")));
            } else {
                out.push_str(url);
            }
            out.push(quote.unwrap() as char);
            i = end + 1;
        }
        out.push_str(&html[i.min(html.len())..]);
    } else {
        out.push_str(html);
    }
    if opens {
        let pixel = format!("<img src=\"{}\" width=\"1\" height=\"1\" alt=\"\" style=\"display:none\">", open_url(cfg, base, id));
        match out.to_ascii_lowercase().rfind("</body>") {
            Some(p) => out.insert_str(p, &pixel),
            None => out.push_str(&pixel),
        }
    }
    out
}

async fn record(state: &AppState, id: Uuid, kind: &str, detail: String, once: bool) {
    let result = sqlx::query(
        "insert into events (tenant_id, message_id, type, detail)
         select tenant_id, id, $2, $3 from messages
         where id = $1 and state = 'sent'
           and not ($4 and exists (select 1 from events where message_id = $1 and type = $2))",
    )
    .bind(id)
    .bind(kind)
    .bind(detail)
    .bind(once)
    .execute(&state.pool)
    .await;
    if let Err(e) = result {
        tracing::error!(%id, error = %e, "recording {kind} failed");
    }
}

fn user_agent(headers: &HeaderMap) -> String {
    let ua = headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or("");
    ua.chars().take(200).collect()
}

/// First open per message only; mail-provider proxies re-fetch the pixel and would inflate counts.
pub async fn open(State(state): State<AppState>, headers: HeaderMap, Path(token): Path<String>) -> Response {
    if let Some(id) = parse_open(&state.cfg, &token) {
        record(&state, id, "opened", user_agent(&headers), true).await;
    }
    ([(header::CONTENT_TYPE, "image/gif"), (header::CACHE_CONTROL, "no-store, max-age=0")], PIXEL).into_response()
}

pub async fn click(State(state): State<AppState>, headers: HeaderMap, Path(token): Path<String>) -> Response {
    let Some((id, url)) = parse_click(&state.cfg, &token) else {
        return (StatusCode::NOT_FOUND, "Unknown link").into_response();
    };
    record(&state, id, "clicked", format!("{url} | {}", user_agent(&headers)), false).await;
    (StatusCode::FOUND, [(header::LOCATION, url)]).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Config {
        // SAFETY: unit tests in this module only read these; values are fixed.
        unsafe {
            std::env::set_var("DATABASE_URL", "postgres://unused");
            std::env::set_var("MASTER_KEY", "00".repeat(32));
            std::env::set_var("SIGNING_SECRET", "11".repeat(32));
            std::env::set_var("EHLO_NAME", "mta1.test");
            std::env::set_var("PUBLIC_BASE_URL", "https://t.sq.test");
        }
        Config::from_env().unwrap()
    }

    #[test]
    fn rewrites_links_and_adds_pixel() {
        let c = cfg();
        let id = Uuid::now_v7();
        let html = r#"<body><a href="https://shop.test/x?a=1&amp;b=2">Buy</a> <a href='mailto:a@b.c'>Mail</a> <a href="https://t.sq.test/u/tok">Unsub</a></body>"#;
        let out = instrument(&c, &c.public_base_url, id, html, true, true);
        assert!(out.contains("https://t.sq.test/c/"), "{out}");
        assert!(out.contains("mailto:a@b.c") && out.contains("https://t.sq.test/u/tok"));
        assert!(out.contains("/o/") && out.find("<img").unwrap() < out.find("</body>").unwrap());
        let token = out.split("https://t.sq.test/c/").nth(1).unwrap().split('"').next().unwrap();
        assert_eq!(parse_click(&c, token), Some((id, "https://shop.test/x?a=1&b=2".to_string())));
        let forged = format!("{}x", token);
        assert!(parse_click(&c, &forged).is_none(), "tampered tokens are rejected");
        assert_eq!(instrument(&c, &c.public_base_url, id, html, false, false), html);
    }
}
