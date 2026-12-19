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

//! internal/worker price jobs (DataSyncWorker's price half): the daily bulk
//! exports, the hourly tracked-card sync and the Pokémon backfill.
//!
//! Entry point: [`run_price_workers`]. The metadata and fingerprint loops of the
//! Go DataSyncWorker are not part of this module, and OnSyncComplete (the legacy
//! cards-cache reload) has no Rust counterpart yet.
use crate::{
    app::App,
    log,
    prices::{PriceClient, bulk::BulkSource, fx::EurRate, normalize_game},
};
use sqlx::PgPool;
use std::{collections::HashMap, env, sync::Mutex, time::Duration};
use tokio_util::sync::CancellationToken;

pub mod backfill;
pub mod bulk;
pub mod matching;
pub mod policy;
pub mod sync;
#[cfg(test)]
mod dbtest;

/// The Worker section of internal/config plus the checks of validateRuntimeConfig
/// and DataSyncConfig.validate that concern prices.
#[derive(Debug, Clone)]
pub struct Config {
    pub price_sync_minutes: i64,
    pub requests_per_second: f64,
    pub request_burst: i64,
    pub retry_attempts: i64,
    pub retry_base_delay_ms: i64,
    pub circuit_failures: i64,
    pub circuit_cooldown_sec: i64,
    pub max_price_ratio: f64,
    pub history_retention_days: i64,
    pub failure_path: String,
    pub eur_fallback: bool,
    pub backfill_batch: i64,
    pub backfill_rps: f64,
    pub tracked_limit: i64,
    pub bulk_interval_hours: i64,
}

fn var<T: std::str::FromStr>(name: &str, default: T) -> Result<T, String> {
    match env::var(name) {
        Ok(v) if !v.is_empty() => v.parse().map_err(|_| format!("config error: invalid {name}={v:?}")),
        _ => Ok(default),
    }
}

/// strconv.ParseBool (cleanenv).
fn var_bool(name: &str, default: bool) -> Result<bool, String> {
    match env::var(name) {
        Ok(v) if !v.is_empty() => match v.as_str() {
            "1" | "t" | "T" | "TRUE" | "true" | "True" => Ok(true),
            "0" | "f" | "F" | "FALSE" | "false" | "False" => Ok(false),
            _ => Err(format!("config error: invalid {name}={v:?}")),
        },
        _ => Ok(default),
    }
}

impl Config {
    pub fn from_env() -> Result<Self, String> {
        let c = Config {
            price_sync_minutes: var("PRICE_SYNC_INTERVAL_MINUTES", 60)?,
            requests_per_second: var("WORKER_REQUESTS_PER_SECOND", 0.5)?,
            request_burst: var("WORKER_REQUEST_BURST", 1)?,
            retry_attempts: var("WORKER_RETRY_ATTEMPTS", 3)?,
            retry_base_delay_ms: var("WORKER_RETRY_BASE_DELAY_MS", 1000)?,
            circuit_failures: var("WORKER_CIRCUIT_FAILURES", 3)?,
            circuit_cooldown_sec: var("WORKER_CIRCUIT_COOLDOWN_SECONDS", 300)?,
            max_price_ratio: var("WORKER_MAX_PRICE_RATIO", 5.0)?,
            history_retention_days: var("PRICE_HISTORY_RETENTION_DAYS", 730)?,
            failure_path: var("WORKER_FAILURE_PATH", "data/worker-failures.jsonl".to_string())?,
            eur_fallback: var_bool("PRICE_EUR_FALLBACK", true)?,
            backfill_batch: var("PRICE_BACKFILL_BATCH", 25000)?,
            backfill_rps: var("PRICE_BACKFILL_REQUESTS_PER_SECOND", 6.0)?,
            tracked_limit: var("PRICE_TRACKED_LIMIT", 100)?,
            bulk_interval_hours: var("PRICE_BULK_INTERVAL_HOURS", 24)?,
        };
        c.validate()?;
        Ok(c)
    }

