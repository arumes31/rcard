// Copyright (c) 2026 arumes31
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in
// all copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.

//! internal/service matching_text.go, matching_printed_numbers.go, matching_set_total.go
//! and the collector-number helpers of detection_claude.go.
use crate::models::Card;
use std::collections::HashMap;
use unicode_general_category::{GeneralCategory as G, get_general_category};
use unicode_normalization::UnicodeNormalization;
use unicode_script::{Script, UnicodeScript};

/// strings.ToLower: simple per-rune case mapping (no SpecialCasing).
pub fn go_lower(s: &str) -> String {
    s.chars().map(|c| if c == '\u{130}' { 'i' } else { c.to_lowercase().next().unwrap_or(c) }).collect()
}

fn is_mn(c: char) -> bool {
    get_general_category(c) == G::NonspacingMark
}

fn is_letter(c: char) -> bool {
    matches!(get_general_category(c), G::UppercaseLetter | G::LowercaseLetter | G::TitlecaseLetter | G::ModifierLetter | G::OtherLetter)
}

fn is_number(c: char) -> bool {
    matches!(get_general_category(c), G::DecimalNumber | G::LetterNumber | G::OtherNumber)
}

/// normalizeMatchText.
pub fn normalize_match_text(value: &str) -> String {
    let value: String = go_lower(value.trim()).nfkd().collect();
    let mut b = String::with_capacity(value.len());
    let mut space_pending = false;
    let mut previous_letter: Option<char> = None;
    for r in value.chars() {
        if is_mn(r) {
            if previous_letter.is_some_and(|p| p.script() == Script::Latin) {
                continue;
            }
            if !b.is_empty() {
                b.push(r);
            }
            continue;
        }
        if is_letter(r) || is_number(r) {
            if space_pending && !b.is_empty() {
                b.push(' ');
            }
            b.push(r);
            space_pending = false;
            previous_letter = if is_letter(r) { Some(r) } else { None };
            continue;
        }
        space_pending = !b.is_empty();
        previous_letter = None;
    }
    b.nfc().collect()
}

/// foldVoicing.
pub fn fold_voicing(normalized: &str) -> String {
    if normalized.is_empty() {
        return String::new();
    }
    let mut changed = false;
    let b: String = normalized
        .nfd()
        .filter(|r| {
            let mn = is_mn(*r);
            changed |= mn;
            !mn
        })
        .collect();
    if !changed { normalized.to_string() } else { b.nfc().collect() }
}

pub fn ascii_digits(v: &str) -> bool {
    !v.is_empty() && v.bytes().all(|c| c.is_ascii_digit())
}

/// strconv.Atoi on ASCII digits (rejects overflow like Go).
fn atoi(s: &str) -> Option<i64> {
    s.parse::<i64>().ok()
}

/// collectorNumberParts.
pub fn collector_number_parts(value: &str) -> Option<(String, i64)> {
    let value = go_lower(value.trim());
    let b = value.as_bytes();
    let mut i = 0;
    while i < b.len() && b[i].is_ascii_lowercase() {
        i += 1;
    }
    if i > 3 || !ascii_digits(&value[i..]) {
        return None;
    }
    atoi(&value[i..]).map(|n| (value[..i].to_string(), n))
}

/// collectorNumberKey.
pub fn collector_number_key(value: &str) -> String {
    collector_number_parts(value).map(|(p, n)| format!("{p}{n}")).unwrap_or_default()
}

/// collectorBracketPattern `\[[^\]]*\]` removed.
fn strip_brackets(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(open) = rest.find('[') {
        match rest[open + 1..].find(']') {
            Some(close) => {
                out.push_str(&rest[..open]);
                rest = &rest[open + 1 + close + 1..];
            }
            None => break,
        }
    }
    out.push_str(rest);
    out
}

/// normalizeCollectorNum.
pub fn normalize_collector_num(s: &str) -> String {
    let s = strip_brackets(&go_lower(s.trim()));
    s.replace([' ', '#'], "").replace("no.", "")
}

/// extractNumerator.
pub fn extract_numerator(s: &str) -> String {
    match s.find('/') {
        Some(i) => s[..i].trim().to_string(),
        None => s.to_string(),
    }
}

/// collectorVariantSuffixPattern `^([a-z]{0,3})([0-9]{1,4})[a-z]$`.
fn variant_suffix_match(v: &str) -> Option<(&str, &str)> {
    let b = v.as_bytes();
    if b.len() < 2 || !b[b.len() - 1].is_ascii_lowercase() {
        return None;
    }
    let body = &v[..v.len() - 1];
    let letters = body.bytes().take_while(|c| c.is_ascii_lowercase()).count();
    let digits = &body[letters..];
    if letters > 3 || digits.is_empty() || digits.len() > 4 || !ascii_digits(digits) {
        return None;
    }
    Some((&body[..letters], digits))
}

