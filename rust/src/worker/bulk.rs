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

//! internal/worker/price_bulk.go: applies the bulk exports, the fuzzy fallback
//! match, the rarity fill and the USD -> EUR conversion.
use super::{
    Worker,
    matching::{price_match_keys, price_name_key, price_number_only_key, set_alias_keys, set_name_aliases},
    policy::retryable,
};
use crate::{
    gotmpl::go_float,
    log,
    prices::{bulk::{BulkSource, Update}, dec, dec_price},
};
use std::{
    collections::{BTreeSet, HashMap},
    fmt,
    time::Duration,
};
use tokio::sync::mpsc;

const BULK_BATCH: usize = 500;
const FX_BATCH_SIZE: i64 = 5000;
const FX_BATCH_LIMIT: usize = 800;
const FX_RETRY_LIMIT: u64 = 3;

const FALLBACK_ELIGIBLE: &str = "(price_usd IS NULL OR price_usd <= 0
		       OR price_checked_at IS NULL OR price_checked_at < NOW() - INTERVAL '20 hours')";
const FALLBACK_ELIGIBLE_C: &str = "(c.price_usd IS NULL OR c.price_usd <= 0
       OR c.price_checked_at IS NULL OR c.price_checked_at < NOW() - INTERVAL '20 hours')";

/// A database error with Go's fmt.Errorf prefix; the raw error stays for the retry check.
#[derive(Debug)]
pub struct DbErr {
    pub ctx: &'static str,
    pub err: sqlx::Error,
}

impl fmt::Display for DbErr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.ctx.is_empty() { write!(f, "{}", self.err) } else { write!(f, "{}: {}", self.ctx, self.err) }
    }
}

fn wrap(ctx: &'static str) -> impl Fn(sqlx::Error) -> DbErr {
    move |err| DbErr { ctx, err }
}

/// fuzzyScope: one game, optionally limited to a sorted, comma separated language list.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Scope {
    pub game: String,
    pub languages: String,
}

impl Scope {
    /// newFuzzyScope.
    pub fn new(game: &str, languages: &[String]) -> Self {
        let mut l: Vec<String> = languages.iter().map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty()).collect();
        l.sort();
        Scope { game: game.into(), languages: l.join(",") }
    }

    pub fn language_list(&self) -> Vec<String> {
        if self.languages.is_empty() { Vec::new() } else { self.languages.split(',').map(String::from).collect() }
    }
}

/// orderedFuzzyScopes: language-bound scopes first, then by game and languages.
pub fn ordered_scopes<'a>(scopes: impl Iterator<Item = &'a Scope>) -> Vec<Scope> {
    let mut v: Vec<Scope> = scopes.cloned().collect();
    v.sort_by(|a, b| a.languages.is_empty().cmp(&b.languages.is_empty()).then_with(|| a.game.cmp(&b.game)).then_with(|| a.languages.cmp(&b.languages)));
    v
}

type Index<V> = HashMap<Scope, HashMap<String, V>>;

fn remember<V: Clone>(index: &mut Index<V>, scope: &Scope, keys: &[String], value: V) {
    if keys.is_empty() {
        return;
    }
    let entries = index.entry(scope.clone()).or_default();
    for k in keys {
        if !k.starts_with('|') {
            entries.entry(k.clone()).or_insert_with(|| value.clone());
        }
    }
}

fn lookup<V: Clone>(index: Option<&HashMap<String, V>>, keys: &[String]) -> Option<V> {
    let index = index?;
    keys.iter().filter(|k| !k.starts_with('|')).find_map(|k| index.get(k).cloned())
}

/// The fallback indexes of one scope.
#[derive(Default)]
pub struct Fuzzy<'a> {
    pub prices: Option<&'a HashMap<String, f64>>,
    pub names: Option<&'a HashMap<String, f64>>,
    pub name_only: Option<&'a HashMap<String, f64>>,
    pub number_only: Option<&'a HashMap<String, f64>>,
}

fn non_empty<V>(m: Option<&HashMap<String, V>>) -> bool {
    m.is_some_and(|m| !m.is_empty())
}

