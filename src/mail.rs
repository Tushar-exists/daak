//! Builds the exact bytes that go on the wire: MIME, headers, and both DKIM signatures.
//! Called once per message; the result is stored and resent unchanged on every retry.

use mail_auth::crypto::{RsaKey, Sha256};
use mail_auth::dkim::DkimSigner;
use mail_auth::headers::HeaderWriter;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use mail_builder::MessageBuilder;
use mail_builder::headers::address::Address;
use mail_builder::headers::raw::Raw;
use mail_builder::headers::text::Text;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs1KeyDer};
use uuid::Uuid;

use crate::{Config, Lane};

const SIGNED_HEADERS: [&str; 15] = [
    "From", "To", "Cc", "Reply-To", "Subject", "Date", "Message-ID", "In-Reply-To", "References", "MIME-Version",
    "Content-Type", "List-Unsubscribe", "List-Unsubscribe-Post", "Feedback-ID", "X-SMTPIQ-ID",
];

pub struct Draft<'a> {
    pub id: Uuid,
    pub tenant_id: Uuid,
    pub lane: Lane,
    pub from: &'a str,
    pub rcpt: &'a str,
    /// The To header as the sender wrote it; None = the recipient alone.
    pub header_to: Option<&'a [String]>,
    pub header_cc: Option<&'a [String]>,
    pub reply_to: Option<&'a [String]>,
    /// Custom headers {name: value}, validated at intake.
    pub headers: Option<&'a serde_json::Value>,
    /// [{filename, content_type, content (base64), content_id?}], validated at intake.
    pub attachments: Option<&'a serde_json::Value>,
    pub subject: &'a str,
    /// Origin for unsubscribe links: the domain's verified tracking host, or PUBLIC_BASE_URL.
    pub link_base: &'a str,
    pub text: Option<&'a str>,
    pub html: Option<&'a str>,
    pub domain: &'a str,
    pub dkim_selector: &'a str,
    /// PKCS#1 DER private key of the tenant's domain.
    pub dkim_key_der: &'a [u8],
}

/// Envelope sender for bounce attribution: b-<message id>-<tag>@<return path host>.
pub fn verp(cfg: &Config, id: Uuid, return_path_host: &str) -> String {
    let id = id.simple().to_string();
    format!("b-{id}-{}@{return_path_host}", cfg.tag("verp", &id))
}

/// Message id from a VERP local part, or `None` if the tag is forged.
pub fn parse_verp(cfg: &Config, local: &str) -> Option<Uuid> {
    let (id, tag) = local.strip_prefix("b-")?.split_once('-')?;
    cfg.check_tag("verp", id, tag).then(|| Uuid::parse_str(id).ok()).flatten()
}

pub fn unsubscribe_token(cfg: &Config, id: Uuid) -> String {
    let id = id.simple().to_string();
    format!("{id}.{}", cfg.tag("unsub", &id))
}

pub fn parse_unsubscribe_token(cfg: &Config, token: &str) -> Option<Uuid> {
    let (id, tag) = token.split_once('.')?;
    cfg.check_tag("unsub", id, tag).then(|| Uuid::parse_str(id).ok()).flatten()
}

/// "Name <a@x>" or "a@x" as a header address.
fn address(s: &str) -> Address<'static> {
    match crate::send::parse_mailbox(s) {
        Some((Some(name), addr)) => (name, addr).into(),
        Some((None, addr)) => addr.into(),
        None => s.trim().to_string().into(),
    }
}

fn addresses(list: &[String]) -> Address<'static> {
    list.iter().map(|s| address(s)).collect::<Vec<_>>().into()
}

pub fn render_and_sign(cfg: &Config, d: &Draft) -> anyhow::Result<Vec<u8>> {
    let mut b = MessageBuilder::new()
        .message_id(format!("{}@{}", d.id.simple(), d.domain))
        .date(chrono::Utc::now().timestamp())
        .from(address(d.from))
        .to(match d.header_to {
            Some(list) => addresses(list),
            None => d.rcpt.to_string().into(),
        })
        .subject(d.subject)
        .header("Feedback-ID", Raw::new(format!("{}:{}:smtpiq", d.lane.as_str(), d.tenant_id.simple())));
    if let Some(cc) = d.header_cc {
        b = b.cc(addresses(cc));
    }
    if let Some(r) = d.reply_to {
        b = b.reply_to(addresses(r));
    }
    let mut own_unsubscribe = false;
    if let Some(serde_json::Value::Object(h)) = d.headers {
        for (name, value) in h {
            let value = value.as_str().unwrap_or_default().to_string();
            own_unsubscribe |= name.eq_ignore_ascii_case("list-unsubscribe");
            b = if value.is_ascii() { b.header(name.clone(), Raw::new(value)) } else { b.header(name.clone(), Text::new(value)) };
        }
    }
    // A tenant that runs its own unsubscribe (and sends List-Unsubscribe itself) keeps it; otherwise ours.
    if d.lane == Lane::Bulk && !own_unsubscribe {
        let url = format!("{}/u/{}", d.link_base, unsubscribe_token(cfg, d.id));
        b = b
            .header("List-Unsubscribe", Raw::new(format!("<{url}>")))
            .header("List-Unsubscribe-Post", Raw::new("List-Unsubscribe=One-Click"));
    }
    if let Some(t) = d.text {
        b = b.text_body(t.to_string());
    }
    if let Some(h) = d.html {
        b = b.html_body(h.to_string());
    }
    if let Some(serde_json::Value::Array(list)) = d.attachments {
        for a in list {
            let field = |k: &str| a.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_string();
            let bytes = B64.decode(field("content"))?;
            b = match a.get("content_id").and_then(|v| v.as_str()) {
                Some(cid) => b.inline(field("content_type"), cid.to_string(), bytes),
                None => b.attachment(field("content_type"), field("filename"), bytes),
            };
        }
    }
    let message = b.write_to_vec()?;
    sign_message(cfg, message, d.domain, d.dkim_selector, d.dkim_key_der)
}

