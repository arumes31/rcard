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

//! Reads and writes the Go app's gorilla/securecookie "session" cookie byte for byte,
//! so a deploy of the Rust build keeps every user logged in.
//!
//! Cookie = base64url(date "|" base64url(iv ‖ AES-256-CTR(gob)) "|" HMAC-SHA256(hash_key, name|date|value)).
//! The gob payload is the map[interface{}]interface{} {"user_id": string, "session_version": int64}.
use aes::Aes256;
use ctr::cipher::{KeyIvInit, StreamCipher};
use hmac::{Hmac, Mac};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;
type Aes256Ctr = ctr::Ctr128BE<Aes256>;

pub const COOKIE_NAME: &str = "session";
/// gorilla/sessions default codec max age (30 days).
const MAX_AGE_SECS: i64 = 86400 * 30;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Session {
    pub user_id: String,
    pub version: i64,
}

#[derive(Clone)]
pub struct Codec {
    hash_key: Vec<u8>,
    enc_key: [u8; 32],
}

impl Codec {
    pub fn new(master_key: &str) -> Self {
        let mut mac = HmacSha256::new_from_slice(master_key.as_bytes()).unwrap();
        // Keep the historic label: changing it would log every user out.
        mac.update(b"pokget:session:aes256");
        Codec { hash_key: master_key.as_bytes().to_vec(), enc_key: mac.finalize().into_bytes().into() }
    }

    pub fn encode(&self, s: &Session, now: i64) -> String {
        let mut buf = gob_encode(s);
        let iv: [u8; 16] = rand::random();
        Aes256Ctr::new(&self.enc_key.into(), &iv.into()).apply_keystream(&mut buf);
        crate::securecookie::encode(&self.hash_key, COOKIE_NAME, &[iv.as_slice(), &buf].concat(), now)
    }

    /// None for forged, expired or undecodable cookies (treated as logged out).
    pub fn decode(&self, cookie: &str, now: i64) -> Option<Session> {
        let mut buf = crate::securecookie::decode(&self.hash_key, COOKIE_NAME, cookie, now, MAX_AGE_SECS)?;
        if buf.len() < 16 {
            return None;
        }
        let (iv, ct) = buf.split_at_mut(16);
        Aes256Ctr::new(&self.enc_key.into(), (&*iv).into()).apply_keystream(ct);
        gob_decode(ct)
    }
}

// --- minimal gob codec for map[interface{}]interface{} with string / int64 values ---

/// Type definition message Go's encoder emits for map[interface{}]interface{} (type id 64).
const MAP_TYPE_DEF: [u8; 14] = [0x0d, 0x7f, 0x04, 0x01, 0x02, 0xff, 0x80, 0x00, 0x01, 0x10, 0x01, 0x10, 0x00, 0x00];

fn put_uint(out: &mut Vec<u8>, v: u64) {
    if v < 128 {
        out.push(v as u8);
    } else {
        let bytes = v.to_be_bytes();
        let skip = bytes.iter().take_while(|b| **b == 0).count();
        out.push((256 - (8 - skip)) as u8);
        out.extend_from_slice(&bytes[skip..]);
    }
}

fn put_int(out: &mut Vec<u8>, v: i64) {
    put_uint(out, if v < 0 { (!(v as u64) << 1) | 1 } else { (v as u64) << 1 });
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    put_uint(out, s.len() as u64);
    out.extend_from_slice(s.as_bytes());
}

enum Val<'a> {
    Str(&'a str),
    Int(i64),
}

fn put_iface(out: &mut Vec<u8>, v: Val) {
    let mut body = vec![0u8]; // singleton field delta
    let (name, type_id) = match v {
        Val::Str(s) => {
            put_str(&mut body, s);
            ("string", 6)
        }
        Val::Int(i) => {
            put_int(&mut body, i);
            ("int64", 2)
        }
    };
    put_str(out, name);
    put_int(out, type_id);
    put_uint(out, body.len() as u64);
    out.extend_from_slice(&body);
}

