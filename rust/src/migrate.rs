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

//! golang-migrate v4 (postgres driver + iofs source) compatible runner, as used by
//! internal/db ApplyMigrations: same `schema_migrations(version bigint, dirty boolean)`
//! table, same advisory lock key, each up file executed as one simple-protocol
//! multi-statement exec between "dirty" and "clean" version writes.
use sqlx::{Connection, PgPool};
use std::{collections::BTreeMap, path::Path, time::Duration};

const TABLE: &str = "schema_migrations";
const LOCK_SALT: u32 = 1486364155;

/// One version of the source: its up file name, if any (a down-only version still
/// advances the version with an empty body, like golang-migrate).
#[derive(Debug, PartialEq, Eq)]
pub struct Version {
    pub version: u64,
    pub up: Option<String>,
}

/// source.Parse: `^([0-9]+)_(.*)\.(down|up)\.(.*)$` (greedy name). None for other files.
pub fn parse_name(name: &str) -> Option<(u64, bool)> {
    let digits = name.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 || name.as_bytes().get(digits) != Some(&b'_') {
        return None;
    }
    let rest = &name[digits + 1..];
    // Greedy `(.*)`: the rightmost ".up." / ".down." wins.
    let up = rest.rfind(".up.");
    let down = rest.rfind(".down.");
    let is_up = match (up, down) {
        (None, None) => return None,
        (Some(u), Some(d)) => u > d,
        (u, _) => u.is_some(),
    };
    Some((name[..digits].parse().ok()?, is_up))
}

/// iofs.New: read the directory, skip names that do not parse, reject duplicates.
pub fn scan(dir: &Path) -> Result<Vec<Version>, String> {
    let entries = std::fs::read_dir(dir).map_err(|e| e.to_string())?;
    let mut names: Vec<String> = entries.filter_map(|e| e.ok()).filter(|e| e.file_type().map(|t| !t.is_dir()).unwrap_or(false)).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    let mut versions: BTreeMap<u64, (Option<String>, bool)> = BTreeMap::new();
    for name in names {
        let Some((v, is_up)) = parse_name(&name) else { continue };
        let entry = versions.entry(v).or_default();
        let taken = if is_up { entry.0.is_some() } else { entry.1 };
        if taken {
            return Err(format!("duplicate migration file: {name}"));
        }
        if is_up {
            entry.0 = Some(name);
        } else {
            entry.1 = true;
        }
    }
    Ok(versions.into_iter().map(|(version, (up, _))| Version { version, up }).collect())
}

/// database.GenerateAdvisoryLockId(db, schema, table).
pub fn lock_id(database: &str, schema: &str, table: &str) -> i64 {
    let key = format!("{schema}\0{table}\0{database}");
    i64::from(crc::Crc::<u32>::new(&crc::CRC_32_ISO_HDLC).checksum(key.as_bytes()).wrapping_mul(LOCK_SALT))
}

/// pq.QuoteIdentifier.
fn quote(id: &str) -> String {
    format!("\"{}\"", id.replace('\0', "").replace('"', "\"\""))
}

struct Driver {
    conn: sqlx::pool::PoolConnection<sqlx::Postgres>,
    lock: i64,
    table: String,
}

/// Error from the migration process; `dirty_version` is set when the table is dirty afterwards.
fn db_err(query: &str, e: sqlx::Error) -> String {
    format!("{e} in line 0: {query}")
}

impl Driver {
    async fn open(pool: &PgPool) -> Result<Driver, String> {
        let mut conn = pool.acquire().await.map_err(|e| e.to_string())?;
        let database: String = sqlx::query_scalar("SELECT CURRENT_DATABASE()").fetch_one(&mut *conn).await.map_err(|e| e.to_string())?;
        let schema: Option<String> = sqlx::query_scalar("SELECT CURRENT_SCHEMA()").fetch_one(&mut *conn).await.map_err(|e| e.to_string())?;
        let schema = schema.ok_or("no schema")?;
        let mut d = Driver { lock: lock_id(&database, &schema, TABLE), table: format!("{}.{}", quote(&schema), quote(TABLE)), conn };
        d.ensure_table(&schema).await?;
        Ok(d)
    }

