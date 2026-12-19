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

//! Go: internal/worker/policy.go — the data-sync cycle lease (pg advisory lock on one
//! dedicated connection) and the JSONL failure sink. They live here so the catalog
//! binary can share them; the data-sync (price) worker itself is not part of this port.
use super::{Ctx, Error, Result};
use sqlx::{Connection, PgPool, pool::PoolConnection};
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::Mutex;

/// Key prefix of every data-sync cycle lease; it must stay byte-identical with Go because
/// both apps lock `hashtext(prefix || cycle)` in the same database.
pub const DATA_SYNC_LEASE_PREFIX: &str = "rcard:data-sync:";

/// Go: worker.PostgresAdvisoryLease.
#[derive(Clone)]
pub struct PostgresAdvisoryLease {
    db: Option<PgPool>,
}

/// A held lease; `release` unlocks it and returns the connection (Go: the release func).
pub struct Held {
    conn: Option<PoolConnection<sqlx::Postgres>>,
    key: String,
}

impl Held {
    pub async fn release(mut self) -> Result<()> {
        let Some(mut conn) = self.conn.take() else { return Ok(()) };
        let unlocked = sqlx::query_scalar::<_, bool>("SELECT pg_advisory_unlock(hashtext($1))").bind(&self.key).fetch_one(&mut *conn).await;
        // Go closes the dedicated connection; detach it so the session ends with it.
        let close = conn.detach().close().await;
        match unlocked {
            Err(e) => Err(Error::new(format!("releasing worker lease: {e}"))),
            Ok(false) => Err(Error::new("worker: advisory lease was not held")),
            Ok(true) => close.map_err(|e| Error::new(format!("closing worker lease connection: {e}"))),
        }
    }
}

impl Drop for Held {
    /// An unreleased lease must not go back to the pool still locked: close its session.
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            drop(conn.detach());
        }
    }
}

impl PostgresAdvisoryLease {
    pub fn new(db: Option<PgPool>) -> PostgresAdvisoryLease {
        PostgresAdvisoryLease { db }
    }

    /// Returns None when another replica holds the key (Go: acquired=false).
    pub async fn acquire(&self, ctx: &Ctx, key: &str) -> Result<Option<Held>> {
        let Some(db) = &self.db else { return Ok(Some(Held { conn: None, key: key.into() })) };
        let mut conn = ctx.run(db.acquire()).await?.map_err(|e| Error::new(format!("acquiring worker lease connection: {e}")))?;
        let acquired = ctx.run(sqlx::query_scalar::<_, bool>("SELECT pg_try_advisory_lock(hashtext($1))").bind(key).fetch_one(&mut *conn)).await?;
        match acquired {
            Err(e) => {
                let _ = conn.detach().close().await;
                Err(Error::new(format!("acquiring worker lease: {e}")))
            }
            Ok(false) => Ok(None),
            Ok(true) => Ok(Some(Held { conn: Some(conn), key: key.into() })),
        }
    }

    /// Go: DataSyncWorker.acquireCycle.
    pub async fn acquire_cycle(&self, ctx: &Ctx, name: &str) -> Result<Option<Held>> {
        self.acquire(ctx, &format!("{DATA_SYNC_LEASE_PREFIX}{name}")).await
    }
}

/// Go: worker.FailureRecord (JSON field order and omitempty kept).
#[derive(Debug, Clone)]
pub struct FailureRecord {
    pub occurred_at: chrono::DateTime<chrono::Utc>,
    pub operation: String,
    pub card_id: String,
    pub game: String,
    pub attempts: i64,
    pub error: String,
}

impl FailureRecord {
    pub fn to_go_json(&self) -> String {
        use super::go_json_string as s;
        let mut out = format!("{{\"occurred_at\":{},\"operation\":{}", s(&go_time(&self.occurred_at)), s(&self.operation));
        if !self.card_id.is_empty() {
            out.push_str(&format!(",\"card_id\":{}", s(&self.card_id)));
        }
        if !self.game.is_empty() {
            out.push_str(&format!(",\"game\":{}", s(&self.game)));
        }
        out.push_str(&format!(",\"attempts\":{},\"error\":{}}}", self.attempts, s(&self.error)));
        out
    }
}

/// time.Time MarshalJSON (RFC3339Nano, trailing zeros trimmed, Z for UTC).
pub fn go_time(t: &chrono::DateTime<chrono::Utc>) -> String {
    let base = t.format("%Y-%m-%dT%H:%M:%S").to_string();
    let nanos = t.timestamp_subsec_nanos();
    if nanos == 0 {
        return format!("{base}Z");
    }
    let frac = format!("{nanos:09}");
    format!("{base}.{}Z", frac.trim_end_matches('0'))
}

/// Go: worker.FileFailureSink.
pub struct FileFailureSink {
    path: PathBuf,
    mu: Mutex<()>,
}

impl FileFailureSink {
    pub fn new(path: &str) -> Result<FileFailureSink> {
        let path = super::image::clean(path.trim());
        if path == "." || path.is_empty() {
            return Err(Error::new("worker: failure sink path is empty"));
        }
        Ok(FileFailureSink { path: path.into(), mu: Mutex::new(()) })
    }

    pub fn store_failure(&self, ctx: &Ctx, record: &FailureRecord) -> Result<()> {
        ctx.check()?;
        let _g = self.mu.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(dir) = self.path.parent()
            && !dir.as_os_str().is_empty()
        {
            let mut b = std::fs::DirBuilder::new();
            b.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                b.mode(0o750);
            }
            b.create(dir).map_err(|e| Error::new(format!("creating worker failure directory: {e}")))?;
        }
        let mut opts = std::fs::OpenOptions::new();
        opts.append(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&self.path).map_err(|e| Error::new(format!("opening worker failure sink: {e}")))?;
        writeln!(file, "{}", record.to_go_json()).map_err(|e| Error::new(format!("encoding worker failure: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failure_sink_appends_go_jsonl() {
        assert_eq!(FileFailureSink::new("  ").err().unwrap().msg, "worker: failure sink path is empty");
        let dir = std::env::temp_dir().join(format!("rcard-sink-{}", rand::random::<u32>()));
        let path = dir.join("sub/failures.jsonl");
        let sink = FileFailureSink::new(&path.to_string_lossy()).unwrap();
        let t = chrono::DateTime::parse_from_rfc3339("2026-12-19T10:00:00.5Z").unwrap().with_timezone(&chrono::Utc);
        let r = FailureRecord { occurred_at: t, operation: "price".into(), card_id: String::new(), game: "magic".into(), attempts: 2, error: "x<y".into() };
        sink.store_failure(&Ctx::background(), &r).unwrap();
        sink.store_failure(&Ctx::background(), &r).unwrap();
        let line = r#"{"occurred_at":"2026-12-19T10:00:00.5Z","operation":"price","game":"magic","attempts":2,"error":"x\u003cy"}"#;
        assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("{line}\n{line}\n"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn lease_key_prefix_is_go_identical() {
        assert_eq!(DATA_SYNC_LEASE_PREFIX.as_bytes(), b"rcard:data-sync:");
    }
}
