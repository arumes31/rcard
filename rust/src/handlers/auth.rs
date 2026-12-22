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

//! internal/handlers/auth_logic.go and the Auth page.
use super::{Form, is_htmx, no_cache, parse, query_get, redirect, render};
use crate::{
    app::{App, html},
    auth::{self as a, client_ip},
    gotmpl::V,
    session::Session,
    web::http_error,
};
use axum::{
    extract::{Request, State},
    http::{HeaderValue, StatusCode},
    response::{IntoResponse, Response},
};
use sha2::{Digest, Sha256};

const PASSWORD_TOO_SHORT: &str = "Password must be at least 12 characters";
const LOGIN_FAILED: &str = "Invalid email or password, or the email is not verified yet";
const FORM_LIMIT: usize = 1 << 20;

/// canonicalEmail: a bare RFC 5322 address, lower-cased and length-bounded.
pub fn canonical_email(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.is_empty() || t.len() > 254 || t.contains(['\r', '\n', '\0']) {
        return None;
    }
    // net/mail.ParseAddress accepting only "local@domain" with no display name.
    let (local, domain) = t.rsplit_once('@')?;
    let atext = |c: char| c.is_ascii_alphanumeric() || "!#$%&'*+-/=?^_`{|}~".contains(c) || (!c.is_ascii() && !c.is_control() && !c.is_whitespace());
    let dot_atom = |s: &str| !s.is_empty() && s.split('.').all(|p| !p.is_empty() && p.chars().all(atext));
    if !dot_atom(local) || !dot_atom(domain) {
        return None;
    }
    Some(t.to_lowercase())
}

