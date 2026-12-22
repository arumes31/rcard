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

//! internal/handlers/settings.go: Settings, ChangePassword, DeleteAccount.
use super::{is_htmx, no_cache, parse, render, user_id};
use crate::{
    app::{App, Inner},
    auth::{self as a, client_ip},
    gotmpl::V,
    web::http_error,
};
use axum::{
    extract::{Request, State},
    http::{HeaderValue, Method, StatusCode, header, request::Parts},
    response::{IntoResponse, Response},
};

const FORM_LIMIT: usize = 1 << 20;

fn internal() -> Response {
    http_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
}

fn with_trigger(mut res: Response, trigger: Option<&'static str>) -> Response {
    if let Some(t) = trigger {
        res.headers_mut().insert("hx-trigger", HeaderValue::from_static(t));
    }
    res
}

pub async fn settings(State(app): State<App>, req: Request) -> Response {
    let (parts, form) = match parse(req, FORM_LIMIT).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Some(uid) = user_id(&parts) else { return http_error(StatusCode::UNAUTHORIZED, "Unauthorized") };
    let mut trigger = None;
    if parts.method == Method::POST {
        let currency = form.get("currency");
        if currency != "USD" && currency != "EUR" {
            return http_error(StatusCode::BAD_REQUEST, "Invalid currency");
        }
        let Some(db) = &app.db else { return internal() };
        if let Err(e) = sqlx::query("UPDATE users SET currency = $1 WHERE id = $2::uuid").bind(&currency).bind(&uid).execute(db).await {
            crate::log::error("Failed to update user currency", &[("error", &e.to_string())]);
            return internal();
        }
        trigger = Some(r#"{"notify": {"msg": "Settings Updated", "type": "success"}}"#);
    }
    with_trigger(render_settings(&app, &parts, &uid).await, trigger)
}

/// The GET half of Settings (also rendered after a public profile update).
async fn render_settings(app: &Inner, parts: &Parts, uid: &str) -> Response {
    let Some(db) = &app.db else { return internal() };
    let row: Result<Option<(String, String, String, bool)>, _> = sqlx::query_as(
        "SELECT email, COALESCE(currency, 'EUR'), COALESCE(public_slug, ''), COALESCE(is_public_profile, FALSE) FROM users WHERE id = $1::uuid",
    )
    .bind(uid)
    .fetch_optional(db)
    .await;
    let (email, mut currency, slug, public) = match row {
        Ok(Some(r)) => r,
        Ok(None) => return http_error(StatusCode::NOT_FOUND, "User not found"),
        Err(e) => {
            crate::log::error("Failed to load settings", &[("error", &e.to_string())]);
            return internal();
        }
    };
    if currency.is_empty() {
        currency = "EUR".into();
    }
    let data = V::map()
        .set("Email", email)
        .set("Currency", currency)
        .set("CSRFToken", Inner::csrf_token(parts))
        .set("PublicSlug", slug)
        .set("IsPublicProfile", public);
    if is_htmx(&parts.headers) {
        return match app.templates.render("settings", &data) {
            Ok(body) => no_cache(super::html_sniffed(StatusCode::OK, body)),
            Err(e) => {
                crate::log::error("Failed to execute settings template", &[("error", &e.to_string())]);
                http_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal server error")
            }
        };
    }
    render(app, parts, "settings.html", data).await
}

/// sharing.go UpdatePublicProfile.
pub async fn update_public_profile(State(app): State<App>, req: Request) -> Response {
    let (parts, form) = match parse(req, FORM_LIMIT).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Some(uid) = user_id(&parts).filter(|u| !u.is_empty()) else { return http_error(StatusCode::UNAUTHORIZED, "Unauthorized") };
    let enabled = form.get("is_public_profile") == "true";
    let Some(db) = &app.db else { return internal() };
    // The UPDATE decides atomically: a slug read earlier could be revoked concurrently.
    let slug = if enabled { format!("collector-{}", hex::encode(rand::random::<[u8; 8]>())) } else { String::new() };
    let result = sqlx::query(
        "
		UPDATE users
		SET public_slug = CASE WHEN $2 THEN COALESCE(NULLIF(public_slug, ''), NULLIF($1, '')) ELSE NULL END,
		    is_public_profile = $2
		WHERE id = $3::uuid",
    )
    .bind(&slug)
    .bind(enabled)
    .bind(&uid)
    .execute(db)
    .await;
    match result {
        Err(e) => {
            crate::log::error("Failed to update public profile", &[("error", &e.to_string())]);
            return internal();
        }
        Ok(r) if r.rows_affected() == 0 => return http_error(StatusCode::NOT_FOUND, "User not found"),
        Ok(_) => {}
    }
    with_trigger(render_settings(&app, &parts, &uid).await, Some(r#"{"notify": {"msg": "Public profile updated", "type": "success"}}"#))
}

pub async fn change_password(State(app): State<App>, req: Request) -> Response {
    let ip = client_ip(&req);
    let (parts, form) = match parse(req, FORM_LIMIT).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Some(uid) = user_id(&parts).filter(|u| !u.is_empty()) else { return http_error(StatusCode::UNAUTHORIZED, "Unauthorized") };
    let (current, new, confirm) = (form.get("current_password"), form.get("new_password"), form.get("confirm_password"));
    if current.is_empty() || new.is_empty() || confirm.is_empty() {
        return http_error(StatusCode::BAD_REQUEST, "All password fields are required");
    }
    if new != confirm {
        return http_error(StatusCode::BAD_REQUEST, "New passwords do not match");
    }
    if !a::validate_new_password(&new) {
        return http_error(StatusCode::BAD_REQUEST, "Password must be at least 12 characters");
    }
    let account = format!("password-change:{uid}");
    if !app.logins.allowed(&account, &ip) {
        return http_error(StatusCode::TOO_MANY_REQUESTS, "Too many failed login attempts. Try again later.");
    }
    let Some(db) = &app.db else { return internal() };
    // Verify and hash outside the DB transaction so bcrypt doesn't hold a connection/row lock.
    let hash: Option<String> = match sqlx::query_scalar("SELECT password_hash FROM users WHERE id = $1::uuid").bind(&uid).fetch_optional(db).await {
        Ok(h) => h,
        Err(e) => {
            crate::log::error("Failed to fetch user for password change", &[("error", &e.to_string())]);
            return internal();
        }
    };
    let Some(old_hash) = hash else { return http_error(StatusCode::NOT_FOUND, "User not found") };
    if !a::check_password(current, old_hash.clone()).await {
        app.logins.record(&account, &ip);
        return http_error(StatusCode::UNAUTHORIZED, "Current password is incorrect");
    }
    app.logins.reset(&account, &ip);
    let new_hash = match a::hash_password(new).await {
        Ok(h) => h,
        Err(true) => return http_error(StatusCode::BAD_REQUEST, "Password must be at most 72 bytes; non-ASCII characters may use multiple bytes"),
        Err(false) => {
            crate::log::error("Failed to hash new password", &[("error", "bcrypt failed")]);
            return internal();
        }
    };
    let version: Option<i64> = match sqlx::query_scalar(
        "UPDATE users
		 SET password_hash = $1, session_version = COALESCE(session_version, 0) + 1
		 WHERE id = $2::uuid AND password_hash = $3
		 RETURNING session_version::bigint",
    )
    .bind(&new_hash)
    .bind(&uid)
    .bind(&old_hash)
    .fetch_optional(db)
    .await
    {
        Ok(v) => v,
        Err(e) => {
            crate::log::error("Failed to update password", &[("error", &e.to_string())]);
            return internal();
        }
    };
    let Some(version) = version else {
        return http_error(StatusCode::UNAUTHORIZED, "Current password is incorrect");
    };
    // Store.Get fails on an undecodable cookie (require_user already decoded it).
    let mut s = match a::read_session(&app, &parts.headers) {
        Ok(s) => s.unwrap_or_default(),
        Err(()) => {
            crate::log::error("Failed to load session after password change", &[("error", "securecookie: the value is not valid")]);
            return http_error(StatusCode::INTERNAL_SERVER_ERROR, "Password changed; please log in again");
        }
    };
    s.user_id.clear();
    let mut res = (StatusCode::OK, "{\"message\":\"Password changed. Please log in again.\"}\n").into_response();
    a::save_session(res.headers_mut(), &app, &s, -1, false);
    crate::service::audit::log(&app, &uid, "PASSWORD_CHANGE", Some(serde_json::json!({"action": "all_sessions_invalidated", "session_version": version})));
    res.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    res.headers_mut().insert("hx-redirect", HeaderValue::from_static("/auth"));
    res
}

pub async fn delete_account(State(app): State<App>, req: Request) -> Response {
    let ip = client_ip(&req);
    let (parts, form) = match parse(req, FORM_LIMIT).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Some(uid) = user_id(&parts).filter(|u| !u.is_empty()) else { return http_error(StatusCode::UNAUTHORIZED, "Unauthorized") };
    let account = format!("password-change:{uid}");
    if !app.logins.allowed(&account, &ip) {
        return http_error(StatusCode::TOO_MANY_REQUESTS, "Too many failed login attempts. Try again later.");
    }
    let Some(db) = &app.db else { return internal() };
    let row: Option<(String, String)> = match sqlx::query_as("SELECT email, password_hash FROM users WHERE id = $1::uuid").bind(&uid).fetch_optional(db).await {
        Ok(r) => r,
        Err(e) => {
            crate::log::error("Failed to fetch user for account deletion", &[("error", &e.to_string())]);
            return internal();
        }
    };
    let Some((email, hash)) = row else { return http_error(StatusCode::NOT_FOUND, "User not found") };
    if !a::check_password(form.get("current_password"), hash.clone()).await {
        app.logins.record(&account, &ip);
        return http_error(StatusCode::UNAUTHORIZED, "Current password is incorrect");
    }
    app.logins.reset(&account, &ip);
    let mut tx = match db.begin().await {
        Ok(t) => t,
        Err(e) => {
            crate::log::error("Failed to begin account deletion", &[("error", &e.to_string())]);
            return internal();
        }
    };
    let locked: Option<String> = match sqlx::query_scalar("SELECT id::text FROM users WHERE id = $1::uuid AND password_hash = $2 FOR UPDATE").bind(&uid).bind(&hash).fetch_optional(&mut *tx).await {
        Ok(r) => r,
        Err(e) => {
            crate::log::error("Failed to delete account data", &[("error", &e.to_string())]);
            return internal();
        }
    };
    if locked.is_none() {
        return http_error(StatusCode::NOT_FOUND, "User not found");
    }
    let statements = [
        // Published misprint reports stay, without their author.
        sqlx::query("UPDATE error_cards SET submitted_by = NULL WHERE submitted_by = $1::uuid").bind(&uid),
        // The email predicate removes entries from before audit metadata stopped carrying addresses.
        sqlx::query("DELETE FROM audit_logs WHERE user_id = $1 OR metadata->>'email' = $2").bind(&uid).bind(&email),
        sqlx::query("DELETE FROM price_alerts WHERE user_id = $1").bind(&uid),
        sqlx::query("DELETE FROM users WHERE id = $1::uuid AND password_hash = $2").bind(&uid).bind(&hash),
    ];
    for q in statements {
        if let Err(e) = q.execute(&mut *tx).await {
            crate::log::error("Failed to delete account data", &[("error", &e.to_string())]);
            return internal();
        }
    }
    // Photos are only moved aside: a failed commit puts them back.
    let photos = crate::service::photos::global();
    let mut restore_photos = match photos.trash_user_async(uid.clone()).await {
        Ok(m) => m,
        Err(e) => {
            crate::log::error("Failed to set photos aside for account deletion", &[("user_id", &uid), ("error", &e)]);
            return internal();
        }
    };
    if let Err(e) = tx.commit().await {
        let _ = tokio::task::spawn_blocking(move || restore_photos.restore()).await;
        crate::log::error("Failed to commit account deletion", &[("error", &e.to_string())]);
        return internal();
    }
    restore_photos.disarm();
    if let Err(e) = photos.erase_user_async(uid.clone()).await {
        crate::log::error("Failed to remove photos of a deleted account", &[("user_id", &uid), ("error", &e)]);
    }
    let mut s = a::read_session(&app, &parts.headers).ok().flatten().unwrap_or_default();
    s.user_id.clear();
    let mut res = StatusCode::OK.into_response();
    a::save_session(res.headers_mut(), &app, &s, -1, false);
    res.headers_mut().insert("hx-redirect", HeaderValue::from_static("/auth"));
    res
}

/// Test helper: calls a handler directly as a signed-in user (no DB, no CSRF layer).
#[cfg(test)]
pub(crate) async fn call<F, Fut>(handler: F, method: &str, uri: &str, body: &str, user: Option<&str>) -> (StatusCode, axum::http::HeaderMap, String)
where
    F: FnOnce(State<App>, Request) -> Fut,
    Fut: std::future::Future<Output = Response>,
{
    use http_body_util::BodyExt;
    let templates = crate::gotmpl::Templates::load_dir("../templates").unwrap();
    let app = std::sync::Arc::new(Inner::new(crate::config::Config::for_test(), None, templates, "42".into(), "../static".into()));
    let mut req = Request::builder().method(method).uri(uri).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded").body(axum::body::Body::from(body.to_string())).unwrap();
    if let Some(u) = user {
        req.extensions_mut().insert(crate::auth::UserId(u.into()));
    }
    let res = handler(State(app), req).await;
    let (s, h) = (res.status(), res.headers().clone());
    (s, h, String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn validation_answers_before_the_database() {
        let u = Some("00000000-0000-0000-0000-000000000001");
        assert_eq!(call(settings, "POST", "/settings", "currency=GBP", u).await.2, "Invalid currency\n");
        assert_eq!(call(settings, "GET", "/settings", "", None).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(call(update_public_profile, "POST", "/settings/public-profile", "", Some("")).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(call(delete_account, "POST", "/settings/delete-account", "", None).await.0, StatusCode::UNAUTHORIZED);
        for (body, msg) in [
            ("current_password=a&new_password=b", "All password fields are required\n"),
            ("current_password=a&new_password=b&confirm_password=c", "New passwords do not match\n"),
            ("current_password=a&new_password=short&confirm_password=short", "Password must be at least 12 characters\n"),
        ] {
            let (s, h, b) = call(change_password, "POST", "/settings/change-password", body, u).await;
            assert_eq!((s, b.as_str()), (StatusCode::BAD_REQUEST, msg), "{body}");
            assert_eq!(h["content-type"], "text/plain; charset=utf-8");
        }
    }
}
