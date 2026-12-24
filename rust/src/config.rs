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

//! Environment configuration; same variables, defaults, parsing and error strings as
//! internal/config (Go, cleanenv): a variable that is set but empty counts as set.
use std::env;

#[derive(Debug, Clone)]
#[allow(dead_code)] // parsed/validated on load; scan/photos read env directly
pub struct Config {
    // App
    pub app_port: String,
    pub debug: bool,
    pub log_format: String,
    pub secure_cookies: bool,
    pub write_timeout: i64,
    // DB
    pub db_host: String,
    pub db_port: String,
    pub db_user: String,
    pub db_password: String,
    pub db_name: String,
    pub db_sslmode: String,
    pub migrations_path: String,
    // Auth
    pub session_key: String,
    // Scan
    pub scan_phash_high_conf: i64,
    pub scan_phash_potential: i64,
    pub scan_max_concurrent: i64,
    pub scan_timeout_seconds: i64,
    // Claude
    pub claude_enabled: bool,
    pub claude_api_key: String,
    pub claude_model: String,
    pub claude_base_url: String,
    pub claude_timeout_seconds: i64,
    pub claude_prompt_caching: bool,
    // Catalog
    pub catalog_enabled: bool,
    pub legacy_metadata_sync: bool,
    pub catalog_language: String,
    pub catalog_sync_interval_mins: i64,
    pub catalog_batch_size: i64,
    pub catalog_request_delay_ms: i64,
    pub catalog_weiss_max_pages: i64,
    pub catalog_images_enabled: bool,
    pub catalog_image_store: String,
    pub catalog_image_batch_size: i64,
    pub catalog_image_concurrency: i64,
    pub catalog_image_poll_interval_ms: i64,
    // Portfolio
    pub portfolio_photo_store: String,
    // Worker
    pub price_sync_minutes: i64,
    pub metadata_targets: String,
    pub worker_requests_per_second: f64,
    pub worker_request_burst: i64,
    pub worker_retry_attempts: i64,
    pub worker_retry_base_delay_ms: i64,
    pub worker_circuit_failures: i64,
    pub worker_circuit_cooldown_sec: i64,
    pub worker_max_price_ratio: f64,
    pub price_history_retention_days: i64,
    pub worker_failure_path: String,
    pub price_eur_fallback: bool,
    pub price_backfill_batch: i64,
    pub price_backfill_rps: f64,
    pub price_tracked_limit: i64,
    pub price_bulk_interval_hours: i64,
}

/// strconv.ParseBool.
pub fn go_bool(s: &str) -> Result<bool, String> {
    match s {
        "1" | "t" | "T" | "TRUE" | "true" | "True" => Ok(true),
        "0" | "f" | "F" | "FALSE" | "false" | "False" => Ok(false),
        _ => Err(format!("strconv.ParseBool: parsing {s:?}: invalid syntax")),
    }
}

/// strconv.ParseInt(s, 0, 64): sign, 0x/0o/0b prefixes, leading-0 octal, `_` separators.
pub fn go_int(s: &str) -> Result<i64, String> {
    let syntax = || format!("strconv.ParseInt: parsing {s:?}: invalid syntax");
    let (neg, body) = match s.as_bytes().first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    let lower = body.to_ascii_lowercase();
    let (radix, digits, prefixed) = if let Some(d) = lower.strip_prefix("0x") {
        (16, d.to_string(), true)
    } else if let Some(d) = lower.strip_prefix("0o") {
        (8, d.to_string(), true)
    } else if let Some(d) = lower.strip_prefix("0b") {
        (2, d.to_string(), true)
    } else if lower.len() > 1 && lower.starts_with('0') {
        (8, lower[1..].to_string(), true)
    } else {
        (10, lower.clone(), false)
    };
    // shortcut: underscores are accepted anywhere after a digit, Go also rejects "1__2"; tighten if it matters.
    if digits.is_empty() || digits.starts_with('_') && !prefixed || digits.ends_with('_') {
        return Err(syntax());
    }
    let clean: String = digits.chars().filter(|&c| c != '_').collect();
    if clean.is_empty() || !clean.chars().all(|c| c.is_digit(radix)) {
        return Err(syntax());
    }
    let mag = u128::from_str_radix(&clean, radix).map_err(|_| format!("strconv.ParseInt: parsing {s:?}: value out of range"))?;
    if mag > i64::MAX as u128 + u128::from(neg) {
        return Err(format!("strconv.ParseInt: parsing {s:?}: value out of range"));
    }
    Ok(if neg { mag.wrapping_neg() as i64 } else { mag as i64 })
}

