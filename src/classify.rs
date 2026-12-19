//! Turns SMTP replies into delivery decisions. Pure functions, unit-tested.

use std::time::Duration;

use crate::Lane;

#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub code: u16,
    /// RFC 3463 enhanced status, e.g. "5.1.1", when the server sent one.
    pub enhanced: Option<String>,
    pub text: String,
}

impl Reply {
    /// Builds a reply from raw lines ("250-a", "250 b"); `None` if the first line has no valid code.
    pub fn parse(lines: &[String]) -> Option<Reply> {
        let first = lines.first()?;
        let code: u16 = first.get(..3)?.parse().ok()?;
        if !(200..600).contains(&code) {
            return None;
        }
        let text = lines
            .iter()
            .map(|l| l.get(4..).unwrap_or("").trim_end())
            .collect::<Vec<_>>()
            .join(" ");
        let enhanced = text
            .split_whitespace()
            .next()
            .filter(|t| is_enhanced(t, code))
            .map(str::to_string);
        Some(Reply { code, enhanced, text })
    }

    pub fn is_positive(&self) -> bool {
        (200..400).contains(&self.code)
    }

    /// Short one-line form for storage and logs.
    pub fn summary(&self) -> String {
        let mut s = format!("{} {}", self.code, self.text);
        s.truncate(500);
        s
    }
}

fn is_enhanced(token: &str, code: u16) -> bool {
    let parts: Vec<&str> = token.split('.').collect();
    parts.len() == 3
        && parts[0] == (code / 100).to_string()
        && parts[1..].iter().all(|p| (1..=3).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Delivered,
    /// 4xx or a network failure: try again later.
    Retry,
    /// The address does not exist: suppress it for every tenant.
    BadMailbox,
    /// Mailbox full: soft, suppress only after repeats.
    MailboxFull,
    /// Policy, reputation or authentication block: our problem, never suppress the address.
    PolicyBlock,
    /// Permanent failure we can't place: bounce this message, keep the address.
    OtherPermanent,
}

impl Verdict {
    pub fn bounce_kind(self) -> &'static str {
        match self {
            Verdict::BadMailbox => "bad_mailbox",
            Verdict::MailboxFull => "mailbox_full",
            Verdict::PolicyBlock => "policy",
            Verdict::OtherPermanent => "other",
            Verdict::Delivered | Verdict::Retry => "",
        }
    }
}

pub fn classify(r: &Reply) -> Verdict {
    match r.code {
        200..=399 => return Verdict::Delivered,
        400..=499 => return Verdict::Retry,
        _ => {}
    }
    if let Some(e) = &r.enhanced {
        let (class_subject, detail) = e[2..].split_once('.').unwrap_or(("", ""));
        let text = r.text.to_ascii_lowercase();
        return match (class_subject, detail) {
            ("1", "1" | "2" | "3" | "6" | "10") => Verdict::BadMailbox,
            // Microsoft 365's directory-based edge blocking answers unknown recipients with 5.4.1.
            ("4", "1") if text.contains("recipient address rejected") || text.contains("recipient not found") => Verdict::BadMailbox,
            ("2", "1") => Verdict::BadMailbox,
            ("2", "2") => Verdict::MailboxFull,
            ("7", _) => Verdict::PolicyBlock,
            _ => Verdict::OtherPermanent,
        };
    }
    let t = r.text.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| t.contains(w));
    if has(&["spam", "block", "blacklist", "reputation", "policy", "spf", "dkim", "dmarc", "authenticat", "denied"]) {
        Verdict::PolicyBlock
    } else if has(&["quota", "mailbox full", "mailbox is full", "insufficient storage"]) {
        Verdict::MailboxFull
    } else if has(&[
        "unknown", "no such", "does not exist", "doesn't exist", "not exist", "invalid recipient", "not found", "unavailable",
        "doesn't have a", "no mailbox",
    ]) {
        Verdict::BadMailbox
    } else {
        Verdict::OtherPermanent
    }
}

/// Who a permanent policy rejection is about, which decides how far it reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockScope {
    /// The sending IP's reputation or setup (blocklisted, no PTR, banned): pause that IP for the site.
    Ip,
    /// The sender's domain: authentication (SPF, DKIM, DMARC) or domain reputation. Other tenants are unaffected.
    Sender,
    /// This message: content, links, attachments, virus, "likely unsolicited". Bounce it and move on.
    Message,
}

