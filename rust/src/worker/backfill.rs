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

//! internal/worker/price_backfill.go: the bounded per-card Pokémon backfill.
use super::{Worker, policy::retryable};
use crate::{
    log,
    models::Card,
    prices::{Kind, PriceClient, PriceError, dec_price},
};
use std::time::Duration;

const PROGRESS_EVERY: usize = 500;

/// The cursor walk of one pass: it stops at the first USD-priced card the pass
/// never reached or could not store.
#[derive(Debug, Default)]
pub struct CursorWalk {
    pub cursor: String,
    pub blocked: bool,
    pub completed: bool,
}

impl CursorWalk {
    pub fn advance(&mut self, has_usd: bool, id: &str, ok: bool) {
        if !has_usd || self.blocked {
            return;
        }
        if !ok {
            self.blocked = true;
            return;
        }
        self.cursor = id.to_string();
    }

    /// The next pass's cursor; a walked-through, exhausted queue starts over.
    pub fn finish(self, exhausted: bool) -> String {
        if exhausted && self.completed && !self.blocked { String::new() } else { self.cursor }
    }
}

/// fetchCardPriceFrom: errNoBackfillPrice only when every provider answered "no price".
pub async fn fetch_card_price_from(clients: &[PriceClient], card: &Card) -> Result<(f64, f64), PriceError> {
    let mut last: Option<PriceError> = None;
    for client in clients {
        match client.fetch(card).await {
            Err(e) => {
                if e.kind != Kind::NoPrice {
                    last = Some(e);
                }
            }
            Ok((usd, eur)) if usd > 0.0 || eur > 0.0 => return Ok((usd, eur)),
            Ok(_) => {}
        }
    }
    Err(last.unwrap_or_else(|| PriceError::new(Kind::NoPrice, "price backfill: no provider returned a price")))
}

type Row = (String, String, String, String, String, String, String, String, String, bool);

impl Worker {
    /// backfillPrices.
    pub async fn backfill_prices(&self) {
        if self.cfg.backfill_batch <= 0 {
            return;
        }
        // backfillRunning: a second concurrent walk would only duplicate requests.
        let Ok(mut state) = self.backfill.try_lock() else { return };
        let Some(clients) = self.clients.get("pokemon").cloned() else { return };
        if self.token.is_cancelled() {
            return;
        }
        let lease = match self.acquire_cycle("backfill_prices").await {
            Err(e) => return log::error("Price backfill: failed to acquire cycle lease", &[("error", &e)]),
            Ok(None) => return log::log(log::Level::Debug, "Price backfill: another replica owns the cycle", &[]),
            Ok(Some(l)) => l,
        };
        self.backfill_prices_locked(&mut state, &clients).await;
        self.release_cycle(lease, "backfill_prices").await;
    }

