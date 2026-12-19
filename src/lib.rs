// sqlx rows come back as tuples; naming every one would add noise, not clarity.
#![allow(clippy::type_complexity)]

pub mod account;
pub mod activity;
pub mod admin;
pub mod api;
pub mod billing;
pub mod classify;
pub mod domains;
pub mod governor;
pub mod guard;
pub mod health;
pub mod inbound;
pub mod mail;
pub mod mcp;
pub mod mta_sts;
pub mod mx;
pub mod operator;
pub mod retention;
pub mod send;
pub mod sink;
pub mod smtp;
pub mod submission;
pub mod template;
pub mod templates;
pub mod tracking;
pub mod users;
pub mod webhooks;
pub mod worker;

use std::net::{IpAddr, SocketAddr};

use anyhow::{Context, bail};
use chacha20poly1305::XChaCha20Poly1305;
use chacha20poly1305::aead::{Aead, Generate, KeyInit};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Lane {
    Transactional,
    Bulk,
}

impl Lane {
    pub fn as_str(self) -> &'static str {
        match self {
            Lane::Transactional => "transactional",
            Lane::Bulk => "bulk",
        }
    }
    pub fn parse(s: &str) -> Lane {
        if s == "transactional" { Lane::Transactional } else { Lane::Bulk }
    }
    /// How long a message may keep retrying.
    pub fn lifetime(self) -> chrono::Duration {
        match self {
            Lane::Transactional => chrono::Duration::hours(24),
            Lane::Bulk => chrono::Duration::hours(72),
        }
    }
}

/// Process configuration, read once from the environment. Secrets are never logged.
#[derive(Clone)]
pub struct Config {
    pub database_url: String,
    master_key: [u8; 32],
    signing_secret: [u8; 32],
    pub bind_addr: SocketAddr,
    pub public_base_url: String,
    pub ehlo_name: String,
    pub egress_ip: Option<IpAddr>,
    pub operator_dkim: Option<OperatorDkim>,
    pub mx_override: Option<SocketAddr>,
    pub max_in_flight: usize,
    /// How long a claimed message is ours before a restarted worker may take it over.
    pub lease_secs: u64,
    /// Dev only: lets webhooks use http:// and private addresses.
    pub allow_insecure_webhooks: bool,
    /// Our inbound MX for tenants' bounce subdomains.
    pub bounce_mx_host: String,
    /// What tenants put in their bounce subdomain's SPF, e.g. "include:_spf.smtpiq.example". None = list egress IPs.
    pub spf_include: Option<String>,
    /// Where the inbound SMTP server (bounces, complaints) listens. Port 25 in production.
    pub inbound_addr: SocketAddr,
    /// Bearer token for /metrics; unset = endpoint off.
    pub metrics_token: Option<String>,
    /// SMTP submission: STARTTLS listener (587), implicit-TLS listener (465), and the TLS cert/key PEM paths.
    pub submission_addr: Option<SocketAddr>,
    pub submission_tls_addr: Option<SocketAddr>,
    pub tls_cert: Option<String>,
    pub tls_key: Option<String>,
    /// Self-serve signup (accounts start pending until an operator approves them). Off = invite-only.
    pub signup_open: bool,
    /// From address for our own mail (invites, password resets), e.g. "Daak <no-reply@mail.example>".
    /// Its domain must be a verified domain of some tenant (the operator's own). Unset = no system mail.
    pub system_from: Option<String>,
    /// Built dashboard (web/dist) served at /. Unset = API only.
    pub web_dir: Option<String>,
    /// Requests per second per API key or session on /v1 (bursts of 5x). 0 = off.
    pub api_rate_limit: u32,
    /// DNS zone for the Spamhaus DBL link check at intake (e.g. "<DQS key>.dbl.dq.spamhaus.net"). Unset = off.
    pub content_dbl_zone: Option<String>,
    /// Days a final message keeps its body (text, html, vars, attachments) before it's cleared.
    pub body_retention_days: u32,
    /// Days messages and events are kept at all.
    pub log_retention_days: u32,
    /// DNS blocklists our sending IPs are checked against hourly. Spamhaus needs a non-public resolver or a DQS
    /// zone (`<key>.zen.dq.spamhaus.net`); `DNSBL_ZONES=none` turns checks off.
    pub dnsbl_zones: Vec<String>,
    /// Subscription billing; None = billing off (every tenant keeps the quota the operator set).
    pub razorpay: Option<RazorpayConfig>,
}

