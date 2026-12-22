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

//! Go: cmd/scan_matrix — samples real catalog cards per game and language and runs them
//! through the production detection pipeline with the configured Claude detector, or
//! through a live server (-base-url). It needs the server's DB_* and CLAUDE_* environment
//! and measures detection accuracy; it does not serve traffic.
// No tests here (Cargo.toml: test = false), but `cargo clippy --all-targets` still builds
// the test target, where the #[path] modules' own `mod tests;` lines cannot resolve.
#![cfg(not(test))]
#[path = "../../config.rs"]
#[allow(dead_code)]
mod config;
#[path = "../../db.rs"]
#[allow(dead_code)]
mod db;
#[path = "../../gotmpl.rs"]
#[allow(dead_code)]
mod gotmpl;
/// Go's scan_matrix never configures slog: the default handler, like cmd/catalog.
#[path = "../catalog/log.rs"]
mod log;
#[path = "../../models.rs"]
#[allow(dead_code)]
mod models;
#[path = "../../scan/mod.rs"]
#[allow(dead_code)]
mod scan;
#[path = "../ui_scan/goflag.rs"]
#[allow(dead_code)]
mod goflag;

use models::Card;
use scan::detect::{Pipeline, ScanScope};
use scan::{ScanLog, claude, prepare::PrepareConfig, scope};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

const MAX_SAMPLE_IMAGE_BYTES: usize = 8 << 20;
const AUTO_LANGUAGE_VALUE: &str = "eng+jpn+deu+fra+chi_sim+chi_tra+kor+spa";

/// encoding/json prints integral float64 values without a fraction.
fn go_float<S: Serializer>(f: &f64, s: S) -> Result<S::Ok, S::Error> {
    if f.fract() == 0.0 && f.abs() < 1e15 { s.serialize_i64(*f as i64) } else { s.serialize_f64(*f) }
}

#[derive(Serialize, Default, Clone, Debug)]
struct ResultRow {
    game: String,
    language: String,
    expected_id: String,
    expected_name: String,
    expected_number: String,
    actual_id: String,
    actual_name: String,
    actual_number: String,
    actual_language: String,
    hint_language: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    conflict: String,
    needs_review: bool,
    wrong_auto: bool,
    status: String,
    #[serde(serialize_with = "go_float")]
    confidence: f64,
    exact: bool,
    same_printing: bool,
    review_candidate: bool,
    duration_ms: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    error: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    top_alternative: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    extracted: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    notes: Vec<String>,
}

#[derive(Serialize, Default, Clone)]
struct Summary {
    game: String,
    language: String,
    sampled: i64,
    exact: i64,
    exact_auto: i64,
    same_printing: i64,
    review: i64,
    wrong: i64,
    wrong_auto: i64,
    errors: i64,
}

struct Live {
    base_url: String,
    email: String,
    password: String,
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(e) = real_main(&args).await {
        eprintln!("scan_matrix: {e}");
        std::process::exit(1);
    }
}

const USAGE: &str = "Usage: scan_matrix [-game G] [-language L] [-per N] [-seed S] [-timeout D] [-json] [-base-url URL] [-email E] [-password P] [-hint H] [-image PATH] [-expected-id ID] [-expected-name N] [-expected-number NUM] [-expected-language L] [-ids ID1,ID2]";

fn resolve_sent_language(language: &str, hint: &str) -> String {
    match hint.trim() {
        "" if scope::parse_language(language) == Some(scope::ANY) => AUTO_LANGUAGE_VALUE.to_string(),
        "" => language.to_string(),
        "auto" => AUTO_LANGUAGE_VALUE.to_string(),
        h => h.to_string(),
    }
}

