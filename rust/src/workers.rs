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

//! Background worker supervision and worker configuration; ports cmd/rcard/workers.go,
//! the startBackgroundWorkers wait group and fingerprint_progress.go.
use crate::config::Config;
use std::{future::Future, time::Duration};
use tokio::{sync::watch, task::JoinSet};

#[allow(dead_code)] // used by the worker ports
/// Go's workerCtx: cloneable, `cancelled().await` returns once shutdown starts.
#[derive(Clone)]
pub struct Stop(watch::Receiver<bool>);

#[allow(dead_code)]
impl Stop {
    pub async fn cancelled(&mut self) {
        let _ = self.0.wait_for(|stopped| *stopped).await;
    }
    pub fn is_cancelled(&self) -> bool {
        *self.0.borrow()
    }
}

/// workerCtx + workerCancel + the backgroundWorkers WaitGroup.
pub struct Supervisor {
    cancel: watch::Sender<bool>,
    tasks: JoinSet<()>,
}

impl Supervisor {
    pub fn new() -> Self {
        Supervisor { cancel: watch::channel(false).0, tasks: JoinSet::new() }
    }

    pub fn stop_token(&self) -> Stop {
        Stop(self.cancel.subscribe())
    }

    /// backgroundWorkers.Add(1); go func() { defer Done(); run(workerCtx) }().
    #[allow(dead_code)] // the worker ports (price, catalog) call this
    pub fn spawn<F, Fut>(&mut self, run: F)
    where
        F: FnOnce(Stop) -> Fut,
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.tasks.spawn(run(self.stop_token()));
    }

    /// workerCancel().
    pub fn cancel(&self) {
        let _ = self.cancel.send(true);
    }

    /// backgroundWorkers.Wait() bounded by the shutdown deadline; false on timeout.
    pub async fn wait(&mut self, until: tokio::time::Instant) -> bool {
        let all = async { while self.tasks.join_next().await.is_some() {} };
        tokio::time::timeout_at(until, all).await.is_ok()
    }
}

/// models.NormalizeGame.
pub fn normalize_game(game: &str) -> String {
    let mut n: String = game.trim().to_lowercase().chars().filter_map(|c| match c {
        '-' | ' ' => Some('_'),
        ':' | '!' => None,
        c => Some(c),
    }).collect();
    while n.contains("__") {
        n = n.replace("__", "_");
    }
    let n = n.trim_matches('_');
    match n {
        "pokemon" | "pokémon" | "pokemon_tcg" => "pokemon",
        "magic" | "mtg" | "magic_the_gathering" => "magic",
        "one_piece" | "onepiece" => "one_piece",
        "lorcana" | "disney_lorcana" => "lorcana",
        "weiss_schwarz" | "weissschwarz" | "weiss" => "weiss_schwarz",
        "yugioh" | "yu_gi_oh" | "yu_gi_oh!" => "yugioh",
        "star_wars" | "star_wars_unlimited" | "swu" | "starwars" => "star_wars_unlimited",
        "flesh_and_blood" | "fab" => "flesh_and_blood",
        "digimon" | "digimon_card_game" => "digimon",
        "grand_archive" | "gatcg" => "grand_archive",
        "dragon_ball_super" | "dragonball_super" | "dragon_ball" | "dbs" | "dbs_masters" | "dbs_cg" => "dragon_ball_super",
        "dbs_fusion_world" | "fusion_world" | "dragon_ball_super_fusion_world" | "dbsfw" => "dbs_fusion_world",
        "union_arena" | "unionarena" | "ua" => "union_arena",
        "gundam" | "gundam_tcg" | "gundam_card_game" | "gcg" => "gundam",
        "battlespirits_saga" | "battle_spirits_saga" | "battlespirits" | "battle_spirits" | "bss" => "battlespirits_saga",
        "altered" | "altered_tcg" => "altered",
        "sorcery" | "sorcery_contested_realm" | "sorcerytcg" => "sorcery",
        "world_of_warcraft" | "wow_tcg" | "wow" | "warcraft" => "world_of_warcraft",
        "fftcg" | "final_fantasy" | "final_fantasy_tcg" => "fftcg",
        "godzilla" | "godzilla_tcg" | "godzilla_card_game" => "godzilla",
        "shadowverse_evolve" | "shadowverse" | "sve" => "shadowverse_evolve",
        "universus" | "uvs" => "universus",
        "vanguard" | "cardfight_vanguard" | "cardfight!!_vanguard" | "cf_vanguard" | "vg" => "vanguard",
        "hololive" | "hololive_ocg" | "hololive_tcg" => "hololive",
        "duel_masters" | "duelmasters" | "dm" => "duel_masters",
        "cookie_run" | "cookierun" | "cookierun_braverse" => "cookie_run",
        "force_of_will" | "fow" => "force_of_will",
        "wixoss" => "wixoss",
        "alpha_clash" | "alphaclash" => "alpha_clash",
        "riftbound" | "rift_bound" => "riftbound",
        other => other,
    }
    .to_string()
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
            let (game, language) = (normalize_game(game), language.trim().to_lowercase());
            (!game.is_empty() && !language.is_empty()).then_some(MetadataTarget { game, language })
        })
        .collect()
}

