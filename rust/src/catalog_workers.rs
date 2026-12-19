#![allow(dead_code)] // wired up by the integrator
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

//! What cmd/rcard starts for the catalog (Go: app.go initServices/startBackgroundWorkers):
//! the per-source sync workers, the image worker and the fingerprint progress reporter.
//! Declared only by main.rs; the integrator decides where to call `run_catalog_workers`.
use crate::app::App;
use crate::catalog::{
    Ctx, Provider,
    image::{ImageProcessor, ImageProcessorConfig},
    repo::PostgresRepository,
    source::{self, HttpOptions},
    worker::{Callback, CatalogImageWorker, CatalogImageWorkerConfig, CatalogWorker, ProgressReporter},
};
use crate::log;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// The CATALOG_* variables of internal/config (same names and defaults).
#[derive(Debug, Clone)]
pub struct CatalogConfig {
    pub enabled: bool,
    pub language: String,
    pub sync_interval_mins: i64,
    pub batch_size: i64,
    pub request_delay_ms: i64,
    pub weiss_max_pages: i64,
    pub images_enabled: bool,
    pub image_store: String,
    pub image_batch_size: i64,
    pub image_concurrency: i64,
    pub image_poll_interval_ms: i64,
}

/// strconv.ParseBool
fn parse_bool(v: &str) -> Option<bool> {
    match v {
        "1" | "t" | "T" | "TRUE" | "true" | "True" => Some(true),
        "0" | "f" | "F" | "FALSE" | "false" | "False" => Some(false),
        _ => None,
    }
}

fn env_or<T>(name: &str, default: T, parse: impl Fn(&str) -> Option<T>) -> Result<T, String> {
    match std::env::var(name) {
        Ok(v) if !v.is_empty() => parse(&v).ok_or_else(|| format!("config error: invalid {name}={v:?}")),
        _ => Ok(default),
    }
}

impl CatalogConfig {
    pub fn from_env() -> Result<CatalogConfig, String> {
        let int = |s: &str| s.parse::<i64>().ok();
        let text = |s: &str| Some(s.to_string());
        Ok(CatalogConfig {
            enabled: env_or("CATALOG_ENABLED", true, parse_bool)?,
            language: env_or("CATALOG_LANGUAGE", source::DEFAULT_LANGUAGES.to_string(), text)?,
            sync_interval_mins: env_or("CATALOG_SYNC_INTERVAL_MINUTES", 360, int)?,
            batch_size: env_or("CATALOG_BATCH_SIZE", 500, int)?,
            request_delay_ms: env_or("CATALOG_REQUEST_DELAY_MS", 100, int)?,
            weiss_max_pages: env_or("CATALOG_WEISS_MAX_PAGES", 0, int)?,
            images_enabled: env_or("CATALOG_IMAGES_ENABLED", true, parse_bool)?,
            image_store: env_or("CATALOG_IMAGE_STORE", "data/catalog-images".to_string(), text)?,
            image_batch_size: env_or("CATALOG_IMAGE_BATCH_SIZE", 8, int)?,
            image_concurrency: env_or("CATALOG_IMAGE_CONCURRENCY", 4, int)?,
            image_poll_interval_ms: env_or("CATALOG_IMAGE_POLL_INTERVAL_MS", 5000, int)?,
        })
    }
}

fn dur_ms(ms: i64) -> Duration {
    Duration::from_millis(ms.max(0) as u64)
}

/// Handler-owned reloads Go runs when the catalog changes (Go: reloadCards("catalog")
/// and the fingerprint-index reload, which also re-reads card.Phash).
#[derive(Default, Clone)]
pub struct CatalogHooks {
    pub on_catalog_changed: Option<Callback>,
    /// Called on the 30 s tick after image fingerprints changed; Err retries next tick.
    pub reload_fingerprints: Option<Arc<dyn Fn() -> futures_util::future::BoxFuture<'static, Result<(), String>> + Send + Sync>>,
}

/// Starts the catalog workers like cmd/rcard and returns when `shutdown` is cancelled and
/// every worker has stopped. Without hooks the card-cache reloads are skipped.
pub async fn run_catalog_workers(app: App, shutdown: CancellationToken) {
    run_catalog_workers_with(app, shutdown, CatalogHooks::default()).await
}

