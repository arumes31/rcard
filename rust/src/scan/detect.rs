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

//! internal/service detection.go, detection_types.go and detection_claude.go.
use super::claude::{Client, DetectedCardInfo};
use super::fingerprint::{Fingerprint, hamming_distance, perception_hash};
use super::goimg::Img;
use super::prepare::{ImageInputError, PrepareConfig, claude_prepared_variants};
use super::scope::{self, ANY, Language};
use super::text::*;
use super::{ScanLog, go_float};
use crate::models::Card;
use std::fmt;
use std::time::{Duration, Instant};

const MIN_CONFIDENT_READ: f64 = 0.70;

/// The Go error values the scan distinguishes (errors.Is / errors.As targets).
#[derive(Debug, Clone)]
pub enum DetectError {
    /// ErrInvalidDetectionRequest wrapped with a detail.
    Invalid(String),
    /// errors.Join(ErrInvalidDetectionRequest, ErrNoEligibleCards).
    NoEligible,
    /// ErrDetectionUnavailable.
    Unavailable,
    /// *ImageInputError, possibly wrapped ("apply guide crop: …").
    Input(String, ImageInputError),
    /// context.DeadlineExceeded.
    Timeout,
    /// A payload the API rejected for its size (IsPayloadRejection).
    PayloadRejected(String),
    /// Any other detector failure.
    Claude(String),
}

