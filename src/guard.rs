//! Abuse guards at intake: a request rate limit per credential, and a Spamhaus DBL check of the
//! domains a message links to (spam and phishing domains never leave our IPs).

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use sha2::{Digest, Sha256};

use crate::api::{ApiError, AppState, bad};

// ponytail: per-process buckets; with several API nodes each enforces its own share. Move to Redis/Postgres if that matters.
static BUCKETS: LazyLock<Mutex<HashMap<[u8; 32], (f64, Instant)>>> = LazyLock::new(Default::default);

/// Token bucket per API key or session: `API_RATE_LIMIT` requests/second sustained, bursts of 5x.
pub async fn rate_limit(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let rate = state.cfg.api_rate_limit;
    if rate == 0 || !req.uri().path().starts_with("/v1/") {
        return next.run(req).await;
    }
    let cred = req
        .headers()
        .get(header::AUTHORIZATION)
        .or_else(|| req.headers().get(header::COOKIE))
        .map(|v| Sha256::digest(v.as_bytes()).into());
    let Some(key) = cred else { return next.run(req).await };
    if let Some(wait) = take(key, rate as f64, Instant::now()) {
        let secs = wait.as_secs().max(1).to_string();
        let mut resp = ApiError(StatusCode::TOO_MANY_REQUESTS, format!("rate limit: {rate} requests per second")).into_response();
        resp.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from_str(&secs).expect("digits"));
        return resp;
    }
    next.run(req).await
}

/// Takes one token; Some(wait) when the bucket is empty.
fn take(key: [u8; 32], rate: f64, now: Instant) -> Option<Duration> {
    let burst = rate * 5.0;
    let mut m = BUCKETS.lock().expect("buckets lock");
    if m.len() > 100_000 {
        m.retain(|_, (_, at)| now.duration_since(*at) < Duration::from_secs(60));
    }
    let (tokens, at) = m.entry(key).or_insert((burst, now));
    *tokens = (*tokens + now.duration_since(*at).as_secs_f64() * rate).min(burst);
    *at = now;
    if *tokens >= 1.0 {
        *tokens -= 1.0;
        None
    } else {
        Some(Duration::from_secs_f64((1.0 - *tokens) / rate))
    }
}

/// Hosts of http(s) links in a body. Template placeholders (`{{...}}`) are skipped: they are only known per recipient.
pub fn link_hosts(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    let lower = body.to_ascii_lowercase();
    for scheme in ["http://", "https://"] {
        let mut rest = lower.as_str();
        while let Some(i) = rest.find(scheme) {
            rest = &rest[i + scheme.len()..];
            let end = rest.find(|c: char| matches!(c, '/' | ':' | '?' | '#' | '"' | '\'' | '<' | '>' | ')' | '\\') || c.is_whitespace()).unwrap_or(rest.len());
            let host = rest[..end].rsplit('@').next().unwrap_or_default().trim_end_matches('.');
            let ok = host.contains('.') && host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
            if ok && !out.iter().any(|h| h == host) {
                out.push(host.to_string());
            }
        }
    }
    out
}

/// The host and its parents down to two labels (DBL lists registered domains and some hostnames).
fn candidates(host: &str) -> Vec<String> {
    let labels: Vec<&str> = host.split('.').collect();
    (0..labels.len().saturating_sub(1)).take(3).map(|i| labels[i..].join(".")).collect()
}

/// DBL answers 127.0.1.2-127.0.1.255 for listed domains; 127.255.255.x means the query was refused (bad resolver or key).
fn dbl_listed(ips: &[std::net::IpAddr]) -> bool {
    ips.iter().any(|ip| matches!(ip, std::net::IpAddr::V4(v4) if v4.octets()[..3] == [127, 0, 1] && v4.octets()[3] >= 2))
}

static DBL_CACHE: LazyLock<Mutex<HashMap<String, (bool, Instant)>>> = LazyLock::new(Default::default);
const DBL_TTL: Duration = Duration::from_secs(3600);

/// Rejects content linking to a domain on the DBL. Off unless CONTENT_DBL_ZONE is set
/// (e.g. `<DQS key>.dbl.dq.spamhaus.net`; the free dbl.spamhaus.org refuses queries from public resolvers).
pub async fn check_links(state: &AppState, bodies: &[Option<&str>]) -> Result<(), ApiError> {
    let Some(zone) = &state.cfg.content_dbl_zone else { return Ok(()) };
    let mut hosts: Vec<String> = bodies.iter().flatten().flat_map(|b| link_hosts(b)).collect();
    hosts.dedup();
    for host in hosts.into_iter().take(20) {
        for domain in candidates(&host) {
            let cached = DBL_CACHE.lock().expect("dbl lock").get(&domain).filter(|(_, at)| at.elapsed() < DBL_TTL).map(|(l, _)| *l);
            let listed = match cached {
                Some(l) => l,
                None => {
                    let ips = state.resolver.ipv4s(&format!("{domain}.{zone}")).await.unwrap_or_default();
                    if ips.iter().any(|ip| matches!(ip, std::net::IpAddr::V4(v4) if v4.octets()[..3] == [127, 255, 255])) {
                        tracing::warn!(zone, "DBL refused the query; check the resolver or DQS key");
                    }
                    let l = dbl_listed(&ips);
                    DBL_CACHE.lock().expect("dbl lock").insert(domain.clone(), (l, Instant::now()));
                    l
                }
            };
            if listed {
                return Err(bad(format!("content links to {domain}, which is listed on the Spamhaus DBL")));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_from_bodies() {
        let html = r#"<a href="https://Shop.Example.com/a?b=1">x</a> <img src='http://cdn.ex.org:8080/i.png'>
                      see https://user@pay.example.net. and https://{{tenant}}.example.com/x and http://localhost/"#;
        assert_eq!(link_hosts(html), vec!["cdn.ex.org", "shop.example.com", "pay.example.net"]);
        assert_eq!(candidates("a.b.shop.example.com"), vec!["a.b.shop.example.com", "b.shop.example.com", "shop.example.com"]);
        assert_eq!(candidates("example.com"), vec!["example.com"]);
    }

    #[test]
    fn dbl_codes() {
        let ip = |s: &str| s.parse().unwrap();
        assert!(dbl_listed(&[ip("127.0.1.2")]));
        assert!(dbl_listed(&[ip("127.0.1.104")]));
        assert!(!dbl_listed(&[ip("127.255.255.254")]), "refused query is not a listing");
        assert!(!dbl_listed(&[]));
    }

    #[test]
    fn bucket() {
        let now = Instant::now();
        let key = [9u8; 32];
        for _ in 0..10 {
            assert!(take(key, 2.0, now).is_none(), "burst of 5x rate");
        }
        let wait = take(key, 2.0, now).expect("empty");
        assert!(wait <= Duration::from_millis(500));
        assert!(take(key, 2.0, now + Duration::from_millis(600)).is_none(), "refills at the rate");
    }
}