    async fn lock(&mut self) -> Result<(), String> {
        let q = "SELECT pg_advisory_lock($1)";
        // migrate.lock gives up after DefaultLockTimeout (15 s).
        match tokio::time::timeout(Duration::from_secs(15), sqlx::query(q).bind(self.lock).execute(&mut *self.conn)).await {
            Ok(r) => r.map(|_| ()).map_err(|e| format!("try lock failed in line 0: {q} (details: {e})")),
            Err(_) => Err("timeout: can't acquire database lock".into()),
        }
    }

    async fn unlock(&mut self) -> Result<(), String> {
        let q = "SELECT pg_advisory_unlock($1)";
        sqlx::query(q).bind(self.lock).execute(&mut *self.conn).await.map(|_| ()).map_err(|e| db_err(q, e))
    }

    async fn ensure_table(&mut self, schema: &str) -> Result<(), String> {
        self.lock().await?;
        let r = async {
            let q = "SELECT COUNT(1) FROM information_schema.tables WHERE table_schema = $1 AND table_name = $2 LIMIT 1";
            let n: i64 = sqlx::query_scalar(q).bind(schema).bind(TABLE).fetch_one(&mut *self.conn).await.map_err(|e| db_err(q, e))?;
            if n != 1 {
                let q = format!("CREATE TABLE IF NOT EXISTS {} (version bigint not null primary key, dirty boolean not null)", self.table);
                sqlx::raw_sql(&q).execute(&mut *self.conn).await.map_err(|e| db_err(&q, e))?;
            }
            Ok::<_, String>(())
        }
        .await;
        let u = self.unlock().await;
        r.and(u)
    }

    /// (version, dirty); -1 for no row or no table.
    async fn version(&mut self) -> Result<(i64, bool), String> {
        let q = format!("SELECT version, dirty FROM {} LIMIT 1", self.table);
        match sqlx::query_as::<_, (i64, bool)>(&q).fetch_optional(&mut *self.conn).await {
            Ok(Some(v)) => Ok(v),
            Ok(None) => Ok((-1, false)),
            Err(sqlx::Error::Database(e)) if e.code().as_deref() == Some("42P01") => Ok((-1, false)),
            Err(e) => Err(db_err(&q, e)),
        }
    }

    async fn set_version(&mut self, version: i64, dirty: bool) -> Result<(), String> {
        let mut tx = Connection::begin(&mut *self.conn).await.map_err(|e| format!("transaction start failed in line 0:  (details: {e})"))?;
        let q = format!("TRUNCATE {}", self.table);
        sqlx::query(&q).execute(&mut *tx).await.map_err(|e| db_err(&q, e))?;
        if version >= 0 || (version == -1 && dirty) {
            let q = format!("INSERT INTO {} (version, dirty) VALUES ($1, $2)", self.table);
            sqlx::query(&q).bind(version).bind(dirty).execute(&mut *tx).await.map_err(|e| db_err(&q, e))?;
        }
        tx.commit().await.map_err(|e| format!("transaction commit failed in line 0:  (details: {e})"))
    }

    /// Postgres.Run without multi-statement splitting: the whole file in one exec.
    async fn run(&mut self, body: &str) -> Result<(), String> {
        if body.trim().is_empty() {
            return Ok(());
        }
        sqlx::raw_sql(body).execute(&mut *self.conn).await.map(|_| ()).map_err(|e| run_err(body, e))
    }

