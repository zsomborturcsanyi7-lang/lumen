//! Native bug-report / support ticket system with multi-layer bot & spam filtering.
//! Validates submissions locally (honeypot, dwell time, human typing engagement, math challenge,
//! rate-limit cooldown, duplicate-hash, entropy/link-spam heuristics), saves locally to disk,
//! and prepares a prefilled `mailto:` link for saiter@zefirastudio.com while background SMTP/relay
//! delivery is pending setup.

use std::collections::HashSet;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::json::app_dir;
use crate::net::url_encode;

pub const SUPPORT_EMAIL: &str = "saiter@zefirastudio.com";

pub const CATEGORIES_EN: [&str; 5] = [
    "Crash / Out of Memory",
    "Website Compatibility",
    "UI / Animation",
    "Feature Request",
    "Other",
];

const SPAM_PHRASES: [&str; 12] = [
    "crypto giveaway",
    "bitcoin doubler",
    "buy followers",
    "free followers",
    "casino bonus",
    "online casino",
    "viagra",
    "cialis",
    "earn money fast",
    "work from home $",
    "seo service",
    "backlink package",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RejectReason {
    BotHoneypot,
    TooFast,
    NoHumanTyping,
    RateLimited,
    ChallengeFailed,
    InvalidEmail,
    TooShort,
    TooManyLinks,
    SpamPattern,
    SpamKeyword,
    Duplicate,
}

impl RejectReason {
    pub fn message_en(self) -> &'static str {
        match self {
            Self::BotHoneypot => "Blocked: automated bot trap triggered.",
            Self::TooFast => "Blocked: submitted too quickly — take a few seconds to review.",
            Self::NoHumanTyping => "Blocked: direct keyboard input is required (anti-bot check).",
            Self::RateLimited => "Please wait at least 45 seconds before sending another ticket.",
            Self::ChallengeFailed => "Security check failed: please solve the math sum correctly.",
            Self::InvalidEmail => "Please enter a valid reply email address (or leave blank).",
            Self::TooShort => "Title (4+ chars) and description (12+ chars) are too short.",
            Self::TooManyLinks => "Spam filter: too many links (maximum 2 links allowed).",
            Self::SpamPattern => "Spam filter: repetitive or low-variety gibberish text detected.",
            Self::SpamKeyword => "Spam filter: promotional or spam keywords detected.",
            Self::Duplicate => "This exact report was already submitted.",
        }
    }
}

pub struct TicketInput<'a> {
    pub category: usize,
    pub from_email: &'a str,
    pub title: &'a str,
    pub description: &'a str,
    pub honeypot: &'a str,
    pub challenge_expected: u32,
    pub challenge_answer: &'a str,
    pub elapsed_secs: f32,
    pub keystrokes: u32,
    pub cooldown_secs: f32,
    pub seen_hashes: &'a HashSet<u64>,
}

pub struct TicketForm {
    pub category: usize,
    pub from_email: String,
    pub title: String,
    pub description: String,
    pub math_a: u32,
    pub math_b: u32,
    pub math_answer: String,
    pub honeypot: String,
    pub include_diag: bool,
    pub active_field: usize, // 0=title, 1=description, 2=email, 3=math
    pub opened_at: Instant,
    pub keystrokes: u32,
    pub last_submit: Option<Instant>,
    pub seen_hashes: HashSet<u64>,
    pub status_msg: String,
    pub status_ok: bool,
    pub saved_path: Option<String>,
    pub last_mailto: Option<String>,
    pub last_report_text: Option<String>,
}

impl TicketForm {
    pub fn new() -> Self {
        let (a, b) = next_challenge_pair();
        Self {
            category: 0,
            from_email: String::new(),
            title: String::new(),
            description: String::new(),
            math_a: a,
            math_b: b,
            math_answer: String::new(),
            honeypot: String::new(),
            include_diag: true,
            active_field: 0,
            opened_at: Instant::now(),
            keystrokes: 0,
            last_submit: None,
            seen_hashes: HashSet::new(),
            status_msg: String::new(),
            status_ok: false,
            saved_path: None,
            last_mailto: None,
            last_report_text: None,
        }
    }