/// The per-row choice of applyFuzzyPricesExcluding.
pub fn pick_fuzzy_price(game: &str, set_code: &str, set_name: &str, number: &str, name: &str, f: &Fuzzy) -> Option<f64> {
    if !number.is_empty() {
        if !set_code.is_empty()
            && let Some(p) = lookup(f.prices, &price_match_keys(set_code, number))
        {
            return Some(p);
        }
        if !set_name.is_empty()
            && non_empty(f.names)
            && let Some(p) = lookup(f.names, &price_match_keys(set_name, number))
        {
            return Some(p);
        }
        let (code_keys, name_keys) = set_alias_keys(game, set_code, number);
        if code_keys.len() + name_keys.len() > 0 {
            if let Some(p) = lookup(f.prices, &code_keys) {
                return Some(p);
            }
            if let Some(p) = lookup(f.names, &name_keys) {
                return Some(p);
            }
        }
    }
    if non_empty(f.number_only) && !number.is_empty() {
        let key = price_number_only_key(number);
        if !key.is_empty()
            && let Some(p) = f.number_only.and_then(|m| m.get(&key))
        {
            return Some(*p);
        }
    }
    if non_empty(f.name_only) && !name.is_empty() && !set_name.is_empty() {
        let key = price_name_key(set_name, name);
        if !key.is_empty()
            && let Some(p) = f.name_only.and_then(|m| m.get(&key))
        {
            return Some(*p);
        }
    }
    None
}

/// The per-row choice of applyFuzzyRarity.
pub fn pick_rarity(game: &str, set_code: &str, set_name: &str, number: &str, rarities: &HashMap<String, String>) -> Option<String> {
    let r = Some(rarities);
    if !set_code.is_empty()
        && let Some(v) = lookup(r, &price_match_keys(set_code, number))
    {
        return Some(v);
    }
    if !set_name.is_empty()
        && let Some(v) = lookup(r, &price_match_keys(set_name, number))
    {
        return Some(v);
    }
    let (code_keys, name_keys) = set_alias_keys(game, set_code, number);
    if code_keys.len() + name_keys.len() > 0 {
        return lookup(r, &code_keys).or_else(|| lookup(r, &name_keys));
    }
    None
}

/// The fallback indexes built while a source streams (applyBulkSource's closures).
#[derive(Default)]
pub struct Indexes {
    pub fuzzy: Index<f64>,
    pub by_name: Index<f64>,
    pub rarity: Index<String>,
    pub numberless: Index<f64>,
    pub by_number: Index<f64>,
    pub bound: HashMap<String, BTreeSet<String>>,
}

impl Indexes {
    pub fn add(&mut self, u: &Update) {
        let has_set_num = !u.game.is_empty() && !u.number.is_empty() && (u.usd > 0.0 || !u.rarity.is_empty());
        if has_set_num {
            let scope = Scope::new(&u.game, &u.languages);
            let set_keys = if !u.set_code.is_empty() { price_match_keys(&u.set_code, &u.number) } else { Vec::new() };
            let name_keys: Vec<Vec<String>> = set_name_aliases(&u.set_name).into_iter().map(|a| price_match_keys(&a, &u.number)).collect();
            if u.usd > 0.0 {
                for l in &u.languages {
                    self.bound.entry(u.game.clone()).or_default().insert(l.clone());
                }
                if !set_keys.is_empty() {
                    remember(&mut self.fuzzy, &scope, &set_keys, u.usd);
                }
                for keys in &name_keys {
                    remember(&mut self.by_name, &scope, keys, u.usd);
                }
                let key = price_number_only_key(&u.number);
                if !key.is_empty() {
                    remember(&mut self.by_number, &scope, &[key], u.usd);
                }
            }
            if !u.rarity.is_empty() {
                if !set_keys.is_empty() {
                    remember(&mut self.rarity, &scope, &set_keys, u.rarity.clone());
                }
                for keys in &name_keys {
                    remember(&mut self.rarity, &scope, keys, u.rarity.clone());
                }
            }
        }
        if !u.game.is_empty() && u.number.is_empty() && !u.product_name.is_empty() && !u.set_name.is_empty() && u.usd > 0.0 {
            let scope = Scope::new(&u.game, &u.languages);
            self.numberless.entry(scope.clone()).or_default();
            for alias in set_name_aliases(&u.set_name) {
                let key = price_name_key(&alias, &u.product_name);
                if !key.is_empty() {
                    remember(&mut self.numberless, &scope, &[key], u.usd);
                }
            }
        }
    }