#[derive(Clone)]
pub struct RazorpayConfig {
    pub key_id: String,
    pub key_secret: String,
    pub webhook_secret: String,
    pub api_base: String,
    /// (our plan id, Razorpay plan id) for each paid plan that has one configured.
    pub plan_ids: Vec<(&'static str, String)>,
}

#[derive(Clone)]
pub struct OperatorDkim {
    pub domain: String,
    pub selector: String,
    pub key_pem: String,
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

fn hex32(name: &str) -> anyhow::Result<[u8; 32]> {
    let v = env(name).with_context(|| format!("{name} is missing (32 random bytes as hex)"))?;
    let bytes = hex::decode(v.trim()).with_context(|| format!("{name} is not hex"))?;
    bytes.try_into().map_err(|_| anyhow::anyhow!("{name} must be exactly 32 bytes (64 hex chars)"))
}

impl Config {
    pub fn from_env() -> anyhow::Result<Config> {
        let operator_dkim = match (env("OPERATOR_DKIM_DOMAIN"), env("OPERATOR_DKIM_SELECTOR"), env("OPERATOR_DKIM_KEY_FILE")) {
            (Some(domain), Some(selector), Some(path)) => Some(OperatorDkim {
                domain,
                selector,
                key_pem: std::fs::read_to_string(&path).with_context(|| format!("reading OPERATOR_DKIM_KEY_FILE {path}"))?,
            }),
            (None, None, None) => None,
            _ => bail!("set all three OPERATOR_DKIM_* variables, or none"),
        };
        let razorpay = match (env("RAZORPAY_KEY_ID"), env("RAZORPAY_KEY_SECRET"), env("RAZORPAY_WEBHOOK_SECRET")) {
            (Some(key_id), Some(key_secret), Some(webhook_secret)) => Some(RazorpayConfig {
                key_id,
                key_secret,
                webhook_secret,
                api_base: env("RAZORPAY_API_BASE").unwrap_or("https://api.razorpay.com/v1".into()).trim_end_matches('/').into(),
                plan_ids: billing::PLANS
                    .iter()
                    .filter(|p| p.price_inr > 0)
                    .filter_map(|p| env(&format!("RAZORPAY_PLAN_{}", p.id.to_ascii_uppercase())).map(|v| (p.id, v)))
                    .collect(),
            }),
            (None, None, None) => None,
            _ => bail!("set all three of RAZORPAY_KEY_ID, RAZORPAY_KEY_SECRET and RAZORPAY_WEBHOOK_SECRET, or none"),
        };
        Ok(Config {
            database_url: env("DATABASE_URL").context("DATABASE_URL is missing")?,
            master_key: hex32("MASTER_KEY")?,
            signing_secret: hex32("SIGNING_SECRET")?,
            bind_addr: env("BIND_ADDR").unwrap_or("127.0.0.1:8080".into()).parse().context("BIND_ADDR")?,
            public_base_url: env("PUBLIC_BASE_URL").unwrap_or("http://127.0.0.1:8080".into()).trim_end_matches('/').into(),
            ehlo_name: env("EHLO_NAME").context("EHLO_NAME is missing")?,
            egress_ip: env("EGRESS_IP").map(|v| v.parse()).transpose().context("EGRESS_IP")?,
            operator_dkim,
            mx_override: env("MX_OVERRIDE").map(|v| v.parse()).transpose().context("MX_OVERRIDE must be host:port")?,
            max_in_flight: env("MAX_IN_FLIGHT").map(|v| v.parse()).transpose().context("MAX_IN_FLIGHT")?.unwrap_or(64),
            lease_secs: env("LEASE_SECS").map(|v| v.parse()).transpose().context("LEASE_SECS")?.unwrap_or(1200),
            allow_insecure_webhooks: env("ALLOW_INSECURE_WEBHOOKS").as_deref() == Some("yes"),
            bounce_mx_host: env("BOUNCE_MX_HOST").or_else(|| env("EHLO_NAME")).context("BOUNCE_MX_HOST or EHLO_NAME")?,
            spf_include: env("SPF_INCLUDE"),
            metrics_token: env("METRICS_TOKEN"),
            submission_addr: env("SUBMISSION_ADDR").map(|v| v.parse()).transpose().context("SUBMISSION_ADDR")?,
            submission_tls_addr: env("SUBMISSION_TLS_ADDR").map(|v| v.parse()).transpose().context("SUBMISSION_TLS_ADDR")?,
            tls_cert: env("TLS_CERT_FILE"),
            tls_key: env("TLS_KEY_FILE"),
            signup_open: env("SIGNUP_OPEN").as_deref() == Some("yes"),
            system_from: env("SYSTEM_FROM"),
            web_dir: env("WEB_DIR"),
            api_rate_limit: env("API_RATE_LIMIT").map(|v| v.parse()).transpose().context("API_RATE_LIMIT")?.unwrap_or(50),
            content_dbl_zone: env("CONTENT_DBL_ZONE"),
            body_retention_days: env("BODY_RETENTION_DAYS").map(|v| v.parse()).transpose().context("BODY_RETENTION_DAYS")?.unwrap_or(7),
            log_retention_days: env("LOG_RETENTION_DAYS").map(|v| v.parse()).transpose().context("LOG_RETENTION_DAYS")?.unwrap_or(365),
            dnsbl_zones: match env("DNSBL_ZONES").as_deref() {
                Some("none") => vec![],
                Some(v) => v.split(',').map(|z| z.trim().to_string()).filter(|z| !z.is_empty()).collect(),
                None => ["zen.spamhaus.org", "b.barracudacentral.org", "bl.spamcop.net"].map(String::from).to_vec(),
            },
            inbound_addr: env("INBOUND_ADDR").unwrap_or("127.0.0.1:2526".into()).parse().context("INBOUND_ADDR")?,
            razorpay,
        })
    }

