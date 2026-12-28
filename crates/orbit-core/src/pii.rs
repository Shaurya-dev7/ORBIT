//! Pure, zero-I/O Bidirectional PII Privacy Engine & Streaming Lookback Filter (`orbit-core`).
//!
//! Detects Luhn-validated credit cards, Verhoeff-validated Indian Aadhaar, Indian PAN,
//! US SSN, Email, Phone, IPv4, and mod-97-validated IBAN with strict boundary checks
//! and zero false positives on ordinary prose/IDs.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::context_builder::sha256_hex;
use crate::error::CoreError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PiiEntityKind {
    CreditCard,
    Email,
    UsSsn,
    IndianPan,
    IndianAadhaar,
    Phone,
    Ipv4,
    Iban,
}

impl PiiEntityKind {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::CreditCard => "CREDIT_CARD",
            Self::Email => "EMAIL",
            Self::UsSsn => "US_SSN",
            Self::IndianPan => "IN_PAN",
            Self::IndianAadhaar => "IN_AADHAAR",
            Self::Phone => "PHONE",
            Self::Ipv4 => "IPV4",
            Self::Iban => "IBAN",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PiiAction {
    #[default]
    Mask,
    Hash,
    Tokenize,
    Refuse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PiiRegionPreset {
    #[default]
    Gdpr,
    Hipaa,
    Dpdp,
    Ccpa,
    Custom,
}

impl PiiRegionPreset {
    #[must_use]
    pub fn default_entities(self) -> Vec<PiiEntityKind> {
        match self {
            Self::Gdpr => vec![
                PiiEntityKind::Email,
                PiiEntityKind::Phone,
                PiiEntityKind::CreditCard,
                PiiEntityKind::Iban,
                PiiEntityKind::Ipv4,
            ],
            Self::Hipaa | Self::Ccpa => vec![
                PiiEntityKind::UsSsn,
                PiiEntityKind::Email,
                PiiEntityKind::Phone,
                PiiEntityKind::CreditCard,
                PiiEntityKind::Ipv4,
            ],
            Self::Dpdp => vec![
                PiiEntityKind::IndianPan,
                PiiEntityKind::IndianAadhaar,
                PiiEntityKind::Email,
                PiiEntityKind::Phone,
                PiiEntityKind::CreditCard,
            ],
            Self::Custom => vec![
                PiiEntityKind::CreditCard,
                PiiEntityKind::Email,
                PiiEntityKind::UsSsn,
                PiiEntityKind::IndianPan,
                PiiEntityKind::IndianAadhaar,
                PiiEntityKind::Phone,
                PiiEntityKind::Ipv4,
                PiiEntityKind::Iban,
            ],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PiiPolicyConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub preset: PiiRegionPreset,
    #[serde(default)]
    pub action: PiiAction,
    #[serde(default)]
    pub enabled_entities: Vec<PiiEntityKind>,
    #[serde(default = "default_true")]
    pub scan_outbound: bool,
    #[serde(default = "default_true")]
    pub scan_inbound: bool,
}

const fn default_true() -> bool {
    true
}

impl Default for PiiPolicyConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            preset: PiiRegionPreset::Gdpr,
            action: PiiAction::Mask,
            enabled_entities: Vec::new(),
            scan_outbound: true,
            scan_inbound: true,
        }
    }
}

impl PiiPolicyConfig {
    #[must_use]
    pub fn active_entities(&self) -> Vec<PiiEntityKind> {
        if !self.enabled_entities.is_empty() {
            self.enabled_entities.clone()
        } else {
            self.preset.default_entities()
        }
    }
}

/// Deterministic per-session reversible PII token vault.
#[derive(Debug, Clone, Default)]
pub struct PiiTokenVault {
    raw_to_token: BTreeMap<String, String>,
    token_to_raw: BTreeMap<String, String>,
    next_seq: usize,
}

impl PiiTokenVault {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn tokenize(&mut self, kind: PiiEntityKind, raw: &str) -> String {
        if let Some(tok) = self.raw_to_token.get(raw) {
            return tok.clone();
        }
        self.next_seq += 1;
        let tok = format!("[PII_TOKEN_{}_{}]", kind.label(), self.next_seq);
        self.raw_to_token.insert(raw.to_string(), tok.clone());
        self.token_to_raw.insert(tok.clone(), raw.to_string());
        tok
    }

