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

//! Go: internal/worker/catalog.go, catalog_images.go and cmd/rcard/fingerprint_progress.go.
use super::sync::{RUN_LEASE_TTL, Syncer, panic_message};
use super::*;
use crate::log;
use futures_util::FutureExt;
use futures_util::stream::{FuturesUnordered, StreamExt};
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub type Callback = Arc<dyn Fn() + Send + Sync>;

/// Go: worker.CatalogStateRepository.
pub trait CatalogStateRepository: Repository {
    fn source_state<'a>(&'a self, ctx: &'a Ctx, source_id: &'a str) -> BoxFut<'a, Result<SourceState>>;
}

impl CatalogStateRepository for repo::PostgresRepository {
    fn source_state<'a>(&'a self, ctx: &'a Ctx, source_id: &'a str) -> BoxFut<'a, Result<SourceState>> {
        Box::pin(repo::PostgresRepository::source_state(self, ctx, source_id))
    }
}

/// Go's time.Duration String for any length ("6m30s", "1h0m0s", "1.5s", "250ms").
pub fn go_duration(d: Duration) -> String {
    if d < Duration::from_secs(1) {
        return log::go_duration(d);
    }
    let total = d.as_nanos();
    let h = total / 3_600_000_000_000;
    let m = total / 60_000_000_000 % 60;
    let s = Duration::from_nanos((total % 60_000_000_000) as u64);
    let secs = if s.is_zero() { "0s".to_string() } else { log::go_duration(s) };
    // log::go_duration prints sub-second remainders in ms/µs; Go keeps seconds here.
    let secs = if s < Duration::from_secs(1) && !s.is_zero() {
        let frac = format!("{:09}", s.subsec_nanos());
        format!("0.{}s", frac.trim_end_matches('0'))
    } else {
        secs
    };
    match (h, m) {
        (0, 0) => secs,
        (0, m) => format!("{m}m{secs}"),
        (h, m) => format!("{h}h{m}m{secs}"),
    }
}

fn round_ms(d: Duration) -> Duration {
    Duration::from_millis(((d.as_nanos() + 500_000) / 1_000_000) as u64)
}

/// A weekly full run, measured from the last full attempt (Go: fullSyncDue).
const FULL_SYNC_INTERVAL: Duration = Duration::from_secs(7 * 24 * 3600);

pub fn full_sync_due(state: &SourceState, now: chrono::DateTime<chrono::Utc>) -> bool {
    match state.last_full_attempt_at {
        None => true,
        Some(at) => now.signed_duration_since(at).to_std().unwrap_or(Duration::ZERO) >= FULL_SYNC_INTERVAL,
    }
}

pub fn synced_record_count(state: &SourceState, completion: &Completion) -> i64 {
    if completion.fetch.not_modified { state.last_record_count } else { completion.fetch.count }
}

/// Go: worker.SourceWorker — one source, its own schedule.
pub struct SourceWorker {
    provider: Arc<dyn Provider>,
    repo: Arc<dyn CatalogStateRepository>,
    batch_size: usize,
    interval: Duration,
    on_changed: Option<Callback>,
}

impl SourceWorker {
    pub fn new(repo: Arc<dyn CatalogStateRepository>, provider: Arc<dyn Provider>, batch_size: usize, interval: Duration, on_changed: Option<Callback>) -> SourceWorker {
        let interval = if interval.is_zero() { Duration::from_secs(6 * 3600) } else { interval };
        SourceWorker { provider, repo, batch_size, interval, on_changed }
    }