    async fn backfill_prices_locked(&self, state: &mut super::BackfillState, clients: &[PriceClient]) {
        let batch = self.cfg.backfill_batch;
        let rows: Vec<Row> = match sqlx::query_as(
            "
		SELECT id, name, set_name, game, language, source_id, source_card_id, set_code,
		       collector_number, has_usd
		FROM (
			SELECT id, name, set_name, COALESCE(game, '') AS game, COALESCE(language, '') AS language,
			       COALESCE(source_id, '') AS source_id, COALESCE(source_card_id, '') AS source_card_id,
			       COALESCE(set_code, '') AS set_code, COALESCE(collector_number, '') AS collector_number,
			       COALESCE(price_usd, 0) > 0 AS has_usd,
			       ROW_NUMBER() OVER (
			           PARTITION BY COALESCE(price_usd, 0) > 0
			           ORDER BY CASE WHEN COALESCE(price_usd, 0) > 0 THEN id END,
			                    price_checked_at ASC NULLS FIRST, id) AS turn
			FROM cards
			WHERE superseded_by_card_id IS NULL
			  AND game = 'pokemon'
			  AND (COALESCE(price_usd, 0) <= 0
			       OR ((COALESCE(price_eur, 0) <= 0 OR price_eur_estimated) AND id > $2))
			  AND COALESCE(source_card_id, '') <> ''
		) AS queue
		-- has_usd <> $3 is FALSE for the queue that takes the first turn.
		ORDER BY turn, has_usd <> $3
		LIMIT $1",
        )
        .bind(batch)
        .bind(&state.cursor)
        .bind(state.usd_first)
        .fetch_all(&self.db)
        .await
        {
            Ok(r) => r,
            Err(e) => return log::warn("Price backfill: query failed", &[("error", &e.to_string())]),
        };
        let with_usd = rows.iter().filter(|r| r.9).count() as i64;
        let usd_turns = if state.usd_first { (batch + 1) / 2 } else { batch / 2 };
        let exhausted = (rows.len() as i64) < batch || with_usd < usd_turns;
        state.usd_first = !state.usd_first;
        if rows.is_empty() {
            state.cursor.clear();
            return;
        }
        let mut walk = CursorWalk { cursor: state.cursor.clone(), ..Default::default() };
        let (mut priced, mut missing, mut consecutive_errors) = (0i64, 0i64, 0u32);
        let total = rows.len();
        for (index, (id, name, set, game, language, source_id, source_card_id, set_code, collector_number, has_usd)) in rows.into_iter().enumerate() {
            if self.token.is_cancelled() {
                break;
            }
            if index > 0 && index % PROGRESS_EVERY == 0 {
                log::info("Price backfill progress", &[("done", &index.to_string()), ("candidates", &total.to_string()), ("priced", &priced.to_string()), ("without_price", &missing.to_string())]);
            }
            self.backfill_limiter.wait().await;
            if self.token.is_cancelled() {
                break;
            }
            walk.completed = index == total - 1;
            let card = Card { id, name, set, game, language, source_id, source_card_id, set_code, collector_number, ..Default::default() };
            match fetch_card_price_from(clients, &card).await {
                Err(e) => {
                    let answered = e.kind == Kind::NoPrice;
                    if answered {
                        consecutive_errors = 0;
                        self.mark_backfill_miss(&card.id).await;
                    } else {
                        consecutive_errors += 1;
                    }
                    walk.advance(has_usd, &card.id, answered || !self.token.is_cancelled());
                    missing += 1;
                    if consecutive_errors >= 10 {
                        log::warn("Price backfill: aborting pass after 10 consecutive upstream errors", &[("error", &e.msg)]);
                        walk.blocked = true;
                        break;
                    }
                }
                Ok((usd, eur)) => {
                    consecutive_errors = 0;
                    let stored = self.store_backfill_price(&card.id, usd, eur).await;
                    walk.advance(has_usd, &card.id, stored.is_ok());
                    match stored {
                        Err(e) => log::warn("Price backfill: store failed", &[("card_id", &card.id), ("error", &e.to_string())]),
                        Ok(false) => {
                            self.mark_backfill_miss(&card.id).await;
                            missing += 1;
                        }
                        Ok(true) => priced += 1,
                    }
                }
            }
        }
        state.cursor = walk.finish(exhausted);
        log::info("Price backfill finished", &[("candidates", &total.to_string()), ("priced", &priced.to_string()), ("without_price", &missing.to_string())]);
    }

    /// markBackfillMiss.
    pub(crate) async fn mark_backfill_miss(&self, card_id: &str) {
        if let Err(e) = sqlx::query("UPDATE cards SET price_checked_at = NOW() WHERE id = $1 AND COALESCE(price_usd, 0) <= 0").bind(card_id).execute(&self.db).await {
            log::log(log::Level::Debug, "Price backfill: could not record the miss", &[("card_id", card_id), ("error", &e.to_string())]);
        }
    }

