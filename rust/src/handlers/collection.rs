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

//! Read-only collection pages: Dashboard, Binders, BinderDetail, Trade, Centering,
//! PortfolioCard, PortfolioPhoto, ExportPortfolioCSV, EditorMetadata
//! (handlers.go, collection_views.go, editor_metadata.go, portfolio_photo.go).
use super::{currency_symbol, pages::path_escape, query_get, render, user_id};
use crate::{
    app::App,
    gotmpl::{V, dec_fixed},
    log,
    models::{Card, PortfolioItem},
    service::photos,
    web::http_error,
};
use axum::{
    extract::{Path, Request, State},
    http::{HeaderValue, StatusCode, header, request::Parts},
    response::{IntoResponse, Response},
};
use rust_decimal::Decimal;
use sqlx::{PgPool, Row, postgres::PgRow};
use std::{
    collections::{BTreeMap, HashMap},
    sync::RwLock,
};

pub const PAGE_SIZE: i64 = 24;

fn unauthorized() -> Response {
    http_error(StatusCode::UNAUTHORIZED, "Unauthorized")
}

fn ise(msg: &str) -> Response {
    http_error(StatusCode::INTERNAL_SERVER_ERROR, msg)
}

/// isMissingRow: no row, or an id that is not a valid uuid (22P02).
fn missing_row(e: &sqlx::Error) -> bool {
    match e {
        sqlx::Error::RowNotFound => true,
        sqlx::Error::Database(d) => d.code().as_deref() == Some("22P02"),
        _ => false,
    }
}

/// A numeric column the way Go scans it into float64 (strconv.ParseFloat of the text).
fn num(d: Option<Decimal>) -> Option<f64> {
    d.and_then(|d| d.to_string().parse().ok())
}

/// requestedCollectionPage.
pub fn requested_page(raw: &str) -> i64 {
    raw.parse::<i64>().ok().filter(|p| *p >= 1).unwrap_or(1)
}

/// boundedCollectionPage.
pub fn bounded_page(raw: &str, total: i64) -> i64 {
    let last = if total > 0 { (total - 1) / PAGE_SIZE + 1 } else { 1 };
    requested_page(raw).min(last)
}

/// url.QueryEscape.
pub fn query_escape(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b' ' => out.push('+'),
            b if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) => out.push(b as char),
            b => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[derive(Debug, Default, PartialEq)]
pub struct Pagination {
    pub page: i64,
    pub previous_url: String,
    pub next_url: String,
    pub previous_fragment_url: String,
    pub next_fragment_url: String,
}

impl Pagination {
    fn to_v(&self) -> V {
        V::map()
            .set("Page", self.page)
            .set("PreviousURL", self.previous_url.as_str())
            .set("NextURL", self.next_url.as_str())
            .set("PreviousFragmentURL", self.previous_fragment_url.as_str())
            .set("NextFragmentURL", self.next_fragment_url.as_str())
    }
}

/// collectionPageLinks; `query` plays url.Values (Encode sorts by key).
pub fn page_links(page: i64, has_next: bool, path: &str, fragment: &str, query: &[(&str, &str)]) -> Pagination {
    let urls = |n: i64| {
        let n = n.to_string();
        let mut q: BTreeMap<&str, &str> = query.iter().copied().collect();
        q.insert("page", &n);
        let enc: Vec<String> = q.iter().map(|(k, v)| format!("{}={}", query_escape(k), query_escape(v))).collect();
        let frag = if fragment.is_empty() { String::new() } else { format!("{fragment}?page={n}") };
        (format!("{path}?{}", enc.join("&")), frag)
    };
    let mut l = Pagination { page, ..Default::default() };
    if page > 1 {
        (l.previous_url, l.previous_fragment_url) = urls(page - 1);
    }
    if has_next {
        (l.next_url, l.next_fragment_url) = urls(page + 1);
    }
    l
}

/// portfolioPhotoURL.
pub fn photo_url(item_id: &str, photo_path: &str) -> String {
    if photo_path.trim().is_empty() || item_id.trim().is_empty() {
        return String::new();
    }
    format!("/portfolio/{item_id}/photo")
}

/// setCardMarketPrices.
fn set_prices(c: &mut Card, usd: Option<Decimal>, eur: Option<Decimal>) {
    (c.price_usd, c.price_usd_valid) = (usd.unwrap_or_default(), usd.is_some());
    (c.price_eur, c.price_eur_valid) = (eur.unwrap_or_default(), eur.is_some());
}

/// csvFormulaGuard.
pub fn csv_formula_guard(v: &str) -> String {
    match v.as_bytes().first() {
        Some(b'=' | b'+' | b'-' | b'@' | b'\t' | b'\r') => format!("'{v}"),
        _ => v.to_string(),
    }
}

/// encoding/csv Writer.Write with the default settings (comma, LF).
pub fn csv_line(out: &mut String, fields: &[String]) {
    for (i, f) in fields.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let quote = f == r"\." || f.contains(['\n', '\r', '"', ',']) || f.chars().next().is_some_and(char::is_whitespace);
        if quote {
            out.push('"');
            out.push_str(&f.replace('"', "\"\""));
            out.push('"');
        } else {
            out.push_str(f);
        }
    }
    out.push('\n');
}

