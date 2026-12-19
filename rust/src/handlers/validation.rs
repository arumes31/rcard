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

//! internal/handlers validation.go: text limits, price parsing, missing-row errors.
#![allow(dead_code)]

/// PostgreSQL DECIMAL(12,2) can store at most ten integer digits.
pub const MAX_STORED_PRICE: f64 = 9_999_999_999.99;
pub const MAX_NOTES_RUNES: usize = 2000;
pub const MAX_GRADE_RUNES: usize = 32;
pub const MAX_BINDER_NAME_RUNES: usize = 100;
pub const MAX_BINDER_DESCRIPTION_RUNES: usize = 1000;
pub const MAX_ERROR_TYPE_RUNES: usize = 64;
pub const MAX_ERROR_DESCRIPTION_RUNES: usize = 2000;

/// textTooLong: the client message for the first (name, value, limit) over its rune limit.
pub fn text_too_long(fields: &[(&str, &str, usize)]) -> Option<String> {
    fields.iter().find(|(_, v, l)| v.chars().count() > *l).map(|(n, _, l)| format!("{n} must be at most {l} characters"))
}

/// isMissingRow: no row, or a malformed UUID (22P02) that can never match.
pub fn is_missing_row(e: &sqlx::Error) -> bool {
    match e {
        sqlx::Error::RowNotFound => true,
        sqlx::Error::Database(d) => d.code().as_deref() == Some("22P02"),
        _ => false,
    }
}

/// parseFiniteFloat. shortcut: Rust's float parser rejects Go's hex floats ("0x1p3"); nobody types those.
pub fn parse_finite_float(raw: &str, min: f64, max: f64) -> Result<f64, String> {
    let v: f64 = raw.parse().map_err(|e| format!("parse number: {e}"))?;
    if !v.is_finite() || v < min || v > max {
        return Err(format!("number must be finite and between {min} and {max}"));
    }
    Ok(v)
}

pub fn parse_optional_price(raw: &str) -> Result<Option<f64>, String> {
    if raw.is_empty() {
        return Ok(None);
    }
    parse_finite_float(raw, 0.0, MAX_STORED_PRICE).map(Some)
}

/// A float64 the way encoding/json writes it (12 not 12.0).
pub fn go_json_f64(v: f64) -> serde_json::Value {
    if v.fract() == 0.0 && v.abs() < 1e15 { serde_json::json!(v as i64) } else { serde_json::json!(v) }
}

/// json.Encoder string output: HTML-safe escapes Go applies on top of standard JSON.
pub fn go_json_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_default().replace('<', "\\u003c").replace('>', "\\u003e").replace('&', "\\u0026").replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finite_float() {
        for (v, bad) in [("12.34", false), ("-1", true), ("10000000000", true), ("NaN", true), ("+Inf", true), ("-Inf", true), ("", true), ("abc", true)] {
            assert_eq!(parse_finite_float(v, 0.0, MAX_STORED_PRICE).is_err(), bad, "{v}");
        }
        assert_eq!(parse_optional_price("").unwrap(), None);
        assert_eq!(parse_optional_price("1.5").unwrap(), Some(1.5));
    }

    #[test]
    fn text_limits() {
        assert_eq!(text_too_long(&[("notes", "ab", 2)]), None);
        assert_eq!(text_too_long(&[("notes", "äöü", 2), ("grade", "xxxxx", 1)]).unwrap(), "notes must be at most 2 characters");
        assert_eq!(text_too_long(&[("notes", "ok", 2), ("grade", "xx", 1)]).unwrap(), "grade must be at most 1 characters");
    }

    #[test]
    fn go_json() {
        assert_eq!(go_json_str("a<b>&\u{2028}"), r#""a\u003cb\u003e\u0026\u2028""#);
        assert_eq!(go_json_f64(12.0).to_string(), "12");
        assert_eq!(go_json_f64(12.34).to_string(), "12.34");
    }
}
