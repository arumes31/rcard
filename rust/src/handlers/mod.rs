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
    app::{Inner, html},
    auth::UserId,
    gotmpl::V,
    web::http_error,
};
pub use crate::web::redirect;
use axum::{
    extract::Request,
    http::{HeaderMap, HeaderValue, Method, StatusCode, header, request::Parts},
    middleware::Next,
    response::Response,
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
        let row: Result<(i32, String, String), _> = sqlx::query_as("SELECT COALESCE(xp, 0), COALESCE(rank_title, 'Novice Collector'), COALESCE(currency, 'EUR') FROM users WHERE id = $1::uuid").bind(&uid).fetch_one(db).await;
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

/// Parsed request values with r.FormValue semantics: body values first, then the query.
#[derive(Default, Clone)]
pub struct Form {
    pub body: Vec<(String, String)>,
    pub query: Vec<(String, String)>,
}

impl Form {
    pub fn get(&self, k: &str) -> String {
        self.body.iter().chain(self.query.iter()).find(|(n, _)| n == k).map(|(_, v)| v.clone()).unwrap_or_default()
    }
}

pub fn query(parts: &Parts) -> Vec<(String, String)> {
    url::form_urlencoded::parse(parts.uri.query().unwrap_or("").as_bytes()).into_owned().collect()
}

pub fn query_get(parts: &Parts, k: &str) -> String {
    query(parts).into_iter().find(|(n, _)| n == k).map(|(_, v)| v).unwrap_or_default()
}

/// Splits the request and parses its form, returning 413/400 on oversized or malformed bodies.
pub async fn parse(req: Request, limit: usize) -> Result<(Parts, Form), Response> {
    let (parts, body) = req.into_parts();
    let mut form = Form { query: query(&parts), ..Default::default() };
    if !matches!(parts.method, Method::POST | Method::PUT | Method::PATCH) {
        return Ok((parts, form));
    }
    let ct = parts.headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let bytes = axum::body::to_bytes(body, limit).await.map_err(|_| http_error(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large"))?;
    if ct.starts_with("application/x-www-form-urlencoded") {
        form.body = url::form_urlencoded::parse(&bytes).into_owned().collect();
    } else if ct.starts_with("multipart/form-data") {
        let boundary = multer::parse_boundary(&ct).map_err(|_| http_error(StatusCode::BAD_REQUEST, "Invalid form submission"))?;
        let stream = futures_util::stream::once(async move { Ok::<_, std::io::Error>(bytes) });
        let mut mp = multer::Multipart::new(stream, boundary);
        loop {
            match mp.next_field().await {
                Ok(Some(field)) => {
                    let name = field.name().unwrap_or("").to_string();
                    if field.file_name().is_none() {
                        let v = field.text().await.map_err(|_| http_error(StatusCode::BAD_REQUEST, "Invalid form submission"))?;
                        form.body.push((name, v));
                    }
                }
                Ok(None) => break,
                Err(_) => return Err(http_error(StatusCode::BAD_REQUEST, "Invalid form submission")),
            }
        }
    }
    Ok((parts, form))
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