pub async fn run_catalog_workers_with(app: App, shutdown: CancellationToken, hooks: CatalogHooks) {
    let cfg = match CatalogConfig::from_env() {
        Ok(c) => c,
        Err(e) => {
            log::error("catalog initialization failed", &[("error", &e)]);
            return;
        }
    };
    let Some(db) = app.db.clone() else { return };
    if !cfg.enabled && !cfg.images_enabled {
        return;
    }
    let ctx = Ctx::from_token(shutdown);
    let repo = Arc::new(PostgresRepository::new(db));
    let mut tasks = Vec::new();

    if cfg.enabled {
        let http = HttpOptions {
            client: Some(source::new_client(Duration::from_secs(5 * 60))),
            user_agent: "rcard-catalog/1.0".into(),
            max_body_bytes: 512 << 20,
            request_delay: dur_ms(cfg.request_delay_ms),
        };
        let providers: Vec<Arc<dyn Provider>> = source::default_providers(&http, &cfg.language, cfg.weiss_max_pages).into_iter().map(Arc::from).collect();
        let on_changed: Option<Callback> = Some(match hooks.on_catalog_changed.clone() {
            Some(cb) => Arc::new(move || {
                log::info("Worker: catalog changed, reloading cards cache", &[("source", "catalog")]);
                cb()
            }),
            None => Arc::new(|| log::info("Worker: catalog changed, reloading cards cache", &[("source", "catalog")])),
        });
        let worker = CatalogWorker::new(repo.clone(), providers, cfg.batch_size.max(0) as usize, Duration::from_secs(cfg.sync_interval_mins.max(0) as u64 * 60), on_changed);
        let ctx = ctx.clone();
        tasks.push(tokio::spawn(async move { worker.start(&ctx).await }));
    }

    if cfg.images_enabled {
        let processor = match ImageProcessor::new(ImageProcessorConfig { store_dir: cfg.image_store.clone(), allowed_hosts: source::default_image_hosts(), ..Default::default() }) {
            Ok(p) => p,
            Err(e) => {
                log::error("catalog image processor initialization failed", &[("error", &e.msg)]);
                for t in tasks {
                    let _ = t.await;
                }
                return;
            }
        };
        let dirty = Arc::new(AtomicBool::new(false));
        let d = dirty.clone();
        let worker = CatalogImageWorker::new(
            repo.clone(),
            Arc::new(processor),
            CatalogImageWorkerConfig {
                owner: format!("rcard:{}", std::process::id()),
                batch_size: cfg.image_batch_size,
                concurrency: cfg.image_concurrency,
                poll_interval: dur_ms(cfg.image_poll_interval_ms),
                lease_duration: Duration::from_secs(120),
                on_changed: Some(Arc::new(move |count| {
                    d.store(true, Ordering::SeqCst);
                    log::log(log::Level::Debug, "Catalog image batch changed", &[("processed", &count.to_string())]);
                })),
                ..Default::default()
            },
        );
        match worker {
            Err(e) => log::error("catalog image worker initialization failed", &[("error", &e.msg)]),
            Ok(worker) => {
                let wctx = ctx.clone();
                tasks.push(tokio::spawn(async move {
                    let err = worker.run(&wctx).await;
                    if !err.is(crate::catalog::Kind::Canceled) {
                        log::error("Catalog image worker stopped", &[("error", &err.msg)]);
                    }
                }));
                let pctx = ctx.clone();
                let mut reporter = ProgressReporter::new(repo.clone());
                let reload = hooks.reload_fingerprints.clone();
                tasks.push(tokio::spawn(async move {
                    if let Err(e) = reporter.report(&pctx).await {
                        log::warn("Catalog fingerprint progress unavailable", &[("error", &e.msg)]);
                    }
                    let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + Duration::from_secs(30), Duration::from_secs(30));
                    loop {
                        tokio::select! {
                            _ = pctx.done() => return,
                            _ = ticker.tick() => {}
                        }
                        if !dirty.swap(false, Ordering::SeqCst) {
                            continue;
                        }
                        if let Some(reload) = &reload {
                            let started = std::time::Instant::now();
                            match reload().await {
                                Err(e) => {
                                    log::error("Catalog image fingerprints reload failed", &[("error", &e)]);
                                    dirty.store(true, Ordering::SeqCst);
                                }
                                Ok(()) => log::info("Catalog image fingerprints reloaded", &[("duration_ms", &started.elapsed().as_millis().to_string())]),
                            }
                        }
                        if let Err(e) = reporter.report(&pctx).await {
                            log::warn("Catalog fingerprint progress unavailable", &[("error", &e.msg)]);
                        }
                    }
                }));
            }
        }
    }
    for t in tasks {
        let _ = t.await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_bool_like_go() {
        assert_eq!(parse_bool("T"), Some(true));
        assert_eq!(parse_bool("False"), Some(false));
        assert_eq!(parse_bool("yes"), None);
    }
}
