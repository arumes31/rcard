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

//! internal/service price code: price API clients (price_api.go), the on-demand
//! resolver (price_service.go), the ECB rate (fx.go), the bulk exports
//! (price_bulk.go) and the marketplace category table (price_categories.go).
//! The "*" chain's TCGplayer and Cardmarket scrapers live in scraper.rs.
use std::{fmt, sync::LazyLock, time::Duration};

pub mod api;
pub mod bulk;
pub mod categories;
pub mod fx;
pub mod scraper;
pub mod service;

pub use api::PriceClient;

/// priceAPIUserAgent.
pub const USER_AGENT: &str = "rcard-price-sync/1.0 (+https://github.com/arumes31/rcard)";

/// Go's error values the callers branch on (errors.Is targets).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// service.ErrNoPrice: the provider answered without a price (a verification).
    NoPrice,
    /// service.ErrPriceSourceBlocked.
    Blocked,
    /// context.Canceled / DeadlineExceeded.
    Cancelled,
    Other,
}

/// An error with Go's message and the sentinel it wraps.
#[derive(Debug, Clone)]
pub struct PriceError {
    pub kind: Kind,
    pub msg: String,
    /// HTTP status of a non-200 price API answer (priceHTTPError).
    pub status: Option<u16>,
}

impl PriceError {
    pub fn new(kind: Kind, msg: impl Into<String>) -> Self {
        PriceError { kind, msg: msg.into(), status: None }
    }
    pub fn other(msg: impl Into<String>) -> Self {
        Self::new(Kind::Other, msg)
    }
    pub fn deadline() -> Self {
        Self::new(Kind::Cancelled, "context deadline exceeded")
    }
    /// fmt.Errorf("prefix: %w", err) keeps the wrapped sentinel.
    pub fn wrap(self, prefix: &str) -> Self {
        PriceError { msg: format!("{prefix}: {}", self.msg), ..self }
    }
}

impl fmt::Display for PriceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.msg)
    }
}

/// errors.Join: messages separated by newlines; the first sentinel that is not Other wins.
pub fn join(errs: &[PriceError]) -> PriceError {
    let kind = errs.iter().map(|e| e.kind).find(|k| *k != Kind::Other).unwrap_or(Kind::Other);
    PriceError::new(kind, errs.iter().map(|e| e.msg.as_str()).collect::<Vec<_>>().join("\n"))
}

/// priceAPIHTTPClient (20 s timeout). Per-request timeouts override it for the bulk exports.
pub static HTTP: LazyLock<reqwest::Client> = LazyLock::new(|| reqwest::Client::builder().timeout(Duration::from_secs(20)).build().expect("http client"));

fn transport_error(e: reqwest::Error) -> PriceError {
    if e.is_timeout() {
        return PriceError::new(Kind::Cancelled, format!("context deadline exceeded: {e}"));
    }
    PriceError::other(e.to_string())
}

/// GET with the price API headers.
pub async fn get(url: &str, timeout: Option<Duration>) -> Result<reqwest::Response, PriceError> {
    let mut req = HTTP.get(url).header("Accept", "application/json").header("User-Agent", USER_AGENT);
    if let Some(t) = timeout {
        req = req.timeout(t);
    }
    crate::catalog::source::send_idempotent(req).await.map_err(transport_error)
}

/// Reads at most `limit` bytes of a body (io.LimitReader).
pub async fn read_limited(mut res: reqwest::Response, limit: usize) -> Result<Vec<u8>, PriceError> {
    let mut body = Vec::new();
    while let Some(chunk) = res.chunk().await.map_err(transport_error)? {
        let room = limit - body.len();
        body.extend_from_slice(&chunk[..chunk.len().min(room)]);
        if body.len() >= limit {
            break;
        }
    }
    Ok(body)
}

/// json.Decoder.Decode: the first JSON value of the body; trailing data is ignored.
pub fn decode_first<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, String> {
    match serde_json::Deserializer::from_slice(body).into_iter::<T>().next() {
        Some(Ok(v)) => Ok(v),
        Some(Err(e)) if e.is_eof() => Err("unexpected EOF".into()),
        Some(Err(e)) => Err(e.to_string()),
        None => Err("EOF".into()),
    }
}