/// validateRuntimeConfig; main logs "Invalid worker configuration" and exits 1 on error.
pub fn validate_runtime_config(cfg: &Config) -> Result<(), String> {
    if cfg.scan_timeout_seconds < 1 {
        return Err("SCAN_TIMEOUT_SECONDS must be positive".into());
    }
    if cfg.price_sync_minutes < 1 {
        return Err("PRICE_SYNC_INTERVAL_MINUTES must be positive".into());
    }
    if cfg.legacy_metadata_sync && parse_metadata_targets(&cfg.metadata_targets).is_empty() {
        return Err("METADATA_TARGETS must contain game:language entries".into());
    }
    if cfg.price_backfill_batch < 0 {
        return Err("PRICE_BACKFILL_BATCH must not be negative".into());
    }
    if cfg.price_backfill_rps < 0.0 {
        return Err("PRICE_BACKFILL_REQUESTS_PER_SECOND must not be negative".into());
    }
    if cfg.price_tracked_limit < 0 {
        return Err("PRICE_TRACKED_LIMIT must not be negative".into());
    }
    if cfg.price_bulk_interval_hours < 0 {
        return Err("PRICE_BULK_INTERVAL_HOURS must not be negative".into());
    }
    Ok(())
}

/// catalog.ImageProgress (the catalog port owns the query; the integrator maps it here).
#[derive(Debug, Default, Clone, Copy)]
#[allow(dead_code)]
pub struct ImageProgress {
    pub total: i64,
    pub ready: i64,
    pub pending: i64,
    pub processing: i64,
    pub retryable: i64,
    pub failed: i64,
    pub unavailable: i64,
    pub fingerprints: i64,
}

impl ImageProgress {
    pub fn remaining(&self) -> i64 {
        (self.total - self.ready - self.failed - self.unavailable).max(0)
    }
    pub fn ready_percent(&self) -> f64 {
        if self.total <= 0 { 0.0 } else { self.ready as f64 / self.total as f64 * 100.0 }
    }
}