    /// Migrate.Up after the lock: refuse dirty, apply every version after the current one.
    async fn up(&mut self, dir: &Path, source: &[Version]) -> Result<(), String> {
        let (current, dirty) = self.version().await?;
        if dirty {
            return Err(format!("Dirty database version {current}. Fix and force version."));
        }
        let start = if current < 0 {
            0
        } else {
            match source.iter().position(|v| v.version as i64 == current) {
                Some(i) => i + 1,
                None => return Err(format!("no migration found for version {current}: read down for version {current} .: file does not exist")),
            }
        };
        if start >= source.len() {
            if current < 0 {
                return Err("read .: file does not exist".into());
            }
            return Ok(()); // ErrNoChange
        }
        for v in &source[start..] {
            let target = v.version as i64;
            self.set_version(target, true).await?;
            if let Some(name) = &v.up {
                let body = std::fs::read_to_string(dir.join(name)).map_err(|e| e.to_string())?;
                self.run(&body).await?;
            }
            self.set_version(target, false).await?;
        }
        Ok(())
    }
}

/// database.Error for a failed statement, as lib/pq + golang-migrate format it.
fn run_err(query: &str, e: sqlx::Error) -> String {
    let sqlx::Error::Database(db) = &e else {
        return format!("migration failed in line 0: {query} (details: {e})");
    };
    let pg = db.try_downcast_ref::<sqlx::postgres::PgDatabaseError>();
    let mut message = format!("migration failed: {}", db.message());
    let mut line = 0;
    if let Some(sqlx::postgres::PgErrorPosition::Original(pos)) = pg.and_then(|p| p.position()) {
        let runes: Vec<char> = query.replace("\r\n", "\n").chars().collect();
        if pos <= runes.len() {
            let sel = &runes[..pos];
            line = sel.iter().filter(|&&c| c == '\n').count() + 1;
            let last = sel.iter().rposition(|&c| c == '\n').map(|i| i as i64).unwrap_or(-1);
            message = format!("{message} (column {})", pos as i64 - 1 - last);
        }
    }
    if let Some(detail) = pg.and_then(|p| p.detail()) {
        message = format!("{message}, {detail}");
    }
    format!("{message} in line {line}: {query} (details: pq: {})", db.message())
}