    fn take_scope(&mut self, scope: &Scope) -> (Option<HashMap<String, f64>>, Option<HashMap<String, f64>>, Option<HashMap<String, f64>>, Option<HashMap<String, f64>>, Option<HashMap<String, String>>) {
        (
            self.fuzzy.remove(scope),
            self.by_name.remove(scope),
            self.numberless.remove(scope),
            self.by_number.remove(scope),
            self.rarity.remove(scope),
        )
    }
}

fn sort_dedup_batch(batch: &mut Vec<Update>) {
    batch.sort_by(|a, b| a.source_id.cmp(&b.source_id).then_with(|| a.source_card_id.cmp(&b.source_card_id)));
    batch.dedup_by(|later, earlier| {
        if later.source_id == earlier.source_id && later.source_card_id == earlier.source_card_id {
            if earlier.usd <= 0.0 && later.usd > 0.0 {
                earlier.usd = later.usd;
                if earlier.variant.is_empty() {
                    earlier.variant = std::mem::take(&mut later.variant);
                }
            }
            if earlier.eur <= 0.0 && later.eur > 0.0 {
                earlier.eur = later.eur;
            }
            true
        } else {
            false
        }
    });
}

fn count<V>(i: &Index<V>) -> String {
    i.values().map(HashMap::len).sum::<usize>().to_string()
}

#[derive(Default, Clone, Copy)]
pub(crate) struct BatchResult {
    matched: i64,
    changed: i64,
}

impl Worker {
    /// syncBulkPrices.
    pub async fn sync_bulk_prices(&self) {
        if self.bulk_sources.is_empty() {
            return;
        }
        let lease = match self.acquire_cycle("bulk_prices").await {
            Err(e) => return log::error("Bulk prices: failed to acquire cycle lease", &[("error", &e)]),
            Ok(None) => return log::log(log::Level::Debug, "Bulk prices: another replica owns the cycle", &[]),
            Ok(Some(l)) => l,
        };
        for source in &self.bulk_sources {
            if self.token.is_cancelled() {
                log::info("Bulk prices: stopping due to context cancellation", &[("error", "context canceled")]);
                break;
            }
            let res = match tokio::time::timeout(Duration::from_secs(3600), self.apply_bulk_source(source)).await {
                Ok(r) => r,
                Err(_) => Err("context deadline exceeded".into()),
            };
            if let Err(e) = res {
                log::error("Bulk prices: source failed", &[("source", source.name()), ("error", &e)]);
            }
        }
        if !self.token.is_cancelled() {
            self.apply_eur_fallback().await;
        }
        self.release_cycle(lease, "bulk_prices").await;
    }

