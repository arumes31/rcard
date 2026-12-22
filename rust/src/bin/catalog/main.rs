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

//! Go: cmd/catalog — `catalog <sync|status|verify|images> [flags]`, same flags, JSON on stdout.
// Tuple-heavy signatures mirror Go multi-value returns; named aliases would hide that.
#![allow(clippy::type_complexity)]
#[path = "../../catalog/mod.rs"]
#[allow(dead_code)] // shared with bin/rcard
mod catalog;
#[path = "../../config.rs"]
#[allow(dead_code)]
mod config;
#[path = "../../db.rs"]
#[allow(dead_code)]
mod db;
mod log;
#[path = "../../migrate.rs"]
mod migrate;
#[path = "../../scan/fingerprint.rs"]
#[allow(dead_code)]
mod fingerprint;
#[path = "../../scan/goimg.rs"]
#[allow(dead_code)]
mod goimg;
/// The catalog code reaches the scan pHash as `crate::scan::*`.
mod scan {
    pub(crate) use super::{fingerprint, goimg};
}

use catalog::image::{ImageProcessor, ImageProcessorConfig};
use catalog::repo::PostgresRepository;
use catalog::source::{self, HttpOptions};
use catalog::worker::{CatalogImageProcessor, CatalogImageWorker, CatalogImageWorkerConfig};
use catalog::{BoxFut, Completion, Ctx, Error, ImageFailure, ImageJob, ImageQueue, Kind, Provider, ReadyImage, Result, SyncMode, go_json_string, sync::Syncer};
use futures_util::stream::{FuturesUnordered, StreamExt};
use sqlx::{PgPool, Row};
use std::io::Write as _;
use std::sync::Arc;
use std::time::Duration;

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(e) = run(&args).await {
        if e.msg == "flag: help requested" {
            return;
        }
        log::error("Catalog command failed", &[("error", &e.msg)]);
        std::process::exit(1);
    }
}

fn usage_error() -> Error {
    Error::new("usage: catalog <sync|status|verify|images> [flags]")
}

fn sync_flags() -> FlagSet {
    let mut f = FlagSet::new("catalog sync");
    f.add("game", FlagValue::Str("all".into()), "pokemon, magic, one_piece, lorcana, weiss_schwarz, yugioh, or all");
    f.add("mode", FlagValue::Str("incremental".into()), "full or incremental");
    f.add("lang", FlagValue::Str(source::DEFAULT_LANGUAGES.into()), "comma-separated catalog languages where supported");
    f.add("batch-size", FlagValue::Int(500), "database upsert batch size");
    f.add("timeout", FlagValue::Dur(Duration::from_secs(6 * 3600)), "per-source sync timeout");
    f.add("request-delay", FlagValue::Dur(Duration::from_millis(100)), "delay between paginated upstream requests");
    f.add("weiss-max-pages", FlagValue::Int(0), "limit Weiss pages for diagnostics; 0 means complete catalog");
    f.add("concurrency", FlagValue::Int(4), "number of concurrent sync workers across card games");
    f
}

fn images_flags() -> FlagSet {
    let mut f = FlagSet::new("catalog images");
    f.add("store", FlagValue::Str("data/catalog-images".into()), "content-addressed image directory");
    f.add("card-id", FlagValue::Str(String::new()), "only process image references for this canonical card ID");
    f.add("batch-size", FlagValue::Int(8), "images leased per cycle");
    f.add("cycles", FlagValue::Int(1), "maximum processing cycles");
    f.add("until-idle", FlagValue::Bool(false), "continue until no eligible image jobs remain");
    f
}

enum Command {
    Sync(FlagSet, SyncMode),
    Status,
    Verify,
    Images(FlagSet),
}

