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

// Tuple-heavy signatures mirror Go multi-value returns; named aliases would hide that.
#![allow(clippy::type_complexity)]
mod app;
mod auth;
mod config;
mod handlers;
mod service;
mod csrf;
mod gotmpl;
mod securecookie;
mod log;
mod models;
mod web;
mod db;
mod routes;
mod scope;
mod scan;
mod session;
mod migrate;
mod server;
mod workers;
mod catalog;
mod catalog_workers;
mod prices;
mod worker;

use std::time::{Duration, UNIX_EPOCH};

/// Same rule as the Go app: the tailwind.css mtime, else "1".
fn build_version(static_dir: &str) -> String {
    std::fs::metadata(format!("{static_dir}/css/tailwind.css"))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs().to_string())
        .unwrap_or_else(|| "1".into())
}

/// Go's default slog handler before SetDefault: `2006/01/02 15:04:05 ERROR msg error="…"` on stderr.
fn fatal_before_logger(msg: &str, err: &str) -> ! {
    eprintln!("{} ERROR {msg} error={err:?}", chrono::Local::now().format("%Y/%m/%d %H:%M:%S"));
    std::process::exit(1)
}

fn fatal(msg: &str, err: &str) -> ! {
    log::error(msg, &[("error", err)]);
    std::process::exit(1)
}

/// cmd/rcard main: config → logging → DB (retry) → migrations → schema check → seed →
/// templates → state → workers → router → serve until SIGINT/SIGTERM → graceful shutdown.
#[tokio::main]
async fn main() {
    let cfg = config::Config::load().unwrap_or_else(|e| fatal_before_logger("Failed to load configuration", &e));
    if let Err(e) = workers::validate_runtime_config(&cfg) {
        fatal_before_logger("Invalid worker configuration", &e);
    }
    log::init(&cfg.log_format, cfg.debug);

    let db = db::connect_with_retry(&cfg, 5, Duration::from_secs(1), Duration::from_secs(30)).await.unwrap_or_else(|e| fatal("Database connection failed", &e));
    if let Err(e) = migrate::apply(&db, &cfg.migrations_path).await {
        fatal("Migration error", &e);
    }
    if let Err(e) = db::validate_runtime_schema(&db).await {
        fatal("Runtime schema validation failed", &e);
    }
    // initServices: the seed failure is logged, not fatal.
    if let Err(e) = db::seed(&db).await {
        log::error("Database seeding failed", &[("error", &e.to_string())]);
    }

    let templates = gotmpl::Templates::load_dir("templates").unwrap_or_else(|e| fatal("Failed to parse templates", &e.to_string()));
    scan::init(true);
    let state = std::sync::Arc::new(app::Inner::new(cfg.clone(), Some(db.clone()), templates, build_version("static"), "static".into()));
    // Warm the card cache in the background so the server answers right away; a scan that
    // arrives first waits on the same reload lock instead of seeing an empty cache.
    let mut supervisor = workers::Supervisor::new();
    {
        let pool = db.clone();
        supervisor.spawn(move |_| async move {
            match scan::cards::warm(&pool).await {
                Ok(n) => log::info("Database: Loaded cards into cache", &[("count", &n.to_string())]),
                Err(e) => log::error("Database: Failed to load cards cache", &[("error", &e.to_string())]),
            }
        });
    }

    let worker_cancel = tokio_util::sync::CancellationToken::new();
    {
        let stop = worker_cancel.clone();
        supervisor.spawn(move |_| async move {
            tokio::select! { _ = service::llm::shared().auto_setup() => {}, _ = stop.cancelled() => {} }
        });
    }
    {
        let (app, stop) = (state.clone(), worker_cancel.clone());
        supervisor.spawn(move |_| worker::run_price_workers(app, stop));
    }
    {
        let (app, stop, pool) = (state.clone(), worker_cancel.clone(), db.clone());
        let reload: catalog::worker::Callback = std::sync::Arc::new(move || {
            let pool = pool.clone();
            tokio::spawn(async move {
                match scan::cards::reload(&pool).await {
                    Ok(n) => log::info("Worker: Successfully reloaded cache", &[("source", "catalog"), ("count", &n.to_string())]),
                    Err(e) => log::error("Worker: Failed to reload cards cache", &[("source", "catalog"), ("error", &e.to_string())]),
                }
            });
        });
        let fp_pool = db.clone();
        // fingerprintSvc.ReloadCards: new image fingerprints reach the scanner's card cache.
        let reload_fingerprints: std::sync::Arc<dyn Fn() -> futures_util::future::BoxFuture<'static, Result<(), String>> + Send + Sync> = std::sync::Arc::new(move || {
            let pool = fp_pool.clone();
            Box::pin(async move { scan::cards::reload(&pool).await.map(|_| ()).map_err(|e| e.to_string()) })
        });
        let hooks = catalog_workers::CatalogHooks { on_catalog_changed: Some(reload), reload_fingerprints: Some(reload_fingerprints) };
        supervisor.spawn(move |_| catalog_workers::run_catalog_workers_with(app, stop, hooks));
    }

    let router = routes::router(state);
    log::info("Server starting", &[("port", &cfg.app_port)]);
    let listener = tokio::net::TcpListener::bind(format!("0.0.0.0:{}", cfg.app_port)).await.unwrap_or_else(|e| fatal("Server failed to start", &e.to_string()));
    let graceful = server::serve(listener, router, cfg.write_timeout, server::shutdown_signal()).await;

    // gracefulShutdown(srv, workerCancel, dataWorker, backgroundWorkers, auditSvc, 10s)
    log::info("Shutting down server...", &[]);
    supervisor.cancel();
    worker_cancel.cancel();
    let until = tokio::time::Instant::now() + Duration::from_secs(10);
    if tokio::time::timeout_at(until, graceful.shutdown()).await.is_err() {
        log::error("Server forced to shutdown", &[("error", "context deadline exceeded")]);
    }
    if !supervisor.wait(until).await {
        log::warn("Background workers did not stop before shutdown deadline", &[("error", "context deadline exceeded")]);
    }
    // service::audit spawns each insert, so there is no queue to drain like AuditService.CloseContext.
    log::info("Server exiting", &[]);
    db.close().await;
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod browser_tests;
#[cfg(test)]
mod repo_tests;
