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

//! Source-neutral card catalog ingestion (Go: internal/catalog).
//!
//! This module only depends on `crate::{log, db, config}` so the `catalog` binary can
//! include it with `#[path]`; app-bound code lives in `catalog::workers` (main.rs only).
pub mod ctx;
pub mod image;
pub mod phash;
pub mod repo;
pub mod source;
pub mod sync;
pub mod worker;

use chrono::{DateTime, FixedOffset};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fmt;
use std::future::Future;
use std::pin::Pin;

pub use ctx::Ctx;

pub type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
pub type Result<T> = std::result::Result<T, Error>;

/// Sentinel classes Go checks with errors.Is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    SourceNotFound,
    RunNotRunning,
    EmptySnapshot,
    RecordCountMismatch,
    SourceBusy,
    LeaseLost,
    ImageLeaseLost,
    Canceled,
    DeadlineExceeded,
    /// HTTP 404 from a source (Go: isNotFound).
    NotFound,
    /// Postgres 40P01 / 40001 / 55P03 (Go: retryableCatalogError).
    LockConflict,
    Image(ImageFailureKind),
}

impl Kind {
    fn sentinel(self) -> &'static str {
        match self {
            Kind::SourceNotFound => "catalog: source not found",
            Kind::RunNotRunning => "catalog: sync run is not running",
            Kind::EmptySnapshot => "catalog: complete snapshot contains no records",
            Kind::RecordCountMismatch => "catalog: source record count mismatch",
            Kind::SourceBusy => "catalog: source is being synced by another process",
            Kind::LeaseLost => "catalog: sync lease was lost",
            Kind::ImageLeaseLost => "catalog: image lease lost",
            Kind::Canceled => "context canceled",
            Kind::DeadlineExceeded => "context deadline exceeded",
            _ => "",
        }
    }
}

/// A Go-style error: the message is what Go's err.Error() prints, kinds are what errors.Is sees.
#[derive(Debug, Clone, PartialEq)]
pub struct Error {
    pub msg: String,
    pub kinds: Vec<Kind>,
}

impl Error {
    pub fn new(msg: impl Into<String>) -> Error {
        Error { msg: msg.into(), kinds: vec![] }
    }
    /// fmt.Errorf("%w: <detail>", sentinel)
    pub fn sentinel(kind: Kind, detail: impl fmt::Display) -> Error {
        Error { msg: format!("{}: {detail}", kind.sentinel()), kinds: vec![kind] }
    }
    pub fn bare(kind: Kind) -> Error {
        Error { msg: kind.sentinel().into(), kinds: vec![kind] }
    }
    /// fmt.Errorf("<prefix>: %w", err)
    pub fn wrap(self, prefix: impl fmt::Display) -> Error {
        Error { msg: format!("{prefix}: {}", self.msg), kinds: self.kinds }
    }
    /// errors.Join(a, b)
    pub fn join(self, other: Error) -> Error {
        let mut kinds = self.kinds;
        kinds.extend(other.kinds);
        Error { msg: format!("{}\n{}", self.msg, other.msg), kinds }
    }
    pub fn is(&self, kind: Kind) -> bool {
        self.kinds.contains(&kind)
    }
    pub fn image_kind(&self) -> Option<ImageFailureKind> {
        self.kinds.iter().find_map(|k| if let Kind::Image(i) = k { Some(*i) } else { None })
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.msg)
    }
}

impl std::error::Error for Error {}