/// db.ApplyMigrations: the same checks, messages and final log line.
pub async fn apply(pool: &PgPool, path: &str) -> Result<(), String> {
    let dir = Path::new(path);
    if !dir.exists() {
        return Err(format!("migrations directory not found at: {path}"));
    }
    let source = scan(dir).map_err(|e| format!("could not create migration instance: {e}"))?;
    let mut d = Driver::open(pool).await.map_err(|e| format!("could not create migration instance: {e}"))?;
    d.lock().await.map_err(|e| format!("could not apply migrations: {e}"))?;
    let result = d.up(dir, &source).await;
    let unlock = d.unlock().await;
    if unlock.is_err() {
        // An aborted explicit transaction blocks pg_advisory_unlock; close the connection so Postgres drops the session lock.
        let _ = d.conn.detach().close().await;
        return Err(format!("could not apply migrations: {}", result.and(unlock).unwrap_err()));
    }
    if let Err(err) = result {
        return Err(match d.version().await {
            Err(v) => format!("could not apply migrations (and failed to get version): {err} (version error: {v})"),
            Ok((version, true)) => format!("database migration version {version} is dirty; manual recovery is required before restart: {err}"),
            Ok(_) => format!("could not apply migrations: {err}"),
        });
    }
    crate::log::info("Database migrations applied successfully", &[]);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, HashSet};

    #[test]
    fn parses_golang_migrate_names() {
        assert_eq!(parse_name("000011_add_change_24h.down.sql"), Some((11, false)));
        assert_eq!(parse_name("000001_init_schema.up.sql"), Some((1, true)));
        assert_eq!(parse_name("2_a.down.b.up.sql"), Some((2, true)));
        assert_eq!(parse_name("3_x.up."), Some((3, true)));
        for n in ["README.md", "irreversible.txt", "_1.up.sql", "1.up.sql", "x1_a.up.sql", "1_a.sql"] {
            assert_eq!(parse_name(n), None, "{n}");
        }
    }

    #[test]
    fn lock_id_matches_golang_migrate() {
        // crc32("public\0schema_migrations\0rcard") * 1486364155 (uint32), from Go.
        assert_eq!(lock_id("rcard", "public", "schema_migrations"), GOLDEN_LOCK_ID);
    }
    const GOLDEN_LOCK_ID: i64 = include!("../testdata/migrate_lock_id.txt");

    // TestMigrationRecoveryPolicy: contiguous versions, up+down or an irreversible entry.
    #[test]
    fn migration_recovery_policy() {
        let dir = Path::new("../migrations");
        let source = scan(dir).unwrap();
        for (i, v) in source.iter().enumerate() {
            assert_eq!(v.version, i as u64 + 1, "migration version {} is missing", i + 1);
        }
        let mut stems: HashMap<String, (bool, bool)> = HashMap::new();
        for e in std::fs::read_dir(dir).unwrap() {
            let name = e.unwrap().file_name().to_string_lossy().into_owned();
            let Some(stem) = name.strip_suffix(".up.sql").map(|s| (s, true)).or(name.strip_suffix(".down.sql").map(|s| (s, false))) else {
                assert!(!name.ends_with(".sql"), "migration has unsupported filename {name:?}");
                continue;
            };
            let f = stems.entry(stem.0.to_string()).or_default();
            if stem.1 { f.0 = true } else { f.1 = true }
        }
        let irreversible: HashSet<String> = std::fs::read_to_string(dir.join("irreversible.txt")).unwrap().lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(String::from).collect();
        assert!(!irreversible.is_empty());
        for (stem, (up, down)) in &stems {
            assert!(up, "migration {stem:?} has a down file but no up file");
            assert!(*down != irreversible.contains(stem), "migration {stem:?}: down file xor irreversible declaration");
        }
        for stem in &irreversible {
            assert!(stems.contains_key(stem), "irreversible declaration {stem:?} has no matching up migration");
        }
    }

    // TestSchemaReconciliationMigration
    #[test]
    fn schema_reconciliation_migration() {
        let sql = std::fs::read_to_string("../migrations/000028_reconcile_legacy_schema.up.sql").unwrap().to_lowercase();
        for required in [
            "alter table cards add column if not exists variant text",
            "alter table cards add column if not exists change_24h numeric",
            "alter table cards add column if not exists rarity text",
            "alter table cards add column if not exists source_id text references catalog_sources(id)",
            "alter table cards add column if not exists superseded_by_card_id text",
            "create table if not exists price_history",
            "create table if not exists price_alerts",
            "create table if not exists catalog_sources",
            "create table if not exists catalog_source_state",
            "create table if not exists catalog_sync_runs",
            "create table if not exists catalog_printings",
            "create table if not exists card_images",
            "create table if not exists card_fingerprints",
            "create index if not exists idx_price_alerts_user_id",
        ] {
            assert!(sql.contains(required), "missing {required:?}");
        }
    }

    /// Applies ../migrations to RCARD_MIGRATE_TEST_DSN (a throwaway database) and prints
    /// the result; used to compare with golang-migrate: `cargo test -- --ignored apply_to_dsn`.
    #[tokio::test]
    #[ignore]
    async fn apply_to_dsn() {
        let dsn = std::env::var("RCARD_MIGRATE_TEST_DSN").expect("RCARD_MIGRATE_TEST_DSN");
        let pool = PgPool::connect(&dsn).await.unwrap();
        println!("RESULT {:?}", apply(&pool, "../migrations").await);
    }

    #[test]
    fn scan_rejects_duplicates() {
        let dir = std::env::temp_dir().join(format!("rcard-mig-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for n in ["1_a.up.sql", "1_b.up.sql", "2_c.down.sql"] {
            std::fs::write(dir.join(n), "").unwrap();
        }
        assert_eq!(scan(&dir).unwrap_err(), "duplicate migration file: 1_b.up.sql");
        std::fs::remove_file(dir.join("1_b.up.sql")).unwrap();
        assert_eq!(scan(&dir).unwrap(), vec![Version { version: 1, up: Some("1_a.up.sql".into()) }, Version { version: 2, up: None }]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
