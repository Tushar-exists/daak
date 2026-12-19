//! SMTP submission (RFC 6409) for apps that speak SMTP instead of our HTTP API.
//! Port 587 with STARTTLS and port 465 with implicit TLS; AUTH PLAIN or LOGIN with any username
//! and an API key as the password. AUTH needs TLS outside dev mode. The header From must be one
//! of the tenant's verified domains; the envelope sender is replaced by our VERP address.

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufStream};
use tokio::net::TcpListener;
use tokio::time::timeout;
use tokio_rustls::TlsAcceptor;
use uuid::Uuid;

use crate::api::{ApiError, AppState, Tenant, sending_domain, take_quota, tenant_by_key};
use crate::inbound::unfolded_fields;
use crate::{Lane, domain_of, worker};

const MAX_MESSAGE: usize = 10 << 20;
const MAX_RCPTS: usize = 100;
const IDLE: Duration = Duration::from_secs(300);

pub(crate) trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}
/// A plain or TLS SMTP connection; STARTTLS swaps the inner stream.
pub(crate) type Conn = BufStream<Box<dyn Io>>;
/// Longest command line we read (RFC 5321 allows 512; AUTH blobs and extensions need more).
const MAX_LINE: u64 = 16 * 1024;

/// TLS for our SMTP listeners. The certificate files are re-read when they change (checked at most
/// once a minute), so ACME renewals (Caddy, certbot) take effect without a restart.
pub fn tls_acceptor(cert_path: &str, key_path: &str) -> anyhow::Result<TlsAcceptor> {
    #[allow(deprecated)] // ring keeps the build pure Rust
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let first = load_cert(cert_path, key_path, &provider)?;
    let resolver = ReloadingCert {
        cert: cert_path.into(),
        key: key_path.into(),
        provider: provider.clone(),
        state: std::sync::Mutex::new((std::time::Instant::now(), mtime(cert_path), Arc::new(first))),
    };
    let cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(resolver));
    Ok(TlsAcceptor::from(Arc::new(cfg)))
}

fn mtime(path: &str) -> Option<std::time::SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

fn load_cert(cert_path: &str, key_path: &str, provider: &rustls::crypto::CryptoProvider) -> anyhow::Result<rustls::sign::CertifiedKey> {
    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(cert_path)?.collect::<Result<_, _>>()?;
    let key = provider.key_provider.load_private_key(PrivateKeyDer::from_pem_file(key_path)?)?;
    Ok(rustls::sign::CertifiedKey::new(certs, key))
}

#[derive(Debug)]
struct ReloadingCert {
    cert: String,
    key: String,
    provider: Arc<rustls::crypto::CryptoProvider>,
    /// (last check, cert file mtime at last load, current key)
    state: std::sync::Mutex<(std::time::Instant, Option<std::time::SystemTime>, Arc<rustls::sign::CertifiedKey>)>,
}

impl rustls::server::ResolvesServerCert for ReloadingCert {
    fn resolve(&self, _hello: rustls::server::ClientHello<'_>) -> Option<Arc<rustls::sign::CertifiedKey>> {
        let mut s = self.state.lock().ok()?;
        if s.0.elapsed() > Duration::from_secs(60) {
            s.0 = std::time::Instant::now();
            let now = mtime(&self.cert);
            if now != s.1 {
                match load_cert(&self.cert, &self.key, &self.provider) {
                    Ok(k) => {
                        s.1 = now;
                        s.2 = Arc::new(k);
                        tracing::info!(cert = %self.cert, "TLS certificate reloaded");
                    }
                    Err(e) => tracing::warn!(cert = %self.cert, error = %e, "TLS certificate changed but failed to load; keeping the old one"),
                }
            }
        }
        Some(s.2.clone())
    }
}