    pub fn validate(&self) -> Result<(), String> {
        let checks: [(bool, &str); 13] = [
            (self.price_sync_minutes < 1, "PRICE_SYNC_INTERVAL_MINUTES must be positive"),
            (self.backfill_batch < 0, "PRICE_BACKFILL_BATCH must not be negative"),
            (self.backfill_rps < 0.0, "PRICE_BACKFILL_REQUESTS_PER_SECOND must not be negative"),
            (self.tracked_limit < 0, "PRICE_TRACKED_LIMIT must not be negative"),
            (self.bulk_interval_hours < 0, "PRICE_BULK_INTERVAL_HOURS must not be negative"),
            (self.retry_attempts < 1, "worker: retry attempts must be positive"),
            (self.retry_base_delay_ms < 0, "worker: retry delay cannot be negative"),
            (self.circuit_failures < 1, "worker: circuit failure threshold must be positive"),
            (self.circuit_cooldown_sec < 0, "worker: circuit cooldown cannot be negative"),
            (self.requests_per_second < 0.0 || self.request_burst < 0, "worker: request limits cannot be negative"),
            (self.max_price_ratio != 0.0 && self.max_price_ratio <= 1.0, "worker: maximum price ratio must exceed one"),
            (self.history_retention_days < 0, "worker: history retention cannot be negative"),
            (self.failure_path.trim().is_empty() || self.failure_path.trim() == ".", "worker: failure sink path is empty"),
        ];
        match checks.iter().find(|c| c.0) {
            Some((_, msg)) => Err(msg.to_string()),
            None => Ok(()),
        }
    }

    #[cfg(test)]
    pub fn test_default() -> Self {
        Config {
            price_sync_minutes: 60,
            requests_per_second: 0.5,
            request_burst: 1,
            retry_attempts: 3,
            retry_base_delay_ms: 1000,
            circuit_failures: 3,
            circuit_cooldown_sec: 300,
            max_price_ratio: 5.0,
            history_retention_days: 730,
            failure_path: "data/worker-failures.jsonl".into(),
            eur_fallback: true,
            backfill_batch: 25000,
            backfill_rps: 6.0,
            tracked_limit: 100,
            bulk_interval_hours: 24,
        }
    }

    fn interval(&self) -> Duration {
        Duration::from_secs(self.price_sync_minutes as u64 * 60)
    }

    /// bulkPriceInterval: zero keeps the daily default.
    fn bulk_interval(&self) -> Duration {
        if self.bulk_interval_hours > 0 { Duration::from_secs(self.bulk_interval_hours as u64 * 3600) } else { Duration::from_secs(24 * 3600) }
    }
}

#[derive(Default)]
pub struct BackfillState {
    pub cursor: String,
    pub usd_first: bool,
}

pub struct Worker {
    pub db: PgPool,
    pub clients: HashMap<String, Vec<PriceClient>>,
    pub bulk_sources: Vec<BulkSource>,
    pub eur_rate: Option<EurRate>,
    pub cfg: Config,
    pub limiter: policy::Limiter,
    pub backfill_limiter: policy::Limiter,
    pub circuits: Mutex<HashMap<String, policy::Circuit>>,
    /// backfillRunning + backfillCursor + backfillUSDFirst; try_lock is the CAS.
    pub backfill: tokio::sync::Mutex<BackfillState>,
    pub failures: Option<policy::FailureSink>,
    pub token: CancellationToken,
}

impl Worker {
    pub fn new(db: PgPool, cfg: Config, token: CancellationToken) -> Self {
        let clients = crate::prices::api::default_clients().into_iter().map(|(g, c)| (normalize_game(g), c)).collect();
        Worker {
            db,
            clients,
            bulk_sources: crate::prices::bulk::default_sources(),
            eur_rate: cfg.eur_fallback.then(EurRate::new),
            limiter: policy::Limiter::new(cfg.requests_per_second, cfg.request_burst),
            backfill_limiter: policy::Limiter::new(if cfg.backfill_rps <= 0.0 { 2.0 } else { cfg.backfill_rps }, 1),
            circuits: Mutex::default(),
            backfill: tokio::sync::Mutex::default(),
            failures: policy::FailureSink::new(&cfg.failure_path).ok(),
            cfg,
            token,
        }
    }

    /// acquireCycle: the advisory lease "rcard:data-sync:<name>". Ok(None) = another replica owns it.
    async fn acquire_cycle(&self, name: &str) -> Result<Option<policy::Lease>, String> {
        policy::acquire(&self.db, &format!("rcard:data-sync:{name}")).await
    }