/// service.HasMarketPriceSource: Scryfall, YGOPRODeck and the TCGCSV categories.
pub fn has_market_price_source(game: &str) -> bool {
    const GAMES: &[&str] = &[
        "magic", "yugioh", "pokemon", "vanguard", "force_of_will", "weiss_schwarz", "fftcg", "universus", "dragon_ball_super",
        "world_of_warcraft", "flesh_and_blood", "digimon", "grand_archive", "wixoss", "one_piece", "lorcana", "battlespirits_saga",
        "shadowverse_evolve", "sorcery", "alpha_clash", "star_wars_unlimited", "dbs_fusion_world", "union_arena", "gundam",
        "hololive", "godzilla", "riftbound", "cookie_run",
    ];
    GAMES.contains(&game.trim().to_lowercase().as_str())
}

/// Default condition multipliers (applyConditionMultiplier).
const DEFAULT_MULTIPLIERS: &[(&str, f64)] = &[("NM", 1.0), ("LP", 0.9), ("MP", 0.7), ("HP", 0.5), ("DMG", 0.3)];

/// The multipliers JSON the dashboard aggregate uses, plus the parse error Go logs.
pub fn multiplier_json(raw: &str) -> (String, Option<String>) {
    let (parsed, warn) = match serde_json::from_str::<Option<BTreeMap<String, f64>>>(raw) {
        Ok(m) => (m, None),
        Err(_) if raw.trim().is_empty() => (None, Some("unexpected end of JSON input".to_string())),
        Err(e) => (None, Some(e.to_string())),
    };
    let m = parsed.unwrap_or_else(|| DEFAULT_MULTIPLIERS.iter().map(|(k, v)| (k.to_string(), *v)).collect());
    (serde_json::to_string(&m).unwrap_or_default(), warn)
}

/// Set totals (Handler.cardTotalsBySet): counted from the card cache snapshot and
/// kept until the cache reloads (GENERATION changes), like Go resetting setTotals.
static SET_TOTALS: RwLock<Option<(usize, HashMap<String, i64>)>> = RwLock::new(None);

async fn card_totals_by_set(db: &PgPool) -> HashMap<String, i64> {
    // Read the generation first: a reload racing this call then forces a rebuild next time.
    let key = crate::scan::cards::GENERATION.load(std::sync::atomic::Ordering::SeqCst);
    let cards = crate::scan::cards::snapshot(Some(db)).await;
    if let Some((k, t)) = SET_TOTALS.read().unwrap().as_ref()
        && *k == key
    {
        return t.clone();
    }
    let mut totals: HashMap<String, i64> = HashMap::new();
    for c in cards.iter().filter(|c| !c.set.is_empty()) {
        *totals.entry(c.set.clone()).or_default() += 1;
    }
    if totals.is_empty() {
        totals = query_card_totals(db).await;
    }
    *SET_TOTALS.write().unwrap() = Some((key, totals.clone()));
    totals
}

/// queryCardTotals: used when the cache is empty.
async fn query_card_totals(db: &PgPool) -> HashMap<String, i64> {
    match sqlx::query_as::<_, (Option<String>, i64)>("SELECT set_name, COUNT(*) FROM cards GROUP BY set_name").fetch_all(db).await {
        Ok(rows) => rows.into_iter().filter_map(|(n, c)| n.filter(|n| !n.is_empty() && c > 0).map(|n| (n, c))).collect(),
        Err(e) => {
            log::warn("Failed to query card totals per set", &[("error", &e.to_string())]);
            HashMap::new()
        }
    }
}

#[derive(Debug, PartialEq)]
pub struct SetProgress {
    pub name: String,
    pub total: i64,
    pub owned: i64,
    pub percent: i64,
}

/// The ordering and capping half of collectionSetCompletion.
pub fn set_completion(owned: HashMap<String, i64>, totals: &HashMap<String, i64>) -> Vec<SetProgress> {
    let mut out: Vec<SetProgress> = owned
        .into_iter()
        .filter_map(|(name, owned)| {
            let total = *totals.get(&name).filter(|t| **t > 0)?;
            Some(SetProgress { percent: (owned * 100 / total).min(100), name, total, owned })
        })
        .collect();
    out.sort_by(|a, b| b.percent.cmp(&a.percent).then(b.owned.cmp(&a.owned)).then(a.name.cmp(&b.name)));
    out
}

async fn collection_set_completion(db: &PgPool, uid: &str) -> Vec<SetProgress> {
    let rows = sqlx::query_as::<_, (Option<String>, i64)>(
        "SELECT c.set_name, COUNT(DISTINCT c.id)
			FROM portfolio p
			JOIN cards c ON p.card_id = c.id
			WHERE p.user_id = $1::uuid
			GROUP BY c.set_name",
    )
    .bind(uid)
    .fetch_all(db)
    .await;
    let owned: HashMap<String, i64> = match rows {
        Ok(rows) => rows.into_iter().filter_map(|(n, c)| n.filter(|n| !n.is_empty() && c > 0).map(|n| (n, c))).collect(),
        Err(e) => {
            log::warn("Failed to query owned set counts", &[("error", &e.to_string())]);
            return Vec::new();
        }
    };
    if owned.is_empty() {
        return Vec::new();
    }
    let totals = card_totals_by_set(db).await;
    if totals.is_empty() {
        return Vec::new();
    }
    set_completion(owned, &totals)
}

