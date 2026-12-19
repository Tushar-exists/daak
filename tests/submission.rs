//! SMTP submission: AUTH with an API key, header-From domain check, per-recipient messages, signing.

mod common;

use base64::Engine as _;
use common::setup;
use smtp_iq::submission;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

struct Client {
    r: BufReader<tokio::net::tcp::OwnedReadHalf>,
    w: tokio::net::tcp::OwnedWriteHalf,
}

impl Client {
    async fn connect(addr: std::net::SocketAddr) -> Client {
        let (r, w) = TcpStream::connect(addr).await.unwrap().into_split();
        let mut c = Client { r: BufReader::new(r), w };
        assert!(c.reply().await.starts_with("220"));
        c
    }
    async fn reply(&mut self) -> String {
        let mut all = String::new();
        loop {
            let mut l = String::new();
            self.r.read_line(&mut l).await.unwrap();
            all.push_str(&l);
            if l.as_bytes().get(3) != Some(&b'-') {
                return all;
            }
        }
    }
    async fn cmd(&mut self, line: &str) -> String {
        self.w.write_all(format!("{line}\r\n").as_bytes()).await.unwrap();
        self.reply().await
    }
}

#[tokio::test]
async fn smtp_submission() {
    let Some(h) = setup().await else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = smtp_iq::api::AppState { pool: h.pool.clone(), cfg: h.worker.cfg.clone(), resolver: h.worker.resolver.clone() };
    tokio::spawn(submission::serve(listener, state, None, false));
    let plain = |key: &str| base64::engine::general_purpose::STANDARD.encode(format!("\0apikey\0{key}"));

    let mut c = Client::connect(addr).await;
    assert!(c.cmd("EHLO app.test").await.contains("AUTH PLAIN LOGIN"));
    assert!(c.cmd("MAIL FROM:<app@example.test>").await.starts_with("530"), "auth first");
    assert!(c.cmd(&format!("AUTH PLAIN {}", plain("sq_wrong"))).await.starts_with("535"));
    assert!(c.cmd(&format!("AUTH PLAIN {}", plain(&h.key))).await.starts_with("235"));
    assert!(c.cmd("MAIL FROM:<anything@app.test>").await.starts_with("250"));
    assert!(c.cmd("RCPT TO:<one@x.test>").await.starts_with("250"));
    assert!(c.cmd("RCPT TO:<two@x.test>").await.starts_with("250"));
    assert!(c.cmd("DATA").await.starts_with("354"));
    let body = "From: App <app@example.test>\r\nTo: one@x.test\r\nSubject: Receipt 42\r\n\r\nThanks!\r\n..leading dot\r\n.\r\n";
    c.w.write_all(body.as_bytes()).await.unwrap();
    let r = c.reply().await;
    assert!(r.starts_with("250 2.0.0 queued as"), "{r}");

    // From a domain this tenant doesn't own: refused after DATA.
    c.cmd("MAIL FROM:<x@y.test>").await;
    c.cmd("RCPT TO:<one@x.test>").await;
    c.cmd("DATA").await;
    c.w.write_all(b"From: spoof@bank.test\r\nSubject: hi\r\n\r\nx\r\n.\r\n").await.unwrap();
    assert!(c.reply().await.starts_with("550"));
    assert!(c.cmd("QUIT").await.starts_with("221"));

    h.drain().await;
    let got = h.sink.received.lock().unwrap().clone();
    assert_eq!(got.len(), 2, "one message per recipient");
    let text = String::from_utf8_lossy(&got[0].data);
    assert!(text.starts_with("DKIM-Signature:") && text.contains("d=example.test"));
    assert!(text.contains("X-SMTPIQ-ID: ") && text.contains("List-Unsubscribe-Post: List-Unsubscribe=One-Click"));
    assert!(text.contains("Subject: Receipt 42") && text.contains("\r\n.leading dot"));
    assert!(got[0].mail_from.starts_with("b-"), "envelope sender replaced with VERP");

    h.cleanup().await;
}
