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

use crate::routes::{router, version_manifest_icons};
use axum::{body::Body, http::{Request, StatusCode}};
use http_body_util::BodyExt;
use serde_json::json;
use tower::ServiceExt;

fn app(db: Option<sqlx::PgPool>) -> axum::Router {
    let templates = crate::gotmpl::Templates::load_dir("../templates").unwrap();
    router(std::sync::Arc::new(crate::app::Inner::new(crate::config::Config::for_test(), db, templates, "42".into(), "../static".into())))
}

async fn get(app: axum::Router, path: &str) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let res = app.oneshot(Request::get(path).body(Body::empty()).unwrap()).await.unwrap();
    let (s, h) = (res.status(), res.headers().clone());
    (s, h, res.into_body().collect().await.unwrap().to_bytes().to_vec())
}

#[tokio::test]
async fn live_is_204_no_store() {
    let (s, h, _) = get(app(None), "/health/live").await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(h["cache-control"], "no-store");
}

#[tokio::test]
async fn ready_without_db_is_503() {
    let (s, h, _) = get(app(None), "/health/ready").await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(h["cache-control"], "no-store");
}

#[tokio::test]
async fn ready_with_unreachable_db_is_503() {
    let opts = sqlx::postgres::PgConnectOptions::new().host("127.0.0.1").port(1);
    let pool = sqlx::postgres::PgPoolOptions::new().acquire_timeout(std::time::Duration::from_secs(1)).connect_lazy_with(opts);
    assert_eq!(get(app(Some(pool)), "/health/ready").await.0, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn static_serves_files_but_not_directories() {
    assert_eq!(get(app(None), "/static/img/logo.png").await.0, StatusCode::OK);
    assert_eq!(get(app(None), "/static/img/").await.0, StatusCode::NOT_FOUND);
    assert_eq!(get(app(None), "/static/../go.mod").await.0, StatusCode::NOT_FOUND);
    assert_eq!(get(app(None), "/static/static/img/logo.png").await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn service_worker_headers() {
    let (s, h, body) = get(app(None), "/sw.js").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(h["content-type"], "application/javascript; charset=utf-8");
    assert_eq!(h["cache-control"], "no-cache");
    assert!(String::from_utf8_lossy(&body).contains("CACHE_PREFIX"));
}

#[tokio::test]
async fn manifest_icons_are_versioned() {
    let (s, h, body) = get(app(None), "/static/manifest.json").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(h["content-type"], "application/manifest+json; charset=utf-8");
    let m: serde_json::Value = serde_json::from_slice(&body).unwrap();
    for icon in m["icons"].as_array().unwrap() {
        assert!(icon["src"].as_str().unwrap().ends_with("?v=42"));
    }
}

#[test]
fn manifest_versioning_matches_go_rules() {
    let mut m = json!({"icons":[{"src":"/a.png"},{"src":"/b.png?v=1"},{"src":""}],
        "shortcuts":[{"icons":[{"src":"/c.png"}]}]});
    version_manifest_icons(&mut m, "1 2");
    assert_eq!(m["icons"][0]["src"], "/a.png?v=1+2");
    assert_eq!(m["icons"][1]["src"], "/b.png?v=1");
    assert_eq!(m["icons"][2]["src"], "");
    assert_eq!(m["shortcuts"][0]["icons"][0]["src"], "/c.png?v=1+2");
}

#[test]
fn sslmodes_match_go_validation() {
    for ok in ["disable", "allow", "prefer", "require", "verify-ca", "verify-full"] {
        assert!(crate::db::ssl_mode(ok).is_ok(), "{ok}");
    }
    assert!(crate::db::ssl_mode("bogus").is_err());
}