/// The portfolio/card columns the dashboard and binder pages share.
fn grid_item(r: &PgRow, dashboard: bool) -> Result<PortfolioItem, sqlx::Error> {
    let mut p = PortfolioItem { id: r.try_get("pid")?, condition: r.try_get("condition")?, custom_price: num(r.try_get("custom_price")?), ..Default::default() };
    if dashboard {
        p.notes = r.try_get("notes")?;
        p.grade = r.try_get("grade")?;
        p.is_public = r.try_get("is_public")?;
        p.binder_id = r.try_get("binder_id")?;
    }
    let photo: String = r.try_get("photo_path")?;
    p.photo_version = r.try_get("photo_version")?;
    p.card.id = r.try_get("cid")?;
    p.card.name = r.try_get("name")?;
    p.card.set = r.try_get("set_name")?;
    p.card.image_url = r.try_get("image_url")?;
    p.card.game = r.try_get("game")?;
    set_prices(&mut p.card, r.try_get("price_usd")?, r.try_get("price_eur")?);
    p.photo_url = photo_url(&p.id, &photo);
    Ok(p)
}

pub async fn dashboard(State(app): State<App>, req: Request) -> Response {
    let (parts, _) = req.into_parts();
    let Some(db) = &app.db else { return ise("Internal server error") };
    let Some(uid) = user_id(&parts) else { return unauthorized() };
    let currency: Option<Option<String>> = sqlx::query_scalar("SELECT currency FROM users WHERE id = $1::uuid").bind(&uid).fetch_optional(db).await.ok().flatten();
    let currency = currency.flatten().filter(|c| !c.is_empty()).unwrap_or_else(|| "EUR".into());

    let set_completion = collection_set_completion(db, &uid).await;

    let row: Option<(String, String)> =
        sqlx::query_as("SELECT condition_multipliers::text, currency FROM users WHERE id = $1::uuid").bind(&uid).fetch_one(db).await.ok();
    let (mult_str, mut user_currency) = row.unwrap_or_default();
    let (mult_json, warn) = multiplier_json(&mult_str);
    if let Some(e) = warn {
        log::warn("Failed to parse condition multipliers, using defaults", &[("error", &e)]);
    }
    if user_currency.is_empty() {
        user_currency = currency.clone();
    }
    let summary: Result<(i64, i64, Option<Decimal>), _> = sqlx::query_as(
        "
		SELECT COUNT(*),
		       COUNT(COALESCE(p.custom_price, CASE WHEN $3 = 'EUR' THEN c.price_eur ELSE c.price_usd END)),
		       COALESCE(SUM(CASE WHEN p.custom_price IS NOT NULL THEN p.custom_price
		         ELSE (CASE WHEN $3 = 'EUR' THEN c.price_eur ELSE c.price_usd END)
		              * COALESCE(($2::jsonb ->> p.condition)::numeric, 1) END), 0)
		FROM portfolio p JOIN cards c ON p.card_id = c.id
		WHERE p.user_id = $1::uuid",
    )
    .bind(&uid)
    .bind(&mult_json)
    .bind(&user_currency)
    .fetch_one(db)
    .await;
    let (total_cards, priced, total_valuation) = match summary {
        Ok((t, p, v)) => (t, p, num(v).unwrap_or(0.0)),
        Err(e) => {
            log::error("Failed to load collection summary", &[("error", &e.to_string())]);
            return ise("Internal server error");
        }
    };
    let page = bounded_page(&query_get(&parts, "page"), total_cards);
    let rows = sqlx::query(
        "
		SELECT p.id::text AS pid, p.condition, p.custom_price, COALESCE(p.notes, '') AS notes, COALESCE(p.grade, '') AS grade, p.is_public,
		       COALESCE(p.binder_id::text, '') AS binder_id, COALESCE(p.photo_path, '') AS photo_path,
		       COALESCE(EXTRACT(EPOCH FROM p.photo_updated_at)::bigint, 0) AS photo_version,
		       c.id::text AS cid, c.name, c.set_name, COALESCE(c.image_url, '') AS image_url, c.price_usd, c.price_eur, COALESCE(c.game, '') AS game
		FROM portfolio p
		JOIN cards c ON p.card_id = c.id
		WHERE p.user_id = $1::uuid
		ORDER BY p.added_at DESC, p.id DESC LIMIT $2 OFFSET $3",
    )
    .bind(&uid)
    .bind(PAGE_SIZE + 1)
    .bind((page - 1) * PAGE_SIZE)
    .fetch_all(db)
    .await;
    let rows = match rows {
        Ok(r) => r,
        Err(e) => {
            log::error("Failed to query portfolio for dashboard", &[("error", &e.to_string())]);
            return ise("Internal server error");
        }
    };
    let mut portfolio = Vec::with_capacity(rows.len());
    for r in &rows {
        match grid_item(r, true) {
            Ok(p) => portfolio.push(p),
            Err(e) => {
                log::error("Failed to scan dashboard card", &[("error", &e.to_string())]);
                return ise("Internal server error");
            }
        }
    }
    let has_next = portfolio.len() as i64 > PAGE_SIZE;
    portfolio.truncate(PAGE_SIZE as usize);
    let pagination = page_links(page, has_next, "/", "/dashboard", &[("view", "home")]);

    let binder_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM binders WHERE user_id = $1::uuid").bind(&uid).fetch_one(db).await.unwrap_or(0);

    if let Err(e) = sqlx::query(
        "
		INSERT INTO portfolio_history (user_id, valuation)
		SELECT $1::uuid, $2
		WHERE NOT EXISTS (
			SELECT 1 FROM portfolio_history
			WHERE user_id = $1::uuid AND recorded_at > NOW() - INTERVAL '1 hour'
		)
		ON CONFLICT DO NOTHING",
    )
    .bind(&uid)
    .bind(total_valuation)
    .execute(db)
    .await
    {
        log::warn("Failed to record portfolio valuation snapshot", &[("user_id", &uid), ("error", &e.to_string())]);
    }

    let old: Option<Decimal> = sqlx::query_scalar(
        "
		SELECT valuation
		FROM portfolio_history
		WHERE user_id = $1::uuid AND recorded_at <= NOW() - INTERVAL '24 hours'
		ORDER BY recorded_at DESC LIMIT 1",
    )
    .bind(&uid)
    .fetch_one(db)
    .await
    .ok();
    let old = num(old).unwrap_or(0.0);
    let change_24h = if old > 0.0 { (total_valuation - old) / old * 100.0 } else { 0.0 };

    let completion: Vec<V> =
        set_completion.iter().map(|s| V::map().set("Name", s.name.as_str()).set("TotalCards", s.total).set("OwnedCards", s.owned).set("Percent", s.percent)).collect();
    let data = V::map()
        .set("Currency", currency)
        .set("TotalValuation", total_valuation)
        .set("TotalCards", total_cards)
        .set("PricedCardCount", priced)
        .set("Pagination", pagination.to_v())
        .set("Change24h", change_24h)
        .set("BinderCount", binder_count)
        // Go passes a nil slice when nothing is tracked; both render as empty.
        .set("SetCompletion", completion)
        .set("Portfolio", portfolio.iter().map(PortfolioItem::to_v).collect::<Vec<_>>());
    render(&app, &parts, "dashboard.html", data).await
}