/// `implicit_tls`: port 465 style (TLS from the first byte). Otherwise STARTTLS is offered when `tls` is set.
pub async fn serve(listener: TcpListener, state: AppState, tls: Option<TlsAcceptor>, implicit_tls: bool) {
    while let Ok((tcp, peer)) = listener.accept().await {
        let (state, tls) = (state.clone(), tls.clone());
        tokio::spawn(async move {
            let conn: Conn = if implicit_tls {
                let Some(acc) = &tls else { return };
                match timeout(IDLE, acc.accept(tcp)).await {
                    Ok(Ok(s)) => BufStream::new(Box::new(s)),
                    _ => return,
                }
            } else {
                BufStream::new(Box::new(tcp))
            };
            let session = Session { state, tls, secure: implicit_tls, tenant: None };
            if let Err(e) = session.run(conn).await {
                tracing::debug!(%peer, error = %e, "submission session ended");
            }
        });
    }
}

struct Session {
    state: AppState,
    tls: Option<TlsAcceptor>,
    secure: bool,
    tenant: Option<Tenant>,
}

async fn line(c: &mut Conn) -> anyhow::Result<String> {
    read_line(c, IDLE).await
}

/// One command line, bounded in length and time.
pub(crate) async fn read_line(c: &mut Conn, idle: Duration) -> anyhow::Result<String> {
    let mut l = String::new();
    anyhow::ensure!(timeout(idle, (&mut *c).take(MAX_LINE).read_line(&mut l)).await?? > 0, "closed");
    anyhow::ensure!(l.ends_with('\n'), "line too long");
    Ok(l.trim_end().to_string())
}

pub(crate) async fn say(c: &mut Conn, s: &str) -> anyhow::Result<()> {
    c.write_all(format!("{s}\r\n").as_bytes()).await?;
    Ok(c.flush().await?)
}

impl Session {
    async fn run(mut self, mut c: Conn) -> anyhow::Result<()> {
        let host = self.state.cfg.ehlo_name.clone();
        say(&mut c, &format!("220 {host} ESMTP Daak submission")).await?;
        let (mut from, mut rcpts): (Option<String>, Vec<String>) = (None, vec![]);
        loop {
            let cmd = line(&mut c).await?;
            let upper = cmd.to_ascii_uppercase();
            if upper.starts_with("EHLO") || upper.starts_with("HELO") {
                let mut caps = vec![host.clone(), "8BITMIME".into(), format!("SIZE {MAX_MESSAGE}")];
                if !self.secure && self.tls.is_some() {
                    caps.push("STARTTLS".into());
                }
                if self.auth_allowed() {
                    caps.push("AUTH PLAIN LOGIN".into());
                }
                let n = caps.len();
                let text: String = caps.iter().enumerate().map(|(i, cap)| format!("250{}{cap}\r\n", if i + 1 < n { "-" } else { " " })).collect();
                c.write_all(text.as_bytes()).await?;
                c.flush().await?;
            } else if upper == "STARTTLS" && !self.secure && self.tls.is_some() {
                say(&mut c, "220 2.0.0 ready").await?;
                let inner = c.into_inner();
                let acc = self.tls.clone().expect("checked");
                c = BufStream::new(Box::new(timeout(IDLE, acc.accept(inner)).await??));
                self.secure = true;
                (from, rcpts) = (None, vec![]);
            } else if upper.starts_with("AUTH ") {
                if !self.auth_allowed() {
                    say(&mut c, "538 5.7.11 encryption required for authentication").await?;
                    continue;
                }
                let reply = match self.authenticate(&mut c, &cmd).await? {
                    Ok(()) => "235 2.7.0 authenticated".to_string(),
                    Err(e) if e.0 == StatusCode::FORBIDDEN => "535 5.7.8 account paused".into(),
                    Err(_) => "535 5.7.8 authentication failed".into(),
                };
                say(&mut c, &reply).await?;
            } else if upper.starts_with("MAIL FROM:") {
                if self.tenant.is_none() {
                    say(&mut c, "530 5.7.0 authentication required").await?;
                    continue;
                }
                from = Some(String::new());
                rcpts.clear();
                say(&mut c, "250 2.1.0 OK").await?;
            } else if upper.starts_with("RCPT TO:") {
                let addr = cmd.split_once('<').and_then(|(_, r)| r.split_once('>')).map(|(a, _)| a.to_string()).unwrap_or_default();
                let reply = if from.is_none() {
                    "503 5.5.1 MAIL first"
                } else if rcpts.len() >= MAX_RCPTS {
                    "452 4.5.3 too many recipients"
                } else if domain_of(&addr).is_none() {
                    "553 5.1.3 invalid recipient address"
                } else {
                    rcpts.push(addr);
                    "250 2.1.5 OK"
                };
                say(&mut c, reply).await?;
            } else if upper == "DATA" {
                if rcpts.is_empty() {
                    say(&mut c, "503 5.5.1 RCPT first").await?;
                    continue;
                }
                say(&mut c, "354 end with <CRLF>.<CRLF>").await?;
                let data = read_data(&mut c).await?;
                let reply = match data {
                    None => "552 5.3.4 message too big".to_string(),
                    Some(data) => match self.accept(&data, &rcpts).await {
                        Ok(id) => format!("250 2.0.0 queued as {id}"),
                        Err(e) => smtp_error(e),
                    },
                };
                (from, rcpts) = (None, vec![]);
                say(&mut c, &reply).await?;
            } else if upper == "RSET" {
                (from, rcpts) = (None, vec![]);
                say(&mut c, "250 OK").await?;
            } else if upper == "NOOP" {
                say(&mut c, "250 OK").await?;
            } else if upper == "QUIT" {
                say(&mut c, "221 bye").await?;
                return Ok(());
            } else {
                say(&mut c, "502 5.5.1 not implemented").await?;
            }
        }
    }