async fn real_main(args: &[String]) -> Result<(), String> {
    let known = [
        "game", "language", "per", "seed", "timeout", "json", "base-url", "email", "password", "hint", "image", "expected-id", "expected-name", "expected-number", "expected-language", "ids",
    ];
    let f = match goflag::Flags::parse(args, &known, &["json"]) {
        Ok(f) => f,
        Err(e) if e == "flag: help requested" => {
            eprintln!("{USAGE}");
            return Ok(());
        }
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    let env = |k: &str| std::env::var(k).unwrap_or_default();
    let game = f.str("game", "");
    let language = f.str("language", "");
    let hint = f.str("hint", "");
    let per = f.int("per", 5)?;
    let seed = f.int("seed", 0)?;
    let timeout = f.duration("timeout", Duration::from_secs(90))?;
    let as_json = f.bool("json", false);
    let live = Live { base_url: f.str("base-url", ""), email: f.str("email", &env("RCARD_EMAIL")), password: f.str("password", &env("RCARD_PASSWORD")) };
    let ids = split_ids(&f.str("ids", ""));
    let image = f.str("image", "");
    if !image.is_empty() {
        let expected = Card {
            id: f.str("expected-id", ""),
            name: f.str("expected-name", ""),
            collector_number: f.str("expected-number", ""),
            language: f.str("expected-language", ""),
            ..Card::default()
        };
        return run_local_image(&live, &image, &game, &language, &hint, &expected, as_json, timeout).await;
    }
    run(&game, &language, per, seed, timeout, as_json, &hint, &live, &ids).await
}

fn split_ids(value: &str) -> Vec<String> {
    value.split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect()
}

#[allow(clippy::too_many_arguments)]
async fn run(game_filter: &str, language_filter: &str, per: i64, seed: i64, timeout: Duration, as_json: bool, hint: &str, live: &Live, ids: &[String]) -> Result<(), String> {
    if per < 1 {
        return Err("per must be at least 1".into());
    }
    let seed = if seed == 0 { chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default() } else { seed };
    let cfg = config::Config::load_from(&|k| if k == "SESSION_KEY" { Some("scan-matrix-cli".into()) } else { std::env::var(k).ok() })?;
    let database = db::connect(&cfg).await.map_err(|e| format!("connect database: {e}"))?;

    let (session, detector) = if live.base_url.is_empty() { (None, Some(new_detector(timeout)?)) } else { (Some(LiveSession::new(live).await?), None) };
    let pipeline = Pipeline { fingerprint: None, claude: detector };

    let combinations = scope_combinations(&database, game_filter, language_filter).await?;
    if combinations.is_empty() {
        return Err("no active catalog cards match the requested scope".into());
    }
    let client = reqwest::Client::builder().timeout(Duration::from_secs(30)).build().map_err(|e| e.to_string())?;
    let mut rows = Vec::new();
    let mut pinned_found = HashSet::new();
    let mut summaries = Vec::new();
    for (game, language) in &combinations {
        let sent_language = if hint.trim().is_empty() && scope::parse_language(language_filter) == Some(scope::ANY) {
            AUTO_LANGUAGE_VALUE.to_string()
        } else {
            resolve_sent_language(language, hint)
        };
        let mut scan_scope = None;
        let mut cards = Vec::new();
        if session.is_none() {
            let scope_lang = if sent_language == AUTO_LANGUAGE_VALUE { "auto" } else { sent_language.as_str() };
            scan_scope = Some(parse_scope(game, scope_lang)?);
            cards = if scope_lang == "auto" || scope_lang != language {
                scope_cards_for_scope(&database, game, scope_lang).await.map_err(|e| format!("load {game}/{scope_lang} cards: {e}"))?
            } else {
                scope_cards(&database, game, language).await.map_err(|e| format!("load {game}/{language} cards: {e}"))?
            };
        }
        let samples = sample_cards(&database, game, language, per, seed, ids).await.map_err(|e| format!("sample {game}/{language} cards: {e}"))?;
        if samples.is_empty() {
            continue;
        }
        for s in &samples {
            pinned_found.insert(s.id.clone());
        }
        let mut sum = Summary { game: game.clone(), language: language.clone(), ..Summary::default() };
        for sample in &samples {
            let row = match (&session, &scan_scope) {
                (Some(s), _) => scan_one_live(&client, s, game, language, &sent_language, sample, timeout).await,
                (None, Some(sc)) => scan_one(&client, &pipeline, sc, &cards, game, language, &sent_language, sample, timeout).await,
                (None, None) => unreachable!("in-process runs always parse a scope"),
            };
            sum.sampled += 1;
            if !row.error.is_empty() {
                sum.errors += 1;
            } else if row.exact {
                sum.exact += 1;
            } else if row.same_printing {
                sum.same_printing += 1;
            } else if row.wrong_auto {
                sum.wrong += 1;
            } else if row.review_candidate {
                sum.review += 1;
            } else {
                sum.wrong += 1;
            }
            if row.exact && !row.needs_review {
                sum.exact_auto += 1;
            }
            if row.wrong_auto {
                sum.wrong_auto += 1;
            }
            if !as_json {
                print_row(&row);
            }
            rows.push(row);
        }
        summaries.push(sum);
    }
    let missing: Vec<String> = ids.iter().filter(|id| !pinned_found.contains(*id)).cloned().collect();
    if as_json {
        let mut payload: BTreeMap<&str, Value> = BTreeMap::new();
        payload.insert("seed", json!(seed));
        payload.insert("rows", serde_json::to_value(&rows).map_err(|e| e.to_string())?);
        payload.insert("summary", serde_json::to_value(&summaries).map_err(|e| e.to_string())?);
        if !missing.is_empty() {
            payload.insert("missing_ids", json!(missing));
        }
        println!("{}", serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?);
        return missing_ids_error(&missing);
    }
    println!();
    print_summary(&summaries);
    missing_ids_error(&missing)
}

/// A replay whose -ids named cards outside the scope fails, so a mistyped ID is never a
/// silent partial run.
fn missing_ids_error(missing: &[String]) -> Result<(), String> {
    if missing.is_empty() {
        return Ok(());
    }
    Err(format!("{} requested card IDs were not found in the selected scope: {}", missing.len(), missing.join(", ")))
}

fn new_detector(timeout: Duration) -> Result<claude::Client, String> {
    let api_key = std::env::var("CLAUDE_API_KEY").unwrap_or_default().trim().to_string();
    if api_key.is_empty() {
        return Err("CLAUDE_API_KEY is required".into());
    }
    let model = std::env::var("CLAUDE_MODEL").ok().filter(|m| !m.is_empty()).unwrap_or_else(|| claude::DEFAULT_MODEL.into());
    let client = claude::Client::new(claude::Config { api_key, model, base_url: std::env::var("CLAUDE_BASE_URL").unwrap_or_default(), timeout, prompt_caching: true })
        .map_err(|e| format!("configure detector: {e}"))?;
    log::info("detector ready", &[("model", client.model())]);
    Ok(client)
}

async fn scope_combinations(db: &PgPool, game: &str, language: &str) -> Result<Vec<(String, String)>, String> {
    // `-language auto` enumerates every language of the game; the scans then send the
    // automatic hint instead of the sampled language.
    let language = if scope::parse_language(language) == Some(scope::ANY) { "" } else { language };
    let rows = sqlx::query(
        "SELECT game, language, count(*) FROM cards
		WHERE catalog_active = TRUE AND superseded_by_card_id IS NULL
		  AND coalesce(image_url,'') <> '' AND coalesce(name,'') <> ''
		  AND ($1 = '' OR game = $1) AND ($2 = '' OR language = $2)
		GROUP BY game, language HAVING count(*) >= 5 ORDER BY game, language",
    )
    .bind(game)
    .bind(language)
    .fetch_all(db)
    .await
    .map_err(|e| format!("list scopes: {e}"))?;
    rows.iter().map(|r| Ok((r.try_get(0).map_err(|e| e.to_string())?, r.try_get(1).map_err(|e| e.to_string())?))).collect()
}

fn parse_scope(game: &str, language: &str) -> Result<ScanScope, String> {
    let tcg = scope::parse_tcg(game).ok_or_else(|| format!("unsupported game {game:?}"))?;
    let language = scope::parse_language(language).ok_or_else(|| format!("unsupported language {language:?}"))?;
    Ok(ScanScope { tcg, language })
}

const CARD_COLUMNS: &str = "id, name, set_name, coalesce(set_code,''), coalesce(collector_number,''),
	language, game, coalesce(variant,''), coalesce(image_url,''),
	coalesce(substring(source_metadata->>'set_total' from '^[0-9]{1,5}$')::int, 0)";

fn scan_card(r: &sqlx::postgres::PgRow) -> Result<Card, sqlx::Error> {
    Ok(Card {
        id: r.try_get(0)?,
        name: r.try_get(1)?,
        set: r.try_get(2)?,
        set_code: r.try_get(3)?,
        collector_number: r.try_get(4)?,
        language: r.try_get(5)?,
        game: r.try_get(6)?,
        variant: r.try_get(7)?,
        image_url: r.try_get(8)?,
        set_total: r.try_get::<i32, _>(9)? as i64,
        ..Card::default()
    })
}

async fn query_cards(db: &PgPool, sql: &str, binds: &[&str], limit: Option<i64>) -> Result<Vec<Card>, sqlx::Error> {
    let mut q = sqlx::query(sql);
    for b in binds {
        q = q.bind(*b);
    }
    if let Some(l) = limit {
        q = q.bind(l);
    }
    q.fetch_all(db).await?.iter().map(scan_card).collect()
}

async fn scope_cards(db: &PgPool, game: &str, language: &str) -> Result<Vec<Card>, sqlx::Error> {
    let sql = format!("SELECT {CARD_COLUMNS} FROM cards WHERE catalog_active = TRUE AND superseded_by_card_id IS NULL AND game = $1 AND language = $2");
    query_cards(db, &sql, &[game, language], None).await
}

async fn scope_cards_for_scope(db: &PgPool, game: &str, scope_lang: &str) -> Result<Vec<Card>, sqlx::Error> {
    let sql = format!("SELECT {CARD_COLUMNS} FROM cards WHERE catalog_active = TRUE AND superseded_by_card_id IS NULL AND game = $1");
    let parsed = scope::parse_language(scope_lang);
    if parsed == Some(scope::ANY) {
        return query_cards(db, &sql, &[game], None).await;
    }
    if let Some(target) = parsed {
        let all = query_cards(db, &sql, &[game], None).await?;
        return Ok(all.into_iter().filter(|c| scope::language_matches(target, &c.language)).collect());
    }
    scope_cards(db, game, scope_lang).await
}

/// -ids pins the sample to explicit catalog cards, each scanned in its own scope.
async fn sample_cards(db: &PgPool, game: &str, language: &str, per: i64, seed: i64, ids: &[String]) -> Result<Vec<Card>, sqlx::Error> {
    if !ids.is_empty() {
        let sql = format!("SELECT {CARD_COLUMNS} FROM cards WHERE game = $1 AND language = $2 AND id = ANY(string_to_array($3, ',')) ORDER BY id");
        return query_cards(db, &sql, &[game, language, &ids.join(",")], None).await;
    }
    // md5(id|seed) is deterministic across pooled connections, unlike setseed + random().
    let sql = format!(
        "SELECT {CARD_COLUMNS} FROM cards
		WHERE catalog_active = TRUE AND superseded_by_card_id IS NULL
		  AND game = $1 AND language = $2
		  AND coalesce(image_url,'') <> '' AND coalesce(name,'') <> ''
		ORDER BY md5(id || '|' || $3) LIMIT $4"
    );
    query_cards(db, &sql, &[game, language, &seed.to_string()], Some(per)).await
}

fn base_row(game: &str, language: &str, hint: &str, sample: &Card) -> ResultRow {
    ResultRow {
        game: game.into(),
        language: language.into(),
        hint_language: hint.into(),
        expected_id: sample.id.clone(),
        expected_name: sample.name.clone(),
        expected_number: sample.collector_number.clone(),
        ..ResultRow::default()
    }
}

fn eq_fold(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

#[allow(clippy::too_many_arguments)]
async fn scan_one(client: &reqwest::Client, pipeline: &Pipeline, s: &ScanScope, cards: &[Card], game: &str, language: &str, sent_language: &str, sample: &Card, timeout: Duration) -> ResultRow {
    let mut row = base_row(game, language, sent_language, sample);
    let image = match fetch_image(client, &sample.image_url).await {
        Ok(b) => b,
        Err(e) => {
            row.error = e;
            return row;
        }
    };
    let started = Instant::now();
    let result = tokio::time::timeout(timeout, pipeline.detect_scoped(&ScanLog::default(), &image, cards, s, &PrepareConfig::default())).await;
    row.duration_ms = started.elapsed().as_millis() as i64;
    let result = match result {
        Err(_) => {
            row.error = "context deadline exceeded".into();
            return row;
        }
        Ok(Err(e)) => {
            row.error = e.to_string();
            return row;
        }
        Ok(Ok(r)) => r,
    };
    row.status = result.status.as_str().into();
    if let Some(best) = result.best() {
        row.actual_id = best.id.clone();
        row.actual_name = best.name.clone();
        row.actual_number = best.collector_number.clone();
        row.actual_language = best.language.clone();
        row.confidence = result.best_confidence();
        if best.id != sample.id
            && let Some(top) = result.top_matches.first()
        {
            row.top_alternative = format!("{} {}", top.card.name, top.card.collector_number).trim().to_string();
        }
    }
    row.exact = !row.actual_id.is_empty() && row.actual_id == sample.id;
    row.needs_review = result.best_needs_review();
    row.same_printing = !row.exact && eq_fold(&row.actual_name, &sample.name) && eq_fold(&row.actual_number, &sample.collector_number) && eq_fold(&row.actual_language, &sample.language) && !row.actual_name.is_empty();
    row.wrong_auto = !row.actual_id.is_empty() && !row.needs_review && !row.exact && !row.same_printing;
    row.review_candidate = result.top_matches.iter().any(|m| m.card.id == sample.id);
    if !row.exact {
        row.notes = difference_notes(sample, &result.ocr_text);
    }
    if !row.exact || row.needs_review {
        row.extracted = result.ocr_text.clone();
    }
    row
}

fn difference_notes(expected: &Card, extracted: &str) -> Vec<String> {
    let mut notes = Vec::new();
    if !expected.name.is_empty() && !extracted.to_lowercase().contains(&expected.name.to_lowercase()) {
        notes.push("printed name not found in extracted text".into());
    }
    if !expected.collector_number.is_empty() && !extracted.contains(&expected.collector_number) {
        notes.push("collector number not found in extracted text".into());
    }
    notes
}

enum ImageError {
    Status(u16, String),
    TooLarge(usize),
    Other(String),
}

impl ImageError {
    fn text(&self) -> String {
        match self {
            ImageError::Status(s, u) => format!("image status {s} for {u}"),
            ImageError::TooLarge(limit) => format!("image exceeds {limit} bytes"),
            ImageError::Other(e) => e.clone(),
        }
    }
    fn retryable(&self) -> bool {
        match self {
            ImageError::Status(s, _) => *s == 429 || *s >= 500,
            ImageError::TooLarge(_) => false,
            ImageError::Other(_) => true,
        }
    }
}

async fn fetch_image(client: &reqwest::Client, url: &str) -> Result<Vec<u8>, String> {
    if url.trim().is_empty() {
        return Err("card has no image URL".into());
    }
    let mut attempt = 1;
    loop {
        match fetch_image_once(client, url).await {
            Ok(b) => return Ok(b),
            Err(e) if attempt < 3 && e.retryable() => {
                tokio::time::sleep(Duration::from_secs(attempt)).await;
                attempt += 1;
            }
            Err(e) => return Err(e.text()),
        }
    }
}

async fn fetch_image_once(client: &reqwest::Client, url: &str) -> Result<Vec<u8>, ImageError> {
    let mut res = client.get(url).header("User-Agent", "rcard-scan-matrix/1.0").send().await.map_err(|e| ImageError::Other(e.to_string()))?;
    if res.status() != reqwest::StatusCode::OK {
        return Err(ImageError::Status(res.status().as_u16(), url.into()));
    }
    let mut out = Vec::new();
    while let Some(chunk) = res.chunk().await.map_err(|e| ImageError::Other(e.to_string()))? {
        if out.len().saturating_add(chunk.len()) > MAX_SAMPLE_IMAGE_BYTES {
            return Err(ImageError::TooLarge(MAX_SAMPLE_IMAGE_BYTES));
        }
        out.extend_from_slice(&chunk);
    }
    if out.is_empty() {
        return Err(ImageError::Other("empty image response".into()));
    }
    Ok(out)
}

// ---------- live server (live.go) ----------

/// Points the benchmark at a running server instead of the in-process pipeline, so the
/// run exercises authentication, CSRF, upload limits and the scan endpoint like a browser.
struct LiveSession {
    client: reqwest::Client,
    base: String,
    csrf: String,
    /// shortcut: a single-host cookie jar (names only, no paths/expiry); enough for one Rcard origin.
    cookies: std::sync::Mutex<HashMap<String, String>>,
}

struct LiveResponse {
    status: u16,
    path: String,
    body: Vec<u8>,
}

#[derive(Deserialize, Default)]
struct LiveConflict {
    #[serde(default)]
    field: String,
    #[serde(default)]
    selected: String,
    #[serde(default)]
    detected: String,
}

#[derive(Deserialize, Default)]
struct LiveMatch {
    #[serde(default)]
    id: String,
}

#[derive(Deserialize, Default)]
struct LiveScanResponse {
    #[serde(default)]
    detected: String,
    #[serde(default)]
    id: String,
    #[serde(default)]
    collector_number: String,
    #[serde(default)]
    language: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    confidence: f64,
    #[serde(default)]
    conflict: Option<LiveConflict>,
    #[serde(default)]
    needs_review: bool,
    #[serde(default)]
    text: String,
    #[serde(default)]
    top_matches: Vec<LiveMatch>,
}

fn first_line(payload: &[u8]) -> String {
    let text = String::from_utf8_lossy(payload);
    let line = text.trim().lines().next().unwrap_or("").to_string();
    // Go cuts at 200 bytes; cut at a char boundary.
    let mut end = line.len().min(200);
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    line[..end].to_string()
}

/// html.UnescapeString for the entities html/template writes into attribute values.
fn html_unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let Some(end) = rest.find(';') else { break };
        let entity = &rest[1..end];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => entity.strip_prefix('#').and_then(|n| match n.strip_prefix(['x', 'X']) {
                Some(h) => u32::from_str_radix(h, 16).ok(),
                None => n.parse().ok(),
            }).and_then(char::from_u32),
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn csrf_token(body: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(body);
    let marker = r#"name="gorilla.csrf.Token" value=""#;
    let start = text.find(marker)? + marker.len();
    let end = text[start..].find('"')? + start;
    (end > start).then(|| html_unescape(&text[start..end]))
}

impl LiveSession {
    async fn new(cfg: &Live) -> Result<LiveSession, String> {
        let base = cfg.base_url.trim().trim_end_matches('/').to_string();
        if base.is_empty() {
            return Err("base URL is required".into());
        }
        if cfg.email.is_empty() || cfg.password.is_empty() {
            return Err("email and password are required for the live scan".into());
        }
        let client = reqwest::Client::builder().timeout(Duration::from_secs(60)).redirect(reqwest::redirect::Policy::none()).build().map_err(|e| e.to_string())?;
        let mut s = LiveSession { client, base: base.clone(), csrf: String::new(), cookies: Default::default() };
        let token = s.fetch_csrf(&format!("{base}/auth")).await.map_err(|e| format!("load login page: {e}"))?;
        let form = url::form_urlencoded::Serializer::new(String::new()).append_pair("email", &cfg.email).append_pair("gorilla.csrf.Token", &token).append_pair("password", &cfg.password).finish();
        let res = s
            .send(
                reqwest::Method::POST,
                &format!("{base}/auth/login"),
                vec![("Content-Type", "application/x-www-form-urlencoded".into()), ("X-CSRF-Token", token.clone()), ("Origin", base.clone()), ("Referer", format!("{base}/auth"))],
                form.into_bytes(),
                1 << 20,
            )
            .await
            .map_err(|e| format!("login: {e}"))?;
        if res.status != 200 {
            return Err(format!("login failed with status {}: {}", res.status, first_line(&res.body)));
        }
        if res.path == "/auth" {
            return Err("login returned the auth page instead of the dashboard".into());
        }
        // Login does not rotate the CSRF cookie, so the /auth token stays valid.
        s.csrf = token;
        Ok(s)
    }

    /// One request with the jar, following redirects like net/http (as GET, no body).
    async fn send(&self, method: reqwest::Method, url: &str, headers: Vec<(&str, String)>, body: Vec<u8>, limit: usize) -> Result<LiveResponse, String> {
        let (mut method, mut url, mut headers, mut body) = (method, url::Url::parse(url).map_err(|e| e.to_string())?, headers, body);
        for _ in 0..10 {
            let mut req = self.client.request(method.clone(), url.clone());
            for (k, v) in &headers {
                req = req.header(*k, v);
            }
            let jar = self.cookies.lock().expect("lock").iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("; ");
            if !jar.is_empty() {
                req = req.header("Cookie", jar);
            }
            let mut res = req.body(body.clone()).send().await.map_err(|e| e.to_string())?;
            for c in res.headers().get_all("set-cookie") {
                if let Some((k, v)) = c.to_str().unwrap_or("").split(';').next().and_then(|p| p.split_once('=')) {
                    self.cookies.lock().expect("lock").insert(k.trim().into(), v.trim().into());
                }
            }
            if res.status().is_redirection()
                && let Some(loc) = res.headers().get("location").and_then(|l| l.to_str().ok())
            {
                url = url.join(loc).map_err(|e| e.to_string())?;
                // shortcut: 307/308 are followed as GET too; Rcard only answers 302/303 here.
                method = reqwest::Method::GET;
                headers.retain(|(k, _)| *k != "Content-Type");
                body = Vec::new();
                continue;
            }
            let status = res.status().as_u16();
            let mut out = Vec::new();
            while let Some(chunk) = res.chunk().await.map_err(|e| e.to_string())? {
                out.extend_from_slice(&chunk[..(limit - out.len()).min(chunk.len())]);
                if out.len() >= limit {
                    break;
                }
            }
            return Ok(LiveResponse { status, path: url.path().to_string(), body: out });
        }
        Err("stopped after 10 redirects".into())
    }

    async fn fetch_csrf(&self, target: &str) -> Result<String, String> {
        let res = self.send(reqwest::Method::GET, target, Vec::new(), Vec::new(), 4 << 20).await?;
        if res.status != 200 {
            return Err(format!("status {}", res.status));
        }
        csrf_token(&res.body).ok_or_else(|| "CSRF token not found in page".into())
    }

    async fn scan(&self, game: &str, language: &str, image: &[u8]) -> Result<LiveScanResponse, String> {
        let boundary = format!("{:032x}", rand::random::<u128>());
        let mut body = Vec::new();
        body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"card_image\"; filename=\"card.png\"\r\nContent-Type: application/octet-stream\r\n\r\n").as_bytes());
        body.extend_from_slice(image);
        for (k, v) in [("game", game), ("lang", language)] {
            body.extend_from_slice(format!("\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}").as_bytes());
        }
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let headers = vec![
            ("Content-Type", format!("multipart/form-data; boundary={boundary}")),
            ("X-CSRF-Token", self.csrf.clone()),
            ("Accept", "application/json".into()),
            ("Origin", self.base.clone()),
            ("Referer", format!("{}/dashboard", self.base)),
        ];
        let res = self.send(reqwest::Method::POST, &format!("{}/api/scan", self.base), headers, body, 8 << 20).await?;
        if res.status != 200 {
            return Err(format!("scan status {}: {}", res.status, first_line(&res.body)));
        }
        serde_json::from_slice(&res.body).map_err(|e| format!("decode scan response: {e}"))
    }
}

