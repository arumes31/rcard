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

//! cmd/pricegaps: market-price coverage per game, language and rarity, an
//! optional TCGCSV reachability probe and an unattended coverage gate.
//!
//!   pricegaps                                   # coverage report from the database
//!   pricegaps -sources                          # additionally probe TCGplayer categories
//!   pricegaps -min 100 -table game              # only one dimension
//!   pricegaps -fail-under-usd 80 -fail-under-eur 80  # gate: exit 2 below the thresholds
//!   pricegaps -unmatched                        # sets without a price, for the alias table
//!
//! The database connection uses DB_HOST, DB_PORT, DB_USER, DB_PASSWORD, DB_NAME, DB_SSLMODE.
#[path = "../prices/categories.rs"]
#[allow(dead_code)]
mod categories;

use sqlx::{
    PgPool,
    postgres::{PgConnectOptions, PgPoolOptions, PgSslMode},
};
use std::{process::exit, time::Duration};

struct Flags {
    min: i64,
    table: String,
    sources: bool,
    fail_usd: f64,
    fail_eur: f64,
    unmatched: bool,
    unmatched_limit: i64,
}

const USAGE: &str = "Usage of pricegaps:
  -fail-under-eur float
    \texit 2 when overall EUR coverage is below this percentage (0 disables)
  -fail-under-usd float
    \texit 2 when overall USD coverage is below this percentage (0 disables)
  -min int
    \tonly report groups with at least this many cards (default 50)
  -sources
    \tprobe every marketplace category for reachability
  -table string
    \twhich dimension to report: all, game, language or rarity (default \"all\")
  -unmatched
    \tlist catalog sets without any price (input for the set-alias table)
  -unmatched-limit int
    \thow many unmatched sets to list (default 60)
";

fn usage_exit(msg: &str) -> ! {
    eprintln!("{msg}");
    eprint!("{USAGE}");
    exit(2)
}

/// Go's flag package: -name, --name, -name=value, -name value; bools take no separate value.
fn parse_flags(args: &[String]) -> Flags {
    let mut f = Flags { min: 50, table: "all".into(), sources: false, fail_usd: 0.0, fail_eur: 0.0, unmatched: false, unmatched_limit: 60 };
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        i += 1;
        if a == "--" {
            break;
        }
        let Some(stripped) = a.strip_prefix("--").or_else(|| a.strip_prefix('-')).filter(|s| !s.is_empty() && !a.starts_with("---")) else {
            break; // first non-flag argument ends the flags
        };
        let (name, inline) = match stripped.split_once('=') {
            Some((n, v)) => (n, Some(v.to_string())),
            None => (stripped, None),
        };
        if name == "h" || name == "help" {
            eprint!("{USAGE}");
            exit(0);
        }
        let is_bool = matches!(name, "sources" | "unmatched");
        let value = if is_bool {
            inline.unwrap_or_else(|| "true".into())
        } else if let Some(v) = inline {
            v
        } else if i < args.len() {
            i += 1;
            args[i - 1].clone()
        } else {
            usage_exit(&format!("flag needs an argument: -{name}"))
        };
        let bad = |v: &str| -> ! { usage_exit(&format!("invalid value {v:?} for flag -{name}: parse error")) };
        let int = |v: &str| v.parse::<i64>().unwrap_or_else(|_| bad(v));
        let float = |v: &str| v.parse::<f64>().unwrap_or_else(|_| bad(v));
        let boolean = |v: &str| match v {
            "1" | "t" | "T" | "TRUE" | "true" | "True" => true,
            "0" | "f" | "F" | "FALSE" | "false" | "False" => false,
            _ => bad(v),
        };
        match name {
            "min" => f.min = int(&value),
            "table" => f.table = value,
            "sources" => f.sources = boolean(&value),
            "fail-under-usd" => {
                let v = float(&value);
                if !v.is_finite() || v < 0.0 {
                    bad(&value);
                }
                f.fail_usd = v;
            }
            "fail-under-eur" => {
                let v = float(&value);
                if !v.is_finite() || v < 0.0 {
                    bad(&value);
                }
                f.fail_eur = v;
            }
            "unmatched" => f.unmatched = boolean(&value),
            "unmatched-limit" => f.unmatched_limit = int(&value),
            _ => usage_exit(&format!("flag provided but not defined: -{name}")),
        }
    }
    f
}

/// The default slog logger's line (log.Default: local time, stderr).
fn slog_info(msg: &str, attrs: &str) {
    let now = chrono::Local::now().format("%Y/%m/%d %H:%M:%S");
    eprintln!("{now} INFO {msg}{attrs}");
}