fn parse_command(args: &[String]) -> Result<Command> {
    if args.is_empty() {
        return Err(usage_error());
    }
    match args[0].as_str() {
        "-h" | "--help" | "help" => {
            let _ = writeln!(std::io::stderr(), "usage: catalog <sync|status|verify|images> [flags]");
            Err(Error::new("flag: help requested"))
        }
        "sync" => {
            let mut f = sync_flags();
            f.parse(&args[1..])?;
            let mode_name = f.s("mode");
            let Some(mode) = SyncMode::parse(&mode_name) else {
                return Err(Error::new(format!("catalog: invalid sync mode {}", catalog::q(&mode_name))));
            };
            Ok(Command::Sync(f, mode))
        }
        "status" | "verify" => {
            let name = if args[0] == "status" { "catalog status" } else { "catalog verify" };
            let mut f = FlagSet::new(name);
            f.parse(&args[1..])?;
            if args.len() > 1 {
                return Err(Error::new(format!("unexpected arguments for {name}")));
            }
            Ok(if args[0] == "status" { Command::Status } else { Command::Verify })
        }
        "images" => {
            let mut f = images_flags();
            f.parse(&args[1..])?;
            if f.i("cycles") <= 0 {
                return Err(Error::new("catalog: image cycles must be positive"));
            }
            Ok(Command::Images(f))
        }
        _ => Err(usage_error()),
    }
}

async fn run(args: &[String]) -> Result<()> {
    let cmd = parse_command(args)?;
    let pool = connect().await?;
    let migrations = std::path::absolute("migrations").map_err(|e| Error::new(format!("catalog: resolve migrations: {e}")))?;
    migrate::apply(&pool, &migrations.to_string_lossy()).await.map_err(Error::new)?;
    let root_ctx = Ctx::background().with_cancel();
    if matches!(cmd, Command::Sync(..) | Command::Images(..)) {
        let cancel_ctx = root_ctx.clone();
        tokio::spawn(async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                cancel_ctx.cancel(Some(Error::bare(Kind::Canceled)));
            }
        });
    }
    match cmd {
        Command::Sync(f, mode) => run_sync(&root_ctx, &pool, f, mode).await,
        Command::Status => run_status(&pool).await,
        Command::Verify => run_verify(&pool).await,
        Command::Images(f) => run_images(&root_ctx, &pool, f).await,
    }
}

/// Go: db.Connect (DB_* only; SESSION_KEY is not needed here).
async fn connect() -> Result<PgPool> {
    let env = |k: &str| std::env::var(k).unwrap_or_default();
    let wd = std::env::current_dir().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    log::info("Database initialization", &[("working_dir", &wd)]);
    let (host, port, user, name) = (env("DB_HOST"), env("DB_PORT"), env("DB_USER"), env("DB_NAME"));
    if host.is_empty() || port.is_empty() || user.is_empty() || name.is_empty() {
        return Err(Error::new("missing required database environment variables"));
    }
    let mut sslmode = env("DB_SSLMODE");
    if sslmode.is_empty() {
        sslmode = "prefer".into();
    }
    if !matches!(sslmode.as_str(), "disable" | "allow" | "prefer" | "require" | "verify-ca" | "verify-full") {
        return Err(Error::new(format!("unsupported DB_SSLMODE {}", catalog::q(&sslmode))));
    }
    // cmd/catalog needs only DB_*; SESSION_KEY is stubbed so the shared loader accepts it.
    let mut cfg = config::Config::load_from(&|k| if k == "SESSION_KEY" { Some("catalog-cli".into()) } else { std::env::var(k).ok() })
        .map_err(Error::new)?;
    (cfg.db_host, cfg.db_port, cfg.db_user, cfg.db_password, cfg.db_name, cfg.db_sslmode) = (host, port, user, env("DB_PASSWORD"), name, sslmode);
    let pool = db::pool(&cfg).map_err(|e| Error::new(format!("error opening database: {e}")))?;
    pool.acquire().await.map_err(|e| Error::new(format!("error connecting to database: {e}")))?;
    log::info("Successfully connected to PostgreSQL", &[]);
    Ok(pool)
}

// ---- Go flag package subset ----

#[derive(Clone)]
enum FlagValue {
    Str(String),
    Int(i64),
    Bool(bool),
    Dur(Duration),
}