    /// applyBulkSource.
    pub async fn apply_bulk_source(&self, source: &BulkSource) -> Result<(), String> {
        let mut idx = Indexes::default();
        if let Some(bound) = source.bound_languages() {
            for (game, languages) in bound {
                idx.bound.entry(game).or_default().extend(languages);
            }
        }
        let (mut rows, mut matched, mut updated, mut fuzzy_matched, mut rarity_updated) = (0i64, 0i64, 0i64, 0i64, 0i64);
        let mut batch: Vec<Update> = Vec::with_capacity(BULK_BATCH);
        let mut flush_err: Option<String> = None;
        let mut active_scope: Option<Scope> = None;
        let (tx, rx) = mpsc::channel::<Update>(BULK_BATCH * 2);
        let producer = async {
            let r = source.fetch_prices(&tx).await;
            drop(tx);
            r
        };
        let consumer = async {
            let mut rx = rx;
            while let Some(u) = rx.recv().await {
                if u.source_id == "tcgcsv" && !u.game.is_empty() {
                    let sc = Scope::new(&u.game, &u.languages);
                    if let Some(prev) = active_scope.as_ref()
                        && prev != &sc
                    {
                        let prev = active_scope.replace(sc).unwrap();
                        let (fm, ru) = self.flush_scope(source.name(), &mut idx, &prev).await;
                        fuzzy_matched += fm;
                        rarity_updated += ru;
                    } else if active_scope.is_none() {
                        active_scope = Some(sc);
                    }
                    rows += 1;
                    idx.add(&u);
                    continue;
                }
                idx.add(&u);
                batch.push(u);
                if batch.len() >= BULK_BATCH {
                    sort_dedup_batch(&mut batch);
                    match self.retry_bulk_batch(&batch).await {
                        Ok(r) => {
                            rows += batch.len() as i64;
                            updated += r.changed;
                            matched += r.matched;
                            batch.clear();
                        }
                        Err(e) => {
                            flush_err = Some(e.to_string());
                            return;
                        }
                    }
                }
            }
        };
        let (fetch_res, ()) = tokio::join!(producer, consumer);
        let fetch_err = fetch_res.err().map(|e| e.msg);
        let joined = |a: Option<String>, b: String| a.map_or(b.clone(), |a| format!("{a}\n{b}"));
        if let Some(e) = flush_err {
            return Err(joined(fetch_err, e));
        }
        if !batch.is_empty() {
            sort_dedup_batch(&mut batch);
            match self.retry_bulk_batch(&batch).await {
                Ok(r) => {
                    rows += batch.len() as i64;
                    updated += r.changed;
                    matched += r.matched;
                }
                Err(e) => return Err(joined(fetch_err, e.to_string())),
            }
        }

        log::log(log::Level::Debug, "Bulk prices: fallback index built", &[
            ("source", source.name()),
            ("set_keys", &count(&idx.fuzzy)),
            ("name_keys", &count(&idx.by_name)),
            ("numberless_keys", &count(&idx.numberless)),
            ("number_keys", &count(&idx.by_number)),
        ]);
        let scopes: std::collections::HashSet<Scope> = idx
            .fuzzy
            .keys()
            .chain(idx.by_name.keys())
            .chain(idx.numberless.keys())
            .chain(idx.by_number.keys())
            .chain(idx.rarity.keys())
            .cloned()
            .collect();
        for scope in ordered_scopes(scopes.iter()) {
            if self.token.is_cancelled() {
                return Err("context canceled".into());
            }
            let (fm, ru) = self.flush_scope(source.name(), &mut idx, &scope).await;
            fuzzy_matched += fm;
            rarity_updated += ru;
        }
        log::info("Bulk prices applied", &[
            ("source", source.name()),
            ("rows", &rows.to_string()),
            ("matched", &(matched + fuzzy_matched).to_string()),
            ("updated", &updated.to_string()),
            ("fallback_matched", &fuzzy_matched.to_string()),
            ("rarity_updated", &rarity_updated.to_string()),
        ]);
        if rows > 0 && matched + fuzzy_matched + rarity_updated == 0 {
            log::warn("Bulk prices: source matched nothing", &[("source", source.name()), ("rows", &rows.to_string()), ("hint", "check the set abbreviations and collector numbers of this source")]);
        }
        fetch_err.map_or(Ok(()), Err)
    }

    async fn flush_scope(&self, source_name: &str, idx: &mut Indexes, scope: &Scope) -> (i64, i64) {
        let (prices, names, name_only, number_only, rarities) = idx.take_scope(scope);
        let exclude: Vec<String> = if scope.languages.is_empty() { idx.bound.get(&scope.game).map(|b| b.iter().cloned().collect()).unwrap_or_default() } else { Vec::new() };
        let f = Fuzzy { prices: prices.as_ref(), names: names.as_ref(), name_only: name_only.as_ref(), number_only: number_only.as_ref() };
        let fuzzy_matched = match self.apply_fuzzy_prices(&scope.game, &scope.language_list(), &exclude, &f).await {
            Ok(n) => n,
            Err(e) => {
                log::warn("Bulk prices: fallback match failed", &[("source", source_name), ("game", &scope.game), ("languages", &scope.languages), ("error", &e.to_string())]);
                0
            }
        };
        let rarity_updated = if let Some(rarities) = rarities {
            match self.apply_fuzzy_rarity(&scope.game, &scope.language_list(), &exclude, &rarities).await {
                Ok(n) => n,
                Err(e) => {
                    log::warn("Bulk prices: rarity match failed", &[("source", source_name), ("game", &scope.game), ("languages", &scope.languages), ("error", &e.to_string())]);
                    0
                }
            }
        } else {
            0
        };
        (fuzzy_matched, rarity_updated)
    }

    /// retryOnConflict.
    pub(crate) async fn retry_on_conflict<F, Fut>(&self, run: F) -> Result<i64, DbErr>
    where
        F: Fn() -> Fut,
        Fut: std::future::Future<Output = Result<i64, DbErr>>,
    {
        let mut last = None;
        for attempt in 0..=FX_RETRY_LIMIT {
            match run().await {
                Ok(n) => return Ok(n),
                Err(e) if !retryable(&e.err) => return Err(e),
                Err(e) => last = Some(e),
            }
            if !self.wait(Duration::from_secs(attempt + 1)).await {
                return Err(DbErr { ctx: "", err: sqlx::Error::Protocol("context canceled".into()) });
            }
        }
        Err(last.unwrap())
    }

