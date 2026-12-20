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

//! internal/handlers. Every handler takes the shared App and the request; helpers
//! here mirror Go's r.FormValue, h.render and http.Redirect.
use crate::{
    app::{App, Inner, html},
    auth::UserId,
    gotmpl::V,
    web::http_error,
};
use axum::{
    body::Bytes,
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header, request::Parts},
    middleware::Next,
    response::{IntoResponse, Response},
};

pub mod auth;
pub mod collection;
pub mod errors;
pub mod pages;
pub mod settings;
pub mod sharing;
pub mod wantlist;
pub mod portfolio;
pub mod synthetic_card;
pub mod validation;
pub mod scan;
pub mod price;

/// Go's rank table (service.Ranks).
pub const RANKS: &[(&str, i64)] = &[
    ("Novice Collector", 0),
    ("Card Scout", 500),
    ("Hobbyist", 1500),
    ("Portfolio Manager", 3500),
    ("Elite Collector", 7500),
    ("Vault Guardian", 15000),
    ("Set Master", 30000),
    ("TCG Legend", 60000),
    ("Prestige Collector", 120000),
    ("Apex Collector", 250000),
];

/// GamificationService.GetProgressToNextRank.
pub fn progress_to_next_rank(xp: i64) -> (i64, i64, f64) {
    let i = RANKS.iter().position(|r| r.1 > xp).unwrap_or(RANKS.len());
    if i >= RANKS.len() {
        return (xp, xp, 100.0);
    }
    let cur = RANKS[i.saturating_sub(1)].1;
    let (rel, req) = (xp - cur, RANKS[i].1 - cur);
    (rel, req, rel as f64 / req as f64 * 100.0)
}

pub fn currency_symbol(c: &str) -> &'static str {
    if c == "USD" { "$" } else { "€" }
}

pub fn user_id(parts: &Parts) -> Option<String> {
    parts.extensions.get::<UserId>().map(|u| u.0.clone())
}

pub fn is_htmx(headers: &HeaderMap) -> bool {
    headers.get("hx-request").is_some_and(|v| v == "true")
}

/// h.render: adds CSRFToken, BuildVersion and the signed-in user's XP, rank and currency.
pub async fn render(app: &Inner, parts: &Parts, name: &str, data: V) -> Response {
    let mut data = match data {
        V::Map(_) => data,
        _ => V::map(),
    };
    data = data.set("CSRFToken", Inner::csrf_token(parts)).set("BuildVersion", app.build_version.clone());
    let Some(db) = &app.db else {
        crate::log::error("Database connection is nil, cannot render page", &[]);
        return no_cache(http_error(StatusCode::SERVICE_UNAVAILABLE, "Service temporarily unavailable"));
    };
    if let Some(uid) = user_id(parts) {
        let row: Result<(i32, String, String), _> = sqlx::query_as("SELECT xp, rank_title, currency FROM users WHERE id = $1::uuid").bind(&uid).fetch_one(db).await;
        let (xp, rank, mut currency) = row.unwrap_or_else(|e| {
            crate::log::warn("Failed to fetch user gamification data for render", &[("user_id", &uid), ("error", &e.to_string())]);
            (0, String::new(), String::new())
        });
        if currency.is_empty() {
            currency = "EUR".into();
        }
        let (_, _, pct) = progress_to_next_rank(xp as i64);
        data = data
            .set("UserXP", xp as i64)
            .set("UserRank", rank)
            .set("UserXPPercent", pct)
            .set("CurrencySymbol", currency_symbol(&currency))
            .set("UserCurrency", currency);
    }
    match app.execute(name, &data) {
        Ok(body) => no_cache(html_sniffed(StatusCode::OK, body)),
        Err(res) => no_cache(res),
    }
}

pub fn no_cache(mut res: Response) -> Response {
    res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    res
}

/// Template output with the Content-Type Go's http.DetectContentType would pick.
pub fn html_sniffed(status: StatusCode, body: String) -> Response {
    let ct = sniff(body.as_bytes());
    let mut res = html(status, body);
    if let Some(ct) = ct {
        res.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static(ct));
    } else {
        res.headers_mut().remove(header::CONTENT_TYPE);
    }
    res
}

/// The part of net/http's sniffing algorithm templates reach: HTML signatures, else UTF-8 text.
pub fn sniff(b: &[u8]) -> Option<&'static str> {
    if b.is_empty() {
        return None;
    }
    let start = b.iter().position(|c| !matches!(c, b'\t' | b'\n' | 0x0c | b'\r' | b' ')).unwrap_or(b.len());
    let t = &b[start..];
    const TAGS: &[&str] = &["<!DOCTYPE HTML", "<HTML", "<HEAD", "<SCRIPT", "<IFRAME", "<H1", "<DIV", "<FONT", "<TABLE", "<A", "<STYLE", "<TITLE", "<B", "<BODY", "<BR", "<P", "<!--"];
    for tag in TAGS {
        let n = tag.len();
        if t.len() > n && t[..n].eq_ignore_ascii_case(tag.as_bytes()) && matches!(t[n], b' ' | b'>') {
            return Some("text/html; charset=utf-8");
        }
    }
    if std::str::from_utf8(b).is_ok() && !b.iter().any(|c| matches!(c, 0..=8 | 0x0b | 0x0e..=0x1a | 0x1c..=0x1f)) {
        return Some("text/plain; charset=utf-8");
    }
    Some("application/octet-stream")
}

/// net/http htmlEscape (used by http.Redirect's body).
fn redirect_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&#34;").replace('\'', "&#39;")
}