fn gob_encode(s: &Session) -> Vec<u8> {
    let mut msg = Vec::new();
    put_int(&mut msg, 64); // type id of the map
    msg.push(0); // singleton delta
    put_uint(&mut msg, 2);
    put_iface(&mut msg, Val::Str("user_id"));
    put_iface(&mut msg, Val::Str(&s.user_id));
    put_iface(&mut msg, Val::Str("session_version"));
    put_iface(&mut msg, Val::Int(s.version));
    let mut out = MAP_TYPE_DEF.to_vec();
    put_uint(&mut out, msg.len() as u64);
    out.extend(msg);
    out
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn byte(&mut self) -> Option<u8> {
        let (b, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(*b)
    }
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if n > self.0.len() {
            return None;
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Some(a)
    }
    fn uint(&mut self) -> Option<u64> {
        let b = self.byte()?;
        if b < 128 {
            return Some(b as u64);
        }
        let n = 256 - b as usize;
        if n > 8 {
            return None;
        }
        Some(self.take(n)?.iter().fold(0u64, |acc, x| (acc << 8) | *x as u64))
    }
    fn int(&mut self) -> Option<i64> {
        let u = self.uint()?;
        Some(if u & 1 == 1 { !(u >> 1) as i64 } else { (u >> 1) as i64 })
    }
    fn str(&mut self) -> Option<&'a str> {
        let n = self.uint()? as usize;
        std::str::from_utf8(self.take(n)?).ok()
    }
    fn iface(&mut self) -> Option<Val<'a>> {
        let name = self.str()?;
        let _type_id = self.int()?;
        let n = self.uint()? as usize;
        let mut body = Reader(self.take(n)?);
        if body.byte()? != 0 {
            return None;
        }
        match name {
            "string" => Some(Val::Str(body.str()?)),
            "int64" | "int" | "int32" => Some(Val::Int(body.int()?)),
            _ => None,
        }
    }
}

fn gob_decode(buf: &[u8]) -> Option<Session> {
    let mut r = Reader(buf.strip_prefix(&MAP_TYPE_DEF[..])?);
    let len = r.uint()? as usize;
    let mut m = Reader(r.take(len)?);
    if m.int()? != 64 || m.byte()? != 0 {
        return None;
    }
    let (mut user_id, mut version) = (None, None);
    for _ in 0..m.uint()? {
        let Val::Str(key) = m.iface()? else { return None };
        match (key, m.iface()?) {
            ("user_id", Val::Str(v)) => user_id = Some(v.to_string()),
            ("session_version", Val::Int(v)) => version = Some(v),
            _ => {}
        }
    }
    Some(Session { user_id: user_id.filter(|u| !u.is_empty())?, version: version? })
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine, engine::general_purpose::URL_SAFE as B64};

    const KEY: &str = "0123456789abcdef0123456789abcdef-test-key";
    const UID: &str = "3f1c2b9e-1111-4222-8333-444455556666";

    fn golden() -> Vec<(i64, String)> {
        include_str!("../testdata/session_cookies.txt")
            .lines()
            .filter_map(|l| l.split_once(' '))
            .filter_map(|(v, c)| Some((v.parse().ok()?, c.trim().to_string())))
            .collect()
    }

    #[test]
    fn reads_cookies_issued_by_the_go_app() {
        let codec = Codec::new(KEY);
        let g = golden();
        assert_eq!(g.len(), 3);
        for (v, cookie) in g {
            let now = 1_797_642_482 + 60;
            assert_eq!(codec.decode(&cookie, now), Some(Session { user_id: UID.into(), version: v }));
            assert_eq!(codec.decode(&cookie, now + MAX_AGE_SECS + 120), None, "expired");
            assert_eq!(Codec::new("another-key-another-key-another-key").decode(&cookie, now), None, "wrong key");
        }
    }

    #[test]
    fn gob_bytes_match_go_encoder() {
        // From Go's encoding/gob for the same map (user_id first, as Go emitted).
        let want = "0d7f040102ff80000110011000006bff80000206737472696e670c090007757365725f696406737472696e670c26002433663163326239652d313131312d343232322d383333332d34343434353535353636363606737472696e670c11000f73657373696f6e5f76657273696f6e05696e743634040400fe0258";
        let got: String = gob_encode(&Session { user_id: UID.into(), version: 300 }).iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(got, want);
        for v in [0, 7, 300, -1, i64::MAX, i64::MIN] {
            assert_eq!(gob_decode(&gob_encode(&Session { user_id: UID.into(), version: v })), Some(Session { user_id: UID.into(), version: v }));
        }
    }

    #[test]
    fn round_trip_and_tamper() {
        let c = Codec::new(KEY);
        let s = Session { user_id: UID.into(), version: 9 };
        let cookie = c.encode(&s, 1_800_000_000);
        assert_eq!(c.decode(&cookie, 1_800_000_000), Some(s));
        let mut raw = B64.decode(&cookie).unwrap();
        let last = raw.len() - 1;
        raw[last] ^= 1;
        assert_eq!(c.decode(&B64.encode(raw), 1_800_000_000), None);
        assert_eq!(c.decode("garbage", 0), None);
    }
}

#[cfg(test)]
#[test]
#[ignore = "prints a cookie for the Go cross-check in rust/harness/mint"]
fn print_rust_cookie() {
    let c = Codec::new("0123456789abcdef0123456789abcdef-test-key");
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    println!("RUSTCOOKIE {}", c.encode(&Session { user_id: "3f1c2b9e-1111-4222-8333-444455556666".into(), version: 300 }, now));
}