/// Scopes a PolicyBlock so one tenant's message or domain can't pause a shared IP for everyone.
/// Unrecognised policy blocks count as IP problems: pausing is the safe default for reputation.
pub fn block_scope(r: &Reply) -> BlockScope {
    let t = r.text.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| t.contains(w));
    let detail: u16 = r.enhanced.as_deref().and_then(|e| e.strip_prefix("5.7.")).and_then(|d| d.parse().ok()).unwrap_or(0);
    // 5.7.23 SPF, 5.7.26 DMARC/multiple, 5.7.27 sender domain, 5.7.30 DKIM; Microsoft 5.7.509/515 domain auth.
    if matches!(detail, 23 | 26 | 27 | 30 | 509 | 515) || has(&["dmarc", "spf", "dkim", "authenticat"]) {
        return BlockScope::Sender;
    }
    if t.contains("reputation") && t.contains("domain") {
        return BlockScope::Sender;
    }
    if has(&["url", "uri ", "link", "dbl", "content", "virus", "malware", "attachment", "phish", "unsolicited"]) {
        return BlockScope::Message;
    }
    // 5.7.25 no PTR; Microsoft 5.7.606-649 banned/blocked sending IP.
    if detail == 25 || (606..=649).contains(&detail) {
        return BlockScope::Ip;
    }
    if has(&[
        "blocked using", "listed", "blacklist", "blocklist", "block list", "spamhaus", "barracuda", "spamcop", "client host", "your ip",
        "the ip ", "ip address", "sending ip", "reverse dns", "rdns", "ptr", "reputation",
    ]) {
        return BlockScope::Ip;
    }
    if has(&["spam", "message rejected", "rejected for policy", "not accepted for policy"]) {
        return BlockScope::Message;
    }
    BlockScope::Ip
}

/// A temporary reply that means "slow down" for the whole site, and how long to back off.
/// Plain greylisting (451 4.7.1 without rate words) is not a throttle.
pub fn throttle(r: &Reply) -> Option<Duration> {
    if !(400..500).contains(&r.code) {
        return None;
    }
    let t = r.text.to_ascii_lowercase();
    if t.contains("[ts04]") {
        return Some(Duration::from_secs(2 * 3600)); // Yahoo: deferred for reputation, back off hours
    }
    let rate_words = ["rate", "throttl", "too many", "limit", "slow down", "try again later"];
    let enhanced_rate = matches!(r.enhanced.as_deref(), Some("4.7.28" | "4.7.0"));
    (r.code == 421 || enhanced_rate || rate_words.iter().any(|w| t.contains(w))).then_some(Duration::from_secs(30 * 60))
}