struct Flag {
    name: &'static str,
    usage: &'static str,
    value: FlagValue,
    default: FlagValue,
}

struct FlagSet {
    name: &'static str,
    flags: Vec<Flag>,
}

impl FlagSet {
    fn new(name: &'static str) -> FlagSet {
        FlagSet { name, flags: Vec::new() }
    }
    fn add(&mut self, name: &'static str, value: FlagValue, usage: &'static str) {
        self.flags.push(Flag { name, usage, default: value.clone(), value });
    }
    fn get(&self, name: &str) -> &FlagValue {
        &self.flags.iter().find(|f| f.name == name).expect("flag").value
    }
    fn s(&self, n: &str) -> String {
        match self.get(n) {
            FlagValue::Str(s) => s.clone(),
            _ => unreachable!(),
        }
    }
    fn i(&self, n: &str) -> i64 {
        match self.get(n) {
            FlagValue::Int(v) => *v,
            _ => unreachable!(),
        }
    }
    fn b(&self, n: &str) -> bool {
        match self.get(n) {
            FlagValue::Bool(v) => *v,
            _ => unreachable!(),
        }
    }
    fn d(&self, n: &str) -> Duration {
        match self.get(n) {
            FlagValue::Dur(v) => *v,
            _ => unreachable!(),
        }
    }

    /// flag.FlagSet.PrintDefaults to stderr.
    fn usage(&self) {
        let mut out = format!("Usage of {}:\n", self.name);
        let mut flags: Vec<&Flag> = self.flags.iter().collect();
        flags.sort_by_key(|f| f.name);
        for f in flags {
            let kind = match f.default {
                FlagValue::Str(_) => " string",
                FlagValue::Int(_) => " int",
                FlagValue::Bool(_) => "",
                FlagValue::Dur(_) => " duration",
            };
            out.push_str(&format!("  -{}{kind}\n    \t{}", f.name, f.usage));
            match &f.default {
                FlagValue::Str(s) if !s.is_empty() => out.push_str(&format!(" (default {})", go_json_string(s))),
                FlagValue::Int(v) if *v != 0 => out.push_str(&format!(" (default {v})")),
                FlagValue::Dur(d) if !d.is_zero() => out.push_str(&format!(" (default {})", catalog::worker::go_duration(*d))),
                _ => {}
            }
            out.push('\n');
        }
        let _ = std::io::stderr().write_all(out.as_bytes());
    }

    fn fail(&self, msg: String) -> Error {
        let _ = writeln!(std::io::stderr(), "{msg}");
        self.usage();
        Error::new(msg)
    }

    /// flag.FlagSet.Parse with ContinueOnError; stops at the first non-flag argument.
    fn parse(&mut self, args: &[String]) -> Result<()> {
        let mut i = 0;
        while i < args.len() {
            let arg = &args[i];
            if arg.len() < 2 || !arg.starts_with('-') {
                return Ok(());
            }
            let mut name = &arg[1..];
            if let Some(rest) = name.strip_prefix('-') {
                if rest.is_empty() {
                    return Ok(()); // "--" terminates the flags
                }
                name = rest;
            }
            if name.is_empty() || name.starts_with('-') || name.starts_with('=') {
                return Err(self.fail(format!("bad flag syntax: {arg}")));
            }
            i += 1;
            let (name, inline) = match name.split_once('=') {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (name, None),
            };
            if (name == "help" || name == "h")
                && !self.flags.iter().any(|f| f.name == name) {
                    self.usage();
                    return Err(Error::new("flag: help requested"));
                }
            let Some(index) = self.flags.iter().position(|f| f.name == name) else {
                return Err(self.fail(format!("flag provided but not defined: -{name}")));
            };
            let is_bool = matches!(self.flags[index].value, FlagValue::Bool(_));
            let value = match (inline, is_bool) {
                (Some(v), _) => v,
                (None, true) => "true".into(),
                (None, false) => {
                    if i >= args.len() {
                        return Err(self.fail(format!("flag needs an argument: -{name}")));
                    }
                    i += 1;
                    args[i - 1].clone()
                }
            };
            let parsed = match &self.flags[index].value {
                FlagValue::Str(_) => Some(FlagValue::Str(value.clone())),
                FlagValue::Int(_) => parse_go_int(&value).map(FlagValue::Int),
                FlagValue::Bool(_) => match value.as_str() {
                    "1" | "t" | "T" | "TRUE" | "true" | "True" => Some(FlagValue::Bool(true)),
                    "0" | "f" | "F" | "FALSE" | "false" | "False" => Some(FlagValue::Bool(false)),
                    _ => None,
                },
                FlagValue::Dur(_) => parse_go_duration(&value).map(FlagValue::Dur),
            };
            match parsed {
                Some(v) => self.flags[index].value = v,
                None => {
                    let what = match &self.flags[index].value {
                        FlagValue::Int(_) | FlagValue::Bool(_) | FlagValue::Dur(_) => "parse error",
                        FlagValue::Str(_) => "invalid",
                    };
                    return Err(self.fail(format!("invalid value {} for flag -{name}: {what}", go_json_string(&value))));
                }
            }
        }
        Ok(())
    }
}