pub async fn centering(State(app): State<App>, req: Request) -> Response {
    let (parts, _) = req.into_parts();
    render(&app, &parts, "centering_tool.html", V::Null).await
}

fn binder_v(id: &str, name: &str, description: &str, card_count: i64, updated_at: &str) -> V {
    V::map().set("ID", id).set("Name", name).set("Description", description).set("CardCount", card_count).set("UpdatedAt", updated_at)
}

pub async fn binders(State(app): State<App>, req: Request) -> Response {
    let (parts, _) = req.into_parts();
    binders_page(&app, &parts).await
}

/// Binders, callable after CreateBinder like Go's h.Binders(w, r).
pub async fn binders_page(app: &App, parts: &Parts) -> Response {
    let Some(db) = &app.db else { return ise("Internal error") };
    let Some(uid) = user_id(parts) else { return unauthorized() };
    let rows: Result<Vec<(String, String, String, chrono::DateTime<chrono::Utc>, i64)>, _> = sqlx::query_as(
        "
		SELECT b.id::text, b.name, COALESCE(b.description, ''), b.created_at, COUNT(p.id) as card_count
		FROM binders b
		LEFT JOIN portfolio p ON b.id = p.binder_id
		WHERE b.user_id = $1::uuid
		GROUP BY b.id, b.name, b.description, b.created_at
		ORDER BY b.created_at DESC",
    )
    .bind(&uid)
    .fetch_all(db)
    .await;
    let rows = match rows {
        Ok(r) => r,
        Err(e) => {
            log::error("Failed to load binders", &[("error", &e.to_string())]);
            return ise("Internal error");
        }
    };
    // database/sql formats a time.Time scanned into a string as RFC3339Nano.
    let list: Vec<V> =
        rows.iter().map(|(id, n, d, c, cnt)| binder_v(id, n, d, *cnt, &c.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true))).collect();
    render(app, parts, "binders.html", V::map().set("Binders", list)).await
}

