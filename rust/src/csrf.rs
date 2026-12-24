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

//! gorilla/csrf v1.7.3 behind Go's http.CrossOriginProtection, as wired in
//! cmd/rcard/main.go (newCSRFMiddleware). Cookie, field and header names are the
//! ones the unchanged templates and JS send.
use crate::{securecookie, web::{http_error, set_cookie, GoCookie}};
use axum::{
    body::{Body, Bytes},
    extract::{Request, State},
    http::{HeaderValue, Method, StatusCode, header},
    middleware::Next,
    response::Response,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use subtle::ConstantTimeEq;

const COOKIE: &str = "_gorilla_csrf";
pub const FIELD: &str = "gorilla.csrf.Token";
const HEADER: &str = "x-csrf-token";
const MAX_AGE: i64 = 3600 * 12;
const TOKEN_LEN: usize = 32;

#[derive(Clone)]
pub struct Csrf {
    key: Vec<u8>,
    secure: bool,
    body_limit: usize,
}

/// Masked token for templates (`{{ .CSRFToken }}`), stored in request extensions.
#[derive(Clone)]
pub struct Token(pub String);

/// HMAC-SHA256(master, purpose), as cmd/rcard deriveKey.
pub fn derive_key(master: &str, purpose: &str) -> Vec<u8> {
    let mut m = Hmac::<Sha256>::new_from_slice(master.as_bytes()).expect("hmac key");
    m.update(purpose.as_bytes());
    m.finalize().into_bytes().to_vec()
}

impl Csrf {
    pub fn new(session_key: &str, secure: bool, body_limit: usize) -> Self {
        Csrf { key: derive_key(session_key, "rcard:csrf:auth"), secure, body_limit }
    }

    pub fn with_limit(&self, body_limit: usize) -> Self {
        Csrf { key: self.key.clone(), secure: self.secure, body_limit }
    }

    fn real_token(&self, req: &Request) -> Option<Vec<u8>> {
        let cookie = crate::web::cookie(req.headers(), COOKIE)?;
        let json = securecookie::decode(&self.key, COOKIE, &cookie, securecookie::now(), MAX_AGE)?;
        let b64: String = serde_json::from_slice(&json).ok()?;
        STANDARD.decode(b64).ok().filter(|t| t.len() == TOKEN_LEN)
    }
}

pub fn mask(real: &[u8]) -> String {
    let otp: [u8; TOKEN_LEN] = rand::random();
    let masked: Vec<u8> = real.iter().zip(otp.iter()).map(|(a, b)| a ^ b).collect();
    STANDARD.encode([masked.as_slice(), &otp].concat())
}

fn unmask(issued: &[u8]) -> Option<Vec<u8>> {
    if issued.len() != TOKEN_LEN * 2 {
        return None;
    }
    let (masked, otp) = issued.split_at(TOKEN_LEN);
    Some(masked.iter().zip(otp).map(|(a, b)| a ^ b).collect())
}

/// Go's CrossOriginProtection.Check.
fn cross_origin_error(req: &Request) -> Option<&'static str> {
    if matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS) {
        return None;
    }
    match req.headers().get("sec-fetch-site").and_then(|v| v.to_str().ok()).unwrap_or("") {
        "" => {}
        "same-origin" | "none" => return None,
        _ => return Some("cross-origin request detected from Sec-Fetch-Site header"),
    }
    let origin = req.headers().get(header::ORIGIN).and_then(|v| v.to_str().ok()).unwrap_or("");
    if origin.is_empty() {
        return None;
    }
    let host = req.headers().get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
    match url::Url::parse(origin) {
        Ok(u) if host_port(&u) == host => None,
        _ => Some("cross-origin request detected, and/or browser is out of date: Sec-Fetch-Site is missing, and Origin does not match Host"),
    }
}

fn host_port(u: &url::Url) -> String {
    match (u.host_str(), u.port()) {
        (Some(h), Some(p)) => format!("{h}:{p}"),
        (Some(h), None) => h.to_string(),
        _ => String::new(),
    }
}

