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

//! The card scan pipeline (internal/service detection*, image*, fingerprint,
//! matching*, scan_logging; internal/claudedetect; cmd/rcard/claude.go).
pub mod cards;
pub mod claude;
pub mod detect;
pub mod fingerprint;
pub mod goimg;
pub mod prepare;
pub mod scope;
pub mod text;

use crate::log::{Level, log};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// slog's value formatting of a float64 (shared with gotmpl::go_float).
pub use crate::gotmpl::go_float;

/// encoding/json's float64 encoding.
pub fn go_json_float(f: f64) -> String {
    if !f.is_finite() {
        return "0".into();
    }
    let a = f.abs();
    if a != 0.0 && !(1e-6..1e21).contains(&a) {
        let s = format!("{f:e}");
        let (m, e) = s.split_once('e').unwrap_or((&s, "0"));
        let (sign, digits) = match e.strip_prefix('-') {
            Some(d) => ('-', d),
            None => ('+', e),
        };
        let exp = format!("{m}e{sign}{digits:0>2}");
        if let Some(i) = exp.find("e-0") {
            return format!("{}e-{}", &exp[..i], &exp[i + 3..]);
        }
        return exp;
    }
    format!("{f}")
}

/// One scan's correlation fields (slog.Default().With("scan_id", id, "input", input)).
#[derive(Clone, Default)]
pub struct ScanLog {
    base: Vec<(String, String)>,
}

impl ScanLog {
    pub fn new(id: &str, input: &str) -> Self {
        ScanLog { base: vec![("scan_id".into(), id.into()), ("input".into(), input.into())] }
    }

    fn with(&self, k: &str, v: &str) -> Self {
        let mut base = self.base.clone();
        base.push((k.into(), v.into()));
        ScanLog { base }
    }

    fn emit(&self, level: Level, msg: &str, attrs: &[(&str, &str)]) {
        let mut all: Vec<(&str, &str)> = self.base.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        all.extend_from_slice(attrs);
        log(level, msg, &all);
    }

    pub fn info(&self, msg: &str, attrs: &[(&str, &str)]) {
        self.emit(Level::Info, msg, attrs)
    }

    pub fn warn(&self, msg: &str, attrs: &[(&str, &str)]) {
        self.emit(Level::Warn, msg, attrs)
    }

    pub fn error(&self, msg: &str, attrs: &[(&str, &str)]) {
        self.emit(Level::Error, msg, attrs)
    }

    /// LogScanStage.
    pub fn stage(&self, stage: &str) -> Stage {
        let log = self.with("stage", stage);
        log.info("Scan stage started", &[]);
        Stage { log, started: Instant::now(), finished: false }
    }
}

pub struct Stage {
    log: ScanLog,
    started: Instant,
    finished: bool,
}

impl Stage {
    pub fn finish(mut self, err: Option<&detect::DetectError>) {
        self.finished = true;
        let outcome = match err {
            None => "complete",
            Some(detect::DetectError::Timeout) => "timeout",
            Some(_) => "failed",
        };
        self.log.info("Scan stage finished", &[("outcome", outcome), ("duration_ms", &self.started.elapsed().as_millis().to_string())]);
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        if !self.finished {
            self.log.info("Scan stage finished", &[("outcome", "cancelled"), ("duration_ms", &self.started.elapsed().as_millis().to_string())]);
        }
    }
}

/// The scan settings of internal/config (SCAN_*, CLAUDE_*).
#[derive(Clone)]
pub struct Settings {
    pub phash_high_conf: i64,
    pub phash_potential: i64,
    pub max_concurrent: i64,
    pub timeout_seconds: i64,
    pub claude_enabled: bool,
    pub claude_api_key: String,
    pub claude_model: String,
    pub claude_base_url: String,
    pub claude_timeout_seconds: i64,
    pub claude_prompt_caching: bool,
}

impl std::fmt::Debug for Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Settings")
            .field("phash_high_conf", &self.phash_high_conf)
            .field("phash_potential", &self.phash_potential)
            .field("max_concurrent", &self.max_concurrent)
            .field("timeout_seconds", &self.timeout_seconds)
            .field("claude_enabled", &self.claude_enabled)
            .field("claude_api_key", &if self.claude_api_key.is_empty() { "" } else { "[REDACTED]" })
            .field("claude_model", &self.claude_model)
            .field("claude_base_url", &self.claude_base_url)
            .field("claude_timeout_seconds", &self.claude_timeout_seconds)
            .field("claude_prompt_caching", &self.claude_prompt_caching)
            .finish()
    }
}