/// http.Redirect: a short HTML body for GET and HEAD requests.
pub fn redirect(method: &Method, to: &str, status: StatusCode) -> Response {
    let mut res = if *method == Method::GET || *method == Method::HEAD {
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

/// Parsed request values with r.FormValue semantics: body values first, then the query.
#[derive(Default, Clone)]
pub struct Form {
    pub body: Vec<(String, String)>,
    pub query: Vec<(String, String)>,
    /// Uploaded files: (field, filename, content type, bytes).
    pub files: Vec<(String, String, String, Bytes)>,
}

impl Form {
    pub fn get(&self, k: &str) -> String {
        self.body.iter().chain(self.query.iter()).find(|(n, _)| n == k).map(|(_, v)| v.clone()).unwrap_or_default()
    }
    /// r.PostFormValue: body only.
    #[allow(dead_code)] // the r.Form accessors stay complete; not every one has a caller
    pub fn post(&self, k: &str) -> String {
        self.body.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()).unwrap_or_default()
    }
    #[allow(dead_code)]
    pub fn all(&self, k: &str) -> Vec<String> {
        self.body.iter().chain(self.query.iter()).filter(|(n, _)| n == k).map(|(_, v)| v.clone()).collect()
    }
    #[allow(dead_code)]
    pub fn file(&self, k: &str) -> Option<&(String, String, String, Bytes)> {
        self.files.iter().find(|f| f.0 == k)
    }
}

pub fn query(parts: &Parts) -> Vec<(String, String)> {
    url::form_urlencoded::parse(parts.uri.query().unwrap_or("").as_bytes()).into_owned().collect()
}

pub fn query_get(parts: &Parts, k: &str) -> String {
    query(parts).into_iter().find(|(n, _)| n == k).map(|(_, v)| v).unwrap_or_default()
}

/// Splits the request and parses its form like r.ParseMultipartForm (errors leave values empty).
pub async fn parse(req: Request, limit: usize) -> (Parts, Form) {
    let (parts, body) = req.into_parts();
    let mut form = Form { query: query(&parts), ..Default::default() };
    if !matches!(parts.method, Method::POST | Method::PUT | Method::PATCH) {
        return (parts, form);
    }
    let ct = parts.headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let Ok(bytes) = axum::body::to_bytes(body, limit).await else { return (parts, form) };
    if ct.starts_with("application/x-www-form-urlencoded") {
        form.body = url::form_urlencoded::parse(&bytes).into_owned().collect();
    } else if ct.starts_with("multipart/form-data")
        && let Ok(boundary) = multer::parse_boundary(&ct) {
            let stream = futures_util::stream::once(async move { Ok::<_, std::io::Error>(bytes) });
            let mut mp = multer::Multipart::new(stream, boundary);
            while let Ok(Some(field)) = mp.next_field().await {
                let name = field.name().unwrap_or("").to_string();
                match field.file_name().map(str::to_string) {
                    Some(fname) => {
                        let ctype = field.content_type().map(|m| m.to_string()).unwrap_or_default();
                        if let Ok(data) = field.bytes().await {
                            form.files.push((name, fname, ctype, data));
                        }
                    }
                    None => {
                        if let Ok(v) = field.text().await {
                            form.body.push((name, v));
                        }
                    }
                }
            }
        }
    (parts, form)
}

/// cmd/rcard canonicalFragmentRedirectMiddleware: full-page GETs of fragment routes
/// redirect into the app shell.
pub async fn canonical_redirect(req: Request, next: Next) -> Response {
    if req.method() != Method::GET || is_htmx(req.headers()) {
        return next.run(req).await;
    }
    let path = req.uri().path().to_string();
    let mut values: Vec<(&str, String)> = Vec::new();
    let view = match path.as_str() {
        "/dashboard" => "home",
        "/wantlist" => "wantlist",
        "/binders" => "binders",
        "/centering" => "scan",
        "/trade" => "trade",
        "/settings" => "settings",
        p => {
            let mut v = "";
            if let Some(id) = p.strip_prefix("/binders/").filter(|id| !id.is_empty() && !id.contains('/')) {
                v = "binders";
                values.push(("binder", id.to_string()));
            }
            if let Some(id) = p.strip_prefix("/portfolio/").filter(|id| !id.is_empty() && !id.contains('/') && !matches!(*id, "export" | "add" | "edit" | "delete" | "binder" | "toggle-visibility")) {
                v = "card";
                values.push(("card", id.to_string()));
            }
            v
        }
    };
    if view.is_empty() {
        return next.run(req).await;
    }
    if view == "home" || values.iter().any(|(k, _)| *k == "binder") {
        let page = url::form_urlencoded::parse(req.uri().query().unwrap_or("").as_bytes()).find(|(k, _)| k == "page").and_then(|(_, v)| v.parse::<i64>().ok());
        if let Some(p) = page.filter(|p| *p > 0) {
            values.push(("page", p.to_string()));
        }
    }
    values.push(("view", view.to_string()));
    values.sort_by(|a, b| a.0.cmp(b.0));
    let q: String = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(values.iter().map(|(k, v)| (*k, v.as_str()))).finish();
    redirect(req.method(), &format!("/?{q}"), StatusCode::SEE_OTHER)
}

/// Placeholder for a route whose port has not landed yet.
pub async fn not_ported(State(_): State<App>, req: Request) -> Response {
    crate::log::error("route not ported", &[("path", req.uri().path())]);
    http_error(StatusCode::NOT_IMPLEMENTED, "Not implemented")
}
