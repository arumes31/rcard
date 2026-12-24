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

//! The in-memory card cache (Handler.MockCards, ReloadCardsOnly). Streams rows
//! from Postgres, groups cards by normalized game for O(1) scan lookup, and caches
//! set totals alongside so dashboard loads never re-scan 900k cards.
use crate::models::Card;
use futures_util::TryStreamExt;
use sqlx::{PgPool, Row};
use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
};

struct CardCache {
    by_game: HashMap<String, Arc<Vec<Card>>>,
    set_totals: Arc<HashMap<String, i64>>,
    total: usize,
}

static CACHE: RwLock<Option<Arc<CardCache>>> = RwLock::new(None);
/// Bumped on every reload so derived caches know to rebuild.
pub static GENERATION: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static RELOAD: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const QUERY: &str = "SELECT id::text, name, set_name, COALESCE(price_usd, 0)::numeric, COALESCE(price_eur, 0)::numeric,
		COALESCE(image_url, ''), COALESCE(variant, ''), COALESCE(change_24h, 0)::float8, phash,
		COALESCE(game, ''), COALESCE(language, ''), COALESCE(rarity, ''), COALESCE(set_code, ''),
		COALESCE(collector_number, ''), catalog_active,
		cache_printed_name, COALESCE(source_card_id, ''),
		cache_set_total
		FROM cards WHERE superseded_by_card_id IS NULL AND (source_id IS NULL OR catalog_active = TRUE)
		AND source_id IS DISTINCT FROM 'claude'";

/// ReloadCardsOnly (streams rows instead of materializing all PgRows at once).
pub async fn reload(db: &PgPool) -> Result<usize, sqlx::Error> {
    let _guard = RELOAD.lock().await;
    let mut rows = sqlx::query(QUERY).fetch(db);
    let mut grouped: HashMap<String, Vec<Card>> = HashMap::new();
    let mut set_totals: HashMap<String, i64> = HashMap::new();
    let mut total = 0usize;
    while let Some(r) = rows.try_next().await? {
        // rows.Scan errors skip the row, like Go.
        let card = (|| -> Result<Card, sqlx::Error> {
            let printed: String = r.try_get(15)?;
            let name: String = r.try_get(1)?;
            let mut c = Card {
                id: r.try_get(0)?,
                set: r.try_get(2)?,
                price_usd: r.try_get(3)?,
                price_eur: r.try_get(4)?,
                image_url: r.try_get(5)?,
                variant: r.try_get(6)?,
                change_24h: r.try_get(7)?,
                phash: r.try_get(8)?,
                game: r.try_get(9)?,
                language: r.try_get(10)?,
                rarity: r.try_get(11)?,
                set_code: r.try_get(12)?,
                collector_number: r.try_get(13)?,
                catalog_active: r.try_get(14)?,
                source_card_id: r.try_get(16)?,
                set_total: r.try_get::<i32, _>(17)? as i64,
                ..Default::default()
            };
            if !printed.is_empty() && printed.to_lowercase() != name.to_lowercase() {
                c.localized_names = vec![printed];
            }
            c.name = name;
            Ok(c)
        })();
        if let Ok(c) = card {
            if !c.set.is_empty() {
                *set_totals.entry(c.set.clone()).or_default() += 1;
            }
            let game = super::scope::normalize_game(&c.game);
            grouped.entry(game).or_default().push(c);
            total += 1;
        }
    }
    let by_game = grouped.into_iter().map(|(k, v)| (k, Arc::new(v))).collect();
    *CACHE.write().unwrap() = Some(Arc::new(CardCache { by_game, set_totals: Arc::new(set_totals), total }));
    GENERATION.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    crate::log::info("Database: Reloaded cards into cache", &[("count", &total.to_string())]);
    Ok(total)
}

/// First load shared by the startup warm-up and cold scans; a failed load leaves it unset so
/// the next caller retries.
static FIRST_LOAD: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();

/// Loads the cache once (startup warm-up); concurrent callers wait for the same load.
pub async fn warm(db: &PgPool) -> Result<usize, sqlx::Error> {
    FIRST_LOAD
        .get_or_try_init(|| async {
            if CACHE.read().unwrap().is_none() {
                reload(db).await?;
            }
            Ok::<_, sqlx::Error>(())
        })
        .await?;
    Ok(CACHE.read().unwrap().as_ref().map_or(0, |c| c.total))
}

async fn load_cache(db: Option<&PgPool>) -> Option<Arc<CardCache>> {
    if let Some(c) = CACHE.read().unwrap().clone() {
        return Some(c);
    }
    if let Some(db) = db
        && let Err(e) = warm(db).await
    {
        crate::log::error("Database: Failed to load cards cache", &[("error", &e.to_string())]);
    }
    CACHE.read().unwrap().clone()
}

/// O(1) snapshot of cards for a single normalized TCG.
pub async fn game_snapshot(db: Option<&PgPool>, tcg: &str) -> Arc<Vec<Card>> {
    load_cache(db).await.and_then(|c| c.by_game.get(tcg).cloned()).unwrap_or_default()
}

/// O(1) snapshot of precomputed active card counts per set name.
pub async fn set_totals_snapshot(db: Option<&PgPool>) -> Arc<HashMap<String, i64>> {
    load_cache(db).await.map(|c| Arc::clone(&c.set_totals)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    // cmd/rcard/app_test.go: TestWarmCardsCacheLoadsScanColumns. Startup must use the
    // full loader: printed names, source ids and set totals feed localized matching and
    // the printed-total sibling filter. (The row mapping runs against Postgres only.)
    #[test]
    fn loader_selects_scan_columns() {
        for column in ["cache_printed_name", "source_card_id", "cache_set_total"] {
            assert!(super::QUERY.contains(column), "card cache query lacks {column}");
        }
    }
}