async fn scan_one_live(client: &reqwest::Client, session: &LiveSession, game: &str, language: &str, sent: &str, sample: &Card, timeout: Duration) -> ResultRow {
    let mut row = base_row(game, language, sent, sample);
    let image = match fetch_image(client, &sample.image_url).await {
        Ok(b) => b,
        Err(e) => {
            row.error = e;
            return row;
        }
    };
    let deadline = tokio::time::Instant::now() + timeout;
    let mut started = Instant::now();
    let mut result = Err(String::new());
    for attempt in 1..=3 {
        // Time the successful request only: a rate-limit retry must not inflate latency.
        started = Instant::now();
        result = tokio::time::timeout_at(deadline, session.scan(game, sent, &image)).await.unwrap_or_else(|_| Err("context deadline exceeded".into()));
        if matches!(&result, Err(e) if e.contains("status 429")) && attempt < 3 {
            if tokio::time::timeout_at(deadline, tokio::time::sleep(Duration::from_secs(6))).await.is_err() {
                row.error = "context deadline exceeded".into();
                row.duration_ms = started.elapsed().as_millis() as i64;
                return row;
            }
            continue;
        }
        break;
    }
    row.duration_ms = started.elapsed().as_millis() as i64;
    match result {
        Ok(r) => fill_live_row(&mut row, &r, sample),
        Err(e) => row.error = e,
    }
    row
}