    #[must_use]
    pub fn detokenize_text(&self, text: &str) -> String {
        if self.token_to_raw.is_empty() || !text.contains("[PII_TOKEN_") {
            return text.to_string();
        }
        // Single-pass scan prevents double-expansion if a raw value contains a token literal.
        let max_tok_len = self.token_to_raw.keys().map(String::len).max().unwrap_or(0);
        let mut out = String::with_capacity(text.len());
        let mut cursor = 0usize;
        while let Some(rel) = text[cursor..].find("[PII_TOKEN_") {
            let start = cursor + rel;
            out.push_str(&text[cursor..start]);
            let search_end = start.saturating_add(max_tok_len).min(text.len());
            if let Some(end_rel) = text[start..search_end].find(']') {
                let end = start + end_rel + 1;
                let tok = &text[start..end];
                if let Some(raw) = self.token_to_raw.get(tok) {
                    out.push_str(raw);
                    cursor = end;
                    continue;
                }
            }
            out.push_str("[PII_TOKEN_");
            cursor = start + "[PII_TOKEN_".len();
        }
        out.push_str(&text[cursor..]);
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PiiTransformResult {
    pub transformed_text: String,
    pub redactions_by_entity: BTreeMap<PiiEntityKind, usize>,
    pub total_redactions: usize,
}

/// Luhn checksum validation for 13–19 digit payment card numbers.
#[must_use]
pub fn is_valid_luhn(digits: &str) -> bool {
    if !(13..=19).contains(&digits.len())
        || !digits.bytes().all(|b| b.is_ascii_digit())
        || digits.bytes().all(|b| b == b'0')
    {
        return false;
    }
    let mut sum = 0u32;
    let mut double = false;
    for b in digits.bytes().rev() {
        let mut d = u32::from(b - b'0');
        if double {
            d *= 2;
            if d > 9 {
                d -= 9;
            }
        }
        sum += d;
        double = !double;
    }
    sum.is_multiple_of(10)
}

/// Verhoeff checksum validation for 12-digit Indian Aadhaar numbers.
#[must_use]
pub fn is_valid_verhoeff(digits: &str) -> bool {
    const D: [[u8; 10]; 10] = [
        [0, 1, 2, 3, 4, 5, 6, 7, 8, 9],
        [1, 2, 3, 4, 0, 6, 7, 8, 9, 5],
        [2, 3, 4, 0, 1, 7, 8, 9, 5, 6],
        [3, 4, 0, 1, 2, 8, 9, 5, 6, 7],
        [4, 0, 1, 2, 3, 9, 5, 6, 7, 8],
        [5, 9, 8, 7, 6, 0, 4, 3, 2, 1],
        [6, 5, 9, 8, 7, 1, 0, 4, 3, 2],
        [7, 6, 5, 9, 8, 2, 1, 0, 4, 3],
        [8, 7, 6, 5, 9, 3, 2, 1, 0, 4],
        [9, 8, 7, 6, 5, 4, 3, 2, 1, 0],
    ];
    const P: [[u8; 10]; 8] = [
        [0, 1, 2, 3, 4, 5, 6, 7, 8, 9],
        [1, 5, 7, 6, 2, 8, 3, 0, 9, 4],
        [5, 8, 0, 3, 7, 9, 6, 1, 4, 2],
        [8, 9, 1, 6, 0, 4, 3, 5, 2, 7],
        [9, 4, 5, 3, 1, 2, 6, 8, 7, 0],
        [4, 2, 8, 6, 5, 7, 3, 9, 0, 1],
        [2, 7, 9, 3, 8, 0, 6, 4, 1, 5],
        [7, 0, 4, 6, 9, 1, 3, 2, 5, 8],
    ];
    if digits.len() != 12 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    if digits.starts_with('0') || digits.starts_with('1') {
        return false;
    }
    let mut c = 0usize;
    for (i, b) in digits.bytes().rev().enumerate() {
        let digit = (b - b'0') as usize;
        c = D[c][P[i % 8][digit] as usize] as usize;
    }
    c == 0
}

/// ISO-13616 mod-97 validation for IBANs.
#[must_use]
pub fn is_valid_iban(raw: &str) -> bool {
    let clean: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if !(15..=34).contains(&clean.len()) {
        return false;
    }
    let b = clean.as_bytes();
    if !b[0].is_ascii_alphabetic()
        || !b[1].is_ascii_alphabetic()
        || !b[2].is_ascii_digit()
        || !b[3].is_ascii_digit()
    {
        return false;
    }
    let rearranged = format!("{}{}", &clean[4..], &clean[..4]);
    let mut rem = 0u32;
    for ch in rearranged.bytes() {
        if ch.is_ascii_digit() {
            rem = (rem * 10 + u32::from(ch - b'0')) % 97;
        } else if ch.is_ascii_uppercase() {
            let val = u32::from(ch - b'A') + 10;
            rem = (rem * 100 + val) % 97;
        } else {
            return false;
        }
    }
    rem == 1
}

#[derive(Debug, Clone)]
struct PiiMatch {
    start: usize,
    end: usize,
    kind: PiiEntityKind,
}

fn is_word_boundary_left(bytes: &[u8], idx: usize) -> bool {
    idx == 0 || !bytes[idx - 1].is_ascii_alphanumeric()
}

fn is_word_boundary_right(bytes: &[u8], idx: usize) -> bool {
    idx >= bytes.len() || !bytes[idx].is_ascii_alphanumeric()
}

fn detect_pii_matches(text: &str, active: &[PiiEntityKind]) -> Vec<PiiMatch> {
    let mut matches = Vec::new();
    let bytes = text.as_bytes();
    let has = |k: PiiEntityKind| active.contains(&k);

    // 1. Emails
    if has(PiiEntityKind::Email) {
        for (at_idx, _) in text.match_indices('@') {
            if at_idx == 0 || at_idx + 1 >= bytes.len() {
                continue;
            }
            let mut l = at_idx;
            while l > 0 && is_email_local_char(bytes[l - 1]) {
                l -= 1;
            }
            let mut r = at_idx + 1;
            while r < bytes.len() && is_email_domain_char(bytes[r]) {
                r += 1;
            }
            while r > at_idx + 1 && bytes[r - 1] == b'.' {
                r -= 1;
            }
            let domain = &text[at_idx + 1..r];
            if l < at_idx
                && domain.contains('.')
                && !domain.starts_with('.')
                && !domain.ends_with('.')
                && domain.rsplit('.').next().is_some_and(|tld| {
                    tld.len() >= 2 && tld.bytes().all(|c| c.is_ascii_alphabetic())
                })
            {
                matches.push(PiiMatch {
                    start: l,
                    end: r,
                    kind: PiiEntityKind::Email,
                });
            }
        }
    }

    // 2. US SSN (XXX-XX-XXXX)
    if has(PiiEntityKind::UsSsn) && bytes.len() >= 11 {
        let mut i = 0;
        while i + 11 <= bytes.len() {
            if is_word_boundary_left(bytes, i)
                && is_word_boundary_right(bytes, i + 11)
                && bytes[i + 3] == b'-'
                && bytes[i + 6] == b'-'
                && bytes[i..i + 3].iter().all(u8::is_ascii_digit)
                && bytes[i + 4..i + 6].iter().all(u8::is_ascii_digit)
                && bytes[i + 7..i + 11].iter().all(u8::is_ascii_digit)
            {
                let area = &text[i..i + 3];
                let grp = &text[i + 4..i + 6];
                let ser = &text[i + 7..i + 11];
                if area != "000"
                    && area != "666"
                    && !area.starts_with('9')
                    && grp != "00"
                    && ser != "0000"
                {
                    matches.push(PiiMatch {
                        start: i,
                        end: i + 11,
                        kind: PiiEntityKind::UsSsn,
                    });
                    i += 11;
                    continue;
                }
            }
            i += 1;
        }
    }

    // 3. Indian PAN (AAAAA9999A; 4th char must be a valid ITD entity-type code)
    if has(PiiEntityKind::IndianPan) && bytes.len() >= 10 {
        let mut i = 0;
        while i + 10 <= bytes.len() {
            if is_word_boundary_left(bytes, i)
                && is_word_boundary_right(bytes, i + 10)
                && bytes[i..i + 5].iter().all(u8::is_ascii_uppercase)
                && matches!(
                    bytes[i + 3],
                    b'A' | b'B' | b'C' | b'F' | b'G' | b'H' | b'L' | b'J' | b'P' | b'T'
                )
                && bytes[i + 5..i + 9].iter().all(u8::is_ascii_digit)
                && bytes[i + 9].is_ascii_uppercase()
            {
                matches.push(PiiMatch {
                    start: i,
                    end: i + 10,
                    kind: PiiEntityKind::IndianPan,
                });
                i += 10;
                continue;
            }
            i += 1;
        }
    }

    // 4. IBAN (backtrack trailing space-separated prose words)
    if has(PiiEntityKind::Iban) && bytes.len() >= 15 {
        let mut i = 0;
        while i + 15 <= bytes.len() {
            if is_word_boundary_left(bytes, i)
                && bytes[i].is_ascii_uppercase()
                && bytes[i + 1].is_ascii_uppercase()
                && bytes[i + 2].is_ascii_digit()
                && bytes[i + 3].is_ascii_digit()
            {
                let mut end = i + 4;
                while end < bytes.len()
                    && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b' ')
                    && end - i <= 42
                {
                    end += 1;
                }
                let mut cand_end = text[i..end].trim_end().len() + i;
                let mut matched_iban = false;
                while cand_end >= i + 15 {
                    if is_word_boundary_right(bytes, cand_end) && is_valid_iban(&text[i..cand_end])
                    {
                        matches.push(PiiMatch {
                            start: i,
                            end: cand_end,
                            kind: PiiEntityKind::Iban,
                        });
                        i = cand_end;
                        matched_iban = true;
                        break;
                    }
                    // Trim back to previous whitespace word boundary
                    match text[i..cand_end].rfind(' ') {
                        Some(sp) if sp >= 15 => {
                            cand_end = text[i..i + sp].trim_end().len() + i;
                        }
                        _ => break,
                    }
                }
                if matched_iban {
                    continue;
                }
            }
            i += 1;
        }
    }

    // 5. Credit Card (Luhn) & Indian Aadhaar (Verhoeff) with prefix checkpoints so trailing
    // prose digits (e.g. "2345 6789 0126 2026") do not mask valid identifiers.
    if has(PiiEntityKind::CreditCard) || has(PiiEntityKind::IndianAadhaar) {
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i].is_ascii_digit() && is_word_boundary_left(bytes, i) {
                let mut end = i;
                let mut digits = String::new();
                let mut checkpoints: Vec<(usize, usize)> = Vec::new();
                while end < bytes.len() && digits.len() <= 20 {
                    if bytes[end].is_ascii_digit() {
                        digits.push(bytes[end] as char);
                        end += 1;
                        if (digits.len() == 12 || (13..=19).contains(&digits.len()))
                            && (is_word_boundary_right(bytes, end) || bytes[end] == b'-')
                        {
                            checkpoints.push((digits.len(), end));
                        }
                    } else if (bytes[end] == b'-' || bytes[end] == b' ')
                        && end + 1 < bytes.len()
                        && bytes[end + 1].is_ascii_digit()
                    {
                        end += 1;
                    } else {
                        break;
                    }
                }
                // Check longest valid Luhn card first, then 12-digit Verhoeff Aadhaar.
                // Exclude numeric UUID tail segments only when preceded by a full 8-4-4-4- prefix.
                let preceded_by_uuid_segment = i >= 24
                    && bytes[i - 1] == b'-'
                    && bytes[i - 5..i - 1].iter().all(u8::is_ascii_hexdigit)
                    && bytes[i - 6] == b'-'
                    && bytes[i - 10..i - 6].iter().all(u8::is_ascii_hexdigit)
                    && bytes[i - 11] == b'-'
                    && bytes[i - 15..i - 11].iter().all(u8::is_ascii_hexdigit)
                    && bytes[i - 16] == b'-'
                    && bytes[i - 24..i - 16].iter().all(u8::is_ascii_hexdigit)
                    && is_word_boundary_left(bytes, i - 24);
                let mut found: Option<(usize, PiiEntityKind)> = None;
                if has(PiiEntityKind::CreditCard) {
                    for &(dlen, cend) in checkpoints.iter().rev() {
                        if (13..=19).contains(&dlen)
                            && is_word_boundary_right(bytes, cend)
                            && is_valid_luhn(&digits[..dlen])
                        {
                            found = Some((cend, PiiEntityKind::CreditCard));
                            break;
                        }
                    }
                }
                if found.is_none() && has(PiiEntityKind::IndianAadhaar) && !preceded_by_uuid_segment
                {
                    for &(dlen, cend) in &checkpoints {
                        if dlen == 12
                            && is_word_boundary_right(bytes, cend)
                            && is_valid_verhoeff(&digits[..12])
                        {
                            found = Some((cend, PiiEntityKind::IndianAadhaar));
                            break;
                        }
                    }
                }
                if let Some((mend, kind)) = found {
                    matches.push(PiiMatch {
                        start: i,
                        end: mend,
                        kind,
                    });
                    i = mend;
                    continue;
                }
                i = end.max(i + 1);
            } else {
                i += 1;
            }
        }
    }