    fn auth_allowed(&self) -> bool {
        self.tenant.is_none() && (self.secure || self.state.cfg.dev_mode())
    }

    async fn authenticate(&mut self, c: &mut Conn, cmd: &str) -> anyhow::Result<Result<(), ApiError>> {
        let mut parts = cmd.split_whitespace().skip(1);
        let mech = parts.next().unwrap_or("").to_ascii_uppercase();
        let decode = |s: &str| B64.decode(s.trim()).ok().map(|b| String::from_utf8_lossy(&b).to_string());
        let password = match mech.as_str() {
            "PLAIN" => {
                let blob = match parts.next() {
                    Some(b) => b.to_string(),
                    None => {
                        say(c, "334 ").await?;
                        line(c).await?
                    }
                };
                decode(&blob).and_then(|p| p.split('\0').nth(2).map(str::to_string))
            }
            "LOGIN" => {
                say(c, "334 VXNlcm5hbWU6").await?;
                line(c).await?;
                say(c, "334 UGFzc3dvcmQ6").await?;
                decode(&line(c).await?)
            }
            _ => None,
        };
        let Some(key) = password else { return Ok(Err(ApiError(StatusCode::UNAUTHORIZED, String::new()))) };
        // ponytail: test keys are HTTP/MCP only; simulating SMTP submissions too isn't worth a second code path yet.
        let tenant = tenant_by_key(&self.state.pool, &key).await.and_then(|t| {
            if t.test {
                return Err(ApiError(StatusCode::FORBIDDEN, "test keys work with the HTTP API and MCP, not SMTP".into()));
            }
            t.require_active().map(|_| t)
        });
        Ok(tenant.map(|t| self.tenant = Some(t)))
    }