/// strconv.ParseInt(s, 0, 64) as the flag package uses it.
fn parse_go_int(s: &str) -> Option<i64> {
    let (neg, body) = match s.strip_prefix('-') {
        Some(b) => (true, b),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    let body = body.replace('_', "");
    let v = if let Some(h) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
        i64::from_str_radix(h, 16).ok()?
    } else if let Some(b) = body.strip_prefix("0b").or_else(|| body.strip_prefix("0B")) {
        i64::from_str_radix(b, 2).ok()?
    } else if let Some(o) = body.strip_prefix("0o").or_else(|| body.strip_prefix("0O")) {
        i64::from_str_radix(o, 8).ok()?
    } else if body.len() > 1 && body.starts_with('0') {
        i64::from_str_radix(&body[1..], 8).ok()?
    } else {
        body.parse().ok()?
    };
    Some(if neg { -v } else { v })
}

/// time.ParseDuration for non-negative values ("6h", "100ms", "1h30m", "1.5s", "0").
fn parse_go_duration(s: &str) -> Option<Duration> {
    if s == "0" {
        return Some(Duration::ZERO);
    }
    let mut rest = s.strip_prefix('+').unwrap_or(s);
    if rest.is_empty() || rest.starts_with('-') {
        return None;
    }
    let mut total = 0f64;
    while !rest.is_empty() {
        let num_len = rest.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(rest.len());
        if num_len == 0 {
            return None;
        }
        let n: f64 = rest[..num_len].parse().ok()?;
        rest = &rest[num_len..];
        let unit_len = rest.find(|c: char| c.is_ascii_digit() || c == '.').unwrap_or(rest.len());
        let scale = match &rest[..unit_len] {
            "ns" => 1.0,
            "us" | "µs" | "μs" => 1e3,
            "ms" => 1e6,
            "s" => 1e9,
            "m" => 60e9,
            "h" => 3600e9,
            _ => return None,
        };
        rest = &rest[unit_len..];
        total += n * scale;
    }
    Some(Duration::from_nanos(total.round() as u64))
}

// ---- Go encoding/json output (encoder.SetIndent("", "  ")) ----

enum GoJson {
    Str(String),
    Int(i64),
    Bool(bool),
    Null,
    /// A pre-encoded compact value (re-indented on output).
    Raw(String),
    /// Go map: keys are sorted on output.
    Map(Vec<(String, GoJson)>),
}