/// strconv.ParseBool.
fn parse_bool(v: &str) -> Option<bool> {
    match v {
        "1" | "t" | "T" | "TRUE" | "true" | "True" => Some(true),
        "0" | "f" | "F" | "FALSE" | "false" | "False" => Some(false),
        _ => None,
    }
}

fn env_or<T>(name: &str, default: T, parse: impl Fn(&str) -> Option<T>) -> Result<T, String> {
    match std::env::var(name) {
        Ok(v) if !v.is_empty() => parse(&v).ok_or_else(|| format!("config error: invalid {name}={v:?}")),
        _ => Ok(default),
    }
}

impl Settings {
    pub fn from_env() -> Result<Self, String> {
        let int = |s: &str| s.parse::<i64>().ok();
        let text = |s: &str| Some(s.to_string());
        Ok(Settings {
            phash_high_conf: env_or("SCAN_PHASH_HIGH_CONF", 5, int)?,
            phash_potential: env_or("SCAN_PHASH_POTENTIAL", 10, int)?,
            max_concurrent: env_or("SCAN_MAX_CONCURRENT", 3, int)?,
            timeout_seconds: env_or("SCAN_TIMEOUT_SECONDS", 75, int)?,
            claude_enabled: env_or("CLAUDE_ENABLED", false, parse_bool)?,
            claude_api_key: env_or("CLAUDE_API_KEY", String::new(), text)?,
            claude_model: env_or("CLAUDE_MODEL", claude::DEFAULT_MODEL.to_string(), text)?,
            claude_base_url: env_or("CLAUDE_BASE_URL", claude::DEFAULT_BASE_URL.to_string(), text)?,
            claude_timeout_seconds: env_or("CLAUDE_TIMEOUT_SECONDS", 30, int)?,
            claude_prompt_caching: env_or("CLAUDE_PROMPT_CACHING", true, parse_bool)?,
        })
    }
}

pub struct Scanner {
    pub settings: Settings,
    pub pipeline: detect::Pipeline,
}

static SCANNER: OnceLock<Scanner> = OnceLock::new();

/// configureClaudeDetector: builds the detector from configuration.
pub fn configure(settings: Settings, with_db: bool) -> Result<Scanner, String> {
    let fingerprint = with_db.then_some(fingerprint::Fingerprint { high_conf: settings.phash_high_conf, potential: settings.phash_potential });
    let mut pipeline = detect::Pipeline { fingerprint, claude: None };
    if !settings.claude_enabled {
        crate::log::info("Claude detector disabled in configuration", &[]);
    } else {
        if settings.claude_api_key.is_empty() {
            return Err("claude detector: CLAUDE_API_KEY must not be empty when enabled".into());
        }
        let secs = if settings.claude_timeout_seconds <= 0 { 30 } else { settings.claude_timeout_seconds };
        let client = claude::Client::new(claude::Config {
            api_key: settings.claude_api_key.clone(),
            model: settings.claude_model.clone(),
            base_url: settings.claude_base_url.clone(),
            timeout: Duration::from_secs(secs as u64),
            prompt_caching: settings.claude_prompt_caching,
        })?;
        crate::log::info("Claude Card Detector configured as primary detector", &[("model", client.model()), ("prompt_caching", if client.prompt_caching_enabled() { "true" } else { "false" })]);
        pipeline.claude = Some(client);
    }
    Ok(Scanner { settings, pipeline })
}

/// Startup: configure the detector or exit like Go's main ("Failed to configure Claude detector").
pub fn init(with_db: bool) {
    let settings = Settings::from_env().unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(1)
    });
    match configure(settings, with_db) {
        Ok(s) => {
            let _ = SCANNER.set(s);
        }
        Err(e) => {
            crate::log::error("Failed to configure Claude detector", &[("error", &e)]);
            std::process::exit(1)
        }
    }
}

/// The configured scanner (tests and callers that skipped init get the env defaults).
pub fn scanner() -> &'static Scanner {
    SCANNER.get_or_init(|| {
        let settings = Settings::from_env().unwrap_or_else(|_| Settings::from_env_defaults());
        configure(settings.clone(), true).unwrap_or(Scanner { settings, pipeline: detect::Pipeline { fingerprint: None, claude: None } })
    })
}

impl Settings {
    fn from_env_defaults() -> Self {
        Settings {
            phash_high_conf: 5,
            phash_potential: 10,
            max_concurrent: 3,
            timeout_seconds: 75,
            claude_enabled: false,
            claude_api_key: String::new(),
            claude_model: claude::DEFAULT_MODEL.into(),
            claude_base_url: claude::DEFAULT_BASE_URL.into(),
            claude_timeout_seconds: 30,
            claude_prompt_caching: true,
        }
    }
}

#[cfg(test)]
mod tests;