    /// applyFuzzyRarity.
    pub async fn apply_fuzzy_rarity(&self, game: &str, languages: &[String], excluded: &[String], rarities: &HashMap<String, String>) -> Result<i64, DbErr> {
        if rarities.is_empty() {
            return Ok(0);
        }
        let query = "
		SELECT id, COALESCE(set_code, ''), COALESCE(set_name, ''), COALESCE(collector_number, '')
		FROM cards
		WHERE game = $1
		  AND superseded_by_card_id IS NULL
		  AND (rarity IS NULL OR rarity = '')
		  AND collector_number IS NOT NULL AND collector_number <> ''
		  AND ($2::text[] = '{}' OR language = ANY($2::text[]))
		  AND COALESCE(language, '') <> ALL($3::text[])";
        let rows: Vec<(String, String, String, String)> = sqlx::query_as(query).bind(game).bind(languages).bind(excluded).fetch_all(&self.db).await.map_err(wrap("rarity query"))?;
        let mut updates: Vec<(String, String)> = rows.into_iter().filter_map(|(id, code, name, number)| pick_rarity(game, &code, &name, &number, rarities).map(|r| (id, r))).collect();
        updates.sort();
        updates.dedup_by(|a, b| a.0 == b.0);
        let mut total = 0;
        for chunk in updates.chunks(BULK_BATCH) {
            total += self.retry_on_conflict(|| self.apply_rarity_by_card_id(chunk)).await?;
        }
        Ok(total)
    }

    /// applyRarityByCardID.
    pub(crate) async fn apply_rarity_by_card_id(&self, batch: &[(String, String)]) -> Result<i64, DbErr> {
        if batch.is_empty() {
            return Ok(0);
        }
        let mut q = String::from("UPDATE cards AS c\nSET rarity = v.rarity\nFROM (VALUES ");
        for i in 0..batch.len() {
            if i > 0 {
                q += ", ";
            }
            q += &format!("(${}, ${})", i * 2 + 1, i * 2 + 2);
        }
        q += ") AS v(id, rarity)\nWHERE c.id = v.id AND (c.rarity IS NULL OR c.rarity = '')";
        let mut query = sqlx::query(&q);
        for (id, rarity) in batch {
            query = query.bind(id).bind(rarity);
        }
        Ok(query.execute(&self.db).await.map_err(wrap("rarity update"))?.rows_affected() as i64)
    }

    /// applyEURFallback.
    pub async fn apply_eur_fallback(&self) {
        let Some(fx) = &self.eur_rate else { return };
        let rate = match fx.usd_eur().await {
            Ok(r) => r,
            Err(e) => return log::warn("Price FX: no USD->EUR rate, keeping EUR prices untouched", &[("error", &e.msg)]),
        };
        if rate <= 0.0 {
            return log::warn("Price FX: provider returned no usable rate", &[("rate", &go_float(rate))]);
        }
        let mut total = 0i64;
        for _ in 0..FX_BATCH_LIMIT {
            if self.token.is_cancelled() {
                break;
            }
            match self.retry_on_conflict(|| self.apply_eur_batch(rate, FX_BATCH_SIZE)).await {
                Ok(0) => break,
                Ok(n) => total += n,
                Err(e) => {
                    log::warn("Price FX: conversion failed", &[("error", &e.to_string()), ("converted", &total.to_string())]);
                    break;
                }
            }
        }
        if total > 0 {
            log::info("Price FX: derived EUR prices from USD", &[("rate", &go_float(rate)), ("rows", &total.to_string())]);
        }
    }

