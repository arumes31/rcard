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

//! Index (the app shell).
use super::{query_get, render};
use crate::{app::App, auth, gotmpl::V, web::http_error};
use axum::{
    extract::{Request, State},
    http::StatusCode,
    response::Response,
};

/// url.PathEscape.
pub fn path_escape(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~$&+=:@".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn requested_page(parts: &axum::http::request::Parts) -> i64 {
    query_get(parts, "page").parse::<i64>().ok().filter(|p| *p >= 1).unwrap_or(1)
}

pub async fn index(State(app): State<App>, req: Request) -> Response {
    let (parts, _) = req.into_parts();
    let uid = match auth::read_session(&app, &parts.headers) {
        Ok(Some(s)) if !s.user_id.is_empty() => s.user_id,
        _ => return super::redirect(&parts.method, "/auth", StatusCode::SEE_OTHER),
    };
    let Some(db) = &app.db else { return http_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal server error") };
    let currency: Option<String> = match sqlx::query_scalar("SELECT currency FROM users WHERE id = $1::uuid").bind(&uid).fetch_one(db).await {
        Ok(c) => c,
        Err(e) => {
            crate::log::error("Failed to load currency for index", &[("user_id", &uid), ("error", &e.to_string())]);
            return http_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal server error");
        }
    };
    let currency = currency.filter(|c| !c.is_empty()).unwrap_or_else(|| "EUR".into());
    let paths = [("home", "/dashboard"), ("wantlist", "/wantlist"), ("binders", "/binders"), ("scan", "/centering"), ("errors", "/errors"), ("trade", "/trade"), ("settings", "/settings"), ("card", "/portfolio")];
    let mut view = query_get(&parts, "view");
    let mut path = match paths.iter().find(|(v, _)| *v == view) {
        Some((_, p)) => p.to_string(),
        None => {
            view = "home".into();
            "/dashboard".into()
        }
    };
    if view == "card" {
        let card = query_get(&parts, "card").trim().to_string();
        if card.is_empty() {
            view = "home".into();
            path = "/dashboard".into();
        } else {
            path = format!("/portfolio/{}", path_escape(&card));
        }
    }
    if view == "binders" {
        let binder = query_get(&parts, "binder").trim().to_string();
        if !binder.is_empty() {
            path = format!("/binders/{}", path_escape(&binder));
        }
    }
    if view == "home" || path.starts_with("/binders/") {
        let page = requested_page(&parts);
        if page > 1 {
            path.push_str(&format!("?page={page}"));
        }
    }
    render(&app, &parts, "index.html", V::map().set("Currency", currency).set("InitialView", view).set("InitialPath", path)).await
}