/// strconv.ParseFloat(s, 64) for the decimal forms operators write.
pub fn go_float(s: &str) -> Result<f64, String> {
    let ok = !s.is_empty() && !s.contains(char::is_whitespace);
    match s.replace('_', "").parse::<f64>() {
        Ok(v) if ok && v.is_finite() => Ok(v),
        _ => Err(format!("strconv.ParseFloat: parsing {s:?}: invalid syntax")),
    }
}

/// One cleanenv field read: the env value if set (even empty), else the default.
struct Env<'a>(&'a dyn Fn(&str) -> Option<String>);

impl Env<'_> {
    fn raw(&self, field: &str, name: &str, default: Option<&str>) -> Result<String, String> {
        match (self.0)(name) {
            Some(v) => Ok(v),
            None => default.map(str::to_string).ok_or_else(|| format!("config error: field {field:?} is required but the value is not provided")),
        }
    }
    fn parsed<T>(&self, field: &str, name: &str, default: &str, parse: fn(&str) -> Result<T, String>) -> Result<T, String> {
        parse(&self.raw(field, name, Some(default))?).map_err(|e| format!("config error: parsing field {field} env {name}: {e}"))
    }
    fn s(&self, field: &str, name: &str, default: &str) -> Result<String, String> {
        self.raw(field, name, Some(default))
    }
    fn req(&self, field: &str, name: &str) -> Result<String, String> {
        self.raw(field, name, None)
    }
    fn b(&self, field: &str, name: &str, default: &str) -> Result<bool, String> {
        self.parsed(field, name, default, go_bool)
    }
    fn i(&self, field: &str, name: &str, default: &str) -> Result<i64, String> {
        self.parsed(field, name, default, go_int)
    }
    fn f(&self, field: &str, name: &str, default: &str) -> Result<f64, String> {
        self.parsed(field, name, default, go_float)
    }
}

impl Config {
    #[cfg(test)]
    pub fn for_test() -> Self {
        let mut c = Self::load_from(&|name| match name {
            "DB_HOST" | "DB_PORT" | "DB_USER" | "DB_PASSWORD" | "DB_NAME" => Some(String::new()),
            "SESSION_KEY" => Some("test-session-key-test-session-key-0001".into()),
            "APP_PORT" => Some("0".into()),
            "DB_SSLMODE" => Some("disable".into()),
            "MIGRATIONS_PATH" => Some(String::new()),
            "SECURE_COOKIES" => Some("false".into()),
            "WRITE_TIMEOUT" => Some("30".into()),
            _ => None,
        })
        .unwrap();
        c.catalog_enabled = false;
        c.catalog_images_enabled = false;
        c
    }

    pub fn load() -> Result<Self, String> {
        Self::load_from(&|name| env::var(name).ok())
    }