/// internal/db Connect.
async fn connect() -> Result<PgPool, String> {
    let env = |k: &str| std::env::var(k).unwrap_or_default();
    let wd = std::env::current_dir().map(|p| p.display().to_string()).unwrap_or_default();
    slog_info("Database initialization", &format!(" working_dir={wd}"));
    let (host, port, user, name) = (env("DB_HOST"), env("DB_PORT"), env("DB_USER"), env("DB_NAME"));
    if host.is_empty() || port.is_empty() || user.is_empty() || name.is_empty() {
        return Err("missing required database environment variables".into());
    }
    let mut sslmode = env("DB_SSLMODE");
    if sslmode.is_empty() {
        sslmode = "prefer".into();
    }
    let mode: PgSslMode = match sslmode.as_str() {
        "disable" | "allow" | "prefer" | "require" | "verify-ca" | "verify-full" => sslmode.parse().map_err(|_| format!("unsupported DB_SSLMODE {sslmode:?}"))?,
        _ => return Err(format!("unsupported DB_SSLMODE {sslmode:?}")),
    };
    let port: u16 = port.parse().map_err(|_| format!("error opening database: invalid port {port:?}"))?;
    let opts = PgConnectOptions::new().host(&host).port(port).username(&user).password(&env("DB_PASSWORD")).database(&name).ssl_mode(mode).application_name("rcard");
    let pool = PgPoolOptions::new().max_connections(2).acquire_timeout(Duration::from_secs(5)).connect_with(opts).await.map_err(|e| format!("error connecting to database: {e}"))?;
    slog_info("Successfully connected to PostgreSQL", "");
    Ok(pool)
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let f = parse_flags(&args);
    let mut exit_err: Option<String> = None;
    let need_db = matches!(f.table.as_str(), "all" | "game" | "language" | "rarity") || f.fail_usd > 0.0 || f.fail_eur > 0.0;
    let db = if need_db {
        match connect().await {
            Ok(pool) => Some(pool),
            Err(e) => {
                exit_err = Some(format!("connect: {e}"));
                None
            }
        }
    } else {
        None
    };
    if matches!(f.table.as_str(), "all" | "game" | "language" | "rarity") {
        if let Some(db) = db.as_ref() {
            if let Err(e) = report_coverage(db, &f.table, f.min).await {
                exit_err = Some(e);
            }
            if exit_err.is_none()
                && f.unmatched
                && let Err(e) = report_unmatched_sets(db, f.unmatched_limit).await
            {
                exit_err = Some(e);
            }
        }
    } else {
        exit_err = Some(format!("unknown -table {:?} (want all, game, language or rarity)", f.table));
    }
    if f.sources
        && exit_err.is_none()
        && let Err(e) = probe_categories().await
    {
        exit_err = Some(e);
    }
    if exit_err.is_none()
        && (f.fail_usd > 0.0 || f.fail_eur > 0.0)
        && let Some(db) = db.as_ref()
        && let Err(e) = check_coverage_gate(db, f.fail_usd, f.fail_eur).await
    {
        eprintln!("pricegaps: {e}");
        exit(2);
    }
    if let Some(e) = exit_err {
        eprintln!("pricegaps: {e}");
        exit(1);
    }
}

/// The gate message; split out so the formatting is testable.
fn gate(cards: i64, usd: i64, eur: i64, min_usd: f64, min_eur: f64) -> (String, Result<(), String>) {
    let pu = usd as f64 * 100.0 / cards as f64;
    let pe = eur as f64 * 100.0 / cards as f64;
    let line = format!("\noverall coverage: {pu:.2}% USD ({pe:.2}% EUR) over {cards} cards\n");
    let mut failures = Vec::new();
    if min_usd > 0.0 && pu < min_usd {
        failures.push(format!("USD coverage {pu:.3}% is below {min_usd:.3}%"));
    }
    if min_eur > 0.0 && pe < min_eur {
        failures.push(format!("EUR coverage {pe:.3}% is below {min_eur:.3}%"));
    }
    let res = if failures.is_empty() { Ok(()) } else { Err(format!("coverage gate failed: {}", failures.join("; "))) };
    (line, res)
}

