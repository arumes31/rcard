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

//! Postgres pool; mirrors internal/db: Connect (sslmode check, 5 s connect timeout,
//! application_name, ping), ConnectWithRetry, ValidateRuntimeSchema and SeedDatabase.
use crate::config::Config;
use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions, PgSslMode};
use std::time::Duration;

pub fn ssl_mode(mode: &str) -> Result<PgSslMode, String> {
    mode.parse().map_err(|_| format!("unsupported DB_SSLMODE {mode:?}"))
}

pub fn pool(cfg: &Config) -> Result<PgPool, String> {
    let port = cfg.db_port.parse().map_err(|_| format!("invalid DB_PORT {:?}", cfg.db_port))?;
    let opts = PgConnectOptions::new()
        .host(&cfg.db_host)
        .port(port)
        .username(&cfg.db_user)
        .password(&cfg.db_password)
        .database(&cfg.db_name)
        .ssl_mode(ssl_mode(&cfg.db_sslmode)?)
        .application_name("rcard");
    // Same limits as internal/db; acquire may wait up to the 10 s readiness ping.
    Ok(PgPoolOptions::new()
        .max_connections(40)
        .min_connections(0)
        .max_lifetime(Duration::from_secs(30 * 60))
        .idle_timeout(Duration::from_secs(5 * 60))
        .acquire_timeout(Duration::from_secs(10))
        .connect_lazy_with(opts))
}

/// db.Connect: validate the settings, open the pool and ping it once.
pub async fn connect(cfg: &Config) -> Result<PgPool, String> {
    let wd = std::env::current_dir().map(|p| p.display().to_string()).unwrap_or_default();
    crate::log::info("Database initialization", &[("working_dir", &wd)]);
    if cfg.db_host.is_empty() || cfg.db_port.is_empty() || cfg.db_user.is_empty() || cfg.db_name.is_empty() {
        return Err("missing required database environment variables".into());
    }
    let mut cfg = cfg.clone();
    if cfg.db_sslmode.is_empty() {
        cfg.db_sslmode = "prefer".into();
    }
    if !matches!(cfg.db_sslmode.as_str(), "disable" | "allow" | "prefer" | "require" | "verify-ca" | "verify-full") {
        return Err(format!("unsupported DB_SSLMODE {:?}", cfg.db_sslmode));
    }
    let db = pool(&cfg).map_err(|e| format!("error connecting to database: {e}"))?;
    // connect_timeout=5 in the Go DSN.
    let ping = async {
        use sqlx::Connection;
        db.acquire().await?.ping().await
    };
    match tokio::time::timeout(Duration::from_secs(5), ping).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return Err(format!("error connecting to database: {e}")),
        Err(_) => return Err("error connecting to database: timeout".into()),
    }
    crate::log::info("Successfully connected to PostgreSQL", &[]);
    Ok(db)
}

/// db.ConnectWithRetry: `attempts` tries, delay base*2^min(attempt,6), bounded by `deadline`.
pub async fn connect_with_retry(cfg: &Config, attempts: u32, base: Duration, deadline: Duration) -> Result<PgPool, String> {
    if attempts < 1 {
        return Err("database connection attempts must be positive".into());
    }
    let until = tokio::time::Instant::now() + deadline;
    let mut errors = Vec::new();
    for attempt in 0..attempts {
        // Go only checks ctx between attempts; the ping itself is bounded by 5 s.
        match connect(cfg).await {
            Ok(db) => return Ok(db),
            Err(e) => errors.push(e),
        }
        if attempt + 1 == attempts {
            break;
        }
        let delay = base * (1u32 << attempt.min(6));
        if tokio::time::Instant::now() + delay > until {
            tokio::time::sleep_until(until).await;
            return Err(format!("context deadline exceeded\n{}", errors.join("\n")));
        }
        tokio::time::sleep(delay).await;
    }
    Err(format!("database connection failed after {attempts} attempts: {}", errors.join("\n")))
}

const RUNTIME_SCHEMA_QUERY: &str = r"
WITH required(table_name, column_name) AS (
    VALUES
        ('cards', 'id'),
        ('cards', 'name'),
        ('cards', 'set_name'),
        ('cards', 'image_url'),
        ('cards', 'price_usd'),
        ('cards', 'price_eur'),
        ('cards', 'variant'),
        ('cards', 'change_24h'),
        ('cards', 'phash'),
        ('cards', 'game'),
        ('cards', 'language'),
        ('cards', 'rarity'),
        ('cards', 'source_id'),
        ('cards', 'source_card_id'),
        ('cards', 'set_code'),
        ('cards', 'collector_number'),
        ('cards', 'source_updated_at'),
        ('cards', 'source_metadata'),
        ('cards', 'catalog_active'),
        ('cards', 'first_seen_at'),
        ('cards', 'last_seen_at'),
        ('cards', 'last_seen_run_id'),
        ('cards', 'superseded_by_card_id'),
        ('price_history', 'card_id'),
        ('price_history', 'price_usd'),
        ('price_history', 'price_eur'),
        ('price_history', 'recorded_at'),
        ('price_alerts', 'id'),
        ('price_alerts', 'user_id'),
        ('price_alerts', 'card_id'),
        ('price_alerts', 'target_price'),
        ('price_alerts', 'is_active'),
        ('catalog_sources', 'id'),
        ('catalog_source_state', 'source_id'),
        ('catalog_sync_runs', 'id'),
        ('catalog_printings', 'id'),
        ('card_images', 'id'),
        ('card_fingerprints', 'image_id')
), missing AS (
    SELECT required.table_name, required.column_name
    FROM required
    LEFT JOIN information_schema.columns AS present
      ON present.table_schema = 'public'
     AND present.table_name = required.table_name
     AND present.column_name = required.column_name
    WHERE present.column_name IS NULL
)
SELECT string_agg(table_name || '.' || column_name, ', ' ORDER BY table_name, column_name)
FROM missing";