    /// Queues one message per recipient, all sharing the submitted MIME. Returns the first id.
    async fn accept(&self, data: &[u8], rcpts: &[String]) -> Result<Uuid, ApiError> {
        let tenant = self.tenant.as_ref().expect("MAIL requires auth");
        let head_end = data.windows(4).position(|w| w == b"\r\n\r\n").unwrap_or(data.len());
        let fields = unfolded_fields(&String::from_utf8_lossy(&data[..head_end]));
        let get = |n: &str| fields.iter().find(|(k, _)| k == n).map(|(_, v)| v.clone());
        let from_header = get("from").ok_or_else(|| ApiError(StatusCode::UNPROCESSABLE_ENTITY, "message has no From header".into()))?;
        let from = from_header.split_once('<').and_then(|(_, r)| r.split_once('>')).map_or(from_header.trim(), |(a, _)| a).to_string();
        let domain_id = sending_domain(&self.state, tenant, &from).await?;
        let lane = match get("x-smtpiq-lane").as_deref() {
            Some("transactional") if tenant.transactional_allowed => Lane::Transactional,
            _ => Lane::Bulk,
        };
        let subject: String = get("subject").unwrap_or_default().chars().take(998).collect();
        take_quota(&self.state, tenant.id, rcpts.len() as i64).await?;

        match self.insert_all(tenant, data, rcpts, &from, domain_id, lane, &subject).await {
            Ok(first) => Ok(first),
            Err(e) => {
                // Nothing was queued: give the quota back.
                let _ = sqlx::query("update tenant_usage set accepted = greatest(accepted - $2, 0) where tenant_id = $1 and day = current_date")
                    .bind(tenant.id)
                    .bind(rcpts.len() as i32)
                    .execute(&self.state.pool)
                    .await;
                Err(e)
            }
        }
    }

    /// One row per recipient, all or nothing.
    #[allow(clippy::too_many_arguments)]
    async fn insert_all(
        &self,
        tenant: &Tenant,
        data: &[u8],
        rcpts: &[String],
        from: &str,
        domain_id: Uuid,
        lane: Lane,
        subject: &str,
    ) -> Result<Uuid, ApiError> {
        let mut tx = self.state.pool.begin().await?;
        let mut first = None;
        let now = chrono::Utc::now();
        for rcpt in rcpts {
            let id = Uuid::now_v7();
            first.get_or_insert(id);
            let reason = worker::suppressed(&self.state.pool, tenant.id, rcpt, lane).await?;
            let dropped = reason.is_some();
            sqlx::query(
                "insert into messages (id, tenant_id, domain_id, lane, mail_from, rcpt, rcpt_domain, subject, source, state, expires_at, origin)
                 values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, 'smtp')",
            )
            .bind(id)
            .bind(tenant.id)
            .bind(domain_id)
            .bind(lane.as_str())
            .bind(from)
            .bind(rcpt)
            .bind(domain_of(rcpt))
            .bind(subject)
            .bind(data)
            .bind(if dropped { "dropped" } else { "queued" })
            .bind(now + lane.lifetime())
            .execute(&mut *tx)
            .await?;
            sqlx::query("insert into events (tenant_id, message_id, type, detail) values ($1, $2, $3, $4)")
                .bind(tenant.id)
                .bind(id)
                .bind(if dropped { "dropped" } else { "queued" })
                .bind(reason.map(|r| format!("suppressed: {r}")))
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(first.expect("at least one recipient"))
    }
}

/// DATA until "<CRLF>.<CRLF>", dot-unstuffed, line endings normalised. `None` if over the size limit
/// (the rest is still read so the session stays in sync).
async fn read_data(c: &mut Conn) -> anyhow::Result<Option<Vec<u8>>> {
    let mut data = Vec::new();
    let mut too_big = false;
    loop {
        let mut l = Vec::new();
        anyhow::ensure!(timeout(IDLE, c.read_until(b'\n', &mut l)).await?? > 0, "closed during DATA");
        if l == b".\r\n" || l == b".\n" {
            return Ok((!too_big).then_some(data));
        }
        if too_big {
            continue;
        }
        let body = if l.starts_with(b"..") { &l[1..] } else { &l[..] };
        let body = body.strip_suffix(b"\r\n").or_else(|| body.strip_suffix(b"\n")).unwrap_or(body);
        data.extend_from_slice(body);
        data.extend_from_slice(b"\r\n");
        too_big = data.len() > MAX_MESSAGE;
    }
}

fn smtp_error(e: ApiError) -> String {
    match e.0 {
        StatusCode::TOO_MANY_REQUESTS => format!("452 4.3.1 {}", e.1),
        StatusCode::FORBIDDEN => "550 5.7.1 account paused".into(),
        StatusCode::INTERNAL_SERVER_ERROR => "451 4.3.0 temporary failure, try again".into(),
        _ => format!("550 5.7.1 {}", e.1),
    }
}
