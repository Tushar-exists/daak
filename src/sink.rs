//! A fake receiving mail server with scriptable replies. Used by tests and as the dev
//! target (`smtp-iq sink`), so nothing reaches the real internet while building.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

#[derive(Clone)]
pub struct Script {
    pub rcpt: String,
    pub data_end: String,
    /// Wait this long before answering the end of DATA (slow receivers, in-flight crashes).
    pub data_delay_ms: u64,
    /// Hang up after the message instead of answering: the sender can't know if it was accepted.
    pub drop_after_data: bool,
    /// Answer the end of DATA, then hang up (like a receiver closing an idle or used-up connection).
    pub close_after_data: bool,
}

impl Default for Script {
    fn default() -> Self {
        Script {
            rcpt: "250 2.1.5 OK".into(),
            data_end: "250 2.0.0 queued".into(),
            data_delay_ms: 0,
            drop_after_data: false,
            close_after_data: false,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Received {
    pub mail_from: String,
    pub rcpt: String,
    pub data: Vec<u8>,
}

#[derive(Clone)]
pub struct Sink {
    pub addr: std::net::SocketAddr,
    pub script: Arc<Mutex<Script>>,
    pub received: Arc<Mutex<Vec<Received>>>,
    /// TCP connections accepted so far (to test connection reuse).
    pub connections: Arc<std::sync::atomic::AtomicUsize>,
}

impl Sink {
    pub async fn start(bind: &str, store: Option<PathBuf>) -> anyhow::Result<Sink> {
        let listener = TcpListener::bind(bind).await?;
        let sink = Sink {
            addr: listener.local_addr()?,
            script: Arc::default(),
            received: Arc::default(),
            connections: Arc::default(),
        };
        let s = sink.clone();
        tokio::spawn(async move {
            while let Ok((conn, _)) = listener.accept().await {
                s.connections.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let (s, store) = (s.clone(), store.clone());
                tokio::spawn(async move {
                    if let Err(e) = s.session(conn, store).await {
                        tracing::debug!(error = %e, "sink session ended");
                    }
                });
            }
        });
        Ok(sink)
    }

    async fn session(&self, conn: TcpStream, store: Option<PathBuf>) -> anyhow::Result<()> {
        let (r, mut w) = conn.into_split();
        let mut r = BufReader::new(r.take(50 << 20));
        w.write_all(b"220 sink.local ESMTP\r\n").await?;
        let (mut from, mut rcpt) = (String::new(), String::new());
        let mut rcpt_ok = false;
        let mut line = String::new();
        loop {
            line.clear();
            if r.read_line(&mut line).await? == 0 {
                return Ok(());
            }
            let cmd = line.trim_end().to_string();
            let upper = cmd.to_ascii_uppercase();
            let script = self.script.lock().unwrap().clone();
            let reply = if upper.starts_with("EHLO") || upper.starts_with("HELO") {
                "250-sink.local\r\n250-PIPELINING\r\n250 8BITMIME".to_string()
            } else if upper.starts_with("MAIL FROM:") {
                from = addr_of(&cmd);
                rcpt_ok = false;
                "250 2.1.0 OK".into()
            } else if upper.starts_with("RCPT TO:") {
                rcpt = addr_of(&cmd);
                rcpt_ok = script.rcpt.starts_with('2');
                script.rcpt
            } else if upper == "DATA" && !rcpt_ok {
                "554 5.5.1 no valid recipients".into()
            } else if upper == "DATA" {
                w.write_all(b"354 go ahead\r\n").await?;
                let mut data = Vec::new();
                loop {
                    let mut l = Vec::new();
                    anyhow::ensure!(r.read_until(b'\n', &mut l).await? > 0, "closed during DATA");
                    if l == b".\r\n" {
                        break;
                    }
                    data.extend_from_slice(l.strip_prefix(b".").filter(|_| l.starts_with(b"..")).unwrap_or(&l));
                }
                if script.data_delay_ms > 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(script.data_delay_ms)).await;
                }
                if script.drop_after_data {
                    self.received.lock().unwrap().push(Received { mail_from: from.clone(), rcpt: rcpt.clone(), data });
                    return Ok(());
                }
                if script.data_end.starts_with('2') {
                    if let Some(dir) = &store {
                        let name = format!("{}.eml", uuid::Uuid::new_v4().simple());
                        tokio::fs::create_dir_all(dir).await?;
                        tokio::fs::write(dir.join(name), &data).await?;
                    }
                    let msg = Received { mail_from: from.clone(), rcpt: rcpt.clone(), data };
                    self.received.lock().unwrap().push(msg);
                }
                rcpt_ok = false;
                if script.close_after_data {
                    w.write_all(format!("{}\r\n", script.data_end).as_bytes()).await?;
                    return Ok(());
                }
                script.data_end
            } else if upper == "QUIT" {
                w.write_all(b"221 bye\r\n").await?;
                return Ok(());
            } else if upper == "RSET" || upper == "NOOP" {
                rcpt_ok &= upper == "NOOP";
                "250 OK".into()
            } else {
                "502 5.5.1 not implemented".into()
            };
            w.write_all(format!("{reply}\r\n").as_bytes()).await?;
        }
    }
}

fn addr_of(cmd: &str) -> String {
    cmd.split_once('<').and_then(|(_, rest)| rest.split_once('>')).map(|(a, _)| a.to_string()).unwrap_or_default()
}