    pub fn refresh_challenge(&mut self) {
        let (a, b) = next_challenge_pair();
        self.math_a = a;
        self.math_b = b;
        self.math_answer.clear();
        self.opened_at = Instant::now();
    }
}

fn next_challenge_pair() -> (u32, u32) {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(17);
    let a = 2 + (nanos % 8);
    let b = 2 + ((nanos / 13) % 7);
    (a, b)
}

pub fn payload_hash(title: &str, desc: &str) -> u64 {
    let mut h: u64 = 14695981039346656037;
    for b in title.trim().to_ascii_lowercase().as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(1099511628211);
    }
    h ^= 0xff;
    for b in desc.trim().to_ascii_lowercase().as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(1099511628211);
    }
    h
}

fn count_links(s: &str) -> usize {
    let low = s.to_ascii_lowercase();
    low.matches("http://").count()
        + low.matches("https://").count()
        + low.matches("www.").count()
}

fn max_char_run(s: &str) -> usize {
    let mut best = 0usize;
    let mut cur = 0usize;
    let mut prev: Option<char> = None;
    for ch in s.chars() {
        if prev == Some(ch) && !ch.is_whitespace() {
            cur += 1;
        } else {
            cur = 1;
            prev = Some(ch);
        }
        best = best.max(cur);
    }
    best
}

fn is_low_diversity(s: &str) -> bool {
    let clean: Vec<char> = s
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if clean.len() < 24 {
        return false;
    }
    let uniq: HashSet<char> = clean.iter().copied().collect();
    uniq.len() < 5
}

pub fn validate_ticket(inp: &TicketInput<'_>) -> Result<u64, RejectReason> {
    if inp.category >= CATEGORIES_EN.len() {
        return Err(RejectReason::SpamPattern);
    }
    if !inp.honeypot.trim().is_empty() {
        return Err(RejectReason::BotHoneypot);
    }
    if inp.elapsed_secs < 3.0 {
        return Err(RejectReason::TooFast);
    }
    if inp.keystrokes < 8 {
        return Err(RejectReason::NoHumanTyping);
    }
    if inp.cooldown_secs < 45.0 {
        return Err(RejectReason::RateLimited);
    }
    let parsed_ans = inp.challenge_answer.trim().parse::<u32>().ok();
    if parsed_ans != Some(inp.challenge_expected) {
        return Err(RejectReason::ChallengeFailed);
    }

    let mail = inp.from_email.trim();
    if !mail.is_empty() {
        if mail.contains('\r')
            || mail.contains('\n')
            || !mail.contains('@')
            || !mail.split('@').nth(1).is_some_and(|dom| dom.contains('.'))
        {
            return Err(RejectReason::InvalidEmail);
        }
    }

    let title_chars = inp.title.chars().filter(|c| !c.is_whitespace()).count();
    let desc_chars = inp.description.chars().filter(|c| !c.is_whitespace()).count();
    if title_chars < 4 || desc_chars < 12 {
        return Err(RejectReason::TooShort);
    }

    if count_links(inp.title) + count_links(inp.description) > 2 {
        return Err(RejectReason::TooManyLinks);
    }
    if max_char_run(inp.title) >= 8
        || max_char_run(inp.description) >= 10
        || is_low_diversity(inp.description)
    {
        return Err(RejectReason::SpamPattern);
    }

    let combined = format!("{} {}", inp.title, inp.description).to_ascii_lowercase();
    if SPAM_PHRASES.iter().any(|p| combined.contains(p)) {
        return Err(RejectReason::SpamKeyword);
    }

    let h = payload_hash(inp.title, inp.description);
    if inp.seen_hashes.contains(&h) {
        return Err(RejectReason::Duplicate);
    }
    Ok(h)
}