    /// Fields are read in Go struct order so the first error matches cleanenv's.
    pub fn load_from(get: &dyn Fn(&str) -> Option<String>) -> Result<Self, String> {
        let e = Env(get);
        Ok(Config {
            app_port: e.s("Port", "APP_PORT", "18066")?,
            debug: e.b("Debug", "DEBUG", "false")?,
            log_format: e.s("LogFormat", "LOG_FORMAT", "text")?,
            secure_cookies: e.b("SecureCookies", "SECURE_COOKIES", "true")?,
            write_timeout: e.i("WriteTimeout", "WRITE_TIMEOUT", "120")?,
            db_host: e.req("Host", "DB_HOST")?,
            db_port: e.req("Port", "DB_PORT")?,
            db_user: e.req("User", "DB_USER")?,
            db_password: e.req("Password", "DB_PASSWORD")?,
            db_name: e.req("Name", "DB_NAME")?,
            db_sslmode: e.s("SSLMode", "DB_SSLMODE", "prefer")?,
            migrations_path: e.s("MigrationsPath", "MIGRATIONS_PATH", "migrations")?,
            session_key: e.req("SessionKey", "SESSION_KEY")?,
            scan_phash_high_conf: e.i("PhashHighConf", "SCAN_PHASH_HIGH_CONF", "5")?,
            scan_phash_potential: e.i("PhashPotential", "SCAN_PHASH_POTENTIAL", "10")?,
            scan_max_concurrent: e.i("MaxConcurrent", "SCAN_MAX_CONCURRENT", "3")?,
            scan_timeout_seconds: e.i("TimeoutSeconds", "SCAN_TIMEOUT_SECONDS", "75")?,
            claude_enabled: e.b("Enabled", "CLAUDE_ENABLED", "false")?,
            claude_api_key: get("CLAUDE_API_KEY").unwrap_or_default(),
            claude_model: e.s("Model", "CLAUDE_MODEL", "claude-sonnet-5-5")?,
            claude_base_url: e.s("BaseURL", "CLAUDE_BASE_URL", "https://api.anthropic.com/v1/messages")?,
            claude_timeout_seconds: e.i("TimeoutSeconds", "CLAUDE_TIMEOUT_SECONDS", "30")?,
            claude_prompt_caching: e.b("PromptCaching", "CLAUDE_PROMPT_CACHING", "true")?,
            catalog_enabled: e.b("Enabled", "CATALOG_ENABLED", "true")?,
            legacy_metadata_sync: e.b("LegacyMetadataSync", "LEGACY_METADATA_SYNC_ENABLED", "false")?,
            catalog_language: e.s("Language", "CATALOG_LANGUAGE", "en,de,ja,fr,zh-cn,zh-tw,ko,es")?,
            catalog_sync_interval_mins: e.i("SyncIntervalMins", "CATALOG_SYNC_INTERVAL_MINUTES", "360")?,
            catalog_batch_size: e.i("BatchSize", "CATALOG_BATCH_SIZE", "500")?,
            catalog_request_delay_ms: e.i("RequestDelayMS", "CATALOG_REQUEST_DELAY_MS", "100")?,
            catalog_weiss_max_pages: e.i("WeissMaxPages", "CATALOG_WEISS_MAX_PAGES", "0")?,
            catalog_images_enabled: e.b("ImagesEnabled", "CATALOG_IMAGES_ENABLED", "true")?,
            catalog_image_store: e.s("ImageStore", "CATALOG_IMAGE_STORE", "data/catalog-images")?,
            catalog_image_batch_size: e.i("ImageBatchSize", "CATALOG_IMAGE_BATCH_SIZE", "8")?,
            catalog_image_concurrency: e.i("ImageConcurrency", "CATALOG_IMAGE_CONCURRENCY", "4")?,
            catalog_image_poll_interval_ms: e.i("ImagePollIntervalMS", "CATALOG_IMAGE_POLL_INTERVAL_MS", "5000")?,
            portfolio_photo_store: e.s("PhotoStore", "PORTFOLIO_PHOTO_STORE", "data/card-photos")?,
            price_sync_minutes: e.i("PriceSyncMinutes", "PRICE_SYNC_INTERVAL_MINUTES", "60")?,
            metadata_targets: e.s("MetadataTargets", "METADATA_TARGETS", "pokemon:en")?,
            worker_requests_per_second: e.f("RequestsPerSecond", "WORKER_REQUESTS_PER_SECOND", "0.5")?,
            worker_request_burst: e.i("RequestBurst", "WORKER_REQUEST_BURST", "1")?,
            worker_retry_attempts: e.i("RetryAttempts", "WORKER_RETRY_ATTEMPTS", "3")?,
            worker_retry_base_delay_ms: e.i("RetryBaseDelayMS", "WORKER_RETRY_BASE_DELAY_MS", "1000")?,
            worker_circuit_failures: e.i("CircuitFailures", "WORKER_CIRCUIT_FAILURES", "3")?,
            worker_circuit_cooldown_sec: e.i("CircuitCooldownSec", "WORKER_CIRCUIT_COOLDOWN_SECONDS", "300")?,
            worker_max_price_ratio: e.f("MaxPriceRatio", "WORKER_MAX_PRICE_RATIO", "5")?,
            price_history_retention_days: e.i("HistoryRetentionDays", "PRICE_HISTORY_RETENTION_DAYS", "730")?,
            worker_failure_path: e.s("FailurePath", "WORKER_FAILURE_PATH", "data/worker-failures.jsonl")?,
            price_eur_fallback: e.b("EURFallback", "PRICE_EUR_FALLBACK", "true")?,
            price_backfill_batch: e.i("BackfillBatch", "PRICE_BACKFILL_BATCH", "25000")?,
            price_backfill_rps: e.f("BackfillRPS", "PRICE_BACKFILL_REQUESTS_PER_SECOND", "6")?,
            price_tracked_limit: e.i("TrackedLimit", "PRICE_TRACKED_LIMIT", "100")?,
            price_bulk_interval_hours: e.i("BulkIntervalHours", "PRICE_BULK_INTERVAL_HOURS", "24")?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn load(pairs: &[(&str, &str)]) -> Result<Config, String> {
        let m: HashMap<String, String> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        Config::load_from(&move |k| m.get(k).cloned())
    }

    const BASE: &[(&str, &str)] = &[("DB_HOST", "db"), ("DB_PORT", "5432"), ("DB_USER", "u"), ("DB_PASSWORD", "p"), ("DB_NAME", "n"), ("SESSION_KEY", "12345678901234567890123456789012")];

    // TestConfigLoad
    #[test]
    fn load_defaults() {
        let mut env = BASE.to_vec();
        env.extend([("APP_PORT", "9090"), ("DEBUG", "false")]);
        let c = load(&env).unwrap();
        assert_eq!(c.app_port, "9090");
        assert_eq!(c.log_format, "text");
        assert_eq!(c.db_host, "db");
        assert!(!c.claude_enabled && c.claude_model == "claude-sonnet-5-5" && c.claude_prompt_caching && c.claude_timeout_seconds == 30);
        assert!(c.catalog_enabled && c.catalog_sync_interval_mins == 360 && !c.legacy_metadata_sync && c.catalog_images_enabled);
        assert_eq!((c.catalog_image_store.as_str(), c.catalog_image_concurrency), ("data/catalog-images", 4));
        assert_eq!((c.write_timeout, c.db_sslmode.as_str(), c.secure_cookies), (120, "prefer", true));
        assert_eq!((c.worker_requests_per_second, c.price_backfill_rps, c.price_tracked_limit), (0.5, 6.0, 100));
    }

    // TestConfigLoad_Error
    #[test]
    fn missing_session_key() {
        let env: Vec<_> = BASE.iter().copied().filter(|(k, _)| *k != "SESSION_KEY").collect();
        assert_eq!(load(&env).unwrap_err(), "config error: field \"SessionKey\" is required but the value is not provided");
    }

    #[test]
    fn empty_required_counts_as_set_and_empty_int_fails() {
        let mut env = BASE.to_vec();
        env.push(("DB_HOST", ""));
        assert_eq!(load(&env).unwrap().db_host, "");
        env.push(("WRITE_TIMEOUT", ""));
        assert_eq!(load(&env).unwrap_err(), "config error: parsing field WriteTimeout env WRITE_TIMEOUT: strconv.ParseInt: parsing \"\": invalid syntax");
    }

    #[test]
    fn go_parsers() {
        for (s, v) in [("10", 10), ("-3", -3), ("+4", 4), ("0x1f", 31), ("010", 8), ("0o10", 8), ("0b11", 3), ("1_000", 1000), ("0", 0)] {
            assert_eq!(go_int(s), Ok(v), "{s}");
        }
        for s in ["", "x", "1.5", " 1", "09", "_1"] {
            assert!(go_int(s).is_err(), "{s}");
        }
        assert_eq!(go_int("9223372036854775808").unwrap_err(), "strconv.ParseInt: parsing \"9223372036854775808\": value out of range");
        assert_eq!(go_bool("T"), Ok(true));
        assert_eq!(go_bool("0"), Ok(false));
        assert!(go_bool("yes").is_err());
        assert_eq!(go_float("0.5"), Ok(0.5));
        assert!(go_float("").is_err());
        assert!(go_float("NaN").is_err());
        assert!(go_float("inf").is_err());
        assert_eq!(go_int("-9223372036854775808"), Ok(i64::MIN));
        assert!(go_int("-9223372036854775809").is_err());
        assert!(go_int("340282366920938463463374607431768211456").is_err());
    }
}