    /// applyEURBatch.
    pub async fn apply_eur_batch(&self, rate: f64, size: i64) -> Result<i64, DbErr> {
        let r = sqlx::query(
            "
		UPDATE cards
		-- Every selected row gets a different EUR value, so the price changed; it was
		-- derived, not verified, so price_checked_at stays.
		SET price_eur = ROUND(price_usd * $1, 2), price_eur_estimated = TRUE, last_updated = NOW()
		WHERE id IN (
			SELECT id FROM cards
			WHERE superseded_by_card_id IS NULL
			  AND price_usd > 0
			  AND ROUND(price_usd * $1, 2) > 0
			  AND (price_eur IS NULL OR price_eur <= 0
			       OR (price_eur_estimated AND price_eur IS DISTINCT FROM ROUND(price_usd * $1, 2)))
			ORDER BY id
			LIMIT $2
			FOR UPDATE SKIP LOCKED
		)
		  AND superseded_by_card_id IS NULL
		  AND price_usd > 0
		  AND ROUND(price_usd * $1, 2) > 0
		  -- An estimate follows the USD price; one that already matches is skipped so
		  -- the batches drain.
		  AND (price_eur IS NULL OR price_eur <= 0
		       OR (price_eur_estimated AND price_eur IS DISTINCT FROM ROUND(price_usd * $1, 2)))",
        )
        .bind(dec(rate))
        .bind(size)
        .execute(&self.db)
        .await
        .map_err(wrap(""))?;
        Ok(r.rows_affected() as i64)
    }

    /// applyFuzzyPricesExcluding.
    pub async fn apply_fuzzy_prices(&self, game: &str, languages: &[String], exclude: &[String], f: &Fuzzy<'_>) -> Result<i64, DbErr> {
        if !non_empty(f.prices) && !non_empty(f.names) && !non_empty(f.name_only) && !non_empty(f.number_only) {
            return Ok(0);
        }
        let query = format!(
            "
		SELECT id, COALESCE(set_code, ''), COALESCE(set_name, ''), COALESCE(collector_number, ''), COALESCE(name, '')
		FROM cards
		WHERE game = $1
		  AND superseded_by_card_id IS NULL
		  AND {FALLBACK_ELIGIBLE}
		  AND ($2::text[] = '{{}}' OR language = ANY($2::text[]))
		  AND COALESCE(language, '') <> ALL($3::text[])"
        );
        let rows: Vec<(String, String, String, String, String)> = sqlx::query_as(&query).bind(game).bind(languages).bind(exclude).fetch_all(&self.db).await.map_err(wrap("fallback price query"))?;
        let mut updates: Vec<(String, f64)> = rows.into_iter().filter_map(|(id, code, set, number, name)| pick_fuzzy_price(game, &code, &set, &number, &name, f).map(|p| (id, p))).collect();
        updates.sort_by(|a, b| a.0.cmp(&b.0));
        updates.dedup_by(|a, b| a.0 == b.0);
        let mut total = 0;
        for chunk in updates.chunks(BULK_BATCH) {
            total += self.retry_on_conflict(|| self.apply_price_by_card_id(chunk)).await?;
        }
        Ok(total)
    }

    /// applyPriceByCardID.
    pub(crate) async fn apply_price_by_card_id(&self, batch: &[(String, f64)]) -> Result<i64, DbErr> {
        if batch.is_empty() {
            return Ok(0);
        }
        let mut q = String::from("UPDATE cards AS c\nSET price_usd = v.usd, price_checked_at = NOW(),\n    last_updated = CASE WHEN c.price_usd IS DISTINCT FROM v.usd THEN NOW() ELSE c.last_updated END\nFROM (VALUES ");
        for i in 0..batch.len() {
            if i > 0 {
                q += ", ";
            }
            q += &format!("(${}, ${}::numeric)", i * 2 + 1, i * 2 + 2);
        }
        q += ") AS v(id, usd)\nWHERE c.id = v.id\n  -- Rechecked on the locked row: the sync may have priced the card since the SELECT.\n  AND ";
        q += FALLBACK_ELIGIBLE_C;
        let mut query = sqlx::query(&q);
        for (id, usd) in batch {
            query = query.bind(id).bind(dec_price(*usd));
        }
        Ok(query.execute(&self.db).await.map_err(wrap("fallback price update"))?.rows_affected() as i64)
    }

    /// retryBulkBatch: retries deadlock/serialization/lock conflicts.
    pub(crate) async fn retry_bulk_batch(&self, batch: &[Update]) -> Result<BatchResult, DbErr> {
        let mut last = None;
        for attempt in 0..=FX_RETRY_LIMIT {
            match self.apply_bulk_batch(batch).await {
                Ok(r) => return Ok(r),
                Err(e) if !retryable(&e.err) => return Err(e),
                Err(e) => last = Some(e),
            }
            if !self.wait(Duration::from_secs(attempt + 1)).await {
                return Err(DbErr { ctx: "", err: sqlx::Error::Protocol("context canceled".into()) });
            }
        }
        Err(last.unwrap())
    }

