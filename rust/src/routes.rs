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

//! Health and static routes; ports cmd/rcard/health.go and static.go.
use axum::{
    Router,
    extract::{Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use crate::app::App;
use serde_json::Value;
use std::time::Duration;
use tower::ServiceExt;
use tower_http::services::{ServeDir, ServeFile};

/// cmd/rcard buildRouter: the same routes, middleware order and 404/405 answers.
pub fn router(app: App) -> Router {
    use crate::{auth as a, csrf, handlers as h};
    use axum::middleware::{from_fn, from_fn_with_state as with};
    let csrf_layer = || with(app.csrf.clone(), csrf::protect);
    let scan_csrf_layer = with(app.csrf.with_limit(20 << 20), csrf::protect);

    // Public web routes (CSRF + 1 MB forms).
    let public = Router::new()
        .route("/", get(h::pages::index).route_layer(with(app.clone(), a::require_user)))
        .route("/auth", get(h::auth::auth_page))
        .route("/auth/register", post(h::auth::register).route_layer(with(app.clone(), a::auth_rate_limit)))
        .route("/auth/login", post(h::auth::login).route_layer(with(app.clone(), a::auth_rate_limit)))
        .route("/auth/resend", post(h::auth::resend).route_layer(with(app.clone(), a::auth_rate_limit)))
        .route("/auth/confirm", get(h::auth::confirm_page).merge(post(h::auth::confirm).route_layer(with(app.clone(), a::auth_rate_limit))))
        .route("/auth/logout", post(h::auth::logout))
        .route("/vault/{slug}", get(h::sharing::public_vault))
        .route("/errors", get(h::errors::error_database))
        .route("/portfolio/editor-metadata", get(h::collection::editor_metadata).route_layer(with(app.clone(), a::require_api_user)));

    let admin = Router::new().route("/api/admin/refresh-cache", post(h::portfolio::refresh_cache)).route_layer(with(app.clone(), a::require_admin));

    let protected = Router::new()
        .route("/dashboard", get(h::collection::dashboard))
        .route("/centering", get(h::collection::centering))
        .route("/binders", get(h::collection::binders))
        .route("/binders/create", post(h::portfolio::create_binder))
        .route("/binders/auto-name", post(h::portfolio::auto_name_binder).route_layer(with(app.clone(), a::scan_rate_limit)))
        .route("/binders/{id}", get(h::collection::binder_detail))
        .route("/trade", get(h::collection::trade))
        .route("/settings", get(h::settings::settings).post(h::settings::settings))
        .route("/settings/change-password", post(h::settings::change_password))
        .route("/settings/public-profile", post(h::settings::update_public_profile))
        .route("/settings/delete-account", post(h::settings::delete_account))
        .route("/portfolio/add", post(h::portfolio::add_card))
        .route("/portfolio/export", get(h::collection::export_csv))
        .route("/portfolio/{id}", get(h::collection::portfolio_card))
        .route("/portfolio/{id}/photo", get(h::collection::portfolio_photo))
        .route("/portfolio/edit", post(h::portfolio::edit_item))
        .route("/portfolio/delete", post(h::portfolio::delete_item).delete(h::portfolio::delete_item))
        .route("/portfolio/binder", post(h::portfolio::update_binder))
        .route("/portfolio/toggle-visibility", post(h::portfolio::toggle_visibility))
        .route("/wantlist", get(h::wantlist::wantlist))
        .route("/wantlist/add", post(h::wantlist::add_to_wantlist))
        .route("/wantlist/edit", post(h::wantlist::update_wantlist_item))
        .route("/wantlist/delete", post(h::wantlist::delete_wantlist_item).delete(h::wantlist::delete_wantlist_item))
        .route("/errors/submit", post(h::errors::submit_error))
        .route("/api/gamification/heartbeat", post(h::portfolio::heartbeat))
        .route("/api/portfolio/add", post(h::portfolio::add_card))
        .merge(admin)
        .route_layer(from_fn(h::canonical_redirect))
        .route_layer(with(app.clone(), a::require_user));

    let web = public.merge(protected).route_layer(csrf_layer());

    // Scan and price APIs: 401 instead of a redirect, scan limits, slot cap, then CSRF (20 MiB).
    let scan = Router::new()
        .route("/api/scan", post(h::scan::api_scan))
        .route_layer(scan_csrf_layer)
        .route_layer(from_fn(h::scan::concurrent_limit))
        .route_layer(from_fn(h::scan::max_bytes))
        .route_layer(with(app.clone(), a::scan_rate_limit))
        .route_layer(with(app.clone(), a::require_api_user));
    let price = Router::new().route("/api/cards/price", get(h::price::api_card_price)).route_layer(csrf_layer()).route_layer(with(app.clone(), a::require_api_user));

    Router::new()
        .route("/health/live", get(|| async { (StatusCode::NO_CONTENT, [(header::CACHE_CONTROL, "no-store")]) }))
        .route("/health/ready", get(ready))
        .route("/sw.js", get(service_worker))
        .route("/static/manifest.json", get(manifest))
        .route("/static/{*path}", get(static_file))
        .merge(scan)
        .merge(price)
        .merge(web)
        .fallback(|| async { crate::web::not_found() })
        .method_not_allowed_fallback(|| async { crate::web::http_error(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed") })
        .with_state(app.clone())
        .layer(with(app.clone(), a::rate_limit))
        .layer(with(app.clone(), crate::web::security_headers))
        .layer(with(app, crate::web::request_log))
}

async fn ready(State(s): State<App>) -> Response {
    let no_store = [(header::CACHE_CONTROL, "no-store")];
    // Busy pools during catalog syncs made a short timeout flap; compose allows 15 s.
    let ok = match &s.db {
        Some(db) => matches!(tokio::time::timeout(Duration::from_secs(10), sqlx::query("SELECT 1").execute(db)).await, Ok(Ok(_))),
        None => false,
    };
    if ok { (StatusCode::NO_CONTENT, no_store).into_response() } else { (StatusCode::SERVICE_UNAVAILABLE, no_store, "not ready\n").into_response() }
}

async fn service_worker(State(s): State<App>, req: Request) -> Response {
    let mut res = ServeFile::new(format!("{}/js/sw.js", s.static_dir)).oneshot(req).await.into_response();
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, "application/javascript; charset=utf-8".parse().unwrap());
    h.insert(header::CACHE_CONTROL, "no-cache".parse().unwrap());
    res
}

async fn static_file(State(s): State<App>, req: Request) -> Response {
    // No directory listings.
    if req.uri().path().ends_with('/') {
        return crate::web::not_found();
    }
    let (mut parts, body) = req.into_parts();
    let rest = parts.uri.path_and_query().and_then(|p| p.as_str().strip_prefix("/static")).unwrap_or("/").to_string();
    parts.uri = rest.parse().unwrap_or_default();
    let res = ServeDir::new(&s.static_dir).append_index_html_on_directories(false).oneshot(Request::from_parts(parts, body)).await.into_response();
    if res.status().is_redirection() {
        return crate::web::not_found();
    }
    crate::web::go_404(res)
}

async fn manifest(State(s): State<App>) -> Response {
    let unavailable = || (StatusCode::INTERNAL_SERVER_ERROR, "manifest unavailable\n").into_response();
    let Ok(raw) = tokio::fs::read(format!("{}/manifest.json", s.static_dir)).await else { return unavailable() };
    let Ok(mut m) = serde_json::from_slice::<Value>(&raw) else { return unavailable() };
    version_manifest_icons(&mut m, &s.build_version);
    (
        [(header::CONTENT_TYPE, "application/manifest+json; charset=utf-8"), (header::CACHE_CONTROL, "no-cache")],
        m.to_string(),
    )
        .into_response()
}

/// Appends ?v=<build> to manifest and shortcut icons so installed apps refresh artwork.
pub fn version_manifest_icons(m: &mut Value, version: &str) {
    let v: String = url::form_urlencoded::byte_serialize(version.as_bytes()).collect();
    let tag = |icons: Option<&mut Value>| {
        for icon in icons.and_then(Value::as_array_mut).into_iter().flatten() {
            if let Some(src) = icon.get("src").and_then(Value::as_str).filter(|s| !s.is_empty() && !s.contains("?v=")) {
                icon["src"] = Value::String(format!("{src}?v={v}"));
            }
        }
    };
    tag(m.get_mut("icons"));
    for sc in m.get_mut("shortcuts").and_then(Value::as_array_mut).into_iter().flatten() {
        tag(sc.get_mut("icons"));
    }
}
