//! MTA-STS (RFC 8461): recipient domains that publish an `enforce` policy get mail only over TLS with a
//! valid certificate, and only to the MX hosts the policy lists. `testing` and `none` change nothing.
//! Policies are cached for their max_age (capped) and refreshed when the `_mta-sts` TXT id changes.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::mx::Resolver;

const MAX_POLICY_BYTES: usize = 64 * 1024;
const MAX_CACHE: Duration = Duration::from_secs(7 * 86400);
/// How often we re-check the TXT record of a cached policy (a changed id means a new policy).
const RECHECK: Duration = Duration::from_secs(3600);

#[derive(Clone, Debug, PartialEq)]
pub enum Mode {
    Enforce,
    Testing,
    None,
}

#[derive(Clone, Debug)]
pub struct Policy {
    pub mode: Mode,
    pub mx: Vec<String>,
    max_age: Duration,
}

impl Policy {
    /// RFC 8461 3.2: "key: value" lines; mode and at least one mx are required for enforce/testing.
    pub fn parse(text: &str) -> Option<Policy> {
        let mut version = false;
        let (mut mode, mut mx, mut max_age) = (None, Vec::new(), None);
        for line in text.lines() {
            let Some((k, v)) = line.split_once(':') else { continue };
            let v = v.trim();
            match k.trim() {
                "version" => version = v == "STSv1",
                "mode" => {
                    mode = match v {
                        "enforce" => Some(Mode::Enforce),
                        "testing" => Some(Mode::Testing),
                        "none" => Some(Mode::None),
                        _ => None,
                    }
                }
                "mx" => mx.push(v.trim_end_matches('.').to_ascii_lowercase()),
                "max_age" => max_age = v.parse::<u64>().ok(),
                _ => {}
            }
        }
        let mode = mode?;
        if !version || max_age.is_none() || (mode != Mode::None && mx.is_empty()) {
            return None;
        }
        Some(Policy { mode, mx, max_age: Duration::from_secs(max_age?).min(MAX_CACHE) })
    }

    /// An MX host matches an exact pattern, or a "*.example.com" pattern for exactly one more label.
    pub fn allows(&self, host: &str) -> bool {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        self.mx.iter().any(|p| match p.strip_prefix("*.") {
            Some(suffix) => host.split_once('.').is_some_and(|(_, rest)| rest == suffix),
            None => *p == host,
        })
    }
}

struct Cached {
    id: String,
    policy: Option<Policy>,
    fetched: Instant,
    checked: Instant,
}

pub struct Sts {
    http: reqwest::Client,
    cache: Mutex<HashMap<String, Cached>>,
}

impl Sts {
    pub fn new() -> Sts {
        Sts { http: crate::webhooks::http_client(false), cache: Mutex::new(HashMap::new()) }
    }

    /// The enforce-mode policy for `domain`, if it has one. Lookup failures mean "no policy"
    /// (RFC 8461 5.1: senders fall back to opportunistic TLS when no valid policy can be found),
    /// except that a cached policy stays in force until its max_age even if the record disappears.
    pub async fn enforced(&self, resolver: &Resolver, domain: &str) -> Option<Policy> {
        let domain = domain.to_ascii_lowercase();
        let enforce = |p: Option<Policy>| p.filter(|p| p.mode == Mode::Enforce);
        // 1. Checked recently: answer from cache.
        if let Some(c) = self.cache.lock().expect("sts cache").get(&domain)
            && c.checked.elapsed() < RECHECK
        {
            return enforce(c.policy.clone());
        }
        // 2. Current policy id from DNS.
        let id = resolver
            .txt(&format!("_mta-sts.{domain}"))
            .await
            .unwrap_or_default()
            .into_iter()
            .find(|t| t.starts_with("v=STSv1"))
            .and_then(|t| t.split(';').find_map(|kv| kv.trim().strip_prefix("id=").map(str::to_string)));
        // 3. A cached policy still within max_age, and the id hasn't changed (or the record vanished): keep it.
        {
            let mut m = self.cache.lock().expect("sts cache");
            if let Some(c) = m.get_mut(&domain)
                && c.policy.as_ref().is_some_and(|p| c.fetched.elapsed() < p.max_age)
                && id.as_ref().is_none_or(|i| *i == c.id)
            {
                c.checked = Instant::now();
                return enforce(c.policy.clone());
            }
        }
        // 4. No record: no policy.
        let Some(id) = id else {
            let now = Instant::now();
            self.cache.lock().expect("sts cache").insert(domain, Cached { id: String::new(), policy: None, fetched: now, checked: now });
            return None;
        };
        // 5. New or changed policy: fetch it.
        let policy = self.fetch(&domain).await;
        let now = Instant::now();
        self.cache.lock().expect("sts cache").insert(domain, Cached { id, policy: policy.clone(), fetched: now, checked: now });
        enforce(policy)
    }

    async fn fetch(&self, domain: &str) -> Option<Policy> {
        let url = format!("https://mta-sts.{domain}/.well-known/mta-sts.txt");
        let resp = tokio::time::timeout(Duration::from_secs(15), self.http.get(&url).send()).await.ok()?.ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let ct = resp.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
        if !ct.starts_with("text/plain") {
            return None;
        }
        let body = tokio::time::timeout(Duration::from_secs(15), resp.bytes()).await.ok()?.ok()?;
        if body.len() > MAX_POLICY_BYTES {
            return None;
        }
        let policy = Policy::parse(&String::from_utf8_lossy(&body));
        tracing::debug!(domain, mode = ?policy.as_ref().map(|p| &p.mode), "MTA-STS policy fetched");
        policy
    }
}

impl Default for Sts {
    fn default() -> Self {
        Sts::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_match() {
        let p = Policy::parse("version: STSv1\r\nmode: enforce\r\nmx: mail.example.com\r\nmx: *.backup.example.net\r\nmax_age: 604800\r\n").unwrap();
        assert_eq!(p.mode, Mode::Enforce);
        assert!(p.allows("mail.example.com"));
        assert!(p.allows("MAIL.example.com."));
        assert!(p.allows("mx1.backup.example.net"));
        assert!(!p.allows("a.b.backup.example.net"), "wildcard covers one label only");
        assert!(!p.allows("backup.example.net"));
        assert!(!p.allows("evil.example.com"));
        assert!(Policy::parse("version: STSv1\nmode: enforce\nmax_age: 86400\n").is_none(), "enforce needs mx");
        assert!(Policy::parse("version: STSv2\nmode: enforce\nmx: a.b\nmax_age: 1\n").is_none());
        assert_eq!(Policy::parse("version: STSv1\nmode: none\nmax_age: 86400\n").unwrap().mode, Mode::None);
        assert_eq!(Policy::parse("version: STSv1\nmode: testing\nmx: a.b\nmax_age: 99999999\n").unwrap().max_age, MAX_CACHE);
    }
}