impl fmt::Display for DetectError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            DetectError::Invalid(d) => write!(f, "detection: invalid scoped request: {d}"),
            DetectError::NoEligible => write!(f, "detection: invalid scoped request\ndetection: no active cards match the selected TCG and language"),
            DetectError::Unavailable => write!(f, "detection: vision detector is not configured: no vision detector is configured"),
            DetectError::Input(prefix, e) => write!(f, "{prefix}{e}"),
            DetectError::Timeout => write!(f, "context deadline exceeded"),
            DetectError::PayloadRejected(m) | DetectError::Claude(m) => write!(f, "{m}"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Unknown,
    Matched,
    NeedsReview,
    NoMatch,
    LanguageConflict,
    GameConflict,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Unknown => "unknown",
            Status::Matched => "matched",
            Status::NeedsReview => "needs_review",
            Status::NoMatch => "no_match",
            Status::LanguageConflict => "language_conflict",
            Status::GameConflict => "game_conflict",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Conflict {
    pub field: String,
    pub selected: String,
    pub detected: String,
}

#[derive(Clone, Debug)]
pub struct StageMetrics {
    pub name: String,
    pub duration: Duration,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Metrics {
    pub stages: Vec<StageMetrics>,
    pub total: Duration,
}

impl Metrics {
    /// DetectionMetrics.Format.
    pub fn format(&self) -> String {
        let d = crate::log::go_duration;
        let mut b = format!("Total: {}", d(self.total));
        for s in &self.stages {
            match &s.error {
                Some(e) => b.push_str(&format!(" | {}: {} (err: {e})", s.name, d(s.duration))),
                None => b.push_str(&format!(" | {}: {}", s.name, d(s.duration))),
            }
        }
        b
    }
}

#[derive(Clone, Debug)]
pub struct CardMatch {
    pub card: Card,
    pub confidence: f64,
    pub needs_review: bool,
}

#[derive(Clone, Debug)]
pub struct DetectionResult {
    pub status: Status,
    pub top_matches: Vec<CardMatch>,
    pub metrics: Metrics,
    pub ocr_text: String,
    pub processed_image: Option<Vec<u8>>,
    pub conflict: Option<Conflict>,
}

impl DetectionResult {
    pub fn new(status: Status) -> Self {
        DetectionResult { status, top_matches: Vec::new(), metrics: Metrics::default(), ocr_text: String::new(), processed_image: None, conflict: None }
    }
    pub fn best(&self) -> Option<&Card> {
        self.top_matches.first().map(|m| &m.card)
    }
    pub fn best_name(&self) -> &str {
        self.best().map(|c| c.name.as_str()).unwrap_or("Unknown Card")
    }
    pub fn best_confidence(&self) -> f64 {
        self.top_matches.first().map(|m| m.confidence).unwrap_or(0.0)
    }
    pub fn best_needs_review(&self) -> bool {
        self.top_matches.first().is_none_or(|m| m.needs_review)
    }
}

/// ScanScope.
#[derive(Clone, Debug)]
pub struct ScanScope {
    pub tcg: String,
    pub language: Language,
}

/// DetectionPipeline.
pub struct Pipeline {
    pub fingerprint: Option<Fingerprint>,
    pub claude: Option<Client>,
}

fn tcg_for_card(card: &Card) -> String {
    scope::parse_tcg(&card.game).unwrap_or_default()
}

fn canonical_key(c: &Card) -> String {
    format!("{}\0{}\0{}\0{}\0{}", c.set_code, c.collector_number, c.set, c.name, c.variant)
}

/// cardsForScope returning borrowed references to avoid cloning 100k-450k cards per scan.
fn cards_refs_for_scope<'a>(cards: &'a [Card], s: &ScanScope) -> Vec<&'a Card> {
    let mut by_id: std::collections::HashMap<&'a str, &'a Card> = std::collections::HashMap::new();
    for card in cards {
        if card.id.is_empty() || !card.is_catalog_active() || tcg_for_card(card) != s.tcg || !scope::language_matches(s.language, &card.language) {
            continue;
        }
        match by_id.get(card.id.as_str()) {
            Some(existing) if canonical_key(card) >= canonical_key(existing) => {}
            _ => {
                by_id.insert(&card.id, card);
            }
        }
    }
    let mut out: Vec<&'a Card> = by_id.into_values().collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// cardsForScope.
#[cfg(test)]
pub fn cards_for_scope(cards: &[Card], s: &ScanScope) -> Vec<Card> {
    cards_refs_for_scope(cards, s).into_iter().cloned().collect()
}

/// Normalizes leading zeros in a collector numerator/canonical key for variant-base comparison.
fn norm_variant_key(raw: &str) -> String {
    let k = collector_variant_base(raw);
    if let Some((num, den)) = k.split_once('-') {
        let stripped = num.trim_start_matches('0');
        let num = if stripped.is_empty() && !num.is_empty() { "0" } else { stripped };
        format!("{num}-{den}")
    } else {
        let stripped = k.trim_start_matches('0');
        if stripped.is_empty() && !k.is_empty() { "0".into() } else { stripped.into() }
    }
}

impl Pipeline {
    /// DetectScoped (the handler always passes a valid scope).
    #[allow(dead_code)] // used by bin/scan_matrix
    pub async fn detect_scoped(&self, log: &ScanLog, image: &[u8], cards: &[Card], s: &ScanScope, prep: &PrepareConfig) -> Result<DetectionResult, DetectError> {
        if image.is_empty() {
            return Err(DetectError::Invalid("image is empty".into()));
        }
        let cached = cards.len();
        let scoped = cards_refs_for_scope(cards, s);
        log.info("Scan scope selected", &[("game", &s.tcg), ("language", s.language), ("cached_cards", &cached.to_string()), ("eligible_cards", &scoped.len().to_string())]);
        if scoped.is_empty() {
            return Err(DetectError::NoEligible);
        }
        let total_start = Instant::now();
        let Some(client) = &self.claude else {
            let err = DetectError::Unavailable;
            log.error("Scan rejected: vision detector missing", &[("error", &err.to_string())]);
            return Err(err);
        };
        let mut result = DetectionResult::new(Status::Unknown);
        let started = Instant::now();
        let stage = log.stage("claude_detection");
        let game_hint = s.tcg.clone();
        let lang_hint = claude_language_hint(s.language);
        let (images, prepared) = {
            let img_bytes = image.to_vec();
            let prep_cfg = prep.clone();
            match tokio::task::spawn_blocking(move || claude_prepared_variants(&img_bytes, &prep_cfg)).await {
                Ok(Ok(v)) => v,
                Ok(Err(e)) => {
                    stage.finish(Some(&e));
                    return Err(e);
                }
                Err(e) => {
                    let err = DetectError::Claude(format!("image preparation failed: {e}"));
                    stage.finish(Some(&err));
                    return Err(err);
                }
            }
        };
        let mut info = client.detect_images(&images, &game_hint, &lang_hint).await;
        if images.len() > 1
            && let Err(DetectError::PayloadRejected(_)) = &info
        {
            log.warn("Claude magnified crops rejected as too large; retrying the full card only", &[]);
            info = client.detect_images(&images[..1], &game_hint, &lang_hint).await;
        }
        stage.finish(info.as_ref().err());
        result.metrics.stages.push(StageMetrics { name: "claude_detection".into(), duration: started.elapsed(), error: info.as_ref().err().map(|e| e.to_string()) });
        let info = match info {
            Ok(i) => i,
            Err(e) => {
                log.warn("Claude detection returned error", &[("error", &e.to_string())]);
                return Err(e);
            }
        };
        self.resolve_refs(&mut result, &info, &scoped, s, &prepared);
        result.metrics.total = total_start.elapsed();
        log.info(
            "Claude detection complete",
            &[
                ("status", result.status.as_str()),
                ("model", &info.model_used),
                ("images", &images.len().to_string()),
                ("game_hint", &game_hint),
                ("language_hint", &lang_hint),
                ("cache_read_tokens", &info.cache_read_tokens.to_string()),
                ("cache_created_tokens", &info.cache_creation_tokens.to_string()),
                ("top_match", result.best_name()),
                ("confidence", &go_float(result.best_confidence())),
            ],
        );
        Ok(result)
    }

    /// Zero-clone Arc path for the HTTP scan handler: offloads scoping, image prep,
    /// matching and pHash onto spawn_blocking without cloning the cached card vec.
    pub async fn detect_scoped_arc(&self, log: &ScanLog, image: bytes::Bytes, cards: std::sync::Arc<Vec<Card>>, s: &ScanScope, prep: &PrepareConfig, include_processed: bool) -> Result<DetectionResult, DetectError> {
        if image.is_empty() {
            return Err(DetectError::Invalid("image is empty".into()));
        }
        let cached = cards.len();
        let scope_owned = s.clone();
        let cards_check = std::sync::Arc::clone(&cards);
        let eligible = tokio::task::spawn_blocking(move || cards_refs_for_scope(&cards_check, &scope_owned).len())
            .await
            .map_err(|e| DetectError::Claude(format!("scope selection failed: {e}")))?;
        log.info("Scan scope selected", &[("game", &s.tcg), ("language", s.language), ("cached_cards", &cached.to_string()), ("eligible_cards", &eligible.to_string())]);
        if eligible == 0 {
            return Err(DetectError::NoEligible);
        }
        let total_start = Instant::now();
        let Some(client) = &self.claude else {
            let err = DetectError::Unavailable;
            log.error("Scan rejected: vision detector missing", &[("error", &err.to_string())]);
            return Err(err);
        };
        let mut result = DetectionResult::new(Status::Unknown);
        let started = Instant::now();
        let stage = log.stage("claude_detection");
        let game_hint = s.tcg.clone();
        let lang_hint = claude_language_hint(s.language);
        let (images, prepared) = {
            let img_bytes = image.clone();
            let prep_cfg = prep.clone();
            match tokio::task::spawn_blocking(move || claude_prepared_variants(&img_bytes, &prep_cfg)).await {
                Ok(Ok(v)) => v,
                Ok(Err(e)) => {
                    stage.finish(Some(&e));
                    return Err(e);
                }
                Err(e) => {
                    let err = DetectError::Claude(format!("image preparation failed: {e}"));
                    stage.finish(Some(&err));
                    return Err(err);
                }
            }
        };
        let mut info = client.detect_images(&images, &game_hint, &lang_hint).await;
        if images.len() > 1
            && let Err(DetectError::PayloadRejected(_)) = &info
        {
            log.warn("Claude magnified crops rejected as too large; retrying the full card only", &[]);
            info = client.detect_images(&images[..1], &game_hint, &lang_hint).await;
        }
        stage.finish(info.as_ref().err());
        result.metrics.stages.push(StageMetrics { name: "claude_detection".into(), duration: started.elapsed(), error: info.as_ref().err().map(|e| e.to_string()) });
        let info = match info {
            Ok(i) => i,
            Err(e) => {
                log.warn("Claude detection returned error", &[("error", &e.to_string())]);
                return Err(e);
            }
        };
        let fp = self.fingerprint.clone();
        let info_clone = info.clone();
        let scope_owned = s.clone();
        let images_len = images.len();
        result = tokio::task::spawn_blocking(move || {
            let scoped = cards_refs_for_scope(&cards, &scope_owned);
            let p = Pipeline { fingerprint: fp, claude: None };
            p.resolve_refs(&mut result, &info_clone, &scoped, &scope_owned, &prepared);
            result
        })
        .await
        .map_err(|e| DetectError::Claude(format!("matching failed: {e}")))?;
        if include_processed {
            result.processed_image = Some(image.to_vec());
        }
        result.metrics.total = total_start.elapsed();
        log.info(
            "Claude detection complete",
            &[
                ("status", result.status.as_str()),
                ("model", &info.model_used),
                ("images", &images_len.to_string()),
                ("game_hint", &game_hint),
                ("language_hint", &lang_hint),
                ("cache_read_tokens", &info.cache_read_tokens.to_string()),
                ("cache_created_tokens", &info.cache_creation_tokens.to_string()),
                ("top_match", result.best_name()),
                ("confidence", &go_float(result.best_confidence())),
            ],
        );
        Ok(result)
    }

    /// The part of detectClaude after the vision call: catalog matching, the
    /// fingerprint tie-break, the scope conflict and the status.
    #[cfg(test)]
    pub fn resolve(&self, result: &mut DetectionResult, info: &DetectedCardInfo, cards: &[Card], s: &ScanScope, prepared: &Img) {
        let refs: Vec<&Card> = cards.iter().collect();
        self.resolve_refs(result, info, &refs, s, prepared);
    }

    fn resolve_refs(&self, result: &mut DetectionResult, info: &DetectedCardInfo, cards: &[&Card], s: &ScanScope, prepared: &Img) {
        result.ocr_text = format_claude_text(info);
        result.top_matches = match_card_refs_with_claude(info, cards);
        self.fingerprint_tie_break_refs(result, cards, prepared, !normalize_collector_num(&info.collector_number).is_empty());
        if let Some(conflict) = detection_scope_conflict(s, info) {
            result.status = if conflict.field == "game" { Status::GameConflict } else { Status::LanguageConflict };
            result.conflict = Some(conflict);
            for m in &mut result.top_matches {
                m.needs_review = true;
            }
        } else if let Some(top) = result.top_matches.first() {
            result.status = if !top.card.id.is_empty() && top.confidence >= 70.0 && !top.needs_review { Status::Matched } else { Status::NeedsReview };
        } else {
            result.status = Status::NoMatch;
        }
    }

    /// applyFingerprintTieBreak.
    fn fingerprint_tie_break_refs(&self, result: &mut DetectionResult, cards: &[&Card], prepared: &Img, collector_known: bool) {
        let Some(fp) = &self.fingerprint else { return };
        let Some(top) = result.top_matches.first() else { return };
        if top.card.id.is_empty() {
            return;
        }
        let group_key = |c: &Card| if collector_known { fingerprint_group_key(c) } else { format!("{}\0{}", normalize_match_text(&c.name), normalize_match_text(&c.language)) };
        let key = group_key(&top.card);
        let group: Vec<&Card> = cards.iter().copied().filter(|c| c.phash.is_some() && group_key(c) == key).collect();
        if group.is_empty() {
            return;
        }
        let distinct: std::collections::HashSet<&str> = group.iter().map(|c| c.id.as_str()).collect();
        let hash = perception_hash(prepared) as u64;
        if group.len() < 2 || distinct.len() < 2 {
            if let Some(ph) = top.card.phash
                && hamming_distance(hash, ph as u64) > fp.potential
            {
                result.top_matches[0].needs_review = true;
            }
            return;
        }
        if group.iter().all(|c| c.phash == group[0].phash) {
            return;
        }
        let mut ranked: Vec<(&Card, i64)> = group.iter().map(|c| (*c, hamming_distance(hash, c.phash.unwrap() as u64))).collect();
        ranked.sort_by_key(|r| r.1);
        if ranked[0].1 <= fp.high_conf && (ranked.len() == 1 || ranked[1].1 - ranked[0].1 >= 3) {
            let winner = ranked[0].0;
            let conf = if collector_known { 99.0 } else { 92.0 };
            if let Some(pos) = result.top_matches.iter().position(|m| m.card.id == winner.id) {
                result.top_matches.swap(0, pos);
                result.top_matches[0].confidence = conf;
                result.top_matches[0].needs_review = false;
            } else {
                result.top_matches.insert(0, CardMatch { card: winner.clone(), confidence: conf, needs_review: false });
                result.top_matches.truncate(5);
            }
            return;
        }
        result.top_matches[0].needs_review = true;
    }
}

fn fingerprint_group_key(c: &Card) -> String {
    format!("{}\0{}\0{}", normalize_match_text(&c.name), norm_variant_key(&c.collector_number), normalize_match_text(&c.language))
}

const FINISH_MARKERS: [&str; 11] = ["rainbow", "cold", "gold", "parallel", "alternate", "alt art", "reverse", "etched", "showcase", "borderless", "extended"];

/// variantEvidence (both values already normalized).
pub fn variant_evidence(detected: &str, catalog: &str) -> (bool, bool) {
    if detected.is_empty() || catalog.is_empty() {
        return (false, false);
    }
    let plain = |v: &str| matches!(v, "standard" | "regular" | "nonfoil" | "non foil" | "plain" | "normal" | "base");
    let detected = if plain(detected) { "normal" } else { detected };
    let catalog = if plain(catalog) { "normal" } else { catalog };
    if detected == catalog {
        return (true, false);
    }
    if FINISH_MARKERS.iter().any(|m| detected.contains(m) && catalog.contains(m)) {
        return (true, false);
    }
    let specific = |v: &str| FINISH_MARKERS.iter().any(|m| v.contains(m));
    let generic = |v: &str| matches!(v, "foil" | "holo" | "holofoil" | "foil holo");
    if catalog == "normal" {
        return (false, specific(detected));
    }
    if detected.contains(catalog) {
        return (true, false);
    }
    if catalog.contains(detected) && detected.len() >= 5 && catalog.len() as i64 - detected.len() as i64 <= 4 {
        return (true, false);
    }
    if generic(detected) {
        return (false, false);
    }
    (false, true)
}

/// detectionScopeConflict.
pub fn detection_scope_conflict(s: &ScanScope, info: &DetectedCardInfo) -> Option<Conflict> {
    if s.language != ANY
        && let Some(detected) = scope::parse_language(&info.language)
        && detected != ANY
        && detected != s.language
    {
        return Some(Conflict { field: "language".into(), selected: scope::iso639(s.language).into(), detected: scope::iso639(detected).into() });
    }
    if !s.tcg.is_empty()
        && let Some(detected) = scope::parse_tcg(&info.game)
        && detected != s.tcg
    {
        return Some(Conflict { field: "game".into(), selected: s.tcg.clone(), detected });
    }
    None
}

/// claudeLanguageHint.
pub fn claude_language_hint(l: Language) -> String {
    let name = match l {
        "en" => "English",
        "ja" => "Japanese",
        "de" => "German",
        "fr" => "French",
        "es" => "Spanish",
        "it" => "Italian",
        "zh-hans" => "Simplified Chinese",
        "zh-hant" => "Traditional Chinese",
        "ko" => "Korean",
        _ => return String::new(),
    };
    format!("{name} ({l}, {})", scope::iso639(l))
}

/// formatClaudeText.
pub fn format_claude_text(info: &DetectedCardInfo) -> String {
    let mut parts = vec![info.name.clone()];
    if !info.collector_number.is_empty() {
        parts.push(info.collector_number.clone());
    }
    if !info.set.is_empty() {
        parts.push(info.set.clone());
    }
    if !info.language.is_empty() {
        parts.push(format!("[{}]", info.language));
    }
    if !info.variant.is_empty() {
        parts.push(format!("({})", info.variant));
    }
    parts.join(" ")
}

fn unresolved_variant_conflict(conflict: bool, card_variant: &str) -> bool {
    conflict && normalize_match_text(card_variant) != "normal"
}

#[derive(Clone)]
struct Scored {
    card: Card,
    confidence: f64,
    needs_review: bool,
    set_exact: bool,
    collector_exact: bool,
    variant_matched: bool,
    variant_conflict: bool,
}

fn by_evidence(a: &Scored, b: &Scored) -> std::cmp::Ordering {
    use std::cmp::Ordering::*;
    let less = |i: &Scored, j: &Scored| -> bool {
        if i.confidence != j.confidence {
            return i.confidence > j.confidence;
        }
        if i.variant_matched != j.variant_matched {
            return i.variant_matched;
        }
        let (bi, bj) = (is_base_printing(&i.card), is_base_printing(&j.card));
        if bi != bj {
            return bi;
        }
        i.card.id < j.card.id
    };
    if less(a, b) {
        Less
    } else if less(b, a) {
        Greater
    } else {
        Equal
    }
}

fn related(a: &str, b: &str) -> bool {
    !a.is_empty() && !b.is_empty() && (a == b || a.contains(b) || b.contains(a))
}

/// matchCardsWithClaude.
#[cfg(test)]
pub fn match_cards_with_claude(info: &DetectedCardInfo, cards: &[Card]) -> Vec<CardMatch> {
    let refs: Vec<&Card> = cards.iter().collect();
    match_card_refs_with_claude(info, &refs)
}

#[allow(clippy::if_same_then_else)] // branch order mirrors Go's matchCardsWithClaude
fn match_card_refs_with_claude(info: &DetectedCardInfo, cards: &[&Card]) -> Vec<CardMatch> {
    let norm_name = normalize_match_text(&info.name);
    let compact_name = compact_match_text(&norm_name);
    let folded_name = fold_voicing(&norm_name);
    let collector = normalize_collector_num(&info.collector_number);
    let collector_base = collector_base_key(&collector);
    let collector_canonical = collector_canonical_key(&info.collector_number);
    let norm_collector_base = norm_variant_key(&info.collector_number);
    let claude_set = normalize_match_text(&info.set);
    let claude_set_code = normalize_match_text(&info.set_code);
    let claude_variant = normalize_match_text(&info.variant);
    let mut set_totals = printed_set_total(&collector).map(|_| SetTotalIndex::default());

    let mut candidates: Vec<Scored> = Vec::new();
    for (index, &card) in cards.iter().enumerate() {
        if !card.is_catalog_active() {
            continue;
        }
        let card_name = normalize_match_text(&card.name);
        let card_collector = normalize_collector_num(&card.collector_number);
        let card_collector_base = collector_base_key(&card_collector);
        let card_collector_canonical = collector_canonical_key(&card.collector_number);
        let card_set = normalize_match_text(&card.set);
        let card_set_code = normalize_match_text(&card.set_code);
        if let Some(t) = set_totals.as_mut() {
            t.add(index, &card_set_code, &card_set, card.set_total);
        }

        let name_eq = |n: &str| (!norm_name.is_empty() && n == norm_name) || (!compact_name.is_empty() && compact_match_text(n) == compact_name);
        let name_matched = name_eq(&card_name) || card.localized_names.iter().any(|l| name_eq(&normalize_match_text(l)));
        let check_fold = !folded_name.is_empty() && folded_name != norm_name;
        let mut folded_matched = !name_matched && !folded_name.is_empty() && (if check_fold || !card_name.is_ascii() { fold_voicing(&card_name) == folded_name } else { card_name == folded_name });
        if !name_matched && !folded_matched && !folded_name.is_empty() {
            folded_matched = card.localized_names.iter().any(|l| {
                let ln = normalize_match_text(l);
                (if check_fold || !ln.is_ascii() { fold_voicing(&ln) } else { ln }) == folded_name
            });
        }
        let mut partial_name = false;
        if !name_matched && !compact_name.is_empty() {
            let cc = compact_match_text(&card_name);
            partial_name = !cc.is_empty() && (cc.contains(&compact_name) || compact_name.contains(&cc));
            if !partial_name {
                partial_name = card.localized_names.iter().any(|l| {
                    let lc = compact_match_text(&normalize_match_text(l));
                    !lc.is_empty() && (lc.contains(&compact_name) || compact_name.contains(&lc))
                });
            }
        }

        let (mut collector_matched, mut partial_collector) = (false, false);
        if !collector.is_empty() && !card_collector.is_empty() {
            let k1 = collector_number_key(&collector);
            let k2 = collector_number_key(&card_collector);
            let (s1, s2) = (collector.contains('/'), card_collector.contains('/'));
            if s1 && s2 {
                let (p1a, p1b) = collector.split_once('/').unwrap();
                let (p2a, p2b) = card_collector.split_once('/').unwrap();
                let (mut num1, mut num2) = (collector_number_key(p1a), collector_number_key(p2a));
                let (den1, den2) = (collector_number_key(p1b), collector_number_key(p2b));
                if num1.is_empty() {
                    num1 = collector_lettered_key(p1a);
                    num2 = collector_lettered_key(p2a);
                }
                if (!num1.is_empty() && num1 == num2 && !den1.is_empty() && den1 == den2) || collector == card_collector || (!collector_canonical.is_empty() && collector_canonical == card_collector_canonical) {
                    collector_matched = true;
                } else if !num1.is_empty() && num1 == num2 {
                    partial_collector = true;
                }
            } else if s1 || s2 {
                let (c1, c2) = (extract_numerator(&collector), extract_numerator(&card_collector));
                let (kn1, kn2) = (collector_number_key(&c1), collector_number_key(&c2));
                let (cn1, cn2) = (collector_canonical_key(&c1), collector_canonical_key(&c2));
                let (kl1, kl2) = (collector_lettered_key(&c1), collector_lettered_key(&c2));
                if (!kn1.is_empty() && kn1 == kn2) || (!cn1.is_empty() && cn1 == cn2) || (!kl1.is_empty() && kl1 == kl2) {
                    collector_matched = true;
                }
            } else {
                let (kl1, kl2) = (collector_lettered_key(&collector), collector_lettered_key(&card_collector));
                if (!k1.is_empty() && k1 == k2) || (!kl1.is_empty() && kl1 == kl2) || collector == card_collector || (!collector_canonical.is_empty() && collector_canonical == card_collector_canonical) {
                    collector_matched = true;
                } else if !collector_canonical.is_empty() && card_collector_canonical.contains('-') && collector_canonical_key(card_collector_canonical.split('-').next().unwrap()) == collector_canonical {
                    partial_collector = true;
                } else if !collector_base.is_empty() && collector_base == card_collector_base && !has_collector_variant_suffix(&collector) && has_collector_variant_suffix(&card_collector) {
                    partial_collector = true;
                }
            }
        }

        let set_exact = (!claude_set_code.is_empty() && !card_set_code.is_empty() && claude_set_code == card_set_code) || (!claude_set.is_empty() && !card_set.is_empty() && claude_set == card_set);
        let set_matched = set_exact || (!claude_set.is_empty() && !card_set.is_empty() && (card_set.contains(&claude_set) || claude_set.contains(&card_set)));

        let (mut score, mut needs_review) = if name_matched && collector_matched {
            (if set_exact { 99.0 } else { 98.0 }, false)
        } else if name_matched && partial_collector {
            if set_exact { (94.0, false) } else { (86.0, true) }
        } else if name_matched && set_exact {
            (92.0, true)
        } else if name_matched && set_matched {
            (90.0, true)
        } else if folded_matched && collector_matched && set_exact {
            (96.0, false)
        } else if partial_name && collector_matched && set_exact {
            (95.0, false)
        } else if collector_matched && set_exact {
            (88.0, true)
        } else if folded_matched && collector_matched {
            (84.0, true)
        } else if name_matched {
            (75.0, true)
        } else if folded_matched && set_matched {
            (82.0, true)
        } else if partial_name && collector_matched {
            (85.0, true)
        } else if partial_name && set_matched {
            (70.0, true)
        } else if folded_matched {
            (74.0, true)
        } else if collector_matched {
            (65.0, true)
        } else {
            continue;
        };
        let (variant_matched, variant_conflict) = variant_evidence(&claude_variant, &normalize_match_text(&card.variant));
        if info.confidence < MIN_CONFIDENT_READ {
            needs_review = true;
            if score > 80.0 {
                score = 80.0;
            }
        }
        if variant_conflict && normalize_match_text(&card.variant) != "normal" {
            needs_review = true;
        }
        candidates.push(Scored { card: card.clone(), confidence: score, needs_review, set_exact, collector_exact: collector_matched, variant_matched, variant_conflict });
    }

    if let Some(detected) = scope::parse_language(&info.language).filter(|l| *l != ANY) {
        let matching: Vec<Scored> = candidates.iter().filter(|c| scope::language_matches(detected, &c.card.language)).cloned().collect();
        if !matching.is_empty() {
            candidates = matching;
        }
    }
    candidates.sort_by(by_evidence);

    if let Some(total) = printed_set_total(&collector)
        && candidates.len() > 1
        && !candidates[0].set_exact
    {
        let top_score = candidates[0].confidence;
        let mut tied = Vec::new();
        for c in &candidates {
            if c.confidence != top_score {
                break;
            }
            if c.collector_exact && !c.set_exact {
                tied.push(c.card.clone());
            }
        }
        if tied.len() > 1
            && let Some(winner) = set_total_winner(set_totals.as_ref(), &tied, total)
        {
            for c in candidates.iter_mut() {
                if c.confidence == top_score && c.collector_exact && same_product(&c.card, &winner) {
                    c.set_exact = true;
                    c.confidence = (top_score + 1.0).min(99.0);
                }
            }
            candidates.sort_by(by_evidence);
        }
    }

    if !candidates.is_empty() && info.confidence >= MIN_CONFIDENT_READ {
        let top = &candidates[0];
        if (top.confidence == 75.0 || top.confidence == 92.0) && !top.collector_exact {
            let top_name = compact_match_text(&normalize_match_text(&top.card.name));
            let count = cards.iter().filter(|c| c.is_catalog_active() && related(&compact_match_text(&normalize_match_text(&c.name)), &top_name)).count();
            if count == 1 && !unresolved_variant_conflict(top.variant_conflict, &top.card.variant) {
                candidates[0].confidence = 85.0;
                candidates[0].needs_review = false;
            }
        }
    }

    if !candidates.is_empty() && !collector_canonical.is_empty() {
        let top_card = candidates[0].card.clone();
        let top_set_exact = candidates[0].set_exact;
        let top_name = compact_match_text(&normalize_match_text(&top_card.name));
        let top_collector = collector_canonical_key(&top_card.collector_number);
        let printed = printed_set_total(&collector);
        let evidence = |c: &Card, t: i64| set_totals.as_ref().map(|s| s.evidence(c, t)).unwrap_or(Verdict::Unknown);
        let top_total_consistent = printed.is_some_and(|t| evidence(&top_card, t) == Verdict::Consistent);
        for i in 1..candidates.len() {
            let other = candidates[i].card.clone();
            let other_full = collector_canonical_key(&other.collector_number);
            let mut flag = false;
            if !other_full.is_empty() && has_collector_variant_suffix(&other.collector_number) && !has_collector_variant_suffix(&info.collector_number) && normalize_collector_num(&other.collector_number) != normalize_collector_num(&top_card.collector_number) && norm_variant_key(&other.collector_number) == norm_collector_base {
                flag = true;
            } else if top_total_consistent && !same_product(&other, &top_card) && evidence(&other, printed.unwrap()) == Verdict::Inconsistent {
                continue;
            } else if other.set != top_card.set
                && !other_full.is_empty()
                && !top_collector.is_empty()
                && digits_only(&other.collector_number) == digits_only(&top_card.collector_number)
                && !digits_only(&top_card.collector_number).is_empty()
                && has_letter(&other.collector_number)
                && !has_letter(&top_card.collector_number)
            {
                flag = true;
            } else if !top_collector.is_empty() && other_full == top_collector && (same_product(&other, &top_card) || !top_set_exact) {
                let other_name = compact_match_text(&normalize_match_text(&other.name));
                flag = !other_name.is_empty() && !top_name.is_empty() && other_name != top_name && (other_name.contains(&top_name) || top_name.contains(&other_name));
            }
            if flag {
                candidates[0].needs_review = true;
                candidates[i].needs_review = true;
                break;
            }
        }
    }

    if candidates.len() >= 2 {
        let top_key = logical_card_key(&candidates[0].card);
        let top_variant = normalize_match_text(&candidates[0].card.variant);
        for i in 1..candidates.len() {
            if candidates[0].confidence - candidates[i].confidence > 5.0 {
                break;
            }
            if logical_card_key(&candidates[i].card) != top_key {
                if candidates[0].set_exact
                    && candidates[0].collector_exact
                    && !(candidates[i].set_exact && candidates[i].collector_exact && candidates[i].confidence == candidates[0].confidence)
                {
                    continue;
                }
                candidates[0].needs_review = true;
                candidates[i].needs_review = true;
                break;
            }
            let other_variant = normalize_match_text(&candidates[i].card.variant);
            if other_variant != top_variant || candidates[i].card.source_card_id != candidates[0].card.source_card_id {
                if candidates[0].variant_matched && !candidates[i].variant_matched {
                    continue;
                }
                candidates[0].needs_review = true;
                candidates[i].needs_review = true;
                break;
            }
        }
    }

    if let Some(top) = candidates.first()
        && top.confidence == 92.0
        && top.set_exact
        && top.needs_review
    {
        let top_name = compact_match_text(&normalize_match_text(&top.card.name));
        let top_set_id = set_identity(&top.card);
        let same_set = |c: &Card| {
            if !top.card.set_code.trim().is_empty() && !c.set_code.trim().is_empty() {
                set_identity(c) == top_set_id
            } else {
                same_product(c, &top.card)
            }
        };
        let count = cards.iter().filter(|c| c.is_catalog_active() && same_set(c) && related(&compact_match_text(&normalize_match_text(&c.name)), &top_name)).count();
        if count == 1 && !unresolved_variant_conflict(top.variant_conflict, &top.card.variant) {
            candidates[0].needs_review = false;
        }
    }

    candidates.truncate(5);
    let mut out: Vec<CardMatch> = candidates.into_iter().map(|c| CardMatch { card: c.card, confidence: c.confidence, needs_review: c.needs_review }).collect();
    if out.is_empty() && !info.name.trim().is_empty() {
        let card = Card {
            name: info.name.clone(),
            set: info.set.clone(),
            set_code: info.set_code.clone(),
            collector_number: info.collector_number.clone(),
            language: info.language.clone(),
            game: info.game.clone(),
            variant: info.variant.clone(),
            ..Default::default()
        };
        let mut conf = info.confidence * 100.0;
        if conf <= 0.0 {
            conf = 85.0;
        }
        out.push(CardMatch { card, confidence: conf, needs_review: true });
    }
    out
}

#[cfg(test)]
mod tests;