/// collectorVariantMarkerPattern `([0-9])([a-z])(\[|/|$)` replaced by "$1$3".
fn strip_variant_markers(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if i + 1 < b.len() && b[i].is_ascii_digit() && b[i + 1].is_ascii_lowercase() && (i + 2 == b.len() || b[i + 2] == b'[' || b[i + 2] == b'/') {
            out.push(b[i]);
            if i + 2 < b.len() {
                out.push(b[i + 2]);
            }
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_default()
}

/// collectorVariantBase.
pub fn collector_variant_base(value: &str) -> String {
    let t = go_lower(value.trim());
    let t = t.strip_suffix('+').unwrap_or(&t);
    collector_canonical_key(&strip_variant_markers(t))
}

/// hasCollectorVariantSuffix.
pub fn has_collector_variant_suffix(value: &str) -> bool {
    let t = go_lower(value.trim());
    if t.is_empty() {
        return false;
    }
    if t.ends_with('+') {
        return true;
    }
    let last = *t.as_bytes().last().unwrap();
    if last >= 0x80 || last == b'*' {
        return true;
    }
    collector_variant_base(value) != collector_canonical_key(value)
}

pub fn digits_only(v: &str) -> String {
    v.chars().filter(|c| c.is_ascii_digit()).collect()
}

pub fn has_letter(v: &str) -> bool {
    v.chars().any(|c| c.is_ascii_alphabetic())
}

/// collectorCanonicalKey.
pub fn collector_canonical_key(value: &str) -> String {
    let v = strip_brackets(&go_lower(value.trim()));
    let v = v.strip_prefix('#').unwrap_or(&v).replace("no.", "");
    // collectorSeparatorPattern `[^a-z0-9]+` -> "-".
    let mut sep = String::with_capacity(v.len());
    let mut in_sep = false;
    for c in v.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            sep.push(c);
            in_sep = false;
        } else if !in_sep {
            sep.push('-');
            in_sep = true;
        }
    }
    let v = sep.trim_matches('-');
    if v.is_empty() {
        return String::new();
    }
    let mut parts: Vec<String> = v.split('-').map(str::to_string).collect();
    let last = parts.last().unwrap().clone();
    let digit_start = last.len() - last.bytes().rev().take_while(|c| c.is_ascii_digit()).count();
    if digit_start < last.len()
        && let Some(n) = atoi(&last[digit_start..])
    {
        *parts.last_mut().unwrap() = format!("{}{n}", &last[..digit_start]);
    }
    parts.join("-")
}

/// collectorLetteredKey.
pub fn collector_lettered_key(value: &str) -> String {
    let v = go_lower(value.trim());
    if !collector_number_key(&v).is_empty() || variant_suffix_match(&v).is_none() {
        return String::new();
    }
    format!("{}{}", collector_base_key(&v), &v[v.len() - 1..])
}

/// collectorBaseKey.
pub fn collector_base_key(value: &str) -> String {
    let k = collector_number_key(value);
    if !k.is_empty() {
        return k;
    }
    let v = go_lower(value.trim());
    match variant_suffix_match(&v) {
        Some((prefix, digits)) => atoi(digits).map(|n| format!("{prefix}{n}")).unwrap_or_default(),
        None => String::new(),
    }
}

/// isBasePrinting: altArtSourceIDPattern `(?i)_[pr][0-9]+$` does not match.
pub fn is_base_printing(card: &Card) -> bool {
    let id = &card.source_card_id;
    if id.is_empty() {
        return true;
    }
    let digits = id.bytes().rev().take_while(|c| c.is_ascii_digit()).count();
    let head = &id.as_bytes()[..id.len() - digits];
    let alt = digits > 0 && head.len() >= 2 && matches!(head[head.len() - 1], b'p' | b'P' | b'r' | b'R') && head[head.len() - 2] == b'_';
    !alt
}

pub fn set_identity(card: &Card) -> String {
    let code = normalize_match_text(&card.set_code);
    if !code.is_empty() { code } else { normalize_match_text(&card.set) }
}

pub fn logical_card_key(card: &Card) -> String {
    format!("{}\0{}\0{}\0{}", normalize_match_text(&card.name), normalize_collector_num(&card.collector_number), set_identity(card), normalize_match_text(&card.language))
}

pub fn same_product(a: &Card, b: &Card) -> bool {
    let (ac, bc) = (normalize_match_text(&a.set_code), normalize_match_text(&b.set_code));
    if !ac.is_empty() && !bc.is_empty() {
        return ac == bc;
    }
    let a_set = normalize_match_text(&a.set);
    !a_set.is_empty() && a_set == normalize_match_text(&b.set)
}

pub fn compact_match_text(v: &str) -> String {
    v.replace(' ', "")
}

// ---------- set totals ----------

