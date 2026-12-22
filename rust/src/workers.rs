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

//! Background worker supervision and worker configuration; ports cmd/rcard/workers.go.
use crate::config::Config;
use std::future::Future;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

/// workerCtx + workerCancel + the backgroundWorkers WaitGroup.
pub struct Supervisor {
    cancel: CancellationToken,
    tasks: JoinSet<()>,
}

impl Supervisor {
    pub fn new() -> Self {
        Supervisor { cancel: CancellationToken::new(), tasks: JoinSet::new() }
    }

    #[cfg(test)]
    pub fn token(&self) -> CancellationToken {
        self.cancel.clone()
    }

    /// backgroundWorkers.Add(1); go func() { defer Done(); run(workerCtx) }().
    pub fn spawn<F, Fut>(&mut self, run: F)
    where
        F: FnOnce(CancellationToken) -> Fut,
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.tasks.spawn(run(self.cancel.clone()));
    }

    /// workerCancel().
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// backgroundWorkers.Wait() bounded by the shutdown deadline; false on timeout.
    pub async fn wait(&mut self, until: tokio::time::Instant) -> bool {
        let all = async { while self.tasks.join_next().await.is_some() {} };
        tokio::time::timeout_at(until, all).await.is_ok()
    }
}

/// worker.MetadataTarget.
#[derive(Debug, PartialEq, Eq, Clone)]
pub struct MetadataTarget {
    pub game: String,
    pub language: String,
}

/// parseMetadataTargets.
pub fn parse_metadata_targets(value: &str) -> Vec<MetadataTarget> {
    value
        .split(',')
        .filter_map(|part| {
            let (game, language) = part.trim().split_once(':')?;
            let (game, language) = (crate::scan::scope::normalize_game(game), language.trim().to_lowercase());
            (!game.is_empty() && !language.is_empty()).then_some(MetadataTarget { game, language })
        })
        .collect()
}

/// validateRuntimeConfig; main logs "Invalid worker configuration" and exits 1 on error.
pub fn validate_runtime_config(cfg: &Config) -> Result<(), String> {
    if cfg.session_key.len() < 32 {
        return Err("SESSION_KEY must be at least 32 bytes".into());
    }
    if cfg.scan_timeout_seconds < 1 {
        return Err("SCAN_TIMEOUT_SECONDS must be positive".into());
    }
    if cfg.legacy_metadata_sync && parse_metadata_targets(&cfg.metadata_targets).is_empty() {
        return Err("METADATA_TARGETS must contain game:language entries".into());
    }
    crate::worker::Config::from_app(cfg).validate()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    // TestParseMetadataTargets
    #[test]
    fn metadata_targets() {
        let t = |g: &str, l: &str| MetadataTarget { game: g.into(), language: l.into() };
        assert_eq!(parse_metadata_targets("pokemon:en"), vec![t("pokemon", "en")]);
        assert_eq!(parse_metadata_targets(" pokemon:en , One Piece:JP "), vec![t("pokemon", "en"), t("one_piece", "jp")]);
        for v in ["pokemon", ":en", "pokemon:", ""] {
            assert!(parse_metadata_targets(v).is_empty(), "{v}");
        }
    }

    // TestValidateRuntimeConfig
    #[test]
    fn runtime_config() {
        let valid = || {
            let mut c = Config::for_test();
            (c.scan_timeout_seconds, c.price_sync_minutes, c.metadata_targets) = (75, 60, "pokemon:en".into());
            c
        };
        let cases: Vec<(fn(&mut Config), &str)> = vec![
            (|_| {}, ""),
            (|c| c.session_key = "too-short".into(), "SESSION_KEY"),
            (|c| c.scan_timeout_seconds = 0, "SCAN_TIMEOUT_SECONDS"),
            (|c| c.price_sync_minutes = 0, "PRICE_SYNC_INTERVAL_MINUTES"),
            (|c| (c.legacy_metadata_sync, c.metadata_targets) = (true, "invalid".into()), "METADATA_TARGETS"),
            (|c| (c.legacy_metadata_sync, c.metadata_targets) = (true, "pokemon:en".into()), ""),
            (|c| c.price_backfill_batch = -1, "PRICE_BACKFILL_BATCH"),
            (|c| c.price_backfill_batch = 0, ""),
            (|c| c.price_backfill_rps = -0.1, "PRICE_BACKFILL_REQUESTS_PER_SECOND"),
            (|c| c.price_tracked_limit = -1, "PRICE_TRACKED_LIMIT"),
            (|c| c.price_bulk_interval_hours = -1, "PRICE_BULK_INTERVAL_HOURS"),
            (|c| c.worker_max_price_ratio = 1.0, "maximum price ratio"),
        ];
        for (mutate, want) in cases {
            let mut c = valid();
            mutate(&mut c);
            match validate_runtime_config(&c) {
                Ok(()) => assert!(want.is_empty(), "want error {want}"),
                Err(e) => assert!(!want.is_empty() && e.contains(want), "{e} vs {want}"),
            }
        }
    }

    #[tokio::test]
    async fn supervisor_cancels_and_waits() {
        let mut s = Supervisor::new();
        s.spawn(|stop| async move { stop.cancelled().await });
        s.spawn(|_| async { tokio::time::sleep(Duration::from_secs(60)).await });
        s.cancel();
        assert!(s.token().is_cancelled());
        assert!(!s.wait(tokio::time::Instant::now() + Duration::from_millis(50)).await, "the sleeper ignores cancellation");
        let mut s = Supervisor::new();
        s.spawn(|stop| async move { stop.cancelled().await });
        s.cancel();
        assert!(s.wait(tokio::time::Instant::now() + Duration::from_secs(1)).await);
    }
}