fn fill_live_row(row: &mut ResultRow, r: &LiveScanResponse, sample: &Card) {
    row.status = if !r.status.is_empty() {
        r.status.clone()
    } else if r.needs_review {
        "needs_review".into()
    } else {
        "matched".into()
    };
    if let Some(c) = &r.conflict {
        row.conflict = format!("{}:{}->{}", c.field, c.selected, c.detected);
    }
    row.actual_id = r.id.clone();
    row.actual_name = r.detected.clone();
    row.actual_number = r.collector_number.clone();
    row.actual_language = r.language.clone();
    row.confidence = r.confidence;
    row.exact = !r.id.is_empty() && r.id == sample.id;
    row.needs_review = r.needs_review;
    row.same_printing = !row.exact && eq_fold(&r.detected, &sample.name) && eq_fold(&r.collector_number, &sample.collector_number) && eq_fold(&r.language, &sample.language) && !r.detected.is_empty();
    row.wrong_auto = !row.actual_id.is_empty() && !row.needs_review && !row.exact && !row.same_printing;
    row.review_candidate = r.top_matches.iter().any(|m| !m.id.is_empty() && m.id == sample.id);
    if !row.exact {
        row.notes = difference_notes(sample, &r.text);
    }
    if !row.exact || row.needs_review {
        row.extracted = r.text.clone();
    }
}