    /// applyBulkBatch: single atomic UPDATE updating prices and verification timestamps.
    pub(crate) async fn apply_bulk_batch(&self, batch: &[Update]) -> Result<BatchResult, DbErr> {
        if batch.is_empty() {
            return Ok(BatchResult::default());
        }
        let mut q = String::from("WITH v(source_id, source_card_id, usd, eur, variant) AS (VALUES ");
        q += &values5(batch.len());
        q += "), prev AS (
    SELECT c.id, c.price_usd AS old_usd, c.price_eur AS old_eur, v.usd, v.eur, v.variant
    FROM cards AS c
    JOIN v ON c.source_id = v.source_id AND c.source_card_id = v.source_card_id
    ORDER BY c.id
    FOR UPDATE OF c
), upd AS (
    UPDATE cards AS c
    SET price_usd = CASE WHEN p.usd > 0 THEN p.usd ELSE c.price_usd END,
        price_eur = CASE WHEN p.eur > 0 THEN p.eur ELSE c.price_eur END,
        price_eur_estimated = CASE WHEN p.eur > 0 THEN FALSE ELSE c.price_eur_estimated END,
        price_variant = CASE WHEN p.usd > 0 AND p.variant <> '' THEN p.variant ELSE c.price_variant END,
        price_checked_at = NOW(),
        last_updated = CASE
            WHEN (p.usd > 0 AND p.old_usd IS DISTINCT FROM p.usd)
              OR (p.eur > 0 AND p.old_eur IS DISTINCT FROM p.eur)
            THEN NOW() ELSE c.last_updated END
    FROM prev AS p
    WHERE c.id = p.id
    RETURNING ((p.usd > 0 AND p.old_usd IS DISTINCT FROM p.usd)
            OR (p.eur > 0 AND p.old_eur IS DISTINCT FROM p.eur)) AS changed
)
SELECT COUNT(*), COUNT(*) FILTER (WHERE changed) FROM upd";
        let (matched, changed): (i64, i64) = bind5(sqlx::query_as(&q), batch).fetch_one(&self.db).await.map_err(wrap("bulk price update"))?;
        Ok(BatchResult { matched, changed })
    }
}

/// Five contiguous placeholders per row (Go's 42P18 note).
fn values5(n: usize) -> String {
    (0..n).map(|i| format!("(${}, ${}, ${}::numeric, ${}::numeric, ${})", i * 5 + 1, i * 5 + 2, i * 5 + 3, i * 5 + 4, i * 5 + 5)).collect::<Vec<_>>().join(", ")
}