async fn check_coverage_gate(db: &PgPool, min_usd: f64, min_eur: f64) -> Result<(), String> {
    let (cards, usd, eur): (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*),
	       count(*) FILTER (WHERE price_usd > 0),
	       count(*) FILTER (WHERE price_eur > 0)
	FROM cards WHERE superseded_by_card_id IS NULL",
    )
    .fetch_one(db)
    .await
    .map_err(|e| format!("coverage gate: {e}"))?;
    if cards == 0 {
        return Err("coverage gate: catalog is empty".into());
    }
    let (line, res) = gate(cards, usd, eur, min_usd, min_eur);
    print!("{line}");
    res
}

const COVERAGE: &[(&str, &str)] = &[
    (
        "game",
        "SELECT COALESCE(NULLIF(game, ''), '(none)'), count(*),
		               count(*) FILTER (WHERE price_usd > 0),
		               count(*) FILTER (WHERE price_eur > 0),
		               count(*) FILTER (WHERE price_eur_estimated),
		               count(*) FILTER (WHERE COALESCE(price_usd, 0) <= 0 AND COALESCE(price_eur, 0) <= 0)
		        FROM cards WHERE superseded_by_card_id IS NULL
		        GROUP BY 1 HAVING count(*) >= $1 ORDER BY 2 DESC",
    ),
    (
        "language",
        "SELECT COALESCE(NULLIF(game, ''), '(none)') || ' / ' || COALESCE(NULLIF(language, ''), '(none)'),
		               count(*),
		               count(*) FILTER (WHERE price_usd > 0),
		               count(*) FILTER (WHERE price_eur > 0),
		               count(*) FILTER (WHERE price_eur_estimated),
		               count(*) FILTER (WHERE COALESCE(price_usd, 0) <= 0 AND COALESCE(price_eur, 0) <= 0)
		        FROM cards WHERE superseded_by_card_id IS NULL
		        GROUP BY 1 HAVING count(*) >= $1 ORDER BY 2 DESC",
    ),
    (
        "rarity",
        "SELECT COALESCE(NULLIF(game, ''), '(none)') || ' / ' || COALESCE(NULLIF(rarity, ''), '(none)'),
		               count(*),
		               count(*) FILTER (WHERE price_usd > 0),
		               count(*) FILTER (WHERE price_eur > 0),
		               count(*) FILTER (WHERE price_eur_estimated),
		               count(*) FILTER (WHERE COALESCE(price_usd, 0) <= 0 AND COALESCE(price_eur, 0) <= 0)
		        FROM cards WHERE superseded_by_card_id IS NULL
		        GROUP BY 1 HAVING count(*) >= $1 ORDER BY 1",
    ),
];

async fn report_coverage(db: &PgPool, table: &str, min: i64) -> Result<(), String> {
    for (name, query) in COVERAGE {
        if table != "all" && table != *name {
            continue;
        }
        let rows: Vec<(String, i64, i64, i64, i64, i64)> = sqlx::query_as(query).bind(min).fetch_all(db).await.map_err(|e| format!("{name} coverage: {e}"))?;
        print!("{}", coverage_table(name, &rows));
    }
    Ok(())
}

fn coverage_table(name: &str, rows: &[(String, i64, i64, i64, i64, i64)]) -> String {
    let mut out = format!("\nprice coverage by {name}\n");
    out += &format!("{:<46} {:>9} {:>9} {:>9} {:>9} {:>9} {:>6}\n", "GROUP", "CARDS", "USD", "EUR", "EUR-FX", "NONE", "EUR%");
    let mut unpriced = 0;
    for (group, cards, usd, eur, fx, none) in rows {
        let pct = if *cards > 0 { *eur as f64 * 100.0 / *cards as f64 } else { 0.0 };
        if *none > 0 {
            unpriced += none;
        }
        out += &format!("{group:<46} {cards:>9} {usd:>9} {eur:>9} {fx:>9} {none:>9} {pct:>5.1}%\n");
    }
    if unpriced > 0 {
        out += &format!("cards without any market price: {unpriced}\n");
    }
    out
}

async fn report_unmatched_sets(db: &PgPool, limit: i64) -> Result<(), String> {
    let rows: Vec<(String, String, String, i64)> = sqlx::query_as(
        "
		SELECT COALESCE(NULLIF(game, ''), '(none)'),
		       COALESCE(NULLIF(set_code, ''), '(none)'),
		       COALESCE(NULLIF(set_name, ''), '(none)'),
		       count(*)
		FROM cards
		WHERE superseded_by_card_id IS NULL
		GROUP BY 1, 2, 3
		HAVING count(*) FILTER (WHERE COALESCE(price_usd, 0) > 0 OR COALESCE(price_eur, 0) > 0) = 0
		ORDER BY 4 DESC, 1, 2
		LIMIT $1",
    )
    .bind(limit)
    .fetch_all(db)
    .await
    .map_err(|e| format!("unmatched sets: {e}"))?;
    println!("\ncatalog sets without any price (candidates for a set alias)");
    println!("{:<22} {:<18} {:<34} {:>9}", "GAME", "SET CODE", "SET NAME", "CARDS");
    for (game, code, mut name, cards) in rows {
        if name.chars().count() > 34 {
            name = name.chars().take(31).collect::<String>() + "...";
        }
        println!("{game:<22} {code:<18} {name:<34} {cards:>9}");
    }
    Ok(())
}