// ---------- local photo (local.go) ----------

/// Sends one local photo (a genuine camera image, not a catalog render) through the
/// live endpoint. Labels are optional: without them the row only reports the result.
#[allow(clippy::too_many_arguments)]
async fn run_local_image(live: &Live, path: &str, game: &str, language: &str, hint: &str, expected: &Card, as_json: bool, timeout: Duration) -> Result<(), String> {
    if live.base_url.trim().is_empty() {
        return Err("-image requires -base-url".into());
    }
    if game.trim().is_empty() || language.trim().is_empty() {
        return Err("-image requires -game and -language".into());
    }
    let sent_language = resolve_sent_language(language, hint);
    let payload = std::fs::read(path).map_err(|e| format!("read image: {e}"))?;
    let session = LiveSession::new(live).await?;
    let result = tokio::time::timeout(timeout, session.scan(game, &sent_language, &payload)).await.unwrap_or_else(|_| Err("context deadline exceeded".into()))?;
    let mut row = base_row(game, language, &sent_language, expected);
    fill_live_row(&mut row, &result, expected);
    if as_json {
        println!("{}", serde_json::to_string_pretty(&json!({"rows": [row]})).map_err(|e| e.to_string())?);
        return Ok(());
    }
    print_row(&row);
    Ok(())
}