pub async fn binder_detail(State(app): State<App>, Path(binder_id): Path<String>, req: Request) -> Response {
    let (parts, _) = req.into_parts();
    let Some(db) = &app.db else { return ise("Internal error") };
    let Some(uid) = user_id(&parts) else { return unauthorized() };
    let binder: Result<(String, String, String), _> =
        sqlx::query_as("SELECT id::text, name, COALESCE(description, '') FROM binders WHERE id = $1::uuid AND user_id = $2::uuid")
            .bind(&binder_id)
            .bind(&uid)
            .fetch_one(db)
            .await;
    let binder = match binder {
        Ok(b) => b,
        Err(e) if missing_row(&e) => return http_error(StatusCode::NOT_FOUND, "Binder not found"),
        Err(e) => {
            log::error("Failed to load binder", &[("error", &e.to_string())]);
            return ise("Internal error");
        }
    };
    let total: i64 = match sqlx::query_scalar(
        "
		SELECT COUNT(*) FROM portfolio p JOIN cards c ON p.card_id = c.id
		WHERE p.binder_id = $1::uuid AND p.user_id = $2::uuid",
    )
    .bind(&binder_id)
    .bind(&uid)
    .fetch_one(db)
    .await
    {
        Ok(n) => n,
        Err(e) => {
            log::error("Failed to count binder cards", &[("error", &e.to_string())]);
            return ise("Internal error");
        }
    };
    let page = bounded_page(&query_get(&parts, "page"), total);
    let rows = sqlx::query(
        "
		SELECT p.id::text AS pid, p.condition, p.custom_price, COALESCE(p.photo_path, '') AS photo_path,
		       COALESCE(EXTRACT(EPOCH FROM p.photo_updated_at)::bigint, 0) AS photo_version,
		       c.id::text AS cid, c.name, c.set_name,
		       COALESCE(c.image_url, '') AS image_url, c.price_usd, c.price_eur, COALESCE(c.game, '') AS game
		FROM portfolio p
		JOIN cards c ON p.card_id = c.id
		WHERE p.binder_id = $1::uuid AND p.user_id = $2::uuid
		ORDER BY p.added_at DESC, p.id DESC LIMIT $3 OFFSET $4",
    )
    .bind(&binder_id)
    .bind(&uid)
    .bind(PAGE_SIZE + 1)
    .bind((page - 1) * PAGE_SIZE)
    .fetch_all(db)
    .await;
    let rows = match rows {
        Ok(r) => r,
        Err(e) => {
            log::error("Failed to load binder cards", &[("error", &e.to_string())]);
            return ise("Internal error");
        }
    };
    let mut cards = Vec::with_capacity(rows.len());
    for r in &rows {
        match grid_item(r, false) {
            Ok(p) => cards.push(p),
            Err(e) => {
                log::error("Failed to scan binder card", &[("error", &e.to_string())]);
                return ise("Internal error");
            }
        }
    }
    let has_next = cards.len() as i64 > PAGE_SIZE;
    cards.truncate(PAGE_SIZE as usize);
    let pagination = page_links(page, has_next, "/", &format!("/binders/{}", path_escape(&binder_id)), &[("view", "binders"), ("binder", &binder_id)]);
    let data = V::map()
        .set("Binder", binder_v(&binder.0, &binder.1, &binder.2, 0, ""))
        .set("Cards", cards.iter().map(PortfolioItem::to_v).collect::<Vec<_>>())
        .set("TotalCards", total)
        .set("Pagination", pagination.to_v());
    render(&app, &parts, "binder_detail.html", data).await
}

pub async fn trade(State(app): State<App>, req: Request) -> Response {
    let (parts, _) = req.into_parts();
    let Some(db) = &app.db else { return ise("Internal error") };
    let Some(uid) = user_id(&parts).filter(|u| !u.is_empty()) else { return unauthorized() };
    let rows: Result<Vec<(String, String, String, String, String, Decimal, Decimal, String)>, _> = sqlx::query_as(
        "
		SELECT p.id::text, p.condition, c.id::text, c.name, c.set_name,
		       COALESCE(c.price_usd, 0), COALESCE(c.price_eur, 0), COALESCE(c.image_url, '')
		FROM portfolio p JOIN cards c ON c.id = p.card_id
		WHERE p.user_id = $1::uuid ORDER BY c.name",
    )
    .bind(&uid)
    .fetch_all(db)
    .await;
    let rows = match rows {
        Ok(r) => r,
        Err(e) => {
            log::error("Failed to load trade portfolio", &[("error", &e.to_string())]);
            return ise("Internal error");
        }
    };
    let items: Vec<V> = rows
        .into_iter()
        .map(|(id, condition, cid, name, set, usd, eur, image_url)| {
            PortfolioItem { id, condition, card: Card { id: cid, name, set, price_usd: usd, price_eur: eur, image_url, ..Default::default() }, ..Default::default() }.to_v()
        })
        .collect();
    render(&app, &parts, "trade.html", V::map().set("Portfolio", items)).await
}