/// Delay before the next attempt. `attempts` = attempts made so far (>= 1).
pub fn backoff(lane: Lane, attempts: u32) -> Duration {
    let minutes = match lane {
        Lane::Transactional => *[1, 5, 15, 30, 60].get(attempts.saturating_sub(1) as usize).unwrap_or(&60),
        Lane::Bulk => (15u64 << attempts.saturating_sub(1).min(4)).min(120),
    };
    Duration::from_secs(minutes * 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(line: &str) -> Reply {
        Reply::parse(&[line.to_string()]).unwrap()
    }

    #[test]
    fn parses_multiline_and_enhanced() {
        let rep = Reply::parse(&["250-mx.example".into(), "250 2.0.0 OK".into()]).unwrap();
        assert_eq!(rep.code, 250);
        assert_eq!(rep.enhanced, None, "enhanced code must be on the first token of the text");
        let rep = r("550 5.1.1 The email account that you tried to reach does not exist");
        assert_eq!(rep.enhanced.as_deref(), Some("5.1.1"));
        assert_eq!(r("550 4.1.1 mismatched class").enhanced, None);
        assert!(Reply::parse(&["hello".into()]).is_none());
    }

    #[test]
    fn classifies_enhanced_codes() {
        assert_eq!(classify(&r("250 2.0.0 OK")), Verdict::Delivered);
        assert_eq!(classify(&r("421 4.7.28 rate limited")), Verdict::Retry);
        assert_eq!(classify(&r("451 4.7.1 greylisted")), Verdict::Retry);
        assert_eq!(classify(&r("550 5.1.1 no such user")), Verdict::BadMailbox);
        assert_eq!(classify(&r("556 5.1.10 null MX")), Verdict::BadMailbox);
        assert_eq!(classify(&r("552 5.2.2 mailbox full")), Verdict::MailboxFull);
        assert_eq!(classify(&r("550 5.7.515 Access denied, sending domain does not meet authentication")), Verdict::PolicyBlock);
        assert_eq!(classify(&r("550 5.7.1 user unknown")), Verdict::PolicyBlock, "enhanced code wins over text");
        assert_eq!(classify(&r("554 5.3.4 message too big")), Verdict::OtherPermanent);
    }

    #[test]
    fn classifies_plain_text_replies() {
        assert_eq!(classify(&r("550 Recipient address rejected: User unknown")), Verdict::BadMailbox);
        assert_eq!(classify(&r("554 Message rejected as spam")), Verdict::PolicyBlock);
        assert_eq!(classify(&r("552 Mailbox over quota")), Verdict::MailboxFull);
        assert_eq!(classify(&r("554 Transaction failed")), Verdict::OtherPermanent);
    }

    #[test]
    fn real_provider_replies() {
        // Microsoft 365 unknown recipient (directory-based edge blocking).
        assert_eq!(classify(&r("550 5.4.1 Recipient address rejected: Access denied. AS(201806281)")), Verdict::BadMailbox);
        assert_eq!(classify(&r("550 5.4.1 Relay access denied")), Verdict::OtherPermanent, "5.4.1 alone isn't a dead mailbox");
        // Yahoo, no enhanced code.
        assert_eq!(classify(&r("554 delivery error: dd This user doesn't have a yahoo.com account (x@yahoo.com)")), Verdict::BadMailbox);
    }

    #[test]
    fn scopes_policy_blocks() {
        use BlockScope::*;
        let scope = |line: &str| block_scope(&r(line));
        assert_eq!(scope("550 5.7.26 This mail is unauthenticated, which poses a security risk to the sender and Gmail users"), Sender);
        assert_eq!(scope("550 5.7.509 Access denied, sending domain example.com does not pass DMARC verification"), Sender);
        assert_eq!(scope("550 5.7.1 Our system has detected that this message has a very low reputation of the sending domain"), Sender);
        assert_eq!(scope("550 5.7.1 [1.2.3.4] Our system has detected that this message is likely unsolicited mail"), Message);
        assert_eq!(scope("552 5.7.0 This message was blocked because its content presents a potential security issue"), Message);
        assert_eq!(scope("554 5.7.1 Message rejected: the URL in this message is listed on the Spamhaus DBL"), Message);
        assert_eq!(scope("554 5.7.1 Service unavailable; Client host [1.2.3.4] blocked using zen.spamhaus.org"), Ip);
        assert_eq!(scope("550 5.7.606 Access denied, banned sending IP [1.2.3.4]"), Ip);
        assert_eq!(scope("550 5.7.1 Unfortunately, messages from [1.2.3.4] weren't sent. Part of their network is on our block list (S3150)"), Ip);
        assert_eq!(scope("550 5.7.25 The IP address sending this message does not have a PTR record setup"), Ip);
        assert_eq!(scope("550 5.7.1 The IP you're using to send mail is not authorized to send email directly to our servers"), Ip);
        assert_eq!(scope("554 5.7.9 Message not accepted for policy reasons"), Message);
        assert_eq!(scope("550 5.7.1 Rejected"), Ip, "unknown blocks pause: the safe default");
    }

    #[test]
    fn detects_throttles() {
        assert!(throttle(&r("421 4.7.28 Our system has detected an unusual rate of mail")).is_some());
        assert_eq!(throttle(&r("421 4.7.0 [TS04] Messages from 1.2.3.4 temporarily deferred")), Some(Duration::from_secs(7200)));
        assert!(throttle(&r("451 4.7.1 Greylisted, please retry")).is_none());
        assert!(throttle(&r("452 4.5.3 Too many recipients")).is_some());
        assert!(throttle(&r("550 5.7.1 rate")).is_none(), "permanent replies are not throttles");
    }

    #[test]
    fn backoff_ladders() {
        let m = |d: Duration| d.as_secs() / 60;
        assert_eq!([1, 2, 5, 6, 9].map(|a| m(backoff(Lane::Transactional, a))), [1, 5, 60, 60, 60]);
        assert_eq!([1, 2, 3, 4, 9].map(|a| m(backoff(Lane::Bulk, a))), [15, 30, 60, 120, 120]);
    }
}
