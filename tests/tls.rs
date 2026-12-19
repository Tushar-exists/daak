//! TLS on our SMTP servers: inbound STARTTLS, submission STARTTLS (587) and implicit TLS (465),
//! with a throwaway self-signed certificate.

mod common;

use std::sync::Arc;

use base64::Engine;
use common::setup;
use smtp_iq::{api, inbound, submission};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufStream};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::pki_types::ServerName;

async fn reply<S: AsyncRead + AsyncWrite + Unpin>(c: &mut BufStream<S>) -> String {
    let mut all = String::new();
    loop {
        let mut l = String::new();
        c.read_line(&mut l).await.unwrap();
        all.push_str(&l);
        if l.len() < 4 || l.as_bytes()[3] == b' ' {
            return all;
        }
    }
}

async fn cmd<S: AsyncRead + AsyncWrite + Unpin>(c: &mut BufStream<S>, line: &str) -> String {
    c.write_all(format!("{line}\r\n").as_bytes()).await.unwrap();
    c.flush().await.unwrap();
    reply(c).await
}

fn connector(cert_der: Vec<u8>) -> TlsConnector {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert_der.into()).unwrap();
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let cfg = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    TlsConnector::from(Arc::new(cfg))
}

#[tokio::test]
async fn smtp_tls() {
    let Some(h) = setup().await else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    let ck = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let dir = std::env::temp_dir().join(format!("smtpiq-tls-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let (cert_path, key_path) = (dir.join("cert.pem"), dir.join("key.pem"));
    std::fs::write(&cert_path, ck.cert.pem()).unwrap();
    std::fs::write(&key_path, ck.signing_key.serialize_pem()).unwrap();
    let acc = submission::tls_acceptor(cert_path.to_str().unwrap(), key_path.to_str().unwrap()).unwrap();
    let tls = connector(ck.cert.der().to_vec());
    let name = ServerName::try_from("localhost").unwrap();

    // Inbound: STARTTLS offered, upgrade, then a report lands for the abuse desk.
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(inbound::serve(l, h.worker.cfg.clone(), h.pool.clone(), Some(acc.clone())));
    let mut c = BufStream::new(TcpStream::connect(addr).await.unwrap());
    assert!(reply(&mut c).await.starts_with("220"));
    assert!(cmd(&mut c, "EHLO mx.sender.test").await.contains("STARTTLS"));
    assert!(cmd(&mut c, "STARTTLS").await.starts_with("220"));
    let mut c = BufStream::new(tls.connect(name.clone(), c.into_inner()).await.unwrap());
    let caps = cmd(&mut c, "EHLO mx.sender.test").await;
    assert!(caps.starts_with("250") && !caps.contains("STARTTLS"), "no STARTTLS once secure: {caps}");
    assert!(cmd(&mut c, "MAIL FROM:<fbl@isp.test>").await.starts_with("250"));
    assert!(cmd(&mut c, "RCPT TO:<postmaster@bounce.example.test>").await.starts_with("250"));
    assert!(cmd(&mut c, "DATA").await.starts_with("354"));
    assert!(cmd(&mut c, "Subject: hello over tls\r\n\r\nbody\r\n.").await.starts_with("250"));
    cmd(&mut c, "QUIT").await;
    let n: i64 = sqlx::query_scalar("select count(*) from abuse_reports").fetch_one(&h.pool).await.unwrap();
    assert_eq!(n, 1);

    // Overlong command lines are cut off, not buffered.
    let mut c = BufStream::new(TcpStream::connect(addr).await.unwrap());
    reply(&mut c).await;
    c.write_all(&vec![b'A'; 64 * 1024]).await.unwrap();
    c.flush().await.unwrap();
    let mut rest = String::new();
    let n = c.read_line(&mut rest).await.unwrap_or(0);
    assert_eq!(n, 0, "server hangs up on a 64 KB line");

    // Submission on 587: STARTTLS, AUTH with the API key, one message queued.
    let state = api::AppState { pool: h.pool.clone(), cfg: h.worker.cfg.clone(), resolver: h.worker.resolver.clone() };
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(submission::serve(l, state.clone(), Some(acc.clone()), false));
    let mut c = BufStream::new(TcpStream::connect(addr).await.unwrap());
    reply(&mut c).await;
    assert!(cmd(&mut c, "EHLO client.test").await.contains("STARTTLS"));
    assert!(cmd(&mut c, "STARTTLS").await.starts_with("220"));
    let mut c = BufStream::new(tls.connect(name.clone(), c.into_inner()).await.unwrap());
    assert!(cmd(&mut c, "EHLO client.test").await.contains("AUTH"));
    let plain = base64::engine::general_purpose::STANDARD.encode(format!("\0apikey\0{}", h.key));
    assert!(cmd(&mut c, &format!("AUTH PLAIN {plain}")).await.starts_with("235"));
    assert!(cmd(&mut c, "MAIL FROM:<app@example.test>").await.starts_with("250"));
    assert!(cmd(&mut c, "RCPT TO:<z@x.test>").await.starts_with("250"));
    assert!(cmd(&mut c, "DATA").await.starts_with("354"));
    let r = cmd(&mut c, "From: app@example.test\r\nTo: z@x.test\r\nBcc: hidden@x.test\r\nSubject: via 587\r\n\r\nhi\r\n.").await;
    assert!(r.starts_with("250"), "{r}");
    cmd(&mut c, "QUIT").await;
    let origin: String = sqlx::query_scalar("select origin from messages where rcpt = 'z@x.test'").fetch_one(&h.pool).await.unwrap();
    assert_eq!(origin, "smtp");

    // Implicit TLS on 465: TLS from the first byte.
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(submission::serve(l, state, Some(acc), true));
    let mut c = BufStream::new(tls.connect(name, TcpStream::connect(addr).await.unwrap()).await.unwrap());
    assert!(reply(&mut c).await.starts_with("220"));
    let caps = cmd(&mut c, "EHLO client.test").await;
    assert!(caps.contains("AUTH") && !caps.contains("STARTTLS"), "{caps}");
    cmd(&mut c, "QUIT").await;

    h.drain().await;
    assert_eq!(h.received(), 1, "the submitted message is delivered");
    let got = String::from_utf8_lossy(&h.sink.received.lock().unwrap()[0].data).into_owned();
    assert!(!got.contains("Bcc:") && !got.contains("hidden@x.test"), "Bcc never reaches recipients: {got}");
    std::fs::remove_dir_all(dir).ok();
    h.cleanup().await;
}