pub async fn portfolio_card(State(app): State<App>, Path(item_id): Path<String>, req: Request) -> Response {
    let (parts, _) = req.into_parts();
    let Some(db) = &app.db else { return ise("Internal server error") };
    let Some(uid) = user_id(&parts) else { return unauthorized() };
    let row = sqlx::query(
        "
		SELECT p.id::text AS pid, p.condition, COALESCE(p.grade, '') AS grade, COALESCE(p.notes, '') AS notes,
		       p.custom_price, p.is_public, COALESCE(p.photo_path, '') AS photo_path, COALESCE(p.binder_id::text, '') AS binder_id,
		       c.id::text AS cid, c.name, c.set_name, COALESCE(c.set_code, '') AS set_code, COALESCE(c.collector_number, '') AS collector_number,
		       COALESCE(c.language, '') AS language, COALESCE(c.game, '') AS game, COALESCE(c.rarity, '') AS rarity,
		       COALESCE(c.image_url, '') AS image_url, c.price_usd, c.price_eur, COALESCE(c.price_eur_estimated, FALSE) AS est,
		       COALESCE(c.price_variant, '') AS price_variant,
		       COALESCE(to_char(c.price_checked_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') || ' UTC', '') AS checked
		FROM portfolio p
		JOIN cards c ON p.card_id = c.id
		WHERE p.id = $1::uuid AND p.user_id = $2::uuid",
    )
    .bind(&item_id)
    .bind(&uid)
    .fetch_one(db)
    .await;
    let scan = |r: &PgRow| -> Result<(PortfolioItem, String, bool, String), sqlx::Error> {
        let mut p = PortfolioItem {
            id: r.try_get("pid")?,
            condition: r.try_get("condition")?,
            grade: r.try_get("grade")?,
            notes: r.try_get("notes")?,
            custom_price: num(r.try_get("custom_price")?),
            is_public: r.try_get("is_public")?,
            binder_id: r.try_get("binder_id")?,
            ..Default::default()
        };
        let c = &mut p.card;
        c.id = r.try_get("cid")?;
        c.name = r.try_get("name")?;
        c.set = r.try_get("set_name")?;
        c.set_code = r.try_get("set_code")?;
        c.collector_number = r.try_get("collector_number")?;
        c.language = r.try_get("language")?;
        c.game = r.try_get("game")?;
        c.rarity = r.try_get("rarity")?;
        c.image_url = r.try_get("image_url")?;
        c.price_variant = r.try_get("price_variant")?;
        set_prices(c, r.try_get("price_usd")?, r.try_get("price_eur")?);
        Ok((p, r.try_get("photo_path")?, r.try_get("est")?, r.try_get("checked")?))
    };
    let (item, photo, est, checked) = match row.and_then(|r| scan(&r)) {
        Ok(v) => v,
        Err(e) if missing_row(&e) => return http_error(StatusCode::NOT_FOUND, "Card not found"),
        Err(e) => {
            log::error("Portfolio card: query failed", &[("item_id", &item_id), ("error", &e.to_string())]);
            return ise("Internal server error");
        }
    };
    let photo_url = if photo.trim().is_empty() { String::new() } else { format!("/portfolio/{}/photo", item.id) };
    let data = V::map()
        .set("Item", item.to_v())
        .set("HasPhoto", !photo_url.is_empty())
        .set("PhotoURL", photo_url)
        .set("MarketUSD", item.card.price_usd_valid)
        .set("MarketEUR", item.card.price_eur_valid)
        .set("EUREstimated", est)
        .set("NoMarketSource", !has_market_price_source(&item.card.game))
        .set("PriceCheckedAt", checked)
        // time.Time's String() form; no template prints it.
        .set("UpdatedAt", chrono::Utc::now().format("%Y-%m-%d %H:%M:%S%.f +0000 UTC").to_string());
    render(&app, &parts, "card_detail.html", data).await
}

pub async fn portfolio_photo(State(app): State<App>, Path(item_id): Path<String>, req: Request) -> Response {
    let (parts, _) = req.into_parts();
    let Some(uid) = user_id(&parts) else { return unauthorized() };
    let store = photos::global();
    let not_found = || http_error(StatusCode::NOT_FOUND, "Card not found");
    let (Some(db), true) = (&app.db, store.enabled()) else { return not_found() };
    let row: Result<(String, Option<chrono::DateTime<chrono::Utc>>), _> =
        sqlx::query_as("SELECT COALESCE(photo_path, ''), photo_updated_at FROM portfolio WHERE id = $1::uuid AND user_id = $2::uuid")
            .bind(&item_id)
            .bind(&uid)
            .fetch_one(db)
            .await;
    let Ok((relative, updated)) = row else { return not_found() };
    if relative.trim().is_empty() {
        return not_found();
    }
    let mut etag_header = None;
    if let Some(t) = updated {
        let etag = format!("\"{}\"", t.timestamp());
        if parts.headers.get(header::IF_NONE_MATCH).is_some_and(|v| v.as_bytes() == etag.as_bytes()) {
            return ([(header::ETAG, etag)], StatusCode::NOT_MODIFIED).into_response();
        }
        etag_header = Some(etag);
    }
    let data = match store.read(&relative) {
        Ok(d) => d,
        Err(e) => {
            log::warn("Portfolio photo: cannot read stored photo", &[("item_id", &item_id), ("error", &e)]);
            let mut res = not_found();
            if let Some(etag) = etag_header.and_then(|e| HeaderValue::from_str(&e).ok()) {
                res.headers_mut().insert(header::ETAG, etag);
            }
            return res;
        }
    };
    let mut res = (StatusCode::OK, data).into_response();
    let h = res.headers_mut();
    if let Some(etag) = etag_header.and_then(|e| HeaderValue::from_str(&e).ok()) {
        h.insert(header::ETAG, etag);
    }
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(photos::content_type(&relative)));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=86400"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    res
}

pub async fn export_csv(State(app): State<App>, req: Request) -> Response {
    let (parts, _) = req.into_parts();
    if parts.method != axum::http::Method::GET {
        return http_error(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed");
    }
    let Some(uid) = user_id(&parts) else { return unauthorized() };
    let Some(db) = &app.db else { return ise("Internal server error") };
    let currency: Option<Option<String>> = sqlx::query_scalar("SELECT currency FROM users WHERE id = $1::uuid").bind(&uid).fetch_optional(db).await.ok().flatten();
    let currency = currency.flatten().filter(|c| !c.is_empty()).unwrap_or_else(|| "USD".into());
    type Row = (String, String, String, String, String, String, String, String, Option<Decimal>, Option<Decimal>, Option<Decimal>, String, String, bool, chrono::DateTime<chrono::Utc>);
    let mut stream = sqlx::query_as::<_, Row>(
        "
		SELECT c.name, COALESCE(c.game, ''), c.set_name, COALESCE(c.set_code, ''), COALESCE(c.collector_number, ''),
		       p.condition, COALESCE(p.grade, ''), COALESCE(p.grading_company, ''),
		       p.custom_price, c.price_usd, c.price_eur, COALESCE(p.notes, ''),
		       COALESCE(b.name, ''), p.is_public, p.added_at
		FROM portfolio p
		JOIN cards c ON p.card_id = c.id
		LEFT JOIN binders b ON p.binder_id = b.id
		WHERE p.user_id = $1::uuid
		ORDER BY p.added_at DESC, p.id DESC",
    )
    .bind(&uid)
    .fetch(db);
    use futures_util::StreamExt;
    // Go sends the headers once the query succeeded; the first row result stands in for that.
    let first = stream.next().await;
    if let Some(Err(e)) = &first
        && !matches!(e, sqlx::Error::ColumnDecode { .. } | sqlx::Error::Decode(_)) {
            log::error("Failed to query portfolio for export", &[("error", &e.to_string())]);
            return ise("Internal server error");
        }
    let mut body = String::new();
    let header_row = [
        "Card Name", "Game", "Set", "Set Code", "Collector Number", "Condition", "Grade", "Grading Company", "Custom Price", "Market Price", "Currency", "Notes", "Binder", "Public", "Added At",
    ];
    csv_line(&mut body, &header_row.map(String::from));
    let mut next = first;
    while let Some(r) = next {
        let (name, game, set, code, num_, cond, grade, co, custom, usd, eur, notes, binder, public, added) = match r {
            Ok(r) => r,
            Err(e) => {
                log::error("Failed to scan portfolio export row", &[("error", &e.to_string())]);
                break;
            }
        };
        let custom = num(custom).map(|f| format!("{f:.2}")).unwrap_or_default();
        let market = if currency == "EUR" { eur } else { usd }.map(|d| dec_fixed(&d, 2)).unwrap_or_default();
        let g = |s: &str| csv_formula_guard(s);
        csv_line(
            &mut body,
            &[
                g(&name), g(&game), g(&set), g(&code), g(&num_), g(&cond), g(&grade), g(&co), custom, market, currency.clone(), g(&notes), g(&binder),
                (if public { "Yes" } else { "No" }).to_string(),
                added.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
            ],
        );
        next = stream.next().await;
    }
    let filename = format!("rcard-vault-{}.csv", chrono::Utc::now().format("%Y-%m-%d"));
    (
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{filename}\"")),
            (header::CACHE_CONTROL, "no-cache, no-store, must-revalidate".to_string()),
        ],
        body,
    )
        .into_response()
}