/// fetchPriceJSON: non-200 is "price api <url>: HTTP <code>"; rejects bodies over `max_bytes`.
pub const DEFAULT_MAX_JSON_BYTES: usize = 4 << 20;
const MAX_PRICE: f64 = 99_999_999.99;

pub async fn fetch_json<T: serde::de::DeserializeOwned>(endpoint: &str, timeout: Option<Duration>, max_bytes: usize) -> Result<T, PriceError> {
    let res = get(endpoint, timeout).await?;
    let status = res.status().as_u16();
    if status != 200 {
        let _ = read_limited(res, 4 << 10).await;
        return Err(PriceError { status: Some(status), ..PriceError::other(format!("price api {endpoint}: HTTP {status}")) });
    }
    let body = read_limited(res, max_bytes.saturating_add(1)).await?;
    if body.len() > max_bytes {
        return Err(PriceError::other(format!("price api {endpoint}: response exceeds {max_bytes} bytes")));
    }
    decode_first(&body).map_err(|e| PriceError::other(format!("price api {endpoint}: {e}")))
}

fn is_thousands_sep(s: &str, sep: char) -> bool {
    let parts: Vec<&str> = s.split(sep).collect();
    if parts.len() < 2 {
        return false;
    }
    let first = parts[0].strip_prefix('-').unwrap_or(parts[0]);
    if first.is_empty() || first.len() > 3 || first.starts_with('0') || !first.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    parts[1..].iter().all(|p| p.len() == 3 && p.bytes().all(|b| b.is_ascii_digit()))
}

/// ParsePrice: US ("$1,299.99") and German ("1.299,99 €") notation.
pub fn parse_price(text: &str) -> Result<f64, String> {
    let mut cleaned: String = text.chars().filter(|r| r.is_ascii_digit() || matches!(r, '.' | ',' | '-')).collect();
    if cleaned.is_empty() || cleaned == "-" {
        return Err(format!("no numeric price found in {text:?}"));
    }
    let last_dot = cleaned.rfind('.');
    let last_comma = cleaned.rfind(',');
    let decimals_after = |s: &str, i: usize| s.len() - i - 1;
    match (last_dot, last_comma) {
        (Some(d), Some(c)) => {
            if c > d {
                cleaned = cleaned.replace('.', "").replace(',', ".");
            } else {
                cleaned = cleaned.replace(',', "");
            }
        }
        (None, Some(c)) => {
            cleaned = if decimals_after(&cleaned, c) == 2 {
                cleaned.replace(',', ".")
            } else if is_thousands_sep(&cleaned, ',') {
                cleaned.replace(',', "")
            } else {
                cleaned.replace(',', ".")
            };
        }
        (Some(_), None) => {
            if is_thousands_sep(&cleaned, '.') {
                cleaned = cleaned.replace('.', "");
            }
        }
        (None, None) => {}
    }
    let v = go_parse_float(&cleaned).ok_or_else(|| format!("strconv.ParseFloat: parsing {cleaned:?}: invalid syntax"))?;
    if !v.is_finite() || v.abs() > MAX_PRICE {
        return Err(format!("price out of range in {text:?}"));
    }
    Ok(v)
}

/// strconv.ParseFloat for the digit/dot/minus strings ParsePrice produces.
fn go_parse_float(s: &str) -> Option<f64> {
    // Rust accepts "1." and ".5" like Go; it rejects "-" and "--1" like Go.
    s.parse::<f64>().ok()
}

/// parseOptionalPrice: parses JSON numeric strings directly so "1.234" stays 1.234.
pub fn parse_optional_price(raw: Option<&str>) -> f64 {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else { return 0.0 };
    match s.parse::<f64>() {
        Ok(v) if valid_price(v) => v,
        _ => 0.0,
    }
}