    // 6. IPv4 (exclude semver/version strings like "v1.2.3.4" / "version 1.2.3.4")
    if has(PiiEntityKind::Ipv4) {
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i].is_ascii_digit() && is_word_boundary_left(bytes, i) {
                let mut end = i;
                while end < bytes.len() && (bytes[end].is_ascii_digit() || bytes[end] == b'.') {
                    end += 1;
                }
                let prev_trimmed = text[..i].trim_end();
                let prev_word = prev_trimmed
                    .rsplit(|c: char| c.is_ascii_whitespace())
                    .next()
                    .unwrap_or("");
                let is_version_prefix = (i > 0 && matches!(bytes[i - 1], b'v' | b'V'))
                    || prev_word.eq_ignore_ascii_case("version")
                    || prev_word.eq_ignore_ascii_case("ver");
                if !is_version_prefix && is_word_boundary_right(bytes, end) {
                    let candidate = &text[i..end];
                    let parts: Vec<&str> = candidate.split('.').collect();
                    if parts.len() == 4
                        && parts
                            .iter()
                            .all(|p| !p.is_empty() && p.len() <= 3 && p.parse::<u8>().is_ok())
                    {
                        matches.push(PiiMatch {
                            start: i,
                            end,
                            kind: PiiEntityKind::Ipv4,
                        });
                        i = end;
                        continue;
                    }
                }
                i = end.max(i + 1);
            } else {
                i += 1;
            }
        }
    }

    // 7. Formatted Phone Numbers (e.g. +1-415-555-0199, (415) 555-0199)
    // Skip ISO date-time prefixes like "2026-12-28 14-30".
    if has(PiiEntityKind::Phone) {
        let mut i = 0;
        while i < bytes.len() {
            if (bytes[i] == b'+' || bytes[i] == b'(' || bytes[i].is_ascii_digit())
                && is_word_boundary_left(bytes, i)
            {
                let mut end = i;
                let mut digits = 0usize;
                let mut seps = 0usize;
                while end < bytes.len() && end - i < 20 {
                    let ch = bytes[end];
                    if ch.is_ascii_digit() {
                        digits += 1;
                        end += 1;
                    } else if matches!(ch, b'+' | b'-' | b' ' | b'(' | b')') {
                        if matches!(ch, b'-' | b' ' | b'(' | b')') {
                            seps += 1;
                        }
                        end += 1;
                    } else {
                        break;
                    }
                }
                let trimmed_end = text[i..end]
                    .trim_end_matches(|c: char| !c.is_ascii_digit())
                    .len()
                    + i;
                let cand = &text[i..trimmed_end];
                let looks_like_iso_date = if cand.len() >= 10
                    && cand.as_bytes()[..4].iter().all(u8::is_ascii_digit)
                    && cand.as_bytes().get(4) == Some(&b'-')
                    && cand.as_bytes()[5..7].iter().all(u8::is_ascii_digit)
                    && cand.as_bytes().get(7) == Some(&b'-')
                    && cand.as_bytes()[8..10].iter().all(u8::is_ascii_digit)
                {
                    let month = cand[5..7].parse::<u8>().unwrap_or(0);
                    let day = cand[8..10].parse::<u8>().unwrap_or(0);
                    let valid_boundary = cand
                        .as_bytes()
                        .get(10)
                        .is_none_or(|&b| matches!(b, b'T' | b't' | b' ' | b':'));
                    (1..=12).contains(&month) && (1..=31).contains(&day) && valid_boundary
                } else {
                    false
                };
                if trimmed_end > i
                    && !looks_like_iso_date
                    && (10..=15).contains(&digits)
                    && (seps >= 2 || bytes[i] == b'+')
                    && is_word_boundary_right(bytes, trimmed_end)
                    && !matches.iter().any(|m| i < m.end && trimmed_end > m.start)
                {
                    matches.push(PiiMatch {
                        start: i,
                        end: trimmed_end,
                        kind: PiiEntityKind::Phone,
                    });
                    i = trimmed_end;
                    continue;
                }
                i += 1;
            } else {
                i += 1;
            }
        }
    }

    matches.sort_by_key(|m| (m.start, std::cmp::Reverse(m.end)));
    let mut non_overlapping: Vec<PiiMatch> = Vec::new();
    let mut last_end = 0usize;
    for m in matches {
        if m.start >= last_end {
            last_end = m.end;
            non_overlapping.push(m);
        }
    }
    non_overlapping
}