    /// Dev mode (everything goes to MX_OVERRIDE): unverified domains may send.
    pub fn dev_mode(&self) -> bool {
        self.mx_override.is_some()
    }

    /// Real internet delivery needs an explicit opt-in; dev and test always go to MX_OVERRIDE.
    pub fn check_delivery_guard(&self) -> anyhow::Result<()> {
        if self.mx_override.is_none() && env("ALLOW_REAL_DELIVERY").as_deref() != Some("yes") {
            bail!("refusing real delivery: set MX_OVERRIDE for dev, or ALLOW_REAL_DELIVERY=yes in production");
        }
        Ok(())
    }

    pub fn encrypt(&self, plain: &[u8]) -> Vec<u8> {
        let cipher = XChaCha20Poly1305::new_from_slice(&self.master_key).expect("32-byte key");
        let nonce = chacha20poly1305::XNonce::generate();
        let mut out = nonce.to_vec();
        out.extend(cipher.encrypt(&nonce, plain).expect("encrypt"));
        out
    }

    pub fn decrypt(&self, sealed: &[u8]) -> anyhow::Result<Vec<u8>> {
        anyhow::ensure!(sealed.len() > 24, "sealed value too short");
        let cipher = XChaCha20Poly1305::new_from_slice(&self.master_key).expect("32-byte key");
        let nonce = chacha20poly1305::XNonce::try_from(&sealed[..24]).expect("24-byte nonce");
        cipher.decrypt(&nonce, &sealed[24..]).map_err(|_| anyhow::anyhow!("decryption failed (wrong MASTER_KEY?)"))
    }

    /// Short HMAC tag for VERP addresses and unsubscribe links; `purpose` keeps the uses apart.
    pub fn tag(&self, purpose: &str, data: &str) -> String {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.signing_secret).expect("hmac key");
        mac.update(purpose.as_bytes());
        mac.update(b"\0");
        mac.update(data.as_bytes());
        hex::encode(&mac.finalize().into_bytes()[..10])
    }

    pub fn check_tag(&self, purpose: &str, data: &str, tag: &str) -> bool {
        constant_time_eq(self.tag(purpose, data).as_bytes(), tag.as_bytes())
    }
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// New API key: (plaintext shown once, sha256 hash stored, display prefix).
pub fn new_api_key() -> (String, Vec<u8>, String) {
    new_api_key_for(false)
}

/// A live (`sq_...`) or test (`sq_test_...`) key, its hash, and the prefix shown in lists.
pub fn new_api_key_for(test: bool) -> (String, Vec<u8>, String) {
    let head = if test { "sq_test_" } else { "sq_" };
    let raw = format!("{head}{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
    let hash = hash_api_key(&raw);
    let prefix = raw[..head.len() + 8].to_string();
    (raw, hash, prefix)
}

pub fn hash_api_key(key: &str) -> Vec<u8> {
    Sha256::digest(key.as_bytes()).to_vec()
}

pub fn domain_of(addr: &str) -> Option<String> {
    let (local, domain) = addr.rsplit_once('@')?;
    let valid = !local.is_empty()
        && domain.contains('.')
        && !addr.contains(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | ',' | ';' | '"' | '\r' | '\n'));
    valid.then(|| domain.to_ascii_lowercase())
}
