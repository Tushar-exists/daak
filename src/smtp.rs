//! Outbound SMTP client (RFC 5321): one recipient per transaction, connections reused per
//! (source IP, MX address), PIPELINING (RFC 2920) when offered. Owns the source-IP binding and
//! captures every reply, which is why it isn't a library client.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufStream};
use tokio::net::{TcpSocket, TcpStream};
use tokio::time::timeout;

use crate::classify::Reply;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(300); // RFC 5321 4.5.3.2
const DATA_END_TIMEOUT: Duration = Duration::from_secs(600);
const MAX_LINE: usize = 4096;
const MAX_REPLY_LINES: usize = 100;
/// Receivers drop idle connections after 30-60 s; reuse only well inside that.
const IDLE_MAX: Duration = Duration::from_secs(25);
/// Messages per connection before we start a fresh one (receivers cap this too).
const REUSE_MAX: u32 = 100;
/// Idle sessions kept per MX address; matches the governor's per-site connection limits.
const IDLE_PER_HOST: usize = 32;

#[derive(Debug)]
pub enum Outcome {
    /// The server answered every step; `stage` says where the final reply came from.
    Replied { stage: &'static str, reply: Reply, tls: bool },
    /// Network, TLS or protocol failure before a final answer. Always retryable.
    Failed(String),
}

pub struct Envelope<'a> {
    pub ehlo: &'a str,
    pub source_ip: Option<IpAddr>,
    pub mail_from: &'a str,
    pub rcpt: &'a str,
    pub data: &'a [u8],
    /// MTA-STS enforce: STARTTLS with a certificate valid for the MX name, or no delivery.
    pub require_tls: bool,
}

trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}
type Stream = BufStream<Box<dyn Io>>;

/// An open session, ready for MAIL FROM.
struct Conn {
    s: Stream,
    tls: bool,
    pipelining: bool,
    used: u32,
    idle_since: Instant,
}

/// (source IP, MX address, verified TLS required): opportunistic sessions never serve MTA-STS mail.
type Key = (Option<IpAddr>, SocketAddr, bool);

/// Idle sessions by (source IP, MX address), newest last.
#[derive(Default)]
pub struct ConnPool(Mutex<HashMap<Key, Vec<Conn>>>);

impl ConnPool {
    fn take(&self, key: Key) -> Option<Conn> {
        let mut m = self.0.lock().expect("pool lock");
        let list = m.get_mut(&key)?;
        list.retain(|c| c.idle_since.elapsed() < IDLE_MAX);
        list.pop()
    }

    fn put(&self, key: Key, mut c: Conn) {
        c.idle_since = Instant::now();
        let mut m = self.0.lock().expect("pool lock");
        let list = m.entry(key).or_default();
        if list.len() < IDLE_PER_HOST {
            list.push(c);
        }
    }

    /// Drops sessions idle too long (called periodically; dropping closes the socket).
    pub fn reap(&self) {
        let mut m = self.0.lock().expect("pool lock");
        m.retain(|_, list| {
            list.retain(|c| c.idle_since.elapsed() < IDLE_MAX);
            !list.is_empty()
        });
    }

    pub fn idle_count(&self) -> usize {
        self.0.lock().expect("pool lock").values().map(Vec::len).sum()
    }
}

/// What a transaction on an open session produced.
enum Tx {
    /// A final answer; the session comes back when it can carry another message.
    Done(Outcome, Option<Conn>),
    /// The session broke before the message could have been accepted: safe to retry at once elsewhere.
    Broken(String),
}

pub async fn deliver(pool: &ConnPool, addr: SocketAddr, tls_name: &str, env: &Envelope<'_>) -> Outcome {
    let key = (env.source_ip, addr, env.require_tls);
    if let Some(conn) = pool.take(key) {
        match transaction(conn, env).await {
            Tx::Done(outcome, back) => {
                if let Some(c) = back {
                    pool.put(key, c);
                }
                return outcome;
            }
            Tx::Broken(why) => tracing::debug!(%addr, why, "pooled connection was stale; opening a new one"),
        }
    }
    let conn = match open(addr, tls_name, env).await {
        Ok(Ok(c)) => c,
        Ok(Err(outcome)) => return outcome,
        Err(e) => return Outcome::Failed(format!("{addr}: {e:#}")),
    };
    match transaction(conn, env).await {
        Tx::Done(outcome, back) => {
            if let Some(c) = back {
                pool.put(key, c);
            }
            outcome
        }
        Tx::Broken(why) => Outcome::Failed(format!("{addr}: {why}")),
    }
}

async fn connect(addr: SocketAddr, source: Option<IpAddr>) -> anyhow::Result<TcpStream> {
    let sock = if addr.is_ipv4() { TcpSocket::new_v4()? } else { TcpSocket::new_v6()? };
    if let Some(ip) = source {
        sock.bind(SocketAddr::new(ip, 0))?;
    }
    Ok(timeout(CONNECT_TIMEOUT, sock.connect(addr)).await??)
}