pub fn hash_token(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

fn generate_token() -> String {
    hex::encode(rand::random::<[u8; 32]>())
}

fn internal() -> Response {
    http_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
}

pub async fn auth_page(State(app): State<App>, req: Request) -> Response {
    let (parts, _) = req.into_parts();
    let name = if is_htmx(&parts.headers) { "auth_fragment.html" } else { "auth.html" };
    render(&app, &parts, name, V::Null).await
}

pub async fn login(State(app): State<App>, req: Request) -> Response {
    let ip = client_ip(&req);
    let (parts, form) = match parse(req, FORM_LIMIT).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let submitted = form.get("email");
    let email = submitted.trim().to_lowercase();
    let password = form.get("password");
    if email.is_empty() || password.is_empty() {
        return http_error(StatusCode::UNAUTHORIZED, LOGIN_FAILED);
    }
    if !app.logins.allowed(&email, &ip) {
        return http_error(StatusCode::TOO_MANY_REQUESTS, "Too many failed login attempts. Try again later.");
    }
    let Some(db) = &app.db else { return http_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal server error") };
    let row: Result<Option<(String, String, bool, i64)>, _> = sqlx::query_as(
        "SELECT id::text, password_hash, is_verified, COALESCE(session_version, 0)::bigint FROM users WHERE email = $1 OR email = $2 ORDER BY (email = $1) DESC LIMIT 1",
    )
    .bind(&submitted)
    .bind(&email)
    .fetch_optional(db)
    .await;
    let (uid, hash, verified, version) = match row {
        Ok(Some(r)) => r,
        Ok(None) => {
            a::equalize_password_check(password).await;
            app.logins.record(&email, &ip);
            return http_error(StatusCode::UNAUTHORIZED, LOGIN_FAILED);
        }
        Err(e) => {
            crate::log::error("Login: database error", &[("error", &e.to_string())]);
            return http_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal server error");
        }
    };
    if !a::check_password(password, hash).await || !verified {
        app.logins.record(&email, &ip);
        return http_error(StatusCode::UNAUTHORIZED, LOGIN_FAILED);
    }
    app.logins.reset(&email, &ip);
    let max_age = if form.get("remember") == "on" { 86400 * 30 } else { 0 };
    let mut res = if is_htmx(&parts.headers) {
        let mut r = StatusCode::OK.into_response();
        r.headers_mut().insert("hx-redirect", HeaderValue::from_static("/"));
        r.headers_mut().insert("hx-replace-url", HeaderValue::from_static("/"));
        r
    } else {
        redirect(&parts.method, "/", StatusCode::SEE_OTHER)
    };
    a::save_session(res.headers_mut(), &app, &Session { user_id: uid.clone(), version }, max_age, true);
    crate::service::audit::log(&app, &uid, "USER_LOGIN", None);
    res
}

pub async fn logout(State(app): State<App>, req: Request) -> Response {
    if let Err(e) = a::revoke_session(&app, req.headers()).await {
        crate::log::error("Failed to revoke session on logout", &[("error", &e.to_string())]);
        return http_error(StatusCode::INTERNAL_SERVER_ERROR, "Failed to revoke session");
    }
    // Store.Get on an undecodable cookie yields a fresh session, which is saved anyway.
    let mut s = a::read_session(&app, req.headers()).ok().flatten().unwrap_or_default();
    s.user_id.clear();
    let mut res = if is_htmx(req.headers()) {
        let mut r = StatusCode::OK.into_response();
        r.headers_mut().insert("hx-redirect", HeaderValue::from_static("/auth"));
        r
    } else {
        redirect(req.method(), "/auth", StatusCode::SEE_OTHER)
    };
    a::save_session(res.headers_mut(), &app, &s, -1, false);
    res
}

pub async fn register(State(app): State<App>, req: Request) -> Response {
    let (parts, form) = match parse(req, FORM_LIMIT).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let (email, password, confirm) = (form.get("email"), form.get("password"), form.get("confirm_password"));
    if email.is_empty() || password.is_empty() || confirm.is_empty() {
        return http_error(StatusCode::BAD_REQUEST, "Email and password are required");
    }
    let Some(email) = canonical_email(&email) else { return http_error(StatusCode::BAD_REQUEST, "Invalid email address") };
    if password != confirm {
        return http_error(StatusCode::BAD_REQUEST, "Passwords do not match");
    }
    if !a::validate_new_password(&password) {
        return http_error(StatusCode::BAD_REQUEST, PASSWORD_TOO_SHORT);
    }
    let Some(db) = &app.db else { return internal() };
    let existing: Result<Option<(bool, Option<chrono::DateTime<chrono::Utc>>)>, _> =
        sqlx::query_as("SELECT is_verified, last_email_sent_at FROM users WHERE email = $1").bind(&email).fetch_optional(db).await;
    let existing = match existing {
        Ok(e) => e,
        Err(e) => {
            crate::log::error("Failed to look up user for registration", &[("error", &e.to_string())]);
            return internal();
        }
    };
    let hash = match a::hash_password(password).await {
        Ok(h) => h,
        Err(true) => return http_error(StatusCode::BAD_REQUEST, "Password must be at most 72 bytes; non-ASCII characters may use multiple bytes"),
        Err(false) => return http_error(StatusCode::INTERNAL_SERVER_ERROR, "Failed to hash password"),
    };
    let token = generate_token();
    match existing {
        Some((false, last)) => {
            let recent = last.is_some_and(|t| chrono::Utc::now() - t < chrono::Duration::minutes(5));
            if recent {
                if let Err(e) = sqlx::query("UPDATE users SET password_hash = $1 WHERE email = $2 AND is_verified = FALSE").bind(&hash).bind(&email).execute(db).await {
                    crate::log::error("Failed to update unverified registration", &[("error", &e.to_string())]);
                    return internal();
                }
            } else {
                match sqlx::query(
                    "UPDATE users SET password_hash = $1, verification_token = $2, verification_expires_at = NOW() + INTERVAL '24 hours', last_email_sent_at = NOW()
                     WHERE email = $3 AND is_verified = FALSE AND (last_email_sent_at IS NULL OR last_email_sent_at <= NOW() - INTERVAL '5 minutes')",
                )
                    .bind(&hash)
                    .bind(hash_token(&token))
                    .bind(&email)
                    .execute(db)
                    .await
                {
                    Ok(r) if r.rows_affected() > 0 => crate::service::mail::send_confirmation(&email, &token),
                    Ok(_) => {
                        // A concurrent resend refreshed last_email_sent_at; still persist the new password.
                        if let Err(e) = sqlx::query("UPDATE users SET password_hash = $1 WHERE email = $2 AND is_verified = FALSE").bind(&hash).bind(&email).execute(db).await {
                            crate::log::error("Failed to update unverified registration", &[("error", &e.to_string())]);
                            return internal();
                        }
                    }
                    Err(e) => {
                        crate::log::error("Failed to update unverified registration", &[("error", &e.to_string())]);
                        return internal();
                    }
                }
            }
        }
        Some((true, _)) => {}
        None => {
            match sqlx::query("INSERT INTO users (email, password_hash, verification_token, verification_expires_at, last_email_sent_at) VALUES ($1, $2, $3, NOW() + INTERVAL '24 hours', NOW()) ON CONFLICT (email) DO NOTHING")
                .bind(&email)
                .bind(&hash)
                .bind(hash_token(&token))
                .execute(db)
                .await
            {
                Ok(r) if r.rows_affected() > 0 => {
                    crate::service::mail::send_confirmation(&email, &token);
                    crate::service::audit::log(&app, "", "USER_REGISTER", None);
                }
                Ok(_) => {}
                Err(e) => {
                    let s = e.to_string().to_lowercase();
                    if s.contains("unique") || s.contains("duplicate") || s.contains("23505") {
                        crate::log::info("Concurrent registration for existing email", &[]);
                    } else {
                        crate::log::error("Failed to register user", &[("error", &e.to_string())]);
                        return internal();
                    }
                }
            }
        }
    }
    let data = V::map()
        .set("Message", "Registration successful! Please check your email to verify your account.")
        .set("Email", email)
        .set("CSRFToken", crate::app::Inner::csrf_token(&parts));
    // Go writes the status before executing, so a template error still answers 201.
    let body = app.templates.render("auth_success", &data).unwrap_or_else(|e| {
        crate::log::error("Failed to execute success template", &[("error", &e.to_string())]);
        String::new()
    });
    no_cache(super::html_sniffed(StatusCode::CREATED, body))
}

pub async fn resend(State(app): State<App>, req: Request) -> Response {
    let (_, form) = match parse(req, FORM_LIMIT).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let submitted = form.get("email");
    if submitted.trim().is_empty() {
        return http_error(StatusCode::BAD_REQUEST, "Email is required");
    }
    let Some(email) = canonical_email(&submitted) else { return StatusCode::OK.into_response() };
    let Some(db) = &app.db else { return internal() };
    let row: Result<Option<(String, String, Option<chrono::DateTime<chrono::Utc>>, bool)>, _> =
        sqlx::query_as("SELECT id::text, email, last_email_sent_at, is_verified FROM users WHERE email = $1 OR email = $2 ORDER BY (email = $1) DESC LIMIT 1")
            .bind(&submitted)
            .bind(&email)
            .fetch_optional(db)
            .await;
    let (uid, stored, last, verified) = match row {
        Ok(Some(r)) => r,
        Ok(None) => return StatusCode::OK.into_response(),
        Err(_) => return internal(),
    };
    if verified || last.is_some_and(|t| chrono::Utc::now() - t < chrono::Duration::minutes(5)) {
        return StatusCode::OK.into_response();
    }
    let token = generate_token();
    match sqlx::query(
        "UPDATE users SET verification_token = $1, verification_expires_at = NOW() + INTERVAL '24 hours', last_email_sent_at = NOW()
         WHERE id = $2::uuid AND is_verified = FALSE AND (last_email_sent_at IS NULL OR last_email_sent_at <= NOW() - INTERVAL '5 minutes')",
    )
    .bind(hash_token(&token))
    .bind(&uid)
    .execute(db)
    .await
    {
        Ok(r) if r.rows_affected() > 0 => crate::service::mail::send_confirmation(&stored, &token),
        Ok(_) => {}
        Err(_) => return internal(),
    }
    StatusCode::OK.into_response()
}

pub async fn confirm_page(State(app): State<App>, req: Request) -> Response {
    let (parts, _) = req.into_parts();
    let token = query_get(&parts, "token");
    if token.is_empty() {
        return http_error(StatusCode::BAD_REQUEST, "Missing token");
    }
    render(&app, &parts, "confirm_email.html", V::map().set("Token", token)).await
}

pub async fn confirm(State(app): State<App>, req: Request) -> Response {
    let (_, form): (_, Form) = match parse(req, FORM_LIMIT).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let token = form.get("token");
    if token.is_empty() {
        return http_error(StatusCode::BAD_REQUEST, "Missing token");
    }
    let password = form.get("password");
    const REJECTED: &str = "Invalid or expired link, or wrong password. Use the password of your latest registration.";
    let Some(db) = &app.db else { return http_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal server error") };
    let th = hash_token(&token);
    let row: Result<Option<(String, String)>, _> = sqlx::query_as("SELECT id::text, password_hash FROM users WHERE verification_token = $1 AND verification_expires_at > NOW() AND is_verified = FALSE")
        .bind(&th)
        .fetch_optional(db)
        .await;
    let (uid, hash) = match row {
        Ok(Some(r)) => r,
        Ok(None) => {
            a::equalize_password_check(password).await;
            return http_error(StatusCode::BAD_REQUEST, REJECTED);
        }
        Err(_) => return http_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal server error"),
    };
    if !a::check_password(password, hash.clone()).await {
        return http_error(StatusCode::BAD_REQUEST, REJECTED);
    }
    match sqlx::query("UPDATE users SET is_verified = TRUE, verification_token = NULL, verification_expires_at = NULL WHERE id = $1::uuid AND verification_token = $2 AND password_hash = $3")
        .bind(&uid)
        .bind(&th)
        .bind(&hash)
        .execute(db)
        .await
    {
        Err(_) => http_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal server error"),
        Ok(r) if r.rows_affected() == 0 => http_error(StatusCode::BAD_REQUEST, REJECTED),
        Ok(_) => {
            let body = app.templates.render("confirm_success", &V::Null).unwrap_or_else(|e| {
                crate::log::error("Failed to execute success template", &[("error", &e.to_string())]);
                String::new()
            });
            no_cache(html(StatusCode::OK, body))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_email_accepts_bare_addresses_only() {
        assert_eq!(canonical_email(" A@B.example ").as_deref(), Some("a@b.example"));
        assert_eq!(canonical_email("Name <a@b.example>"), None);
        assert_eq!(canonical_email("a@b\n.example"), None);
        assert_eq!(canonical_email("nope"), None);
    }
}
