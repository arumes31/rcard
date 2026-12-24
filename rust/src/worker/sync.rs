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

//! internal/worker/price_sync.go: the hourly tracked-card price sync.
use super::{
    Worker,
    policy::{Circuit, FailureRecord, retry_delay, retryable},
};
use crate::{
    gotmpl::go_float,
    log,
    models::Card,
    prices::{Kind, PriceClient, PriceError, dec_price, normalize_game},
};
use chrono::{DateTime, Utc};
use rust_decimal::{Decimal, prelude::ToPrimitive};
use std::time::{Duration, Instant};

const DEFAULT_TRACKED_LIMIT: i64 = 100;
/// staleAnomalyReference.
const STALE_ANOMALY_REFERENCE: chrono::Duration = chrono::Duration::days(7);

/// median.
pub fn median(values: &mut [f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(|a, b| a.total_cmp(b));
    let m = values.len() / 2;
    if values.len() % 2 == 1 { values[m] } else { (values[m - 1] + values[m]) / 2.0 }
}

/// priceAnomalous.
pub fn price_anomalous(max_ratio: f64, current: Decimal, candidate: f64, checked_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> bool {
    if max_ratio <= 1.0 || current <= Decimal::ZERO || candidate <= 0.0 {
        return false;
    }
    match checked_at {
        Some(t) if now - t <= STALE_ANOMALY_REFERENCE => {}
        _ => return false,
    }
    let ratio = candidate / current.to_f64().unwrap_or(0.0);
    ratio > max_ratio || ratio < 1.0 / max_ratio
}

/// trackedBudget split: total / users, at least one.
pub fn tracked_budget(limit: i64, users: i64) -> (i64, i64) {
    let total = if limit <= 0 { DEFAULT_TRACKED_LIMIT } else { limit };
    let users = users.max(1);
    ((total / users).max(1), total)
}

type Row = (String, String, String, Decimal, Decimal, String, String, String, String, String, String, Option<DateTime<Utc>>);

impl Worker {
    /// trackedBatchLimit.
    pub(crate) async fn tracked_batch_limit(&self) -> (i64, i64) {
        let users: Result<Result<i64, _>, _> = tokio::time::timeout(
            Duration::from_secs(10),
            sqlx::query_scalar(
                "
		SELECT count(DISTINCT tracked.user_id) FROM (
			SELECT card_id, user_id::text AS user_id FROM portfolio
			UNION ALL SELECT card_id, user_id::text FROM wantlist
		) AS tracked
		JOIN cards c ON c.id = tracked.card_id
		WHERE c.superseded_by_card_id IS NULL",
            )
            .fetch_one(&self.db),
        )
        .await;
        let users = match users {
            Ok(Ok(n)) if n >= 1 => n,
            _ => 1,
        };
        tracked_budget(self.cfg.tracked_limit, users)
    }

    /// syncPrices.
    pub async fn sync_prices(&self) {
        let lease = match self.acquire_cycle("prices").await {
            Err(e) => return log::error("Sync: Failed to acquire price lease", &[("error", &e)]),
            Ok(None) => return log::log(log::Level::Debug, "Sync: Another replica owns price synchronization", &[]),
            Ok(Some(l)) => l,
        };
        self.sync_prices_locked().await;
        self.release_cycle(lease, "prices").await;
    }

    pub(crate) async fn sync_prices_locked(&self) {
        log::info("Starting price synchronization cycle", &[]);
        if self.clients.is_empty() {
            return log::error("Sync: price client is nil, skipping cycle", &[]);
        }
        let (per_user, total) = self.tracked_batch_limit().await;
        let rows: Vec<Row> = match sqlx::query_as(
            "
		WITH tracked AS (
			SELECT card_id, user_id::text AS user_id, 1 AS priority FROM portfolio
			UNION ALL
			SELECT card_id, user_id::text, 2 FROM wantlist
		), deduped AS (
			-- One card can sit in a portfolio and a wantlist at once; it must consume
			-- one slot, not two.
			SELECT card_id, user_id, MIN(priority) AS priority
			FROM tracked
			GROUP BY card_id, user_id
		), ranked AS (
			SELECT deduped.card_id,
			       ROW_NUMBER() OVER (
			           PARTITION BY deduped.user_id
			           ORDER BY deduped.priority,
			                    -- An unpriced card is the \"Price unavailable\" label the
			                    -- user is looking at; it goes before a priced one.
			                    CASE WHEN COALESCE(c.price_usd, 0) > 0 OR COALESCE(c.price_eur, 0) > 0
			                         THEN 1 ELSE 0 END,
			                    c.price_checked_at ASC NULLS FIRST,
			                    deduped.card_id
			       ) AS position
			FROM deduped
			JOIN cards c ON c.id = deduped.card_id
			WHERE c.superseded_by_card_id IS NULL
		)
		SELECT c.id, c.name, c.set_name, COALESCE(c.price_usd, 0), COALESCE(c.price_eur, 0), COALESCE(c.game, ''),
		       COALESCE(c.source_id, ''), COALESCE(c.source_card_id, ''), COALESCE(c.language, ''),
		       COALESCE(c.set_code, ''), COALESCE(c.collector_number, ''), c.price_checked_at
		FROM cards c
		JOIN (SELECT DISTINCT card_id FROM ranked WHERE position <= $1) AS chosen ON chosen.card_id = c.id
		ORDER BY c.price_checked_at ASC NULLS FIRST, c.id
		LIMIT $2",
        )
        .bind(per_user)
        .bind(total)
        .fetch_all(&self.db)
        .await
        {
            Ok(r) => r,
            Err(e) => return log::error("Sync: Failed to query cards", &[("error", &e.to_string())]),
        };
        for (id, name, set, cur_usd, cur_eur, game, source_id, source_card_id, language, set_code, collector_number, checked_at) in rows {
            if self.token.is_cancelled() {
                return log::info("Sync: Stopping price cycle due to context cancellation", &[("error", "context canceled")]);
            }
            let card = Card { id, name, set, price_usd: cur_usd, price_eur: cur_eur, game, source_id, source_card_id, language, set_code, collector_number, ..Default::default() };
            let (usd, eur) = match self.fetch_card_price(&card).await {
                Ok(v) => v,
                Err(e) if e.kind == Kind::NoPrice => {
                    // Only stamp misses on unpriced rows so a retained stale price keeps its verification age.
                    if let Err(de) = sqlx::query("UPDATE cards SET price_checked_at = NOW() WHERE id = $1 AND (price_usd IS NULL OR price_usd <= 0) AND (price_eur IS NULL OR price_eur <= 0)").bind(&card.id).execute(&self.db).await {
                        log::log(log::Level::Debug, "Sync: Failed to stamp unchecked price miss", &[("card", &card.name), ("error", &de.to_string())]);
                    }
                    continue;
                }
                Err(e) => {
                    log::error("Sync: Failed to fetch price", &[("card", &card.name), ("error", &e.msg)]);
                    self.store_failure(FailureRecord { occurred_at: Utc::now(), operation: "price".into(), card_id: card.id.clone(), game: normalize_game(&card.game), attempts: self.cfg.retry_attempts, error: e.msg }).await;
                    continue;
                }
            };
            let mut valid_usd = usd > 0.0 && usd.is_finite();
            let mut valid_eur = eur > 0.0 && eur.is_finite();
            let mut rejected = false;
            let now = Utc::now();
            if valid_usd && price_anomalous(self.cfg.max_price_ratio, card.price_usd, usd, checked_at, now) {
                log::warn("Sync: Rejected anomalous USD price", &[("card", &card.name), ("current", &crate::gotmpl::dec_string(&card.price_usd)), ("candidate", &go_float(usd))]);
                (valid_usd, rejected) = (false, true);
            }
            if valid_eur && price_anomalous(self.cfg.max_price_ratio, card.price_eur, eur, checked_at, now) {
                log::warn("Sync: Rejected anomalous EUR price", &[("card", &card.name), ("current", &crate::gotmpl::dec_string(&card.price_eur)), ("candidate", &go_float(eur))]);
                (valid_eur, rejected) = (false, true);
            }
            if !valid_usd && !valid_eur {
                log::warn("Sync: Skipping card with zero price (likely failed scrape)", &[("card", &card.name)]);
                continue;
            }
            let next_usd = if valid_usd { dec_price(usd) } else { Decimal::ZERO };
            let next_eur = if valid_eur { dec_price(eur) } else { Decimal::ZERO };
            let store_usd = next_usd > Decimal::ZERO;
            let store_eur = next_eur > Decimal::ZERO;
            if !store_usd && !store_eur && !rejected {
                log::warn("Sync: Skipping card with zero rounded price", &[("card", &card.name)]);
                continue;
            }
            if let Err((msg, e)) = self.store_synced_price(&card.id, next_usd, next_eur, store_eur, rejected).await {
                log::error(msg, &[("card", &card.name), ("error", &e.to_string())]);
                continue;
            }
            log::log(log::Level::Debug, "Sync: Updated card price", &[("card", &card.name), ("usd", &crate::gotmpl::dec_string(&next_usd)), ("eur", &crate::gotmpl::dec_string(&next_eur))]);
        }
        self.cleanup_price_history().await;
        self.apply_eur_fallback().await;
        log::info("Price synchronization cycle completed", &[]);
    }

    pub(crate) async fn store_synced_price(&self, id: &str, usd: Decimal, eur: Decimal, valid_eur: bool, rejected: bool) -> Result<(), (&'static str, sqlx::Error)> {
        let mut attempt = 0u64;
        loop {
            let res = self.store_synced_price_once(id, usd, eur, valid_eur, rejected).await;
            match res {
                Ok(()) => return Ok(()),
                Err((_, ref e)) if retryable(e) && attempt < 3 => {
                    attempt += 1;
                    if !self.wait(Duration::from_secs(attempt)).await {
                        return res;
                    }
                }
                Err(err) => return Err(err),
            }
        }
    }

    async fn store_synced_price_once(&self, id: &str, usd: Decimal, eur: Decimal, valid_eur: bool, rejected: bool) -> Result<(), (&'static str, sqlx::Error)> {
        let mut tx = self.db.begin().await.map_err(|e| ("Failed to begin transaction for price update", e))?;
        let updated: (Decimal, Decimal) = sqlx::query_as(
            "UPDATE cards
			SET price_usd = CASE WHEN $1 > 0 THEN $1 ELSE price_usd END,
			    price_eur = CASE WHEN $2 > 0 THEN $2 ELSE price_eur END,
			    last_updated = CASE
			        WHEN ($1 > 0 AND price_usd IS DISTINCT FROM $1)
			          OR ($2 > 0 AND price_eur IS DISTINCT FROM $2)
			        THEN NOW() ELSE last_updated END,
			    price_checked_at = CASE WHEN $5 THEN price_checked_at ELSE NOW() END,
			    price_eur_estimated = CASE WHEN $3 THEN FALSE ELSE price_eur_estimated END
			WHERE id = $4
			RETURNING COALESCE(price_usd, 0), COALESCE(price_eur, 0)",
        )
        .bind(usd)
        .bind(eur)
        .bind(valid_eur)
        .bind(id)
        .bind(rejected)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| ("Failed to update card price", e))?;
        sqlx::query("INSERT INTO price_history (card_id, price_usd, price_eur) VALUES ($1, $2, $3)")
            .bind(id)
            .bind(updated.0)
            .bind(updated.1)
            .execute(&mut *tx)
            .await
            .map_err(|e| ("Failed to insert price history", e))?;
        tx.commit().await.map_err(|e| ("Failed to commit price update transaction", e))
    }

    /// cleanupPriceHistory.
    pub(crate) async fn cleanup_price_history(&self) {
        let days = self.cfg.history_retention_days;
        if days <= 0 || self.token.is_cancelled() {
            return;
        }
        match sqlx::query("
		DELETE FROM price_history
		WHERE recorded_at < NOW() - ($1 * INTERVAL '1 day')").bind(days as f64).execute(&self.db).await {
            Err(e) => log::warn("Sync: Failed to apply price-history retention", &[("error", &e.to_string())]),
            Ok(r) if r.rows_affected() > 0 => log::info("Sync: Removed expired price history", &[("rows", &r.rows_affected().to_string()), ("retention_days", &days.to_string())]),
            Ok(_) => {}
        }
    }

    /// The chain for a game: its own, else "*".
    pub fn chain(&self, game: &str) -> Option<&Vec<PriceClient>> {
        self.clients.get(&normalize_game(game)).or_else(|| self.clients.get("*"))
    }

    /// fetchCardPrice: median of every source that answered.
    pub(crate) async fn fetch_card_price(&self, card: &Card) -> Result<(f64, f64), PriceError> {
        let Some(clients) = self.chain(&card.game) else {
            return Err(PriceError::other("no price source configured for game"));
        };
        let (mut usd_values, mut eur_values, mut errs) = (Vec::new(), Vec::new(), Vec::new());
        for (i, client) in clients.iter().enumerate() {
            let key = format!("{}:{}:{i}", normalize_game(&card.game), client.type_name());
            match self.fetch_source_with_retry(&key, client, card).await {
                Err(e) => errs.push(e.wrap(&key)),
                Ok((usd, eur)) => {
                    if usd > 0.0 && usd.is_finite() {
                        usd_values.push(usd);
                    }
                    if eur > 0.0 && eur.is_finite() {
                        eur_values.push(eur);
                    }
                }
            }
        }
        if usd_values.is_empty() && eur_values.is_empty() && !errs.is_empty() {
            return Err(crate::prices::join(&errs));
        }
        Ok((median(&mut usd_values), median(&mut eur_values)))
    }

    /// fetchSourceWithRetry.
    pub(crate) async fn fetch_source_with_retry(&self, key: &str, client: &PriceClient, card: &Card) -> Result<(f64, f64), PriceError> {
        if !self.circuit_ready(key) {
            return Err(PriceError::other("worker: provider circuit open"));
        }
        let attempts = self.cfg.retry_attempts.max(0) as u32;
        let mut last = None;
        for attempt in 0..attempts {
            self.limiter.wait().await;
            match client.fetch(card).await {
                Ok(v) => {
                    self.circuits.lock().unwrap().remove(key);
                    return Ok(v);
                }
                Err(e) if e.kind == Kind::Cancelled || e.kind == Kind::NoPrice => return Err(e),
                Err(e) if e.kind == Kind::Blocked => {
                    let cooldown = Duration::from_secs(self.cfg.circuit_cooldown_sec as u64);
                    self.circuits.lock().unwrap().insert(key.into(), Circuit { failures: self.cfg.circuit_failures, open_until: Some(Instant::now() + cooldown) });
                    return Err(e);
                }
                Err(e) => last = Some(e),
            }
            if attempt + 1 < attempts && !self.wait(retry_delay(Duration::from_millis(self.cfg.retry_base_delay_ms as u64), attempt)).await {
                return Err(PriceError::new(Kind::Cancelled, "context canceled"));
            }
        }
        let mut circuits = self.circuits.lock().unwrap();
        let c = circuits.entry(key.into()).or_default();
        c.failures += 1;
        if c.failures >= self.cfg.circuit_failures {
            c.open_until = Some(Instant::now() + Duration::from_secs(self.cfg.circuit_cooldown_sec as u64));
        }
        Err(last.unwrap_or_else(|| PriceError::other("no attempt")))
    }

    /// circuitReady.
    fn circuit_ready(&self, key: &str) -> bool {
        let mut circuits = self.circuits.lock().unwrap();
        match circuits.get(key).and_then(|c| c.open_until) {
            Some(t) if t > Instant::now() => false,
            Some(_) => {
                circuits.remove(key);
                true
            }
            None => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn median_matches_go() {
        assert_eq!(median(&mut []), 0.0);
        assert_eq!(median(&mut [3.0, 1.0, 2.0]), 2.0);
        assert_eq!(median(&mut [4.0, 1.0]), 2.5);
    }

    #[test]
    fn anomaly_needs_a_fresh_reference() {
        let now = Utc::now();
        let d = |s: &str| s.parse::<Decimal>().unwrap();
        assert!(price_anomalous(5.0, d("1"), 10.0, Some(now), now));
        assert!(price_anomalous(5.0, d("10"), 1.0, Some(now), now));
        assert!(!price_anomalous(5.0, d("1"), 4.0, Some(now), now));
        assert!(!price_anomalous(5.0, d("1"), 10.0, None, now));
        assert!(!price_anomalous(5.0, d("1"), 10.0, Some(now - chrono::Duration::days(8)), now));
        assert!(!price_anomalous(0.0, d("1"), 10.0, Some(now), now));
        assert!(!price_anomalous(5.0, d("0"), 10.0, Some(now), now));
    }

    #[test]
    fn tracked_budget_splits_per_user() {
        assert_eq!(tracked_budget(0, 1), (100, 100));
        assert_eq!(tracked_budget(100, 3), (33, 100));
        assert_eq!(tracked_budget(2, 5), (1, 2));
        assert_eq!(tracked_budget(10, 0), (10, 10));
    }
}