    pub async fn run(&self, ctx: &Ctx, jitter: Duration, sem: Arc<tokio::sync::Semaphore>) {
        if !jitter.is_zero() && ctx.sleep(jitter).await.is_err() {
            return;
        }
        let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + self.interval, self.interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            let permit = tokio::select! {
                _ = ctx.done() => {
                    log::log(log::Level::Debug, "Source worker stopping", &[("source", &self.provider.id()), ("game", self.provider.game().as_str())]);
                    return;
                }
                res = sem.acquire() => match res {
                    Ok(p) => p,
                    Err(_) => return,
                }
            };
            let busy = self.execute_sync(ctx).await;
            drop(permit);
            let wait = async {
                if busy {
                    // The holder renews or loses its lease within RunLeaseTTL.
                    tokio::time::sleep(RUN_LEASE_TTL).await
                } else {
                    ticker.tick().await;
                }
            };
            tokio::select! {
                _ = ctx.done() => {
                    log::log(log::Level::Debug, "Source worker stopping", &[("source", &self.provider.id()), ("game", self.provider.game().as_str())]);
                    return;
                }
                _ = wait => {}
            }
        }
    }

    /// One sync; true when skipped because another process holds the source.
    pub async fn execute_sync(&self, ctx: &Ctx) -> bool {
        let id = self.provider.id();
        let game = self.provider.game();
        match AssertUnwindSafe(self.sync_once(ctx, &id, game)).catch_unwind().await {
            Ok(busy) => busy,
            Err(payload) => {
                log::error("Catalog: source worker recovered from panic", &[("source", &id), ("game", game.as_str()), ("panic", &panic_message(&payload))]);
                false
            }
        }
    }

    async fn sync_once(&self, ctx: &Ctx, id: &str, game: Game) -> bool {
        if ctx.err().is_some() {
            return false;
        }
        let state = match self.repo.source_state(ctx, id).await {
            Ok(s) => s,
            Err(e) => {
                log::error("Catalog: failed to load source state", &[("source", id), ("error", &e.msg)]);
                return false;
            }
        };
        let mode = if full_sync_due(&state, chrono::Utc::now()) { SyncMode::Full } else { SyncMode::Incremental };
        let started = Instant::now();
        let previous = state.last_record_count.to_string();
        log::info("Catalog: source sync starting", &[("source", id), ("game", game.as_str()), ("mode", mode.as_str()), ("previous_records", &previous)]);
        let syncer = Syncer::new(self.repo.as_ref(), self.batch_size);
        let result = syncer.sync(ctx, self.provider.as_ref(), mode, state.fetch_request(mode)).await;
        let completion = match result {
            Err(e) if e.is(Kind::SourceBusy) => {
                log::info("Catalog: source sync skipped, another process holds it", &[("source", id), ("game", game.as_str()), ("mode", mode.as_str())]);
                return true;
            }
            Err(e) => {
                log::error(
                    "Catalog: source sync failed",
                    &[("source", id), ("game", game.as_str()), ("mode", mode.as_str()), ("previous_records", &previous), ("duration", &go_duration(round_ms(started.elapsed()))), ("error", &e.msg)],
                );
                return false;
            }
            Ok(c) => c,
        };
        let ch = &completion.changes;
        if (ch.cards_inserted > 0 || ch.cards_updated > 0 || ch.cards_deactivated > 0 || ch.images_inserted > 0 || ch.images_updated > 0)
            && let Some(cb) = &self.on_changed
        {
            cb();
        }
        let n = |v: i64| v.to_string();
        log::info(
            "Catalog: source sync complete",
            &[
                ("source", id),
                ("game", game.as_str()),
                ("mode", mode.as_str()),
                ("duration", &go_duration(round_ms(started.elapsed()))),
                ("records", &n(synced_record_count(&state, &completion))),
                ("fetched_records", &n(completion.fetch.count)),
                ("previous_records", &previous),
                ("not_modified", &completion.fetch.not_modified.to_string()),
                ("upstream_version", &completion.fetch.upstream_version),
                ("cards_inserted", &n(ch.cards_inserted)),
                ("cards_updated", &n(ch.cards_updated)),
                ("printings_inserted", &n(ch.printings_inserted)),
                ("printings_updated", &n(ch.printings_updated)),
                ("images_inserted", &n(ch.images_inserted)),
                ("images_updated", &n(ch.images_updated)),
                ("cards_deactivated", &n(ch.cards_deactivated)),
                ("printings_deactivated", &n(ch.printings_deactivated)),
            ],
        );
        false
    }
}

/// Go: worker.CatalogWorker — one independent task per source.
pub struct CatalogWorker {
    workers: Vec<Arc<SourceWorker>>,
}

impl CatalogWorker {
    pub fn new(repo: Arc<dyn CatalogStateRepository>, providers: Vec<Arc<dyn Provider>>, batch_size: usize, interval: Duration, on_changed: Option<Callback>) -> CatalogWorker {
        let workers = providers.into_iter().map(|p| Arc::new(SourceWorker::new(repo.clone(), p, batch_size, interval, on_changed.clone()))).collect();
        CatalogWorker { workers }
    }

