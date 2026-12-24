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

//! Re-signs the recorded harness cookies with the current time so `rust/harness/replay.sh`
//! keeps working after the CSRF cookie's 12 h lifetime. Payloads stay byte-identical, so the
//! recorded CSRF tokens and sessions remain valid; only the securecookie timestamp and MAC change.
//!
//! Usage: harness_cookies <SESSION_KEY> <case .toml file>...   (rewrites the files in place)

#[path = "../securecookie.rs"]
#[allow(dead_code)]
mod securecookie;

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

/// Same derivation as `csrf::derive_key` (the CSRF cookie key).
fn derive_key(master: &str, purpose: &str) -> Vec<u8> {
    let mut m = Hmac::<Sha256>::new_from_slice(master.as_bytes()).expect("hmac key");
    m.update(purpose.as_bytes());
    m.finalize().into_bytes().to_vec()
}

/// Rewrites every `<name>=<cookie>` whose value verifies under `key`; anything else is left alone.
fn refresh(text: &str, name: &str, key: &[u8], now: i64) -> (String, usize) {
    let needle = format!("{name}=");
    let (mut out, mut rest, mut n) = (String::with_capacity(text.len()), text, 0);
    while let Some(i) = rest.find(&needle) {
        let start = i + needle.len();
        out.push_str(&rest[..start]);
        let len = rest[start..].find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '=')).unwrap_or(rest.len() - start);
        let value = &rest[start..start + len];
        match securecookie::decode(key, name, value, now, i64::MAX / 2) {
            Some(payload) => {
                out.push_str(&securecookie::encode(key, name, &payload, now));
                n += 1;
            }
            None => out.push_str(value),
        }
        rest = &rest[start + len..];
    }
    out.push_str(rest);
    (out, n)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some((session_key, files)) = args.split_first() else {
        eprintln!("usage: harness_cookies <SESSION_KEY> <file>...");
        std::process::exit(2);
    };
    let now = securecookie::now();
    let csrf_key = derive_key(session_key, "rcard:csrf:auth");
    let mut total = 0;
    for f in files {
        let text = std::fs::read_to_string(f).unwrap_or_else(|e| panic!("{f}: {e}"));
        let (text, a) = refresh(&text, "session", session_key.as_bytes(), now);
        let (text, b) = refresh(&text, "_gorilla_csrf", &csrf_key, now);
        if a + b > 0 {
            std::fs::write(f, text).unwrap_or_else(|e| panic!("{f}: {e}"));
            total += a + b;
        }
    }
    if total == 0 && !files.is_empty() {
        // Wrong key or no cookies: fail here instead of as CSRF/session errors deep in the replay.
        eprintln!("harness_cookies: no cookie verified under the given SESSION_KEY");
        std::process::exit(1);
    }
    println!("harness_cookies: re-signed {total} cookies");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn re_signs_expired_cookies_and_keeps_payload() {
        let key = b"k".to_vec();
        let old = securecookie::encode(&key, "session", b"payload", 1_000);
        let text = format!("Cookie: session={old}; other=x\nsession=not-a-cookie");
        let (out, n) = refresh(&text, "session", &key, 10_000_000);
        assert_eq!(n, 1);
        let fresh = out.strip_prefix("Cookie: session=").unwrap().split(';').next().unwrap();
        assert_eq!(securecookie::decode(&key, "session", fresh, 10_000_000, 60).as_deref(), Some(&b"payload"[..]));
        assert!(out.ends_with("; other=x\nsession=not-a-cookie"));
    }
}