fn bind5<'q, O>(mut q: sqlx::query::QueryAs<'q, sqlx::Postgres, O, sqlx::postgres::PgArguments>, batch: &'q [Update]) -> sqlx::query::QueryAs<'q, sqlx::Postgres, O, sqlx::postgres::PgArguments> {
    for u in batch {
        q = q.bind(&u.source_id).bind(&u.source_card_id).bind(dec_price(u.usd)).bind(dec_price(u.eur)).bind(&u.variant);
    }
    q
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(set: &str, number: &str, price: f64) -> HashMap<String, f64> {
        price_match_keys(set, number).into_iter().map(|k| (k, price)).collect()
    }

    #[test]
    fn values_keep_placeholders_contiguous() {
        assert_eq!(values5(2), "($1, $2, $3::numeric, $4::numeric, $5), ($6, $7, $8::numeric, $9::numeric, $10)");
    }

    #[test]
    fn fuzzy_uses_the_set_alias() {
        let by_code = index("TMNT", "045", 4.0);
        let f = Fuzzy { prices: Some(&by_code), ..Default::default() };
        assert_eq!(pick_fuzzy_price("universus", "TMNT01", "TMNT01", "045", "Leonardo", &f), Some(4.0));
    }

    #[test]
    fn fuzzy_matches_set_name_when_code_misses() {
        let mut by_name = HashMap::new();
        for alias in set_name_aliases("ME01: Mega Evolution") {
            by_name.extend(index(&alias, "001", 7.5));
        }
        let f = Fuzzy { names: Some(&by_name), ..Default::default() };
        assert_eq!(pick_fuzzy_price("pokemon", "me1", "Mega Evolution", "001", "Bulbasaur", &f), Some(7.5));
    }

    #[test]
    fn fuzzy_prefers_the_set_code_match() {
        let by_code = index("SV3", "001", 1.0);
        let by_name = index("Obsidian Flames", "001", 2.0);
        let f = Fuzzy { prices: Some(&by_code), names: Some(&by_name), ..Default::default() };
        assert_eq!(pick_fuzzy_price("pokemon", "SV3", "Obsidian Flames", "001", "x", &f), Some(1.0));
    }

    #[test]
    fn fuzzy_number_only_and_name_only() {
        let by_number: HashMap<String, f64> = [(price_number_only_key("NIK/S135-E063"), 3.0)].into();
        let f = Fuzzy { number_only: Some(&by_number), ..Default::default() };
        assert_eq!(pick_fuzzy_price("weiss_schwarz", "NIK/", "x", "NIK/S135-E063S", "2B", &f), Some(3.0));
        let names: HashMap<String, f64> = [(price_name_key("Dungeon Treasure", "Hogger"), 5.0)].into();
        let f = Fuzzy { name_only: Some(&names), ..Default::default() };
        assert_eq!(pick_fuzzy_price("world_of_warcraft", "", "Dungeon Treasure", "", "Hogger", &f), Some(5.0));
        assert_eq!(pick_fuzzy_price("world_of_warcraft", "", "Dungeon Treasure", "", "Vancleef", &f), None);
    }

    #[test]
    fn rarity_fills_from_the_marketplace_payload() {
        let mut r: HashMap<String, String> = HashMap::new();
        for (n, v) in [("001/108", "Common"), ("002/108", "Rare Holo")] {
            for k in price_match_keys("SV3", n) {
                r.insert(k, v.into());
            }
        }
        assert_eq!(pick_rarity("pokemon", "SV3", "Ruler", "001", &r).as_deref(), Some("Common"));
        assert_eq!(pick_rarity("pokemon", "sv3", "Obsidian", "002", &r).as_deref(), Some("Rare Holo"));
        assert_eq!(pick_rarity("pokemon", "sv9", "", "002", &r), None);
    }

    #[test]
    fn ordered_scopes_put_language_scopes_first() {
        let s = [Scope::new("pokemon", &[]), Scope::new("pokemon", &["ja".into()]), Scope::new("digimon", &[])];
        let o = ordered_scopes(s.iter());
        assert_eq!(o[0], Scope { game: "pokemon".into(), languages: "ja".into() });
        assert_eq!((o[1].game.as_str(), o[2].game.as_str()), ("digimon", "pokemon"));
    }

    #[test]
    fn scope_sorts_and_lowercases_languages() {
        assert_eq!(Scope::new("pokemon", &["zh-TW".into(), " JA ".into(), "".into()]).languages, "ja,zh-tw");
        assert!(Scope::new("pokemon", &[]).language_list().is_empty());
    }

    #[test]
    fn indexes_record_bound_languages_and_first_writer_wins() {
        let mut idx = Indexes::default();
        let u = |usd: f64| Update { game: "pokemon".into(), languages: vec!["ja".into()], set_code: "SV3".into(), set_name: "SV3: Ruler".into(), number: "001/108".into(), rarity: "C".into(), usd, ..Default::default() };
        idx.add(&u(1.0));
        idx.add(&u(2.0));
        let scope = Scope::new("pokemon", &["ja".into()]);
        assert_eq!(idx.fuzzy[&scope]["sv3|1"], 1.0);
        assert!(idx.bound["pokemon"].contains("ja"));
        assert_eq!(idx.by_name[&scope].len(), price_match_keys("SV3: Ruler", "001/108").len() + price_match_keys("Ruler", "001/108").len());
        assert_eq!(idx.rarity[&scope]["sv3|1"], "C");
    }

    #[test]
    fn remember_and_lookup_ignore_empty_set_keys() {
        let mut idx: Index<f64> = HashMap::new();
        let scope = Scope::new("pokemon", &[]);
        remember(&mut idx, &scope, &["|1".into(), "sv3|1".into()], 2.5);
        assert!(!idx[&scope].contains_key("|1"));
        assert_eq!(lookup(idx.get(&scope), &["|1".into()]), None);
        assert_eq!(lookup(idx.get(&scope), &["|1".into(), "sv3|1".into()]), Some(2.5));
    }
}