pub async fn editor_metadata(State(app): State<App>, req: Request) -> Response {
    let (parts, _) = req.into_parts();
    let no_store = |mut r: Response| {
        r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        r
    };
    let Some(uid) = user_id(&parts).filter(|u| !u.is_empty()) else { return no_store(unauthorized()) };
    let fail = || no_store(ise("Unable to load editor options"));
    let Some(db) = &app.db else { return fail() };
    let currency: Result<Option<String>, _> = sqlx::query_scalar("SELECT COALESCE(currency, 'EUR') FROM users WHERE id = $1::uuid").bind(&uid).fetch_one(db).await;
    let currency = match currency {
        Ok(c) => c.unwrap_or_default(),
        Err(sqlx::Error::RowNotFound) => return no_store(http_error(StatusCode::NOT_FOUND, "User not found")),
        Err(e) => {
            log::error("Failed to load editor currency", &[("error", &e.to_string())]);
            return fail();
        }
    };
    let currency = if currency == "USD" { "USD" } else { "EUR" };
    let binders: Vec<(String, String)> = match sqlx::query_as("SELECT id::text, name FROM binders WHERE user_id = $1::uuid ORDER BY name, id").bind(&uid).fetch_all(db).await {
        Ok(b) => b,
        Err(e) => {
            log::error("Failed to load editor binders", &[("error", &e.to_string())]);
            return fail();
        }
    };
    no_store(editor_metadata_response(currency, &binders))
}

/// The JSON body json.Encoder writes (HTML-escaped, trailing newline).
pub fn editor_metadata_body(currency: &str, binders: &[(String, String)]) -> String {
    let list: Vec<serde_json::Value> = binders.iter().map(|(id, name)| serde_json::json!({"id": id, "name": name})).collect();
    // Field order matters: serde_json's map is sorted, so build the object by hand.
    let s = format!(
        "{{\"currency\":{},\"currency_symbol\":{},\"binders\":{}}}\n",
        serde_json::to_string(currency).unwrap_or_default(),
        serde_json::to_string(currency_symbol(currency)).unwrap_or_default(),
        serde_json::to_string(&list).unwrap_or_default()
    );
    go_json_escape(&s)
}