/// db.ValidateRuntimeSchema with main's 5 s context.
pub async fn validate_runtime_schema(db: &PgPool) -> Result<(), String> {
    let q = sqlx::query_scalar::<_, Option<String>>(RUNTIME_SCHEMA_QUERY).fetch_one(db);
    let missing = match tokio::time::timeout(Duration::from_secs(5), q).await {
        Ok(r) => r.map_err(|e| format!("validate runtime schema: {e}"))?,
        Err(_) => return Err("validate runtime schema: context deadline exceeded".into()),
    };
    match missing {
        Some(m) if !m.is_empty() => Err(format!("runtime schema is incomplete; missing: {m}")),
        _ => Ok(()),
    }
}

/// db.SeedDatabase: four demo cards in one transaction, skipped before migration 16.
pub async fn seed(db: &PgPool) -> Result<(), sqlx::Error> {
    crate::log::info("Worker: Seeding database with initial card data...", &[]);
    let exists = sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_name='cards' AND column_name='game')").fetch_one(db).await;
    if !matches!(exists, Ok(true)) {
        crate::log::warn("Skipping database seeding: 'game' column not found yet. Migration 16 might be pending.", &[]);
        return Ok(());
    }
    // Prices as decimal.NewFromFloat(...).String() renders them.
    let cards = [
        ("swsh45-19", "Charizard VMAX", "Shining Fates", "120.5", "110", "https://images.pokemontcg.io/swsh45/19_hires.png", "Holo", "pokemon"),
        ("swsh7-215", "Umbreon VMAX", "Evolving Skies", "650", "600", "https://images.pokemontcg.io/swsh7/215_hires.png", "Alt Art", "pokemon"),
        ("op01-016", "Nami", "Romance Dawn", "15", "14", "https://example.com/op01-016.png", "Parallel", "one_piece"),
        ("op01-120", "Shanks", "Romance Dawn", "250", "230", "https://example.com/op01-120.png", "SEC", "one_piece"),
    ];
    let mut tx = db.begin().await?;
    for (id, name, set, usd, eur, image, variant, game) in cards {
        sqlx::query(
            "
			INSERT INTO cards (id, name, set_name, image_url, price_usd, price_eur, variant, game)
			VALUES ($1, $2, $3, $4, $5::numeric, $6::numeric, $7, $8)
			ON CONFLICT (id) DO NOTHING",
        )
        .bind(id)
        .bind(name)
        .bind(set)
        .bind(image)
        .bind(usd)
        .bind(eur)
        .bind(variant)
        .bind(game)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await
}

#[cfg(test)]
mod tests {
    use super::*;

    // TestConnect_MissingEnv / TestConnectRejectsUnknownSSLMode
    #[tokio::test]
    async fn connect_validates_settings() {
        let mut cfg = Config::for_test();
        assert_eq!(connect(&cfg).await.unwrap_err(), "missing required database environment variables");
        (cfg.db_host, cfg.db_port, cfg.db_user, cfg.db_name, cfg.db_sslmode) = ("h".into(), "1".into(), "u".into(), "n".into(), "bogus".into());
        assert_eq!(connect(&cfg).await.unwrap_err(), "unsupported DB_SSLMODE \"bogus\"");
    }

    // TestConnectWithRetryHonorsCancellation
    #[tokio::test]
    async fn retry_rejects_zero_attempts_and_stops_at_deadline() {
        let cfg = Config::for_test();
        assert_eq!(connect_with_retry(&cfg, 0, Duration::from_millis(1), Duration::from_secs(1)).await.unwrap_err(), "database connection attempts must be positive");
        let e = connect_with_retry(&cfg, 5, Duration::from_secs(10), Duration::from_millis(20)).await.unwrap_err();
        assert!(e.starts_with("context deadline exceeded\nmissing required"), "{e}");
        let e = connect_with_retry(&cfg, 2, Duration::from_millis(1), Duration::from_secs(5)).await.unwrap_err();
        assert!(e.starts_with("database connection failed after 2 attempts: missing"), "{e}");
    }
}