/// The issued token from the header, the url-encoded form or the multipart form.
async fn issued_token(req_headers: &axum::http::HeaderMap, body: &Bytes) -> Option<String> {
    if let Some(v) = req_headers.get(HEADER).and_then(|v| v.to_str().ok()).filter(|v| !v.is_empty()) {
        return Some(v.to_string());
    }
    let ct = req_headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
    if ct.starts_with("application/x-www-form-urlencoded") {
        return url::form_urlencoded::parse(body).find(|(k, _)| k == FIELD).map(|(_, v)| v.into_owned()).filter(|v| !v.is_empty());
    }
    if ct.starts_with("multipart/form-data") {
        let boundary = multer::parse_boundary(ct).ok()?;
        let stream = futures_util::stream::once({
            let b = body.clone();
            async move { Ok::<_, std::io::Error>(b) }
        });
        let mut mp = multer::Multipart::new(stream, boundary);
        while let Ok(Some(field)) = mp.next_field().await {
            if field.name() == Some(FIELD) && field.file_name().is_none() {
                return field.text().await.ok().filter(|v| !v.is_empty());
            }
        }
    }
    None
}

fn forbidden(reason: &str) -> Response {
    http_error(StatusCode::FORBIDDEN, &format!("Forbidden - {reason}"))
}