/// fingerprintProgressReporter: logs queue status and the rate since the last report.
#[derive(Default)]
#[allow(dead_code)] // started next to the catalog image worker
pub struct ProgressReporter {
    last: Option<(std::time::Instant, i64)>,
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

/// time.Duration.String for whole seconds (eta is rounded to the second).
fn go_secs(total: u64) -> String {
    let (h, m, s) = (total / 3600, total / 60 % 60, total % 60);
    match (h, m) {
        (0, 0) => format!("{s}s"),
        (0, _) => format!("{m}m{s}s"),
        _ => format!("{h}h{m}m{s}s"),
    }
}

#[allow(dead_code)]
impl ProgressReporter {
    /// Report's attributes for one sample; also advances the reporter state.
    pub fn attrs(&mut self, p: ImageProgress, now: std::time::Instant) -> Vec<(&'static str, String)> {
        let remaining = p.remaining();
        let status = if p.total == 0 { "idle" } else if remaining == 0 { "complete" } else { "running" };
        let mut a: Vec<(&'static str, String)> = vec![
            ("status", status.into()),
            ("total_images", p.total.to_string()),
            ("ready_images", p.ready.to_string()),
            ("remaining_images", remaining.to_string()),
            ("processing_images", p.processing.to_string()),
            ("pending_images", p.pending.to_string()),
            ("retryable_images", p.retryable.to_string()),
            ("failed_images", p.failed.to_string()),
            ("unavailable_images", p.unavailable.to_string()),
            ("fingerprints", p.fingerprints.to_string()),
            ("ready_percent", round1(p.ready_percent()).to_string()),
        ];
        if let Some((at, ready)) = self.last {
            let generated = (p.ready - ready).max(0);
            a.push(("generated_since_last", generated.to_string()));
            let elapsed = now.saturating_duration_since(at);
            if generated > 0 && !elapsed.is_zero() {
                let rate = generated as f64 / (elapsed.as_secs_f64() / 60.0);
                a.push(("rate_per_minute", round1(rate).to_string()));
                if remaining > 0 {
                    let eta = Duration::from_secs_f64(60.0 * remaining as f64 / rate);
                    a.push(("eta", go_secs((eta.as_millis() as u64 + 500) / 1000)));
                }
            }
        }
        self.last = Some((now, p.ready));
        a
    }

    /// Report: one "Catalog fingerprint generation progress" line.
    pub fn report(&mut self, p: ImageProgress) {
        let a = self.attrs(p, std::time::Instant::now());
        let refs: Vec<(&str, &str)> = a.iter().map(|(k, v)| (*k, v.as_str())).collect();
        crate::log::info("Catalog fingerprint generation progress", &refs);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            (|c| c.scan_timeout_seconds = 0, "SCAN_TIMEOUT_SECONDS"),
            (|c| c.price_sync_minutes = 0, "PRICE_SYNC_INTERVAL_MINUTES"),
            (|c| (c.legacy_metadata_sync, c.metadata_targets) = (true, "invalid".into()), "METADATA_TARGETS"),
            (|c| (c.legacy_metadata_sync, c.metadata_targets) = (true, "pokemon:en".into()), ""),
            (|c| c.price_backfill_batch = -1, "PRICE_BACKFILL_BATCH"),
            (|c| c.price_backfill_batch = 0, ""),
            (|c| c.price_backfill_rps = -0.1, "PRICE_BACKFILL_REQUESTS_PER_SECOND"),
            (|c| c.price_tracked_limit = -1, "PRICE_TRACKED_LIMIT"),
            (|c| c.price_bulk_interval_hours = -1, "PRICE_BULK_INTERVAL_HOURS"),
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

    // TestFingerprintProgressReporterLogsQueueStatusAndRate
    #[test]
    fn progress_rate_and_eta() {
        let start = std::time::Instant::now();
        let mut r = ProgressReporter::default();
        r.attrs(ImageProgress { total: 100, ready: 25, pending: 75, fingerprints: 75, ..Default::default() }, start);
        let a = r.attrs(ImageProgress { total: 100, ready: 35, pending: 65, fingerprints: 105, ..Default::default() }, start + Duration::from_secs(60));
        let line: Vec<String> = a.iter().map(|(k, v)| format!("{k}={v}")).collect();
        for f in ["status=running", "total_images=100", "ready_images=35", "remaining_images=65", "fingerprints=105", "ready_percent=35", "generated_since_last=10", "rate_per_minute=10", "eta=6m30s"] {
            assert!(line.iter().any(|l| l == f), "missing {f}: {line:?}");
        }
    }

    #[tokio::test]
    async fn supervisor_cancels_and_waits() {
        let mut s = Supervisor::new();
        s.spawn(|mut stop| async move { stop.cancelled().await });
        s.spawn(|_| async { tokio::time::sleep(Duration::from_secs(60)).await });
        s.cancel();
        assert!(s.stop_token().is_cancelled());
        assert!(!s.wait(tokio::time::Instant::now() + Duration::from_millis(50)).await, "the sleeper ignores cancellation");
        let mut s = Supervisor::new();
        s.spawn(|mut stop| async move { stop.cancelled().await });
        s.cancel();
        assert!(s.wait(tokio::time::Instant::now() + Duration::from_secs(1)).await);
    }
}