pub fn format_ticket_report(
    category_label: &str,
    from_email: &str,
    title: &str,
    description: &str,
    diagnostics: Option<&str>,
) -> String {
    let mut out = format!(
        "To: {SUPPORT_EMAIL}\nCategory: {category_label}\nFrom: {}\nSubject: {title}\n\n{description}\n",
        if from_email.trim().is_empty() {
            "(anonymous)"
        } else {
            from_email.trim()
        }
    );
    if let Some(diag) = diagnostics {
        out.push_str("\n--- Safe Diagnostics ---\n");
        out.push_str(diag);
        out.push('\n');
    }
    out
}

pub fn build_mailto_uri(category_label: &str, title: &str, report_body: &str) -> String {
    let subj = format!("[Lumen Ticket][{category_label}] {title}");
    format!(
        "mailto:{SUPPORT_EMAIL}?subject={}&body={}",
        url_encode(&subj),
        url_encode(report_body)
    )
}

pub fn save_ticket_locally(report_body: &str) -> Result<String, String> {
    let dir = app_dir().join("tickets");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let path = dir.join(format!("ticket_{ts}.txt"));
    std::fs::write(&path, report_body).map_err(|e| e.to_string())?;
    Ok(path.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_base<'a>(hashes: &'a HashSet<u64>) -> TicketInput<'a> {
        TicketInput {
            category: 0,
            from_email: "user@example.com",
            title: "YouTube crashes on 4K stream",
            description: "After 10 minutes of 4K playback on low RAM mode the tab resets.",
            honeypot: "",
            challenge_expected: 9,
            challenge_answer: "9",
            elapsed_secs: 6.5,
            keystrokes: 35,
            cooldown_secs: 120.0,
            seen_hashes: hashes,
        }
    }

    #[test]
    fn valid_human_ticket_passes() {
        assert_eq!(SUPPORT_EMAIL, "saiter@zefirastudio.com");
        let hashes = HashSet::new();
        let inp = valid_base(&hashes);
        assert!(validate_ticket(&inp).is_ok());
    }

    #[test]
    fn bot_and_spam_vectors_blocked() {
        let mut hashes = HashSet::new();
        let ok_hash = validate_ticket(&valid_base(&hashes)).unwrap();
        hashes.insert(ok_hash);

        let mut hp = valid_base(&hashes);
        hp.honeypot = "http://bot-fill.example";
        assert_eq!(validate_ticket(&hp), Err(RejectReason::BotHoneypot));

        let mut fast = valid_base(&hashes);
        fast.elapsed_secs = 0.8;
        assert_eq!(validate_ticket(&fast), Err(RejectReason::TooFast));

        let mut paste_only = valid_base(&hashes);
        paste_only.keystrokes = 2;
        assert_eq!(validate_ticket(&paste_only), Err(RejectReason::NoHumanTyping));

        let mut bad_math = valid_base(&hashes);
        bad_math.challenge_answer = "11";
        assert_eq!(validate_ticket(&bad_math), Err(RejectReason::ChallengeFailed));

        let mut links = valid_base(&hashes);
        links.description = "Look at https://a.com https://b.com https://c.com right now!";
        assert_eq!(validate_ticket(&links), Err(RejectReason::TooManyLinks));

        let mut rep = valid_base(&hashes);
        rep.description = "aaaaaaaaaaaaaaa broken";
        assert_eq!(validate_ticket(&rep), Err(RejectReason::SpamPattern));

        let mut kw = valid_base(&hashes);
        kw.description = "Best crypto giveaway join today for free tokens!";
        assert_eq!(validate_ticket(&kw), Err(RejectReason::SpamKeyword));

        let mut cool = valid_base(&hashes);
        cool.cooldown_secs = 10.0;
        assert_eq!(validate_ticket(&cool), Err(RejectReason::RateLimited));

        let dup = valid_base(&hashes);
        assert_eq!(validate_ticket(&dup), Err(RejectReason::Duplicate));
    }
}