fn indent(compact: &str, depth: usize) -> String {
    // json.Indent over compact JSON: newline + indent after { [ , and before } ].
    let mut out = String::new();
    let mut level = depth;
    let mut in_str = false;
    let mut escaped = false;
    let mut chars = compact.chars().peekable();
    while let Some(c) = chars.next() {
        if in_str {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_str = false;
            }
            continue;
        }
        match c {
            '"' => {
                in_str = true;
                out.push(c);
            }
            '{' | '[' => {
                out.push(c);
                if matches!(chars.peek(), Some('}') | Some(']')) {
                    out.push(chars.next().unwrap());
                    continue;
                }
                level += 1;
                out.push('\n');
                out.push_str(&"  ".repeat(level));
            }
            '}' | ']' => {
                level -= 1;
                out.push('\n');
                out.push_str(&"  ".repeat(level));
                out.push(c);
            }
            ',' => {
                out.push(c);
                out.push('\n');
                out.push_str(&"  ".repeat(level));
            }
            ':' => out.push_str(": "),
            c => out.push(c),
        }
    }
    out
}

fn compact(v: &GoJson) -> String {
    match v {
        GoJson::Str(s) => go_json_string(s),
        GoJson::Int(i) => i.to_string(),
        GoJson::Bool(b) => b.to_string(),
        GoJson::Null => "null".into(),
        GoJson::Raw(r) => r.clone(),
        GoJson::Map(entries) => {
            let mut sorted: Vec<&(String, GoJson)> = entries.iter().collect();
            sorted.sort_by(|a, b| a.0.cmp(&b.0));
            let body: Vec<String> = sorted.iter().map(|(k, v)| format!("{}:{}", go_json_string(k), compact(v))).collect();
            format!("{{{}}}", body.join(","))
        }
    }
}

fn encode(v: &GoJson) -> Result<()> {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{}", indent(&compact(v), 0)).map_err(|e| Error::new(e.to_string()))
}

fn s(v: &str) -> GoJson {
    GoJson::Str(v.into())
}

// ---- subcommands ----

/// Go: syncReport. A source the app worker is syncing now is reported as skipped.
fn sync_report(provider: &dyn Provider, completion: &Completion, err: Option<&Error>) -> GoJson {
    let game = s(provider.game().as_str());
    if err.is_some_and(|e| e.is(Kind::SourceBusy)) {
        return GoJson::Map(vec![("source".into(), s(&provider.id())), ("game".into(), game), ("skipped".into(), s("busy"))]);
    }
    GoJson::Map(vec![("source".into(), s(&provider.id())), ("game".into(), game), ("completion".into(), GoJson::Raw(completion.to_go_json()))])
}

fn providers_for(game: &str, language: &str, delay: Duration, max_weiss_pages: i64) -> Result<Vec<Box<dyn Provider>>> {
    let options = HttpOptions { client: Some(source::new_client(Duration::from_secs(5 * 60))), user_agent: "rcard-catalog/1.0".into(), max_body_bytes: 512 << 20, request_delay: delay };
    let registered = source::default_providers(&options, language, max_weiss_pages);
    if game == "all" {
        return Ok(registered);
    }
    let wanted = game.to_lowercase();
    // Go returns the first provider whose game matches.
    for p in registered {
        if p.game().as_str() == wanted {
            return Ok(vec![p]);
        }
    }
    Err(Error::new(format!("catalog: unsupported game {}", catalog::q(game))))
}

async fn sync_one(bg: &Ctx, repository: &PostgresRepository, provider: &dyn Provider, mode: SyncMode, batch: usize, timeout: Duration) -> Result<GoJson> {
    let state = repository.source_state(bg, &provider.id()).await?;
    let ctx = bg.with_timeout(timeout);
    let syncer = Syncer::new(repository, batch);
    let out = syncer.sync(&ctx, provider, mode, state.fetch_request(mode)).await;
    match out {
        Err(e) if !e.is(Kind::SourceBusy) => Err(e.wrap(format!("catalog: sync {}", provider.id()))),
        Err(e) => Ok(sync_report(provider, &Completion::default(), Some(&e))),
        Ok(c) => Ok(sync_report(provider, &c, None)),
    }
}