const fn is_email_local_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'%' | b'+' | b'-')
}

const fn is_email_domain_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-')
}

/// Scans `text` for configured PII entities and applies `config.action`.
pub fn scan_and_transform_text(
    text: &str,
    config: &PiiPolicyConfig,
    mut vault: Option<&mut PiiTokenVault>,
) -> Result<PiiTransformResult, CoreError> {
    if !config.enabled || text.is_empty() {
        return Ok(PiiTransformResult {
            transformed_text: text.to_string(),
            redactions_by_entity: BTreeMap::new(),
            total_redactions: 0,
        });
    }

    let active = config.active_entities();
    let matches = detect_pii_matches(text, &active);
    if matches.is_empty() {
        return Ok(PiiTransformResult {
            transformed_text: text.to_string(),
            redactions_by_entity: BTreeMap::new(),
            total_redactions: 0,
        });
    }

    if config.action == PiiAction::Refuse {
        let mut counts: BTreeMap<PiiEntityKind, usize> = BTreeMap::new();
        for m in &matches {
            *counts.entry(m.kind).or_insert(0) += 1;
        }
        let summary: Vec<String> = counts
            .iter()
            .map(|(k, v)| format!("{}:{v}", k.label()))
            .collect();
        return Err(CoreError::PiiPolicyBlocked {
            reason: format!(
                "PII policy refused payload containing {}",
                summary.join(", ")
            ),
        });
    }

    let mut out = String::with_capacity(text.len());
    let mut redactions_by_entity: BTreeMap<PiiEntityKind, usize> = BTreeMap::new();
    let mut cursor = 0usize;
    let mut local_vault = PiiTokenVault::new();

    for m in matches {
        out.push_str(&text[cursor..m.start]);
        let raw = &text[m.start..m.end];
        *redactions_by_entity.entry(m.kind).or_insert(0) += 1;
        let replacement = match config.action {
            PiiAction::Mask => format!("[REDACTED_{}]", m.kind.label()),
            PiiAction::Hash => {
                let digest = sha256_hex(raw.as_bytes());
                format!("[PII_{}_{}]", m.kind.label(), &digest[..8])
            }
            PiiAction::Tokenize => {
                if let Some(ref mut v) = vault {
                    v.tokenize(m.kind, raw)
                } else {
                    local_vault.tokenize(m.kind, raw)
                }
            }
            PiiAction::Refuse => unreachable!(),
        };
        out.push_str(&replacement);
        cursor = m.end;
    }
    out.push_str(&text[cursor..]);
    let total_redactions = redactions_by_entity.values().sum();

    Ok(PiiTransformResult {
        transformed_text: out,
        redactions_by_entity,
        total_redactions,
    })
}