    /// Runs until ctx ends, then waits for every source task.
    pub async fn start(&self, ctx: &Ctx) {
        if self.workers.is_empty() {
            return;
        }
        let sem = Arc::new(tokio::sync::Semaphore::new(4));
        let mut tasks = Vec::new();
        for (i, worker) in self.workers.iter().enumerate() {
            let (worker, ctx, sem) = (worker.clone(), ctx.clone(), sem.clone());
            // Stagger initial starts to avoid a thundering herd.
            let jitter = Duration::from_millis(i as u64 * 500);
            tasks.push(tokio::spawn(async move { worker.run(&ctx, jitter, sem).await }));
        }
        ctx.done().await;
        log::info("Catalog worker stopping", &[]);
        for t in tasks {
            let _ = t.await;
        }
    }
}

// ---- image worker ----

/// Go: worker.CatalogImageProcessor.
pub trait CatalogImageProcessor: Send + Sync {
    fn process<'a>(&'a self, ctx: &'a Ctx, job: &'a ImageJob) -> BoxFut<'a, Result<ReadyImage>>;
}

impl CatalogImageProcessor for image::ImageProcessor {
    fn process<'a>(&'a self, ctx: &'a Ctx, job: &'a ImageJob) -> BoxFut<'a, Result<ReadyImage>> {
        Box::pin(image::ImageProcessor::process(self, ctx, job))
    }
}

#[derive(Default, Clone)]
pub struct CatalogImageWorkerConfig {
    pub owner: String,
    pub batch_size: i64,
    pub concurrency: i64,
    pub lease_duration: Duration,
    pub poll_interval: Duration,
    pub max_attempts: i32,
    pub retry_base: Duration,
    pub retry_maximum: Duration,
    pub on_changed: Option<Arc<dyn Fn(i64) + Send + Sync>>,
}

pub struct CatalogImageWorker {
    queue: Arc<dyn ImageQueue>,
    processor: Arc<dyn CatalogImageProcessor>,
    cfg: CatalogImageWorkerConfig,
    now: fn() -> chrono::DateTime<chrono::Utc>,
}

impl CatalogImageWorker {
    pub fn new(queue: Arc<dyn ImageQueue>, processor: Arc<dyn CatalogImageProcessor>, mut c: CatalogImageWorkerConfig) -> Result<CatalogImageWorker> {
        if c.owner.is_empty() {
            return Err(Error::new("catalog image worker: owner is required"));
        }
        if c.batch_size <= 0 {
            c.batch_size = 8;
        }
        if c.concurrency == 0 {
            c.concurrency = 4;
        }
        if !(1..=8).contains(&c.concurrency) {
            return Err(Error::new("catalog image worker: concurrency must be between 1 and 8"));
        }
        // Avoid leasing a long backlog whose leases expire before processing starts.
        c.batch_size = c.batch_size.min(2 * c.concurrency);
        if c.lease_duration.is_zero() {
            c.lease_duration = Duration::from_secs(120);
        }
        if c.poll_interval.is_zero() {
            c.poll_interval = Duration::from_secs(5);
        }
        if c.max_attempts <= 0 {
            c.max_attempts = 8;
        }
        if c.retry_base.is_zero() {
            c.retry_base = Duration::from_secs(30);
        }
        if c.retry_maximum.is_zero() {
            c.retry_maximum = Duration::from_secs(6 * 3600);
        }
        if c.retry_maximum < c.retry_base {
            return Err(Error::new("catalog image worker: retry maximum cannot be shorter than retry base"));
        }
        Ok(CatalogImageWorker { queue, processor, cfg: c, now: chrono::Utc::now })
    }

    /// Runs cycles until ctx ends (returns ctx.Err()).
    pub async fn run(&self, ctx: &Ctx) -> Error {
        loop {
            let (processed, err) = self.run_once(ctx).await;
            if let Some(e) = &err {
                if let Some(ce) = ctx.err() {
                    return ce;
                }
                log::error("Catalog image worker cycle failed", &[("error", &e.msg)]);
            }
            if err.is_none() && processed > 0 {
                continue;
            }
            if let Err(e) = ctx.sleep(self.cfg.poll_interval).await {
                return e;
            }
        }
    }