// ---------- output ----------

fn truncate(value: &str, limit: usize) -> String {
    if value.chars().count() <= limit {
        return value.to_string();
    }
    format!("{}…", value.chars().take(limit - 1).collect::<String>())
}

fn print_row(row: &ResultRow) {
    let marker = if !row.error.is_empty() {
        "ERROR"
    } else if row.exact {
        "EXACT"
    } else if row.review_candidate {
        "REVIEW"
    } else {
        "WRONG"
    };
    let alternative = if row.top_alternative.is_empty() { String::new() } else { format!(" -> {}", row.top_alternative) };
    let note = if row.notes.is_empty() { String::new() } else { format!(" ({})", row.notes.join("; ")) };
    let error = if row.error.is_empty() { String::new() } else { format!(" {}", row.error) };
    println!(
        "{marker:<6} {:<14} {:<4} {:<40} #{:<6} got={:?} #{} conf={:.0} {}{alternative}{note}{error}",
        row.game,
        row.language,
        truncate(&row.expected_name, 40),
        row.expected_number,
        truncate(&row.actual_name, 40),
        row.actual_number,
        row.confidence,
        row.status
    );
}

fn print_summary(summaries: &[Summary]) {
    println!("game                 language  sampled  exact  auto#  same#  review  wrong  wauto  errors  exact%");
    let (mut sampled, mut exact, mut auto, mut same, mut review, mut wrong, mut wrong_auto, mut errors) = (0i64, 0i64, 0i64, 0i64, 0i64, 0i64, 0i64, 0i64);
    for s in summaries {
        let percent = if s.sampled > 0 { 100.0 * s.exact as f64 / s.sampled as f64 } else { 0.0 };
        sampled += s.sampled;
        exact += s.exact;
        auto += s.exact_auto;
        same += s.same_printing;
        review += s.review;
        wrong += s.wrong;
        wrong_auto += s.wrong_auto;
        errors += s.errors;
        println!(
            "{:<20} {:<9} {:>7} {:>6} {:>6} {:>6} {:>7} {:>6} {:>6} {:>7} {:>6.0}%",
            s.game, s.language, s.sampled, s.exact, s.exact_auto, s.same_printing, s.review, s.wrong, s.wrong_auto, s.errors, percent
        );
    }
    if !summaries.is_empty() {
        let percent = if sampled > 0 { 100.0 * exact as f64 / sampled as f64 } else { 0.0 };
        println!(
            "{:<20} {:<9} {:>7} {:>6} {:>6} {:>6} {:>7} {:>6} {:>6} {:>7} {:>6.0}%",
            "TOTAL", "", sampled, exact, auto, same, review, wrong, wrong_auto, errors, percent
        );
        if sampled > 0 {
            let total = sampled as f64;
            println!(
                "exact match rate: {percent:.1}% (auto {:.1}%, name+number {:.1}%, wrong auto {wrong_auto})",
                100.0 * auto as f64 / total,
                100.0 * (exact + same) as f64 / total
            );
        }
    }
}