async fn probe_categories() -> Result<(), String> {
    let mut cats = categories::price_categories();
    cats.sort_by(|a, b| a.game.cmp(&b.game));
    println!("\nmarketplace categories (TCGCSV)");
    println!("{:<22} {:<6} {:<9} GROUPS", "GAME", "LANG", "CATEGORY");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
    let client = reqwest::Client::builder().timeout(Duration::from_secs(60)).build().map_err(|e| e.to_string())?;
    let mut failures = 0;
    for c in cats {
        let lang = if c.languages.is_empty() { "any".to_string() } else { c.languages.join(",") };
        let res = match tokio::time::timeout_at(deadline, count_groups(&client, c.category)).await {
            Ok(r) => r,
            Err(_) => Err("context deadline exceeded".into()),
        };
        match res {
            Ok(n) => println!("{:<22} {:<6} {:<9} {n}", c.game, lang, c.category),
            Err(e) => {
                failures += 1;
                println!("{:<22} {:<6} {:<9} ERROR {e}", c.game, lang, c.category);
            }
        }
    }
    if failures > 0 {
        return Err(format!("{failures} marketplace categories failed"));
    }
    Ok(())
}

async fn count_groups(client: &reqwest::Client, category: i64) -> Result<usize, String> {
    #[derive(serde::Deserialize)]
    struct Payload {
        #[serde(default)]
        results: Option<Vec<serde_json::Value>>,
    }
    const MAX_GROUPS_BYTES: usize = 16 << 20;
    let url = format!("https://tcgcsv.com/tcgplayer/{category}/groups");
    let mut res = client.get(&url).header("User-Agent", "rcard-pricegaps/1.0 (+https://github.com/arumes31/rcard)").send().await.map_err(|e| e.to_string())?;
    if res.status().as_u16() != 200 {
        return Err(format!("HTTP {}", res.status().as_u16()));
    }
    let mut body = Vec::new();
    while let Some(chunk) = res.chunk().await.map_err(|e| e.to_string())? {
        if body.len().saturating_add(chunk.len()) > MAX_GROUPS_BYTES {
            return Err(format!("response exceeds {MAX_GROUPS_BYTES} bytes"));
        }
        body.extend_from_slice(&chunk);
    }
    let p: Option<Payload> = serde_json::Deserializer::from_slice(&body).into_iter().next().ok_or("EOF")?.map_err(|e| e.to_string())?;
    Ok(p.and_then(|p| p.results).map_or(0, |r| r.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_follow_go_syntax() {
        let a = |s: &str| s.split_whitespace().map(String::from).collect::<Vec<_>>();
        let f = parse_flags(&a("-fail-under-usd 80 --fail-under-eur=80.5 -sources -table game -min=10"));
        assert_eq!((f.fail_usd, f.fail_eur, f.sources, f.table.as_str(), f.min, f.unmatched_limit), (80.0, 80.5, true, "game", 10, 60));
    }

    #[test]
    fn output_matches_go_format() {
        // Golden lines from cmd/pricegaps (fmt.Printf with the same verbs).
        let t = coverage_table("game", &[("pokemon".into(), 1000, 900, 850, 100, 50), ("magic".into(), 3, 0, 0, 0, 0)]);
        assert_eq!(
            t,
            "\nprice coverage by game\nGROUP                                              CARDS       USD       EUR    EUR-FX      NONE   EUR%\npokemon                                             1000       900       850       100        50  85.0%\nmagic                                                  3         0         0         0         0   0.0%\ncards without any market price: 50\n"
        );
        let (line, res) = gate(3, 2, 1, 80.0, 0.0);
        assert_eq!(line, "\noverall coverage: 66.67% USD (33.33% EUR) over 3 cards\n");
        assert_eq!(res.unwrap_err(), "coverage gate failed: USD coverage 66.667% is below 80.000%");
    }
}