/// firstVariantPrice: the first usable plain price ("normal"), else the first variant field.
pub fn first_variant_price(plain: &[Option<&str>], variants: &[(Option<&str>, &'static str)]) -> (f64, &'static str) {
    for raw in plain {
        let v = parse_optional_price(*raw);
        if v > 0.0 {
            return (v, "normal");
        }
    }
    for (raw, variant) in variants {
        let v = parse_optional_price(*raw);
        if v > 0.0 {
            return (v, variant);
        }
    }
    (0.0, "")
}

/// firstPositivePrice.
pub fn first_positive_price(candidates: &[Option<&str>]) -> f64 {
    first_variant_price(candidates, &[]).0
}

/// models.NormalizeGame.
pub use crate::scan::scope::normalize_game;

/// url.QueryEscape.
pub fn query_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b' ' => out.push('+'),
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// encoding/json string encoding (HTML-safe, \u00XX controls, \u2028/\u2029).
pub fn go_json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '<' | '>' | '&' | '\u{2028}' | '\u{2029}' => out.push_str(&format!("\\u{:04x}", c as u32)),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// encoding/json float64 encoding: shortest digits, exponent outside [1e-6, 1e21).
pub use crate::scan::go_json_float;

/// decimal.NewFromFloat: the float's shortest decimal representation (0 for NaN/Inf).
pub fn dec(f: f64) -> rust_decimal::Decimal {
    use std::str::FromStr;
    if !f.is_finite() {
        return rust_decimal::Decimal::ZERO;
    }
    rust_decimal::Decimal::from_str(&format!("{f}")).or_else(|_| rust_decimal::Decimal::from_scientific(&format!("{f:e}"))).unwrap_or_default()
}

/// Price decimal rounded to 2 places (half away from zero).
pub fn dec_price(f: f64) -> rust_decimal::Decimal {
    dec(f).round_dp_with_strategy(2, rust_decimal::RoundingStrategy::MidpointAwayFromZero)
}

/// validPrice.
pub fn valid_price(v: f64) -> bool {
    v > 0.0 && v.is_finite() && v <= MAX_PRICE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_price_accepts_us_and_german_notation() {
        for (input, want) in [("$1,299.99", 1299.99), ("$219.14", 219.14), ("1.299,99 €", 1299.99), ("0,30 €", 0.3), ("2,55 €", 2.55), ("1,234", 1234.0), ("1.234", 1234.0), ("17.97", 17.97)] {
            assert_eq!(parse_price(input).unwrap(), want, "{input}");
        }
        assert!(parse_price("not a price").is_err());
    }

    #[test]
    fn first_positive_price_prefers_the_plain_price() {
        assert_eq!(first_positive_price(&[Some("1.50"), Some("9.00"), Some("4.00")]), 1.5);
        assert_eq!(first_positive_price(&[Some(""), None, Some("4.00")]), 4.0);
        assert_eq!(first_positive_price(&[Some(""), None]), 0.0);
    }

    #[test]
    fn first_variant_price_names_the_printing() {
        assert_eq!(first_variant_price(&[Some("2.00")], &[]), (2.0, "normal"));
        assert_eq!(first_variant_price(&[Some("")], &[(Some("9.00"), "foil"), (Some("4.00"), "etched")]), (9.0, "foil"));
        assert_eq!(first_variant_price(&[], &[(Some("4.00"), "etched")]), (4.0, "etched"));
        assert_eq!(first_variant_price(&[], &[]), (0.0, ""));
    }

    #[test]
    fn go_encodings() {
        assert_eq!(go_json_float(12.0), "12");
        assert_eq!(go_json_float(0.3), "0.3");
        assert_eq!(go_json_float(1e21), "1e+21");
        assert_eq!(go_json_float(1e-7), "1e-7");
        assert_eq!(go_json_str("a<b>&\"\u{1}\n"), "\"a\\u003cb\\u003e\\u0026\\\"\\u0001\\n\"");
        assert_eq!(query_escape("Charizard ex/~*"), "Charizard+ex%2F~%2A");
        assert_eq!(dec(0.1).to_string(), "0.1");
        assert_eq!(dec_price(1.005).to_string(), "1.01");
        assert_eq!(dec(0.912345).to_string(), "0.912345");
        assert!(valid_price(MAX_PRICE));
        assert!(!valid_price(MAX_PRICE + 0.01));
        assert_eq!(normalize_game(" Pokémon "), "pokemon");
        assert_eq!(normalize_game("Yu-Gi-Oh!"), "yugioh");
    }
}