/// Connect, greeting, EHLO, STARTTLS when offered, EHLO again. A negative answer is a final outcome.
async fn open(addr: SocketAddr, tls_name: &str, env: &Envelope<'_>) -> anyhow::Result<Result<Conn, Outcome>> {
    let tcp = connect(addr, env.source_ip).await?;
    let mut s: Stream = BufStream::new(Box::new(tcp));
    let mut tls = false;
    macro_rules! step {
        ($stage:literal, $cmd:expr) => {{
            if let Some(cmd) = $cmd {
                s.write_all(cmd.as_bytes()).await?;
                s.flush().await?;
            }
            let reply = read_reply(&mut s, COMMAND_TIMEOUT).await?;
            if !reply.is_positive() {
                quit(&mut s).await;
                return Ok(Err(Outcome::Replied { stage: $stage, reply, tls }));
            }
            reply
        }};
    }
    step!("greeting", None::<String>);
    let ehlo = format!("EHLO {}\r\n", env.ehlo);
    let mut caps = step!("ehlo", Some(ehlo.clone()));
    if env.require_tls && !has_cap(&caps, "STARTTLS") {
        quit(&mut s).await;
        anyhow::bail!("MTA-STS policy requires TLS but {tls_name} doesn't offer STARTTLS");
    }
    if has_cap(&caps, "STARTTLS") {
        step!("starttls", Some("STARTTLS\r\n".to_string()));
        let tcp = s.into_inner();
        let name = ServerName::try_from(tls_name.to_string())?;
        let connector = if env.require_tls { strict_connector() } else { tls_connector() };
        let stream = connector.connect(name, tcp).await.map_err(|e| anyhow::anyhow!("TLS with {tls_name}: {e}"))?;
        s = BufStream::new(Box::new(stream));
        tls = true;
        caps = step!("ehlo", Some(ehlo));
    }
    let pipelining = has_cap(&caps, "PIPELINING");
    Ok(Ok(Conn { s, tls, pipelining, used: 0, idle_since: Instant::now() }))
}

/// EHLO keywords (the reply's lines arrive joined by spaces).
fn has_cap(caps: &Reply, name: &str) -> bool {
    caps.text.split_whitespace().any(|w| w.eq_ignore_ascii_case(name))
}

/// MAIL, RCPT, DATA (pipelined when allowed), the message, and the final reply.
async fn transaction(mut c: Conn, env: &Envelope<'_>) -> Tx {
    let tls = c.tls;
    let mail = format!("MAIL FROM:<{}>\r\n", env.mail_from);
    let rcpt = format!("RCPT TO:<{}>\r\n", env.rcpt);
    let replies = if c.pipelining {
        pipelined(&mut c.s, &[&mail, &rcpt, "DATA\r\n"]).await
    } else {
        sequential(&mut c.s, &[&mail, &rcpt, "DATA\r\n"]).await
    };
    let replies = match replies {
        Ok(r) => r,
        Err(e) => return Tx::Broken(format!("{e:#}")),
    };
    // The first refusal decides; a 421 anywhere means the server is closing.
    let stages = ["mail", "rcpt", "data"];
    if let Some(i) = replies.iter().position(|r| !r.is_positive()) {
        let closing = replies.iter().any(|r| r.code == 421);
        let data_opened = replies.get(2).is_some_and(|r| r.code == 354);
        let reply = replies[i].clone();
        if closing || data_opened {
            // 354 after a refused recipient means a confused server: never send it a message.
            return Tx::Done(Outcome::Replied { stage: stages[i], reply, tls }, None);
        }
        let back = rset(&mut c.s).await.then_some(c);
        return Tx::Done(Outcome::Replied { stage: stages[i], reply, tls }, back);
    }
    // From here a lost connection is ambiguous (the server may have accepted the message).
    let sent: anyhow::Result<Reply> = async {
        c.s.write_all(&dot_stuff(env.data)).await?;
        c.s.write_all(b".\r\n").await?;
        c.s.flush().await?;
        read_reply(&mut c.s, DATA_END_TIMEOUT).await
    }
    .await;
    match sent {
        Ok(reply) => {
            c.used += 1;
            let reusable = reply.code != 421 && c.used < REUSE_MAX;
            if !reusable {
                quit(&mut c.s).await;
            }
            Tx::Done(Outcome::Replied { stage: "data_end", reply, tls }, reusable.then_some(c))
        }
        Err(e) => Tx::Done(Outcome::Failed(format!("{e:#}")), None),
    }
}

/// Sends each command and reads its reply, stopping at the first refusal.
async fn sequential(s: &mut Stream, cmds: &[&str]) -> anyhow::Result<Vec<Reply>> {
    let mut out = Vec::new();
    for cmd in cmds {
        s.write_all(cmd.as_bytes()).await?;
        s.flush().await?;
        let r = read_reply(s, COMMAND_TIMEOUT).await?;
        let stop = !r.is_positive();
        out.push(r);
        if stop {
            break;
        }
    }
    Ok(out)
}