    /// storeBackfillPrice: true when a missing currency was filled.
    pub(crate) async fn store_backfill_price(&self, card_id: &str, usd: f64, eur: f64) -> Result<bool, sqlx::Error> {
        let usd = dec_price(usd);
        let eur = dec_price(eur);
        let mut attempt = 0u64;
        loop {
            let res = sqlx::query(
                "
		UPDATE cards
		SET price_usd = CASE WHEN COALESCE(price_usd, 0) <= 0 AND $1::numeric > 0 THEN $1::numeric ELSE price_usd END,
		    price_eur = CASE WHEN (COALESCE(price_eur, 0) <= 0 OR price_eur_estimated) AND $2::numeric > 0 THEN $2::numeric ELSE price_eur END,
		    price_eur_estimated = CASE WHEN (COALESCE(price_eur, 0) <= 0 OR price_eur_estimated) AND $2::numeric > 0 THEN FALSE ELSE price_eur_estimated END,
		    -- A native quote equal to the stored (estimated) amount confirms it but is
		    -- no price change.
		    last_updated = CASE WHEN (COALESCE(price_usd, 0) <= 0 AND $1::numeric > 0 AND price_usd IS DISTINCT FROM $1::numeric)
		                          OR ((COALESCE(price_eur, 0) <= 0 OR price_eur_estimated) AND $2::numeric > 0 AND price_eur IS DISTINCT FROM $2::numeric)
		                        THEN NOW() ELSE last_updated END,
		    price_checked_at = NOW()
		WHERE id = $3
		  AND ((COALESCE(price_usd, 0) <= 0 AND $1::numeric > 0)
		    OR ((COALESCE(price_eur, 0) <= 0 OR price_eur_estimated) AND $2::numeric > 0))",
            )
            .bind(usd)
            .bind(eur)
            .bind(card_id)
            .execute(&self.db)
            .await;
            match res {
                Ok(r) => return Ok(r.rows_affected() > 0),
                Err(ref e) if retryable(e) && attempt < 3 => {
                    attempt += 1;
                    if !self.wait(Duration::from_secs(attempt)).await {
                        return Err(res.unwrap_err());
                    }
                }
                Err(e) => return Err(e),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn cursor_rotates_through_usd_priced_cards() {
        let mut w = CursorWalk { cursor: "card-0".into(), ..Default::default() };
        w.advance(true, "card-a", true);
        w.completed = true;
        w.advance(true, "card-b", true);
        assert_eq!(w.finish(false), "card-b");
    }

    #[test]
    fn cursor_stops_at_unanswered_cards() {
        let mut w = CursorWalk { cursor: "card-0".into(), ..Default::default() };
        w.advance(true, "card-a", true);
        w.advance(true, "card-b", false);
        w.advance(true, "card-c", true);
        assert_eq!(w.finish(true), "card-a");
        // not reached: the loop broke before the last card
        let mut w = CursorWalk { cursor: "card-0".into(), ..Default::default() };
        w.advance(true, "card-a", true);
        assert_eq!(w.finish(true), "card-a");
        // unpriced cards never move the cursor; an exhausted, completed pass starts over
        let mut w = CursorWalk { cursor: "card-0".into(), completed: true, ..Default::default() };
        w.advance(false, "card-x", true);
        assert_eq!(w.finish(true), "");
    }

    #[tokio::test]
    pub(crate) async fn fetch_reports_no_price_only_when_every_provider_answered() {
        let no = PriceClient::Mock(Arc::new(|_| Err(PriceError::new(Kind::NoPrice, "no price"))));
        let broken = PriceClient::Mock(Arc::new(|_| Err(PriceError::other("HTTP 500"))));
        let ok = PriceClient::Mock(Arc::new(|_| Ok((0.0, 0.9))));
        let card = Card::default();
        assert_eq!(fetch_card_price_from(std::slice::from_ref(&no), &card).await.unwrap_err().kind, Kind::NoPrice);
        assert_eq!(fetch_card_price_from(&[broken.clone(), no.clone()], &card).await.unwrap_err().msg, "HTTP 500");
        assert_eq!(fetch_card_price_from(&[broken, ok], &card).await.unwrap(), (0.0, 0.9));
    }
}