/// encoding/json's HTML-safe escaping of <, >, & and U+2028/U+2029.
fn go_json_escape(s: &str) -> String {
    s.replace('<', "\\u003c").replace('>', "\\u003e").replace('&', "\\u0026").replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029")
}

fn editor_metadata_response(currency: &str, binders: &[(String, String)]) -> Response {
    ([(header::CONTENT_TYPE, "application/json")], editor_metadata_body(currency, binders)).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_bounds() {
        for (raw, total, want) in [("", 0, 1), ("abc", 100, 1), ("0", 100, 1), ("-3", 100, 1), ("2", 24, 1), ("2", 25, 2), ("9", 49, 3), ("3", 100, 3)] {
            assert_eq!(bounded_page(raw, total), want, "{raw} {total}");
        }
    }

    #[test]
    fn page_links_match_go() {
        let l = page_links(2, true, "/", "/binders/b%20x", &[("view", "binders"), ("binder", "b x")]);
        assert_eq!(l.previous_url, "/?binder=b+x&page=1&view=binders");
        assert_eq!(l.next_url, "/?binder=b+x&page=3&view=binders");
        assert_eq!(l.previous_fragment_url, "/binders/b%20x?page=1");
        assert_eq!(l.next_fragment_url, "/binders/b%20x?page=3");
        let first = page_links(1, false, "/", "/dashboard", &[("view", "home")]);
        assert_eq!(first, Pagination { page: 1, ..Default::default() });
        assert_eq!(page_links(1, true, "/", "", &[("view", "home")]).next_fragment_url, "");
    }

    #[test]
    fn photo_urls() {
        assert_eq!(photo_url("item-1", " "), "");
        assert_eq!(photo_url("", "items/u/i.jpg"), "");
        assert_eq!(photo_url("item-1", "items/u/i.jpg"), "/portfolio/item-1/photo");
    }

    #[test]
    fn csv_guard_and_quoting() {
        for (input, want) in [("", ""), ("=SUM(A1)", "'=SUM(A1)"), ("+1", "'+1"), ("-x", "'-x"), ("@cmd", "'@cmd"), ("\tx", "'\tx"), ("\rx", "'\rx"), ("Pikachu", "Pikachu")] {
            assert_eq!(csv_formula_guard(input), want);
        }
        let mut out = String::new();
        csv_line(&mut out, &["a,b".into(), "say \"hi\"".into(), "".into(), " lead".into(), "line\nbreak".into(), r"\.".into(), "plain".into()]);
        assert_eq!(out, "\"a,b\",\"say \"\"hi\"\"\",,\" lead\",\"line\nbreak\",\"\\.\",plain\n");
    }

    #[test]
    fn market_sources() {
        assert!(has_market_price_source(" Magic "));
        assert!(has_market_price_source("pokemon"));
        assert!(!has_market_price_source("altered"));
        assert!(!has_market_price_source("duel_masters"));
    }

    #[test]
    fn multipliers() {
        let (j, w) = multiplier_json("");
        assert_eq!(j, r#"{"DMG":0.3,"HP":0.5,"LP":0.9,"MP":0.7,"NM":1.0}"#);
        assert_eq!(w.as_deref(), Some("unexpected end of JSON input"));
        let (j, w) = multiplier_json(r#"{"NM": 1.0, "LP": 0.8}"#);
        assert_eq!(j, r#"{"LP":0.8,"NM":1.0}"#);
        assert!(w.is_none());
        assert!(multiplier_json(r#"{"NM":"x"}"#).1.is_some());
        assert!(multiplier_json("null").1.is_none());
    }

    #[test]
    fn set_completion_orders_like_go() {
        let owned = HashMap::from([("A".to_string(), 5), ("B".to_string(), 10), ("C".to_string(), 5), ("Gone".to_string(), 3), ("Over".to_string(), 20)]);
        let totals = HashMap::from([("A".to_string(), 10), ("B".to_string(), 20), ("C".to_string(), 10), ("Over".to_string(), 10)]);
        let got: Vec<(String, i64)> = set_completion(owned, &totals).into_iter().map(|s| (s.name, s.percent)).collect();
        assert_eq!(got, vec![("Over".into(), 100), ("B".into(), 50), ("A".into(), 50), ("C".into(), 50)]);
    }

    #[test]
    fn editor_metadata_json() {
        assert_eq!(editor_metadata_body("EUR", &[]), "{\"currency\":\"EUR\",\"currency_symbol\":\"€\",\"binders\":[]}\n");
        assert_eq!(
            editor_metadata_body("USD", &[("b1".into(), "<Main & Co>".into())]),
            "{\"currency\":\"USD\",\"currency_symbol\":\"$\",\"binders\":[{\"id\":\"b1\",\"name\":\"\\u003cMain \\u0026 Co\\u003e\"}]}\n"
        );
    }
}
