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

//! gorilla/securecookie value framing shared by the session and CSRF cookies:
//! base64url(date "|" base64url(payload) "|" HMAC-SHA256(hash_key, name|date|payload_b64)).
use base64::{Engine, engine::general_purpose::URL_SAFE as B64};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

fn mac(key: &[u8], name: &str, date: &str, value: &str) -> HmacSha256 {
    let mut m = HmacSha256::new_from_slice(key).expect("hmac key");
    m.update(format!("{name}|{date}|{value}").as_bytes());
    m
}

pub fn encode(key: &[u8], name: &str, payload: &[u8], now: i64) -> String {
    let value = B64.encode(payload);
    let date = now.to_string();
    let sum = mac(key, name, &date, &value).finalize().into_bytes();
    let mut out = format!("{date}|{value}|").into_bytes();
    out.extend_from_slice(&sum);
    B64.encode(out)
}

/// The payload of a cookie whose MAC verifies and that is not older than max_age.
pub fn decode(key: &[u8], name: &str, cookie: &str, now: i64, max_age: i64) -> Option<Vec<u8>> {
    let raw = B64.decode(cookie).ok()?;
    let mut parts = raw.splitn(3, |b| *b == b'|');
    let (date, value, sum) = (parts.next()?, parts.next()?, parts.next()?);
    let (date, value) = (std::str::from_utf8(date).ok()?, std::str::from_utf8(value).ok()?);
    mac(key, name, date, value).verify_slice(sum).ok()?;
    if max_age != 0 && date.parse::<i64>().ok()? < now - max_age {
        return None;
    }
    B64.decode(value).ok()
}

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}