async fn run_sync(ctx: &Ctx, pool: &PgPool, f: FlagSet, mode: SyncMode) -> Result<()> {
    let repository = PostgresRepository::new(pool.clone());
    let providers = providers_for(&f.s("game"), &f.s("lang"), f.d("request-delay"), f.i("weiss-max-pages"))?;
    let batch = f.i("batch-size").max(0) as usize;
    let timeout = f.d("timeout");
    let concurrency = f.i("concurrency");

    if concurrency <= 1 || providers.len() <= 1 {
        for p in &providers {
            ctx.check()?;
            let report = sync_one(ctx, &repository, p.as_ref(), mode, batch, timeout).await?;
            encode(&report)?;
        }
        return Ok(());
    }
    let mut first_err: Option<Error> = None;
    let mut running = FuturesUnordered::new();
    let mut queue = providers.iter();
    loop {
        while running.len() < concurrency as usize && ctx.err().is_none() {
            let Some(p) = queue.next() else { break };
            running.push(sync_one(ctx, &repository, p.as_ref(), mode, batch, timeout));
        }
        let Some(out) = running.next().await else { break };
        match out.and_then(|report| encode(&report)) {
            Ok(()) => {}
            Err(e) => {
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }
    }
    if first_err.is_none() {
        ctx.check()?;
    }
    first_err.map_or(Ok(()), Err)
}

/// A timestamptz as Go's time.Time MarshalJSON (RFC3339Nano).
fn time_json(t: Option<chrono::DateTime<chrono::Utc>>) -> GoJson {
    match t {
        Some(t) => s(&catalog::go_time(&t)),
        None => GoJson::Null,
    }
}

fn text(v: Option<String>) -> GoJson {
    v.map_or(GoJson::Null, GoJson::Str)
}

async fn run_status(pool: &PgPool) -> Result<()> {
    let rows = sqlx::query(
        "SELECT source.id, source.game, source.name, source.enabled,
		       state.upstream_version, state.last_attempt_at, state.last_success_at,
		       state.last_full_sync_at, state.last_record_count,
		       state.consecutive_failures, state.last_error
		FROM catalog_sources AS source
		JOIN catalog_source_state AS state ON state.source_id = source.id
		ORDER BY source.game, source.id",
    )
    .fetch_all(pool)
    .await
    .map_err(|e| catalog::repo::db_err("catalog: status", e))?;
    for r in rows {
        let int = |i: usize| -> GoJson {
            r.try_get::<Option<i64>, _>(i).ok().flatten().map(GoJson::Int).or_else(|| r.try_get::<Option<i32>, _>(i).ok().flatten().map(|v| GoJson::Int(v as i64))).unwrap_or(GoJson::Null)
        };
        encode(&GoJson::Map(vec![
            ("source".into(), text(r.get(0))),
            ("game".into(), text(r.get(1))),
            ("name".into(), text(r.get(2))),
            ("enabled".into(), r.get::<Option<bool>, _>(3).map_or(GoJson::Null, GoJson::Bool)),
            ("upstream_version".into(), text(r.get(4))),
            ("last_attempt_at".into(), time_json(r.get(5))),
            ("last_success_at".into(), time_json(r.get(6))),
            ("last_full_sync_at".into(), time_json(r.get(7))),
            ("record_count".into(), int(8)),
            ("consecutive_failures".into(), int(9)),
            ("last_error".into(), text(r.get(10))),
        ]))?;
    }
    Ok(())
}

async fn run_verify(pool: &PgPool) -> Result<()> {
    let rows = sqlx::query(
        "SELECT source.id, source.game,
		       COALESCE(c.active_cards, 0),
		       COALESCE(i.image_references, 0),
		       COALESCE(i.ready_images, 0),
		       COALESCE(f.fingerprints, 0)
		FROM catalog_sources AS source
		LEFT JOIN (
		    SELECT source_id, COUNT(*) AS active_cards
		    FROM cards
		    WHERE catalog_active
		    GROUP BY source_id
		) AS c ON c.source_id = source.id
		LEFT JOIN (
		    SELECT card.source_id,
		           COUNT(image.id) AS image_references,
		           COUNT(image.id) FILTER (WHERE image.status = 'ready') AS ready_images
		    FROM cards AS card
		    JOIN card_images AS image ON image.card_id = card.id
		    WHERE card.catalog_active
		    GROUP BY card.source_id
		) AS i ON i.source_id = source.id
		LEFT JOIN (
		    SELECT card.source_id,
		           COUNT(fingerprint.image_id) AS fingerprints
		    FROM cards AS card
		    JOIN card_images AS image ON image.card_id = card.id
		    JOIN card_fingerprints AS fingerprint ON fingerprint.image_id = image.id
		    WHERE card.catalog_active
		    GROUP BY card.source_id
		) AS f ON f.source_id = source.id
		ORDER BY source.game, source.id",
    )
    .fetch_all(pool)
    .await
    .map_err(|e| catalog::repo::db_err("catalog: verify", e))?;
    for r in rows {
        encode(&GoJson::Map(vec![
            ("source".into(), text(r.get(0))),
            ("game".into(), text(r.get(1))),
            ("active_cards".into(), GoJson::Int(r.get(2))),
            ("image_references".into(), GoJson::Int(r.get(3))),
            ("ready_images".into(), GoJson::Int(r.get(4))),
            ("fingerprints".into(), GoJson::Int(r.get(5))),
        ]))?;
    }
    Ok(())
}

/// Go: targetedImageQueue — the background queue, or one card's images.
struct TargetedQueue {
    repo: PostgresRepository,
    card_id: String,
}

impl ImageQueue for TargetedQueue {
    fn lease_image_jobs<'a>(&'a self, ctx: &'a Ctx, owner: &'a str, limit: i64, lease: Duration) -> BoxFut<'a, Result<Vec<ImageJob>>> {
        if self.card_id.is_empty() {
            return self.repo.lease_image_jobs(ctx, owner, limit, lease);
        }
        Box::pin(self.repo.lease_image_jobs_for_card(ctx, owner, &self.card_id, limit, lease))
    }
    fn mark_image_ready<'a>(&'a self, ctx: &'a Ctx, ready: ReadyImage) -> BoxFut<'a, Result<()>> {
        self.repo.mark_image_ready(ctx, ready)
    }
    fn mark_image_failed<'a>(&'a self, ctx: &'a Ctx, failure: ImageFailure) -> BoxFut<'a, Result<()>> {
        self.repo.mark_image_failed(ctx, failure)
    }
}