    /// One lease + process cycle: (processed, joined errors).
    pub async fn run_once(&self, ctx: &Ctx) -> (i64, Option<Error>) {
        if let Some(e) = ctx.err() {
            return (0, Some(e));
        }
        let started = Instant::now();
        let jobs = match self.queue.lease_image_jobs(ctx, &self.cfg.owner, self.cfg.batch_size, self.cfg.lease_duration).await {
            Ok(j) => j,
            Err(e) => return (0, Some(e.wrap("catalog image worker: leasing jobs"))),
        };
        let lease_ms = started.elapsed().as_millis();
        if jobs.is_empty() {
            return (0, ctx.err());
        }
        let conc = self.cfg.concurrency.to_string();
        log::log(log::Level::Debug, "Catalog image batch started", &[("leased", &jobs.len().to_string()), ("concurrency", &conc)]);

        let persist = tokio::sync::Mutex::new((0i64, 0i64, Duration::ZERO, Duration::ZERO)); // processed, ready, process, persist
        let mut errors: Vec<Option<Error>> = vec![None; jobs.len()];
        let mut in_flight = FuturesUnordered::new();
        let mut next = 0;
        loop {
            while next < jobs.len() && in_flight.len() < self.cfg.concurrency as usize {
                if ctx.err().is_some() {
                    next = jobs.len();
                    break;
                }
                let (index, job) = (next, &jobs[next]);
                let persist = &persist;
                in_flight.push(async move {
                    if let Some(e) = ctx.err() {
                        return (index, Some(e));
                    }
                    let process_started = Instant::now();
                    let outcome = self.processor.process(ctx, job).await;
                    let elapsed = process_started.elapsed();
                    // Publish each result promptly, but serialize database writes and counters.
                    let mut p = persist.lock().await;
                    p.2 += elapsed;
                    if let Some(e) = ctx.err() {
                        return (index, Some(e));
                    }
                    let persist_started = Instant::now();
                    let is_ready = outcome.is_ok();
                    let err = self.record_outcome(ctx, job, outcome).await.err();
                    p.3 += persist_started.elapsed();
                    if err.is_none() {
                        p.0 += 1;
                        if is_ready {
                            p.1 += 1;
                        }
                    }
                    (index, err)
                });
                next += 1;
            }
            match in_flight.next().await {
                Some((index, err)) => errors[index] = err,
                None => break,
            }
        }
        drop(in_flight);
        let (processed, ready, process_total, persist_total) = *persist.lock().await;
        if processed > 0
            && let Some(cb) = &self.cfg.on_changed
        {
            cb(processed);
        }
        log::info(
            "Catalog image batch finished",
            &[
                ("leased", &jobs.len().to_string()),
                ("concurrency", &conc),
                ("ready", &ready.to_string()),
                ("failed", &(processed - ready).to_string()),
                ("uncommitted", &(jobs.len() as i64 - processed).to_string()),
                ("duration_ms", &started.elapsed().as_millis().to_string()),
                ("lease_ms", &lease_ms.to_string()),
                ("process_total_ms", &process_total.as_millis().to_string()),
                ("persist_total_ms", &persist_total.as_millis().to_string()),
            ],
        );
        errors.push(ctx.err());
        let joined = errors.into_iter().flatten().reduce(|a, b| a.join(b));
        (processed, joined)
    }

    async fn record_outcome(&self, ctx: &Ctx, job: &ImageJob, outcome: Result<ReadyImage>) -> Result<()> {
        let process_err = match outcome {
            Ok(mut ready) => {
                ready.image_id = job.id;
                ready.lease_owner = self.cfg.owner.clone();
                return self.queue.mark_image_ready(ctx, ready).await.map_err(|e| e.wrap(format!("image {} ready", job.id)));
            }
            Err(e) => e,
        };
        let mut failure = ImageFailure { image_id: job.id, lease_owner: self.cfg.owner.clone(), kind: classify_image_error(&process_err), retry_at: None, cause: process_err };
        if failure.kind == ImageFailureKind::Retryable {
            if job.attempts >= self.cfg.max_attempts {
                failure.kind = ImageFailureKind::Permanent;
            } else {
                let delay = retry_delay(job.attempts, self.cfg.retry_base, self.cfg.retry_maximum);
                failure.retry_at = Some((self.now)() + chrono::Duration::from_std(delay).unwrap_or_default());
            }
        }
        self.queue.mark_image_failed(ctx, failure).await.map_err(|e| e.wrap(format!("image {} failed", job.id)))
    }
}

// ---- fingerprint progress (Go: cmd/rcard/fingerprint_progress.go) ----

pub struct ProgressReporter {
    repo: Arc<repo::PostgresRepository>,
    last_at: Option<Instant>,
    last_ready: i64,
}

fn one_decimal(v: f64) -> String {
    let r = (v * 10.0).round() / 10.0;
    format!("{r}")
}

impl ProgressReporter {
    pub fn new(repo: Arc<repo::PostgresRepository>) -> ProgressReporter {
        ProgressReporter { repo, last_at: None, last_ready: 0 }
    }

