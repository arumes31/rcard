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

//! Shared application state (Go's handlers.Handler plus the auth package globals).
use crate::{
    auth::{LoginLimiter, ProxyConfig, RateLimits},
    config::Config,
    csrf::{self, Csrf},
    gotmpl::{Templates, V},
    session::Codec,
    web::http_error,
};
use axum::{
    http::{HeaderValue, StatusCode, header, request::Parts},
    response::{IntoResponse, Response},
};
use sqlx::PgPool;
use std::sync::Arc;

pub type App = Arc<Inner>;

pub struct Inner {
    pub cfg: Config,
    pub db: Option<PgPool>,
    pub templates: Templates,
    pub build_version: String,
    pub static_dir: String,
    pub codec: Codec,
    pub csrf: Csrf,
    pub limits: RateLimits,
    pub logins: LoginLimiter,
    pub proxy: ProxyConfig,
}

impl Inner {
    pub fn new(cfg: Config, db: Option<PgPool>, templates: Templates, build_version: String, static_dir: String) -> Inner {
        Inner {
            codec: Codec::new(&cfg.session_key),
            csrf: Csrf::new(&cfg.session_key, cfg.secure_cookies, 20 << 20),
            limits: RateLimits::from_env(),
            logins: LoginLimiter::default(),
            proxy: ProxyConfig::from_env(),
            cfg,
            db,
            templates,
            build_version,
            static_dir,
        }
    }

    /// The masked CSRF token of this request ("" outside the CSRF layer, like csrf.Token).
    pub fn csrf_token(parts: &Parts) -> String {
        parts.extensions.get::<csrf::Token>().map(|t| t.0.clone()).unwrap_or_default()
    }

    /// Executes a template into a buffer and answers 500 on failure (handlers.render's tail).
    pub fn execute(&self, name: &str, data: &V) -> Result<String, Response> {
        self.templates.render(name, data).map_err(|e| {
            crate::log::error("Template execution failed", &[("template", name), ("error", &e.to_string())]);
            http_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal server error")
        })
    }
}

/// An HTML response with Go's sniffed content type for template output.
pub fn html(status: StatusCode, body: String) -> Response {
    let mut res = (status, body).into_response();
    res.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    res
}