/// Prepends the tenant's DKIM signature (and the operator's, when configured) to a finished message.
pub fn sign_message(cfg: &Config, message: Vec<u8>, domain: &str, selector: &str, key_der: &[u8]) -> anyhow::Result<Vec<u8>> {
    let tenant_key = RsaKey::<Sha256>::from_key_der(PrivateKeyDer::Pkcs1(PrivatePkcs1KeyDer::from(key_der.to_vec())))?;
    let mut out = sign(tenant_key, domain, selector, &message)?.into_bytes();
    if let Some(op) = &cfg.operator_dkim {
        let key = RsaKey::<Sha256>::from_key_der(PrivateKeyDer::from_pem_slice(op.key_pem.as_bytes())?)?;
        out.extend(sign(key, &op.domain, &op.selector, &message)?.into_bytes());
    }
    out.extend(message);
    Ok(out)
}

/// Readies SMTP-submitted MIME for signing: adds our tracking id, Feedback-ID, and for bulk mail
/// one-click unsubscribe headers, plus Message-ID and Date when the client left them out.
#[allow(clippy::too_many_arguments)]
pub fn prepare_submitted(cfg: &Config, link_base: &str, id: Uuid, tenant_id: Uuid, lane: Lane, domain: &str, source: &[u8]) -> Vec<u8> {
    let stripped = strip_headers(source, &["bcc", "x-smtpiq-lane", "x-smtpiq-id"]);
    let source = stripped.as_slice();
    let head_end = source.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 2).unwrap_or(0);
    let head = String::from_utf8_lossy(&source[..head_end]).to_ascii_lowercase();
    let has = |name: &str| head.starts_with(&format!("{name}:")) || head.contains(&format!("\r\n{name}:"));
    let mut add = format!("X-SMTPIQ-ID: {}\r\nFeedback-ID: {}:{}:smtpiq\r\n", id.simple(), lane.as_str(), tenant_id.simple());
    if !has("message-id") {
        add.push_str(&format!("Message-ID: <{}@{domain}>\r\n", id.simple()));
    }
    if !has("date") {
        add.push_str(&format!("Date: {}\r\n", chrono::Utc::now().to_rfc2822()));
    }
    if lane == Lane::Bulk && !has("list-unsubscribe") {
        let url = format!("{link_base}/u/{}", unsubscribe_token(cfg, id));
        add.push_str(&format!("List-Unsubscribe: <{url}>\r\nList-Unsubscribe-Post: List-Unsubscribe=One-Click\r\n"));
    }
    let mut out = add.into_bytes();
    out.extend_from_slice(source);
    out
}

/// Removes header fields (and their folded continuation lines) by name, case-insensitively.
/// Bcc must never reach recipients; our own control headers stay internal.
pub fn strip_headers(source: &[u8], names: &[&str]) -> Vec<u8> {
    let head_end = source.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 2).unwrap_or(0);
    let (head, body) = source.split_at(head_end);
    let mut out = Vec::with_capacity(source.len());
    let mut dropping = false;
    for line in head.split_inclusive(|&b| b == b'\n') {
        let continuation = line.first().is_some_and(|b| *b == b' ' || *b == b'\t');
        if !continuation {
            let name = line.split(|&b| b == b':').next().unwrap_or_default();
            dropping = names.iter().any(|n| name.eq_ignore_ascii_case(n.as_bytes()));
        }
        if !dropping {
            out.extend_from_slice(line);
        }
    }
    out.extend_from_slice(body);
    out
}

fn sign(key: RsaKey<Sha256>, domain: &str, selector: &str, message: &[u8]) -> anyhow::Result<String> {
    // No x= expiry: a signature must stay valid across the whole retry window.
    let sig = DkimSigner::from_key(key).domain(domain).selector(selector).headers(SIGNED_HEADERS).sign(message)?;
    Ok(sig.to_header())
}

#[cfg(test)]
mod tests {
    #[test]
    fn strips_bcc() {
        let src = b"From: a@x.test\r\nBcc: secret@y.test,\r\n  other@y.test\r\nTo: b@z.test\r\nX-SMTPIQ-Lane: bulk\r\n\r\nBcc: in body stays\r\n";
        let out = String::from_utf8(super::strip_headers(src, &["bcc", "x-smtpiq-lane"])).unwrap();
        assert_eq!(out, "From: a@x.test\r\nTo: b@z.test\r\n\r\nBcc: in body stays\r\n");
    }
}