    pub async fn report(&mut self, ctx: &Ctx) -> Result<()> {
        let q = ctx.with_timeout(Duration::from_secs(5));
        let progress = self.repo.image_progress(&q).await?;
        let attrs = progress_attrs(&progress, self.last_at.map(|t| (t.elapsed(), self.last_ready)));
        let refs: Vec<(&str, &str)> = attrs.iter().map(|(k, v)| (*k, v.as_str())).collect();
        log::info("Catalog fingerprint generation progress", &refs);
        self.last_at = Some(Instant::now());
        self.last_ready = progress.ready;
        Ok(())
    }
}

/// The attributes of one progress line; `previous` is (elapsed since last report, last ready).
pub fn progress_attrs(p: &ImageProgress, previous: Option<(Duration, i64)>) -> Vec<(&'static str, String)> {
    let remaining = p.remaining();
    let status = if p.total == 0 {
        "idle"
    } else if remaining == 0 {
        "complete"
    } else {
        "running"
    };
    let mut a = vec![
        ("status", status.to_string()),
        ("total_images", p.total.to_string()),
        ("ready_images", p.ready.to_string()),
        ("remaining_images", remaining.to_string()),
        ("processing_images", p.processing.to_string()),
        ("pending_images", p.pending.to_string()),
        ("retryable_images", p.retryable.to_string()),
        ("failed_images", p.failed.to_string()),
        ("unavailable_images", p.unavailable.to_string()),
        ("fingerprints", p.fingerprints.to_string()),
        ("ready_percent", one_decimal(p.ready_percent())),
    ];
    if let Some((elapsed, last_ready)) = previous {
        let generated = (p.ready - last_ready).max(0);
        a.push(("generated_since_last", generated.to_string()));
        if generated > 0 && !elapsed.is_zero() {
            let rate = generated as f64 / (elapsed.as_secs_f64() / 60.0);
            a.push(("rate_per_minute", one_decimal(rate)));
            if remaining > 0 {
                let eta = Duration::from_secs_f64(60.0 * remaining as f64 / rate);
                let eta = Duration::from_secs((eta.as_millis() as u64 + 500) / 1000);
                a.push(("eta", go_duration(eta)));
            }
        }
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn durations_like_go() {
        for (d, want) in [
            (Duration::from_secs(390), "6m30s"),
            (Duration::from_secs(3600), "1h0m0s"),
            (Duration::from_millis(1500), "1.5s"),
            (Duration::from_millis(61_005), "1m1.005s"),
            (Duration::from_millis(60_500), "1m0.5s"),
            (Duration::from_millis(250), "250ms"),
        ] {
            assert_eq!(go_duration(d), want);
        }
    }

    #[test]
    fn progress_line_matches_go_test() {
        let p = ImageProgress { total: 100, ready: 35, pending: 65, fingerprints: 105, ..Default::default() };
        let a = progress_attrs(&p, Some((Duration::from_secs(60), 25)));
        let line: Vec<String> = a.iter().map(|(k, v)| format!("{k}={v}")).collect();
        for field in ["status=running", "total_images=100", "ready_images=35", "remaining_images=65", "fingerprints=105", "ready_percent=35", "generated_since_last=10", "rate_per_minute=10", "eta=6m30s"] {
            assert!(line.contains(&field.to_string()), "{field} in {line:?}");
        }
    }

    #[test]
    fn synced_count_and_full_due() {
        let state = SourceState { last_record_count: 7, ..Default::default() };
        let nm = Completion { fetch: FetchResult { not_modified: true, count: 0, ..Default::default() }, ..Default::default() };
        assert_eq!(synced_record_count(&state, &nm), 7);
        let c = Completion { fetch: FetchResult { count: 3, ..Default::default() }, ..Default::default() };
        assert_eq!(synced_record_count(&state, &c), 3);
        let now = chrono::Utc::now();
        assert!(full_sync_due(&state, now));
        let recent = SourceState { last_full_attempt_at: Some(now - chrono::Duration::days(6)), ..Default::default() };
        assert!(!full_sync_due(&recent, now));
        let old = SourceState { last_full_attempt_at: Some(now - chrono::Duration::days(7)), ..Default::default() };
        assert!(full_sync_due(&old, now));
    }

    #[derive(Default)]
    struct Queue {
        jobs: Vec<ImageJob>,
        ready: Mutex<Vec<ReadyImage>>,
        failures: Mutex<Vec<ImageFailure>>,
    }

    impl ImageQueue for Queue {
        fn lease_image_jobs<'a>(&'a self, _: &'a Ctx, _: &'a str, _: i64, _: Duration) -> BoxFut<'a, Result<Vec<ImageJob>>> {
            Box::pin(async { Ok(self.jobs.clone()) })
        }
        fn mark_image_ready<'a>(&'a self, _: &'a Ctx, r: ReadyImage) -> BoxFut<'a, Result<()>> {
            self.ready.lock().unwrap().push(r);
            Box::pin(async { Ok(()) })
        }
        fn mark_image_failed<'a>(&'a self, _: &'a Ctx, f: ImageFailure) -> BoxFut<'a, Result<()>> {
            self.failures.lock().unwrap().push(f);
            Box::pin(async { Ok(()) })
        }
    }

    struct Proc;
    impl CatalogImageProcessor for Proc {
        fn process<'a>(&'a self, _: &'a Ctx, job: &'a ImageJob) -> BoxFut<'a, Result<ReadyImage>> {
            Box::pin(async move {
                match job.id {
                    1 => Ok(ReadyImage { local_path: "one.png".into(), content_sha256: "ab".repeat(32), mime_type: "image/png".into(), width: 1, height: 1, byte_size: 1, ..Default::default() }),
                    2 => Err(image_error(ImageFailureKind::Unavailable, Error::new("not found"))),
                    _ => Err(image_error(ImageFailureKind::Retryable, Error::new("upstream unavailable"))),
                }
            })
        }
    }

    fn worker(q: Arc<Queue>, max_attempts: i32) -> CatalogImageWorker {
        CatalogImageWorker::new(q, Arc::new(Proc), CatalogImageWorkerConfig { owner: "worker-a".into(), max_attempts, ..Default::default() }).unwrap()
    }

    #[tokio::test]
    async fn run_once_records_outcomes() {
        let q = Arc::new(Queue { jobs: vec![ImageJob { id: 1, ..Default::default() }, ImageJob { id: 2, ..Default::default() }, ImageJob { id: 3, attempts: 1, ..Default::default() }], ..Default::default() });
        let (processed, err) = worker(q.clone(), 0).run_once(&Ctx::background()).await;
        assert!(err.is_none(), "{err:?}");
        assert_eq!(processed, 3);
        let ready = q.ready.lock().unwrap();
        assert_eq!((ready.len(), ready[0].image_id, ready[0].lease_owner.as_str()), (1, 1, "worker-a"));
        let mut f = q.failures.lock().unwrap().clone();
        f.sort_by_key(|f| f.image_id);
        assert_eq!((f[0].kind, f[0].retry_at.is_none()), (ImageFailureKind::Unavailable, true));
        assert_eq!((f[1].kind, f[1].retry_at.is_some()), (ImageFailureKind::Retryable, true));
    }

    #[tokio::test]
    async fn stops_retrying_at_attempt_limit_and_honors_cancel() {
        let q = Arc::new(Queue { jobs: vec![ImageJob { id: 3, attempts: 4, ..Default::default() }], ..Default::default() });
        worker(q.clone(), 4).run_once(&Ctx::background()).await;
        {
            let f = q.failures.lock().unwrap();
            assert_eq!((f.len(), f[0].kind, f[0].retry_at.is_none()), (1, ImageFailureKind::Permanent, true));
        }

        let q = Arc::new(Queue { jobs: vec![ImageJob { id: 1, ..Default::default() }], ..Default::default() });
        let ctx = Ctx::background().with_cancel();
        ctx.cancel(None);
        let (_, err) = worker(q, 0).run_once(&ctx).await;
        assert!(err.unwrap().is(Kind::Canceled));
    }

    #[test]
    fn config_validation() {
        let q: Arc<dyn ImageQueue> = Arc::new(Queue::default());
        let p: Arc<dyn CatalogImageProcessor> = Arc::new(Proc);
        let mk = |c: CatalogImageWorkerConfig| CatalogImageWorker::new(q.clone(), p.clone(), c).err().map(|e| e.msg);
        assert_eq!(mk(CatalogImageWorkerConfig::default()).as_deref(), Some("catalog image worker: owner is required"));
        assert_eq!(mk(CatalogImageWorkerConfig { owner: "o".into(), concurrency: 9, ..Default::default() }).as_deref(), Some("catalog image worker: concurrency must be between 1 and 8"));
        let w = CatalogImageWorker::new(q.clone(), p.clone(), CatalogImageWorkerConfig { owner: "o".into(), batch_size: 100, concurrency: 2, ..Default::default() }).unwrap();
        assert_eq!(w.cfg.batch_size, 4);
    }
}