pub async fn protect(State(c): State<Csrf>, req: Request, next: Next) -> Response {
    if let Some(e) = cross_origin_error(&req) {
        return http_error(StatusCode::FORBIDDEN, e);
    }
    let (real, new_cookie) = match c.real_token(&req) {
        Some(t) => (t, None),
        None => {
            let t: [u8; TOKEN_LEN] = rand::random();
            let json = serde_json::to_vec(&STANDARD.encode(t)).unwrap();
            let mut json = json;
            json.push(b'\n'); // gorilla's JSON encoder ends the value with a newline
            let value = securecookie::encode(&c.key, COOKIE, &json, securecookie::now());
            (t.to_vec(), Some(value))
        }
    };
    // gorilla/csrf sets its cookie before the handler runs, so it comes first.
    let finish = |mut res: Response, new_cookie: Option<String>| {
        if let Some(v) = new_cookie {
            let later: Vec<HeaderValue> = res.headers().get_all(header::SET_COOKIE).iter().cloned().collect();
            res.headers_mut().remove(header::SET_COOKIE);
            set_cookie(res.headers_mut(), &GoCookie { name: COOKIE, value: &v, path: Some("/"), max_age: Some(MAX_AGE), http_only: true, secure: c.secure, same_site: Some("Lax") });
            for h in later {
                res.headers_mut().append(header::SET_COOKIE, h);
            }
        }
        res
    };
    let (mut parts, body) = req.into_parts();
    parts.extensions.insert(Token(mask(&real)));
    let safe = matches!(parts.method, Method::GET | Method::HEAD | Method::OPTIONS | Method::TRACE);
    let body = if safe {
        body
    } else {
        let origin = parts.headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        let host = parts.headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        let scheme = if c.secure { "https" } else { "http" };
        if !origin.is_empty() {
            let ok = url::Url::parse(&origin).is_ok_and(|u| u.scheme() == scheme && host_port(&u) == host);
            if !ok {
                return finish(forbidden("origin invalid"), new_cookie);
            }
        } else if c.secure {
            let referer = parts.headers.get(header::REFERER).and_then(|v| v.to_str().ok()).unwrap_or("");
            if referer.is_empty() {
                return finish(forbidden("referer not supplied"), new_cookie);
            }
            match url::Url::parse(referer) {
                Ok(u) if u.scheme() == "http" => return finish(forbidden("referer invalid"), new_cookie),
                Ok(u) if !host_port(&u).is_empty() && host_port(&u) != host => return finish(forbidden("referer invalid"), new_cookie),
                Ok(_) => {}
                // A relative Referer parses in Go and carries no host to compare.
                Err(url::ParseError::RelativeUrlWithoutBase) => {}
                Err(_) => return finish(forbidden("referer not supplied"), new_cookie),
            }
        }
        let bytes = match tokio::time::timeout(std::time::Duration::from_secs(30), axum::body::to_bytes(body, c.body_limit)).await {
            Ok(Ok(b)) => b,
            Ok(Err(_)) => return finish(http_error(StatusCode::PAYLOAD_TOO_LARGE, "http: request body too large"), new_cookie),
            Err(_) => return finish(http_error(StatusCode::REQUEST_TIMEOUT, "Request timeout"), new_cookie),
        };
        match issued_token(&parts.headers, &bytes).await {
            None => return finish(forbidden("CSRF token not found in request"), new_cookie),
            Some(issued) => {
                let ok = STANDARD.decode(issued.as_bytes()).ok().and_then(|d| unmask(&d)).is_some_and(|t| t.len() == real.len() && bool::from(t.ct_eq(&real)));
                if !ok {
                    return finish(forbidden("CSRF token invalid"), new_cookie);
                }
            }
        }
        Body::from(bytes)
    };
    let mut res = next.run(Request::from_parts(parts, body)).await;
    res.headers_mut().append(header::VARY, HeaderValue::from_static("Cookie"));
    finish(res, new_cookie)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_go_minted_csrf_cookie_and_token() {
        let creds = include_str!("../harness/creds.env");
        let get = |k: &str| creds.lines().find_map(|l| l.strip_prefix(&format!("{k}="))).unwrap().trim().to_string();
        let key = derive_key("harness-session-key-harness-session-key-0001", "rcard:csrf:auth");
        // The minted cookie may be older than 12 h, so check the MAC with max_age disabled.
        let json = securecookie::decode(&key, COOKIE, &get("CSRF_COOKIE"), securecookie::now(), 0).expect("go cookie");
        let real = STANDARD.decode(serde_json::from_slice::<String>(&json).unwrap()).unwrap();
        let issued = STANDARD.decode(get("CSRF_TOKEN")).unwrap();
        assert_eq!(unmask(&issued).unwrap(), real);
        assert_eq!(unmask(&STANDARD.decode(mask(&real)).unwrap()).unwrap(), real);
    }

    async fn post(c: &Csrf, headers: &[(&str, &str)]) -> (u16, String) {
        use tower::ServiceExt;
        let app = axum::Router::new()
            .route("/x", axum::routing::post(|| async { "ok" }))
            .layer(axum::middleware::from_fn_with_state(c.clone(), protect));
        let mut req = axum::http::Request::post("/x").header("host", "rcard.example");
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let res = app.oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
        let status = res.status().as_u16();
        let body = axum::body::to_bytes(res.into_body(), 1 << 16).await.unwrap();
        (status, String::from_utf8_lossy(&body).trim_end().to_string())
    }

    /// gorilla/csrf v1.7.3 ServeHTTP under csrf.Secure(true), the production setting.
    #[tokio::test]
    async fn secure_mode_origin_and_referer_rules() {
        let c = Csrf::new("k", true, 1 << 20);
        let cases: &[(&[(&str, &str)], &str)] = &[
            (&[], "Forbidden - referer not supplied"),
            (&[("referer", "http://rcard.example/")], "Forbidden - referer invalid"),
            (&[("referer", "https://evil.example/")], "Forbidden - referer invalid"),
            (&[("referer", "https://rcard.example/")], "Forbidden - CSRF token not found in request"),
            (&[("referer", "/relative")], "Forbidden - CSRF token not found in request"),
            (&[("origin", "http://rcard.example")], "Forbidden - origin invalid"),
            (&[("origin", "https://rcard.example")], "Forbidden - CSRF token not found in request"),
            (&[("origin", "https://evil.example")], "cross-origin request detected, and/or browser is out of date: Sec-Fetch-Site is missing, and Origin does not match Host"),
            (&[("sec-fetch-site", "cross-site")], "cross-origin request detected from Sec-Fetch-Site header"),
            (&[("referer", "https://rcard.example/"), ("x-csrf-token", "bm9wZQ==")], "Forbidden - CSRF token invalid"),
        ];
        for (headers, want) in cases {
            assert_eq!(post(&c, headers).await, (403, want.to_string()), "{headers:?}");
        }
    }

    #[test]
    fn with_limit_preserves_key_and_overrides_body_limit() {
        let base = Csrf::new("secret-key", true, 1024);
        let custom = base.with_limit(4096);
        assert_eq!(custom.key, base.key);
        assert!(custom.secure);
        assert_eq!(custom.body_limit, 4096);
    }
}