/// RFC 2920: send the commands in one write, then read one reply per command.
async fn pipelined(s: &mut Stream, cmds: &[&str]) -> anyhow::Result<Vec<Reply>> {
    s.write_all(cmds.concat().as_bytes()).await?;
    s.flush().await?;
    let mut out: Vec<Reply> = Vec::with_capacity(cmds.len());
    for _ in cmds {
        match read_reply(s, COMMAND_TIMEOUT).await {
            Ok(r) => {
                let closing = r.code == 421;
                out.push(r);
                if closing {
                    break; // the server hangs up after 421; nothing more will come
                }
            }
            // A refusal already in hand is the answer even if the server then hangs up.
            Err(_) if out.iter().any(|r| !r.is_positive()) => break,
            Err(e) => return Err(e),
        }
    }
    Ok(out)
}

/// Resets the transaction so the session can carry another message.
async fn rset(s: &mut Stream) -> bool {
    let ok = async {
        s.write_all(b"RSET\r\n").await?;
        s.flush().await?;
        read_reply(s, Duration::from_secs(30)).await
    }
    .await;
    matches!(ok, Ok(r) if r.is_positive())
}

async fn quit(s: &mut Stream) {
    let _ = timeout(Duration::from_secs(5), async {
        s.write_all(b"QUIT\r\n").await?;
        s.flush().await
    })
    .await;
}

async fn read_reply<S: tokio::io::AsyncBufRead + Unpin>(s: &mut S, wait: Duration) -> anyhow::Result<Reply> {
    timeout(wait, async {
        let mut lines = Vec::new();
        loop {
            let mut buf = Vec::new();
            let n = (&mut *s).take(MAX_LINE as u64).read_until(b'\n', &mut buf).await?;
            anyhow::ensure!(n > 0, "connection closed");
            let line = String::from_utf8_lossy(&buf).trim_end().to_string();
            let last = line.as_bytes().get(3) != Some(&b'-');
            lines.push(line);
            anyhow::ensure!(lines.len() <= MAX_REPLY_LINES, "reply too long");
            if last {
                break;
            }
        }
        Reply::parse(&lines).ok_or_else(|| anyhow::anyhow!("malformed reply: {:?}", lines.first()))
    })
    .await?
}

/// Normalises line endings to CRLF, dot-stuffs lines starting with '.', ends with CRLF.
fn dot_stuff(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 64);
    let mut at_line_start = true;
    let mut prev = 0u8;
    for &b in data {
        if b == b'\n' && prev != b'\r' {
            out.push(b'\r');
        }
        if at_line_start && b == b'.' {
            out.push(b'.');
        }
        out.push(b);
        at_line_start = b == b'\n';
        prev = b;
    }
    if !out.ends_with(b"\r\n") {
        out.extend_from_slice(b"\r\n");
    }
    out
}

/// Opportunistic TLS (RFC 7435): encrypt always, but don't fail delivery on a bad certificate.
/// Domains with an MTA-STS enforce policy use `strict_connector` instead.
// ponytail: no DANE (needs DNSSEC validation in the resolver); MTA-STS covers Gmail, Outlook, Yahoo.
fn tls_connector() -> tokio_rustls::TlsConnector {
    static CONFIG: std::sync::OnceLock<Arc<rustls::ClientConfig>> = std::sync::OnceLock::new();
    let cfg = CONFIG.get_or_init(|| {
        // ring: pure Rust build; post-quantum key exchange isn't relevant to opportunistic SMTP TLS.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let roots = Arc::new(rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() });
        let inner = rustls::client::WebPkiServerVerifier::builder_with_provider(roots, provider.clone())
            .build()
            .expect("webpki verifier");
        let cfg = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("tls versions")
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Opportunistic(inner)))
            .with_no_client_auth();
        Arc::new(cfg)
    });
    tokio_rustls::TlsConnector::from(cfg.clone())
}

/// Verified TLS (WebPKI roots, name must match) for MTA-STS enforce domains.
fn strict_connector() -> tokio_rustls::TlsConnector {
    static CONFIG: std::sync::OnceLock<Arc<rustls::ClientConfig>> = std::sync::OnceLock::new();
    let cfg = CONFIG.get_or_init(|| {
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        let cfg = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("tls versions")
            .with_root_certificates(roots)
            .with_no_client_auth();
        Arc::new(cfg)
    });
    tokio_rustls::TlsConnector::from(cfg.clone())
}

#[derive(Debug)]
struct Opportunistic(Arc<rustls::client::WebPkiServerVerifier>);

impl ServerCertVerifier for Opportunistic {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if let Err(e) = self.0.verify_server_cert(end_entity, intermediates, server_name, ocsp, now) {
            tracing::debug!(?server_name, error = %e, "unverified certificate, continuing with opportunistic TLS");
        }
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.0.verify_tls12_signature(message, cert, dss)
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.0.verify_tls13_signature(message, cert, dss)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.supported_verify_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::dot_stuff;

    #[test]
    fn dot_stuffing_and_crlf() {
        assert_eq!(dot_stuff(b"a\n.b\r\n..c"), b"a\r\n..b\r\n...c\r\n");
        assert_eq!(dot_stuff(b".x\r\n"), b"..x\r\n");
    }
}