    async fn release_cycle(&self, lease: policy::Lease, name: &str) {
        if let Err(e) = lease.release().await {
            log::error("Sync: Failed to release cycle lease", &[("cycle", name), ("error", &e)]);
        }
    }

    /// waitForContext: false when the worker is shutting down.
    async fn wait(&self, d: Duration) -> bool {
        tokio::select! {
            _ = tokio::time::sleep(d) => true,
            _ = self.token.cancelled() => false,
        }
    }

    fn store_failure(&self, record: policy::FailureRecord) {
        if let Some(sink) = &self.failures
            && let Err(e) = sink.store(&record)
        {
            log::error("Sync: Failed to persist worker failure", &[("operation", &record.operation), ("error", &e)]);
        }
    }

    /// Runs a cycle until it finishes or the worker shuts down.
    async fn until_cancelled<F: std::future::Future<Output = ()>>(&self, f: F) {
        tokio::select! {
            _ = f => {}
            _ = self.token.cancelled() => {}
        }
    }
}

/// Starts the price loops of DataSyncWorker.Start with Go's cadence: bulk exports
/// 30 s after startup and every PRICE_BULK_INTERVAL_HOURS, the tracked-card sync
/// every PRICE_SYNC_INTERVAL_MINUTES (each followed by a backfill pass), and a
/// first backfill pass 2 min after startup. Returns when `shutdown` is cancelled
/// and every loop has stopped. A configuration error is logged and nothing runs;
/// call [`Config::from_env`] at startup to fail fast instead.
pub async fn run_price_workers(app: App, shutdown: CancellationToken) {
    let Some(db) = app.db.clone() else {
        log::error("Price workers: no database configured", &[]);
        return;
    };
    let cfg = match Config::from_env() {
        Ok(c) => c,
        Err(e) => {
            log::error("Price workers: invalid configuration", &[("error", &e)]);
            return;
        }
    };
    if let Err(e) = policy::FailureSink::new(&cfg.failure_path) {
        log::error("Price workers: invalid configuration", &[("error", &e)]);
        return;
    }
    run(std::sync::Arc::new(Worker::new(db, cfg, shutdown))).await;
}

pub async fn run(w: std::sync::Arc<Worker>) {
    let interval = w.cfg.interval();
    log::info("Data Sync Worker starting", &[("interval", &log::go_duration(interval))]);
    let mut tasks = tokio::task::JoinSet::new();
    if w.cfg.backfill_batch > 0 {
        let w = w.clone();
        tasks.spawn(async move {
            if w.wait(Duration::from_secs(120)).await {
                w.until_cancelled(w.backfill_prices()).await;
            }
        });
    }
    if !w.bulk_sources.is_empty() {
        let w = w.clone();
        tasks.spawn(async move {
            if w.wait(Duration::from_secs(30)).await {
                w.until_cancelled(w.sync_bulk_prices()).await;
            }
        });
    }
    // time.Ticker: the first tick comes one period after the start.
    let start = tokio::time::Instant::now();
    let mut prices = tokio::time::interval_at(start + interval, interval);
    let mut bulk = tokio::time::interval_at(start + w.cfg.bulk_interval(), w.cfg.bulk_interval());
    prices.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    bulk.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = w.token.cancelled() => {
                log::info("Data Sync Worker stopping (context cancelled)", &[]);
                break;
            }
            _ = prices.tick() => {
                w.until_cancelled(w.sync_prices()).await;
                if w.cfg.backfill_batch > 0 && !w.token.is_cancelled() {
                    let w = w.clone();
                    tasks.spawn(async move { w.until_cancelled(w.backfill_prices()).await });
                }
            }
            _ = bulk.tick() => w.until_cancelled(w.sync_bulk_prices()).await,
        }
    }
    while tasks.join_next().await.is_some() {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_validation_matches_go() {
        let mut c = Config::test_default();
        assert!(c.validate().is_ok());
        assert_eq!(c.bulk_interval(), Duration::from_secs(86400));
        c.bulk_interval_hours = 0;
        assert_eq!(c.bulk_interval(), Duration::from_secs(86400));
        c.backfill_batch = -1;
        assert_eq!(c.validate().unwrap_err(), "PRICE_BACKFILL_BATCH must not be negative");
        c.backfill_batch = 0;
        c.max_price_ratio = 1.0;
        assert_eq!(c.validate().unwrap_err(), "worker: maximum price ratio must exceed one");
    }
}