/// UTF-8-safe streaming lookback buffer holding up to 64 trailing bytes across word boundaries
/// so PII split across consecutive SSE chunks is caught cleanly before flushing.
#[derive(Debug, Default)]
pub struct PiiStreamBuffer {
    tail: String,
    lookback_bytes: usize,
}

impl PiiStreamBuffer {
    #[must_use]
    pub fn new() -> Self {
        Self {
            tail: String::new(),
            lookback_bytes: 64,
        }
    }

    pub fn push_chunk(
        &mut self,
        chunk: &str,
        config: &PiiPolicyConfig,
        vault: Option<&mut PiiTokenVault>,
    ) -> Result<(String, BTreeMap<PiiEntityKind, usize>), CoreError> {
        self.tail.push_str(chunk);
        if !config.enabled {
            let out = std::mem::take(&mut self.tail);
            return Ok((out, BTreeMap::new()));
        }
        if self.tail.len() <= self.lookback_bytes {
            return Ok((String::new(), BTreeMap::new()));
        }

        let target_split = self.tail.len() - self.lookback_bytes;
        let max_idx = self.tail.floor_char_boundary(target_split);
        let bytes = self.tail.as_bytes();
        // Find the rightmost whitespace boundary <= max_idx such that neither the word
        // immediately before it contains a digit nor the character immediately after it
        // is a digit/separator — preventing splits inside space-formatted cards, Aadhaar,
        // IBANs, or phone numbers across arbitrary 1-byte SSE chunks.
        let mut chosen: Option<usize> = None;
        let mut idx = max_idx;
        while idx > 0 {
            if bytes[idx - 1].is_ascii_whitespace() {
                let after_ok = idx >= bytes.len()
                    || (!bytes[idx].is_ascii_digit()
                        && !matches!(bytes[idx], b'+' | b'-' | b'(' | b')'));
                let prev_word_end = self.tail[..idx].trim_end().len();
                let prev_word_start = self.tail[..prev_word_end]
                    .rfind(|c: char| c.is_ascii_whitespace())
                    .map_or(0, |p| p + 1);
                let prev_word = &self.tail[prev_word_start..prev_word_end];
                let prev_has_digit = prev_word.bytes().any(|b| b.is_ascii_digit());
                if after_ok && !prev_has_digit {
                    chosen = Some(idx);
                    break;
                }
            }
            idx -= 1;
        }
        let split_idx = match chosen {
            Some(i) if i > 0 => i,
            _ => {
                // Only force a hard split if buffer grows beyond 256 bytes with no safe boundary.
                if self.tail.len() <= 256 {
                    return Ok((String::new(), BTreeMap::new()));
                }
                // Walk backward from `max_idx` to avoid cutting inside an undetected entity
                // (e.g. an email address, token, or digit sequence spanning `max_idx`).
                let mut fallback = max_idx;
                while fallback > 0 && !bytes[fallback - 1].is_ascii_whitespace() {
                    fallback -= 1;
                }
                if fallback == 0 {
                    // Single unbroken >256-byte token: split at max_idx.
                    max_idx
                } else if self.tail[fallback..].contains('@') {
                    // Keep the whitespace-delimited span containing '@' intact in tail.
                    let mut safe = fallback;
                    while safe > 0 && bytes[safe - 1].is_ascii_whitespace() {
                        safe -= 1;
                    }
                    while safe > 0 && !bytes[safe - 1].is_ascii_whitespace() {
                        safe -= 1;
                    }
                    if safe == 0 {
                        // Emit only pure non-entity prefix before the whitespace if any,
                        // otherwise keep buffering until the token completes.
                        return Ok((String::new(), BTreeMap::new()));
                    }
                    safe
                } else {
                    fallback
                }
            }
        };
        if split_idx == 0 {
            return Ok((String::new(), BTreeMap::new()));
        }
        let head = self.tail[..split_idx].to_string();
        self.tail = self.tail[split_idx..].to_string();
        let res = scan_and_transform_text(&head, config, vault)?;
        Ok((res.transformed_text, res.redactions_by_entity))
    }

    pub fn flush(
        &mut self,
        config: &PiiPolicyConfig,
        vault: Option<&mut PiiTokenVault>,
    ) -> Result<(String, BTreeMap<PiiEntityKind, usize>), CoreError> {
        let rem = std::mem::take(&mut self.tail);
        let res = scan_and_transform_text(&rem, config, vault)?;
        Ok((res.transformed_text, res.redactions_by_entity))
    }
}
