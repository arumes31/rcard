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

//! Go net/http behaviours the parity cases depend on: http.Error, the 404 handler,
//! the security headers and the request log middleware.
use crate::log::{Level, go_duration, log};
use axum::{
    extract::{ConnectInfo, Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use std::{net::SocketAddr, time::Instant};

pub const CSP: &str = "default-src 'self'; script-src 'self' 'unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' data: https:; connect-src 'self'; font-src 'self'; worker-src 'self'; frame-ancestors 'none'; base-uri 'self'; form-action 'self'";

/// Go's http.Error: plain text, nosniff, message plus newline.
pub fn http_error(status: StatusCode, msg: &str) -> Response {
    let mut r = (status, format!("{msg}\n")).into_response();
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    r
}

pub fn not_found() -> Response {
    http_error(StatusCode::NOT_FOUND, "404 page not found")
}

pub fn apply_security_headers(res: &mut Response, https: bool) {
    let h = res.headers_mut();
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(CSP));
    if https {
        h.insert(header::STRICT_TRANSPORT_SECURITY, HeaderValue::from_static("max-age=31536000; includeSubDomains"));
    }
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("strict-origin-when-cross-origin"));
    h.insert("permissions-policy", HeaderValue::from_static("camera=(self), microphone=(), geolocation=()"));
}

pub async fn security_headers(State(app): State<crate::app::App>, req: Request, next: Next) -> Response {
    let peer = req.extensions().get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip().to_string()).unwrap_or_default();
    let trusted_proto = app.proxy.is_trusted_peer(&peer) && req.headers().get("x-forwarded-proto").is_some_and(|v| v == "https");
    let https = app.cfg.secure_cookies || trusted_proto;
    let mut res = next.run(req).await;
    apply_security_headers(&mut res, https);
    res
}

/// LoggingMiddleware plus auth.ProxyMiddleware: Go's proxy layer rewrites r.RemoteAddr
/// in place, so the request log already shows the resolved client address.
pub async fn request_log(axum::extract::State(app): axum::extract::State<crate::app::App>, mut req: Request, next: Next) -> Response {
    let start = Instant::now();
    let method = req.method().to_string();
    let path = req.uri().path().to_string();
    let peer = req.extensions().get::<ConnectInfo<SocketAddr>>().map(|c| c.0).map(|a| (a.ip().to_string(), a.to_string())).unwrap_or_default();
    let ip = app.proxy.resolve(&peer.0, req.headers()).unwrap_or(peer.1);
    req.extensions_mut().insert(crate::auth::ClientAddr(ip.clone()));
    let res = next.run(req).await;
    let status = res.status().as_u16().to_string();
    log(Level::Info, "HTTP Request", &[("method", &method), ("path", &path), ("status", &status), ("duration", &go_duration(start.elapsed())), ("ip", &ip)]);
    res
}

/// Empty 404 bodies from file services become Go's "404 page not found".
pub fn go_404(res: Response) -> Response {
    if res.status() == StatusCode::NOT_FOUND { not_found() } else { res }
}

/// net/http htmlEscape (used by http.Redirect's body).
fn redirect_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&#34;").replace('\'', "&#39;")
}

/// http.Redirect: a short HTML body for GET and HEAD requests.
pub fn redirect(method: &axum::http::Method, to: &str, status: StatusCode) -> Response {
    let mut res = if *method == axum::http::Method::GET || *method == axum::http::Method::HEAD {
        let body = format!("<a href=\"{}\">{}</a>.\n\n", redirect_escape(to), status.canonical_reason().unwrap_or(""));
        let mut r = (status, body).into_response();
        r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
        r
    } else {
        status.into_response()
    };
    res.headers_mut().insert(header::LOCATION, HeaderValue::from_str(to).unwrap_or(HeaderValue::from_static("/")));
    res
}

/// A cookie serialised like Go's http.Cookie.String (attribute order matters to the parity cases).
#[derive(Default)]
pub struct GoCookie<'a> {
    pub name: &'a str,
    pub value: &'a str,
    pub path: Option<&'a str>,
    /// Some(n > 0): Expires + Max-Age=n; Some(<= 0): expired (Expires 1970, Max-Age=0); None: session cookie.
    pub max_age: Option<i64>,
    pub http_only: bool,
    pub secure: bool,
    pub same_site: Option<&'a str>,
}

pub fn set_cookie(headers: &mut axum::http::HeaderMap, c: &GoCookie) {
    let mut s = format!("{}={}", c.name, c.value);
    if let Some(p) = c.path {
        s.push_str(&format!("; Path={p}"));
    }
    match c.max_age {
        Some(n) if n > 0 => {
            let exp = chrono::Utc::now() + chrono::Duration::seconds(n);
            s.push_str(&format!("; Expires={}; Max-Age={n}", exp.format("%a, %d %b %Y %H:%M:%S GMT")));
        }
        Some(_) => s.push_str("; Expires=Thu, 01 Jan 1970 00:00:01 GMT; Max-Age=0"),
        None => {}
    }
    if c.http_only {
        s.push_str("; HttpOnly");
    }
    if c.secure {
        s.push_str("; Secure");
    }
    if let Some(ss) = c.same_site {
        s.push_str(&format!("; SameSite={ss}"));
    }
    if let Ok(v) = HeaderValue::from_str(&s) {
        headers.append(header::SET_COOKIE, v);
    }
}

/// A request cookie value by name (first match, like Go's r.Cookie).
pub fn cookie(headers: &axum::http::HeaderMap, name: &str) -> Option<String> {
    headers.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(';')).find_map(|kv| {
        let (k, v) = kv.trim().split_once('=')?;
        (k == name).then(|| v.trim_matches('"').to_string())
    })
}