/// printedSetTotal.
pub fn printed_set_total(collector: &str) -> Option<i64> {
    let i = collector.find('/')?;
    let (prefix, total) = collector_number_parts(&normalize_collector_num(&collector[i + 1..]))?;
    if !prefix.is_empty() || total < 10 {
        return None;
    }
    Some(total)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Verdict {
    Unknown,
    Consistent,
    Inconsistent,
}

#[derive(Clone, Copy)]
struct Entry {
    index: usize,
    total: i64,
}

#[derive(Default)]
pub struct SetTotalIndex {
    by_code: HashMap<String, Entry>,
    by_name: HashMap<String, Entry>,
    by_name_no_code: HashMap<String, Entry>,
}

impl SetTotalIndex {
    pub fn add(&mut self, index: usize, code: &str, name: &str, total: i64) {
        if total <= 0 {
            return;
        }
        let e = Entry { index, total };
        if !code.is_empty() && !self.by_code.contains_key(code) {
            self.by_code.insert(code.to_string(), e);
        }
        if !name.is_empty() {
            if !self.by_name.contains_key(name) {
                self.by_name.insert(name.to_string(), e);
            }
            if code.is_empty() && !self.by_name_no_code.contains_key(name) {
                self.by_name_no_code.insert(name.to_string(), e);
            }
        }
    }

    pub fn evidence(&self, product: &Card, total: i64) -> Verdict {
        let code = normalize_match_text(&product.set_code);
        let name = normalize_match_text(&product.set);
        let mut entry = None;
        if !code.is_empty() {
            entry = self.by_code.get(&code).copied();
            if !name.is_empty()
                && let Some(by_name) = self.by_name_no_code.get(&name)
                && entry.is_none_or(|e| by_name.index < e.index)
            {
                entry = Some(*by_name);
            }
        } else if !name.is_empty() {
            entry = self.by_name.get(&name).copied();
        }
        match entry {
            None => Verdict::Unknown,
            Some(e) if e.total == total => Verdict::Consistent,
            Some(_) => Verdict::Inconsistent,
        }
    }
}

/// setTotalWinner. A nil index (Go's nil *setTotalIndex) never decides.
pub fn set_total_winner(totals: Option<&SetTotalIndex>, products: &[Card], total: i64) -> Option<Card> {
    let totals = totals?;
    let mut winner: Option<Card> = None;
    let mut seen = std::collections::HashSet::new();
    for p in products {
        let id = set_identity(p);
        if id.is_empty() {
            return None;
        }
        if !seen.insert(id) {
            continue;
        }
        match totals.evidence(p, total) {
            Verdict::Consistent => {
                if winner.is_some() {
                    return None;
                }
                winner = Some(p.clone());
            }
            Verdict::Inconsistent => {}
            Verdict::Unknown => return None,
        }
    }
    if seen.len() > 1 { winner } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_match_text_table() {
        for (input, want) in [
            ("  Pokémon ", "pokemon"),
            ("Glurak-EX", "glurak ex"),
            ("ピジョットex", "ピジョットex"),
            ("かがやくヒスイ オオニューラ", "かがやくヒスイ オオニューラ"),
            ("Rocket's  Mewtwo", "rocket s mewtwo"),
            ("", ""),
        ] {
            assert_eq!(normalize_match_text(input), want, "{input}");
        }
        assert_eq!(fold_voicing(&normalize_match_text("ピジョット")), fold_voicing(&normalize_match_text("ビジョット")));
        assert_ne!(normalize_match_text("ピジョット"), normalize_match_text("ビジョット"));
    }

    #[test]
    fn collector_keys() {
        assert_eq!(collector_canonical_key("TAEV-EN027"), "taev-en27");
        assert_eq!(collector_canonical_key("TAEV EN27"), "taev-en27");
        assert_eq!(collector_canonical_key("taev_en027"), "taev-en27");
        assert_eq!(collector_canonical_key("WXDi-P12-013[EN]"), "wxdi-p12-13");
        assert_eq!(normalize_collector_num(" #No.25 / 102 "), "25/102");
        assert_eq!(collector_number_key("007"), "7");
        assert_eq!(collector_number_key("swsh020"), "");
        assert_eq!(collector_number_key("svp020"), "svp20");
        assert_eq!(collector_number_key("abcd1"), "");
        assert_eq!(collector_base_key("254p"), "254");
        assert_eq!(collector_lettered_key("026a"), "26a");
        assert!(has_collector_variant_suffix("202s"));
        assert!(has_collector_variant_suffix("ESD01-015+"));
        assert!(has_collector_variant_suffix("9★"));
        assert!(!has_collector_variant_suffix("008"));
        assert_eq!(collector_variant_base("026a/221"), "026-221");
        assert_eq!(printed_set_total("005/189"), Some(189));
        assert_eq!(printed_set_total("5/9"), None);
        assert!(!is_base_printing(&Card { source_card_id: "OP01-001_p1".into(), ..Default::default() }));
        assert!(is_base_printing(&Card { source_card_id: "OP01-001".into(), ..Default::default() }));
    }
}