/// Go's %q for the strings this package quotes (ASCII ids, names).
pub fn q(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\x{:02x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Game {
    Pokemon,
    Magic,
    OnePiece,
    Lorcana,
    WeissSchwarz,
    YuGiOh,
    StarWarsUnlimited,
    FleshAndBlood,
    Digimon,
    GrandArchive,
    DragonBallSuper,
    DragonBallFusionWorld,
    UnionArena,
    Gundam,
    BattleSpiritsSaga,
    Altered,
    Sorcery,
    WorldOfWarcraft,
    #[allow(clippy::upper_case_acronyms)] // the Go constant names
    FFTCG,
    Godzilla,
    ShadowverseEvolve,
    UniVersus,
    CardfightVanguard,
    Hololive,
    DuelMasters,
    CookieRun,
    ForceOfWill,
    #[allow(clippy::upper_case_acronyms)]
    WIXOSS,
    AlphaClash,
    Riftbound,
}

#[cfg(test)]
pub const ALL_GAMES: [Game; 30] = [
    Game::Pokemon,
    Game::Magic,
    Game::OnePiece,
    Game::Lorcana,
    Game::WeissSchwarz,
    Game::YuGiOh,
    Game::StarWarsUnlimited,
    Game::FleshAndBlood,
    Game::Digimon,
    Game::GrandArchive,
    Game::DragonBallSuper,
    Game::DragonBallFusionWorld,
    Game::UnionArena,
    Game::Gundam,
    Game::BattleSpiritsSaga,
    Game::Altered,
    Game::Sorcery,
    Game::WorldOfWarcraft,
    Game::FFTCG,
    Game::Godzilla,
    Game::ShadowverseEvolve,
    Game::UniVersus,
    Game::CardfightVanguard,
    Game::Hololive,
    Game::DuelMasters,
    Game::CookieRun,
    Game::ForceOfWill,
    Game::WIXOSS,
    Game::AlphaClash,
    Game::Riftbound,
];

impl Game {
    pub fn as_str(self) -> &'static str {
        match self {
            Game::Pokemon => "pokemon",
            Game::Magic => "magic",
            Game::OnePiece => "one_piece",
            Game::Lorcana => "lorcana",
            Game::WeissSchwarz => "weiss_schwarz",
            Game::YuGiOh => "yugioh",
            Game::StarWarsUnlimited => "star_wars_unlimited",
            Game::FleshAndBlood => "flesh_and_blood",
            Game::Digimon => "digimon",
            Game::GrandArchive => "grand_archive",
            Game::DragonBallSuper => "dragon_ball_super",
            Game::DragonBallFusionWorld => "dbs_fusion_world",
            Game::UnionArena => "union_arena",
            Game::Gundam => "gundam",
            Game::BattleSpiritsSaga => "battlespirits_saga",
            Game::Altered => "altered",
            Game::Sorcery => "sorcery",
            Game::WorldOfWarcraft => "world_of_warcraft",
            Game::FFTCG => "fftcg",
            Game::Godzilla => "godzilla",
            Game::ShadowverseEvolve => "shadowverse_evolve",
            Game::UniVersus => "universus",
            Game::CardfightVanguard => "vanguard",
            Game::Hololive => "hololive",
            Game::DuelMasters => "duel_masters",
            Game::CookieRun => "cookie_run",
            Game::ForceOfWill => "force_of_will",
            Game::WIXOSS => "wixoss",
            Game::AlphaClash => "alpha_clash",
            Game::Riftbound => "riftbound",
        }
    }
    /// Go's Game(s).Valid(): only the known names parse.
    #[cfg(test)]
    pub fn parse(s: &str) -> Option<Game> {
        ALL_GAMES.into_iter().find(|g| g.as_str() == s)
    }
}

impl fmt::Display for Game {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncMode {
    Full,
    Incremental,
}

impl SyncMode {
    pub fn as_str(self) -> &'static str {
        match self {
            SyncMode::Full => "full",
            SyncMode::Incremental => "incremental",
        }
    }
    pub fn parse(s: &str) -> Option<SyncMode> {
        match s {
            "full" => Some(SyncMode::Full),
            "incremental" => Some(SyncMode::Incremental),
            _ => None,
        }
    }
}

impl fmt::Display for SyncMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Go's FetchRequest; `mode` is None for the zero value (catalog.FetchRequest{}).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FetchRequest {
    pub mode: Option<SyncMode>,
    pub cursor: String,
    pub etag: String,
    pub last_modified: String,
    pub upstream_version: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct FetchResult {
    pub cursor: String,
    pub etag: String,
    pub last_modified: String,
    pub upstream_version: String,
    pub complete_snapshot: bool,
    pub not_modified: bool,
    pub count: i64,
}

#[derive(Debug, Clone, Default)]
#[allow(dead_code)]
pub struct SourceState {
    pub source_id: String,
    pub cursor: String,
    pub etag: String,
    pub last_modified: String,
    pub upstream_version: String,
    pub last_success_at: Option<DateTime<chrono::Utc>>,
    pub last_full_sync_at: Option<DateTime<chrono::Utc>>,
    pub last_full_attempt_at: Option<DateTime<chrono::Utc>>,
    pub last_record_count: i64,
    pub last_error: String,
}

impl SourceState {
    pub fn fetch_request(&self, mode: SyncMode) -> FetchRequest {
        FetchRequest {
            mode: Some(mode),
            cursor: self.cursor.clone(),
            etag: self.etag.clone(),
            last_modified: self.last_modified.clone(),
            upstream_version: self.upstream_version.clone(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ImageRecord {
    pub source_image_id: String,
    pub kind: String,
    pub url: String,
}

/// Go time.Time keeps its offset; lib/pq writes it with that offset, so DATE columns
/// take the calendar date as written.
pub type Time = DateTime<FixedOffset>;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PrintingRecord {
    pub source_printing_id: String,
    pub set_code: String,
    pub set_name: String,
    pub collector_number: String,
    pub rarity: String,
    pub language: String,
    pub variant: String,
    pub released_at: Option<Time>,
    pub metadata: Option<Value>,
    pub source_image_ids: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CardRecord {
    pub source_card_id: String,
    pub name: String,
    pub set_code: String,
    pub set_name: String,
    pub collector_number: String,
    pub language: String,
    pub variant: String,
    pub rarity: String,
    pub released_at: Option<Time>,
    pub source_updated_at: Option<Time>,
    pub images: Vec<ImageRecord>,
    pub printings: Vec<PrintingRecord>,
    pub metadata: Option<Value>,
}

fn blank(s: &str) -> bool {
    s.trim().is_empty()
}

impl CardRecord {
    pub fn validate(&self) -> Result<()> {
        if blank(&self.source_card_id) {
            return Err(Error::new("catalog: source card id is required"));
        }
        if blank(&self.name) {
            return Err(Error::new("catalog: card name is required"));
        }
        if blank(&self.set_name) {
            return Err(Error::new("catalog: set name is required"));
        }
        if blank(&self.language) {
            return Err(Error::new("catalog: card language is required"));
        }
        // Metadata is a parsed JSON value here, so it is always valid JSON.
        let mut image_ids = HashSet::new();
        for image in &self.images {
            image.validate().map_err(|e| e.wrap(format!("catalog: validating card {}", q(&self.source_card_id))))?;
            if !image_ids.insert(image.source_image_id.as_str()) {
                return Err(Error::new(format!("catalog: duplicate source image id {}", q(&image.source_image_id))));
            }
        }
        let mut printing_ids = HashSet::new();
        for printing in &self.printings {
            printing
                .validate(&self.language, &image_ids)
                .map_err(|e| e.wrap(format!("catalog: validating card {}", q(&self.source_card_id))))?;
            let identity = format!(
                "{}\0{}\0{}",
                printing.source_printing_id,
                default_string(&printing.language, &self.language),
                default_variant(&printing.variant)
            );
            if !printing_ids.insert(identity) {
                return Err(Error::new(format!("catalog: duplicate source printing id {}", q(&printing.source_printing_id))));
            }
        }
        Ok(())
    }
}

impl ImageRecord {
    fn validate(&self) -> Result<()> {
        if blank(&self.source_image_id) {
            return Err(Error::new("source image id is required"));
        }
        if blank(&self.url) {
            return Err(Error::new("image url is required"));
        }
        Ok(())
    }
}

impl PrintingRecord {
    fn validate(&self, card_language: &str, image_ids: &HashSet<&str>) -> Result<()> {
        if blank(&self.source_printing_id) {
            return Err(Error::new("source printing id is required"));
        }
        if blank(&self.set_name) {
            return Err(Error::new("printing set name is required"));
        }
        if blank(default_string(&self.language, card_language)) {
            return Err(Error::new("printing language is required"));
        }
        for id in &self.source_image_ids {
            if !image_ids.contains(id.as_str()) {
                return Err(Error::new(format!("printing references unknown source image id {}", q(id))));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ChangeCounts {
    pub cards_inserted: i64,
    pub cards_updated: i64,
    pub printings_inserted: i64,
    pub printings_updated: i64,
    pub images_inserted: i64,
    pub images_updated: i64,
    pub cards_deactivated: i64,
    pub printings_deactivated: i64,
}

impl ChangeCounts {
    pub fn add(&mut self, o: ChangeCounts) {
        self.cards_inserted += o.cards_inserted;
        self.cards_updated += o.cards_updated;
        self.printings_inserted += o.printings_inserted;
        self.printings_updated += o.printings_updated;
        self.images_inserted += o.images_inserted;
        self.images_updated += o.images_updated;
        self.cards_deactivated += o.cards_deactivated;
        self.printings_deactivated += o.printings_deactivated;
    }
}

pub struct Batch<'a> {
    pub run_id: &'a str,
    pub source_id: &'a str,
    pub game: Option<Game>,
    pub records: &'a [CardRecord],
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Completion {
    pub fetch: FetchResult,
    pub changes: ChangeCounts,
}

impl Completion {
    /// encoding/json of the untagged Go struct: Go field names in declaration order.
    #[allow(dead_code)] // used by bin/catalog
    pub fn to_go_json(&self) -> String {
        let f = &self.fetch;
        let c = &self.changes;
        format!(
            "{{\"Fetch\":{{\"Cursor\":{},\"ETag\":{},\"LastModified\":{},\"UpstreamVersion\":{},\"CompleteSnapshot\":{},\"NotModified\":{},\"Count\":{}}},\"Changes\":{{\"CardsInserted\":{},\"CardsUpdated\":{},\"PrintingsInserted\":{},\"PrintingsUpdated\":{},\"ImagesInserted\":{},\"ImagesUpdated\":{},\"CardsDeactivated\":{},\"PrintingsDeactivated\":{}}}}}",
            go_json_string(&f.cursor),
            go_json_string(&f.etag),
            go_json_string(&f.last_modified),
            go_json_string(&f.upstream_version),
            f.complete_snapshot,
            f.not_modified,
            f.count,
            c.cards_inserted,
            c.cards_updated,
            c.printings_inserted,
            c.printings_updated,
            c.images_inserted,
            c.images_updated,
            c.cards_deactivated,
            c.printings_deactivated
        )
    }
}

/// encoding/json string escaping (HTML-safe: <, >, & and U+2028/2029 are \u-escaped).
#[allow(dead_code)] // used by bin/catalog
pub fn go_json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '<' | '>' | '&' | '\u{2028}' | '\u{2029}' => out.push_str(&format!("\\u{:04x}", c as u32)),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The repository the Syncer writes through (Go: catalog.Repository + leaseRenewer).
pub trait Repository: Send + Sync {
    fn begin_run<'a>(&'a self, ctx: &'a Ctx, source_id: &'a str, mode: SyncMode) -> BoxFut<'a, Result<String>>;
    fn upsert_batch<'a>(&'a self, ctx: &'a Ctx, batch: Batch<'a>) -> BoxFut<'a, Result<ChangeCounts>>;
    fn complete_run<'a>(&'a self, ctx: &'a Ctx, run_id: &'a str, completion: &'a Completion) -> BoxFut<'a, Result<ChangeCounts>>;
    fn fail_run<'a>(&'a self, ctx: &'a Ctx, run_id: &'a str, cause: &'a Error) -> BoxFut<'a, Result<()>>;
    /// None: the repository does not lease sources (Go: no leaseRenewer).
    fn renew_lease<'a>(&'a self, _ctx: &'a Ctx, _run_id: &'a str) -> Option<BoxFut<'a, Result<()>>> {
        None
    }
}

/// Go: catalog.Provider. Records go to `emit`; see `sync::Emit`.
pub trait Provider: Send + Sync {
    fn id(&self) -> String;
    fn game(&self) -> Game;
    fn fetch<'a>(&'a self, ctx: &'a Ctx, request: FetchRequest, emit: &'a sync::Emit) -> BoxFut<'a, Result<FetchResult>>;
}

pub fn default_string<'a>(value: &'a str, fallback: &'a str) -> &'a str {
    if value.is_empty() { fallback } else { value }
}

pub fn default_variant(variant: &str) -> &str {
    if variant.is_empty() { "Normal" } else { variant }
}

// ---- ids (Go: id.go) ----

/// A deterministic, namespaced id: kind + "_" + hex(sha256(len64be(part) || part ...)).
pub fn canonical_id(kind: &str, parts: &[&str]) -> Result<String> {
    if !valid_id_kind(kind) {
        return Err(Error::new(format!("catalog: invalid id kind {}", q(kind))));
    }
    if parts.is_empty() {
        return Err(Error::new("catalog: canonical id requires at least one part"));
    }
    let mut hash = Sha256::new();
    for part in parts {
        if part.trim().is_empty() {
            return Err(Error::new("catalog: canonical id parts must not be empty"));
        }
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part.as_bytes());
    }
    Ok(format!("{kind}_{}", hex::encode(hash.finalize())))
}

pub fn card_id(source_id: &str, source_card_id: &str, language: &str) -> Result<String> {
    canonical_id("card", &[source_id, source_card_id, language])
}

pub fn printing_id(source_id: &str, source_printing_id: &str, language: &str, variant: &str) -> Result<String> {
    canonical_id("printing", &[source_id, source_printing_id, language, default_variant(variant)])
}

fn valid_id_kind(kind: &str) -> bool {
    for (i, r) in kind.chars().enumerate() {
        let lower = r.is_lowercase();
        let digit = r.is_numeric();
        if (i == 0 && !lower) || (i > 0 && !lower && !digit && r != '_') {
            return false;
        }
    }
    !kind.is_empty()
}

// ---- image domain (Go: image.go) ----

pub const FINGERPRINT_ALGORITHM: &str = "phash64";
pub const FINGERPRINT_ALGORITHM_VERSION: i16 = 1;
pub const FINGERPRINT_TRANSFORM: &str = "full";

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ImageJob {
    pub id: i64,
    pub card_id: String,
    pub source_id: String,
    pub remote_url: String,
    pub attempts: i32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ImageFingerprint {
    pub algorithm: String,
    pub algorithm_version: i16,
    pub transform: String,
    pub hash: i64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ReadyImage {
    pub image_id: i64,
    pub lease_owner: String,
    pub local_path: String,
    pub content_sha256: String,
    pub remote_etag: String,
    pub remote_last_modified: String,
    pub mime_type: String,
    pub width: i32,
    pub height: i32,
    pub byte_size: i64,
    pub phash: i64,
    pub fingerprints: Vec<ImageFingerprint>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFailureKind {
    Unavailable,
    Retryable,
    Permanent,
}

impl ImageFailureKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ImageFailureKind::Unavailable => "unavailable",
            ImageFailureKind::Retryable => "retryable",
            ImageFailureKind::Permanent => "permanent",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ImageFailure {
    pub image_id: i64,
    pub lease_owner: String,
    pub kind: ImageFailureKind,
    pub retry_at: Option<DateTime<chrono::Utc>>,
    pub cause: Error,
}

pub trait ImageQueue: Send + Sync {
    fn lease_image_jobs<'a>(&'a self, ctx: &'a Ctx, owner: &'a str, limit: i64, lease: std::time::Duration) -> BoxFut<'a, Result<Vec<ImageJob>>>;
    fn mark_image_ready<'a>(&'a self, ctx: &'a Ctx, ready: ReadyImage) -> BoxFut<'a, Result<()>>;
    fn mark_image_failed<'a>(&'a self, ctx: &'a Ctx, failure: ImageFailure) -> BoxFut<'a, Result<()>>;
}

/// Go: NewImageProcessError.
pub fn image_error(kind: ImageFailureKind, err: Error) -> Error {
    let mut e = err;
    e.kinds.push(Kind::Image(kind));
    e
}

/// Go: ClassifyImageProcessError.
pub fn classify_image_error(err: &Error) -> ImageFailureKind {
    err.image_kind().unwrap_or(ImageFailureKind::Retryable)
}

pub fn retry_delay(attempt: i32, base: std::time::Duration, maximum: std::time::Duration) -> std::time::Duration {
    use std::time::Duration;
    if base.is_zero() || maximum.is_zero() {
        return Duration::ZERO;
    }
    if base >= maximum {
        return maximum;
    }
    let attempt = attempt.max(1);
    let mut delay = base;
    for _ in 1..attempt {
        if delay >= maximum / 2 {
            return maximum;
        }
        delay *= 2;
    }
    delay.min(maximum)
}

pub(crate) fn validate_image_failure(f: &ImageFailure) -> Result<()> {
    if f.image_id <= 0 {
        return Err(Error::new("catalog: image id must be positive"));
    }
    if f.lease_owner.is_empty() {
        return Err(Error::new("catalog: image lease owner is required"));
    }
    if f.kind == ImageFailureKind::Retryable && f.retry_at.is_none() {
        return Err(Error::new("catalog: retryable image failure requires a retry time"));
    }
    if f.kind != ImageFailureKind::Retryable && f.retry_at.is_some() {
        return Err(Error::new("catalog: non-retryable image failure cannot have a retry time"));
    }
    Ok(())
}

/// time.Time MarshalJSON (RFC3339Nano, trailing zeros trimmed, Z for UTC).
#[allow(dead_code)] // used by bin/catalog
pub fn go_time(t: &chrono::DateTime<chrono::Utc>) -> String {
    let base = t.format("%Y-%m-%dT%H:%M:%S").to_string();
    let nanos = t.timestamp_subsec_nanos();
    if nanos == 0 {
        return format!("{base}Z");
    }
    let frac = format!("{nanos:09}");
    format!("{base}.{}Z", frac.trim_end_matches('0'))
}

#[cfg(test)]
mod tests;