async fn run_images(ctx: &Ctx, pool: &PgPool, f: FlagSet) -> Result<()> {
    let cycles = f.i("cycles");
    let store = f.s("store");
    let card_id = f.s("card-id").trim().to_string();
    let until_idle = f.b("until-idle");
    let processor = ImageProcessor::new(ImageProcessorConfig { store_dir: store.clone(), allowed_hosts: source::default_image_hosts(), ..Default::default() })?;
    let processor: Arc<dyn CatalogImageProcessor> = Arc::new(processor);
    let queue = Arc::new(TargetedQueue { repo: PostgresRepository::new(pool.clone()), card_id: card_id.clone() });
    let worker = CatalogImageWorker::new(queue, processor, CatalogImageWorkerConfig { owner: format!("catalog-cli:{}", std::process::id()), batch_size: f.i("batch-size"), ..Default::default() })?;
    let (mut processed_total, mut completed) = (0i64, 0i64);
    while completed < cycles || until_idle {
        ctx.check()?;
        let (processed, err) = worker.run_once(ctx).await;
        processed_total += processed;
        completed += 1;
        if let Some(e) = err {
            return Err(e);
        }
        if processed == 0 || (!until_idle && completed >= cycles) {
            break;
        }
    }
    encode(&GoJson::Map(vec![
        ("card_id".into(), s(&card_id)),
        ("cycles".into(), GoJson::Int(completed)),
        ("processed".into(), GoJson::Int(processed_total)),
        ("store".into(), s(&store)),
    ]))
}
