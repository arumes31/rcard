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

//! internal/worker/policy.go: rate limiter, retry delays, the per-provider
//! circuit, the advisory cycle lease and the JSONL failure sink.
use sqlx::{PgPool, pool::PoolConnection, postgres::Postgres};
use std::{
    io::Write,
    sync::Mutex,
    time::{Duration, Instant},
};

/// golang.org/x/time/rate.Limiter with Wait: a token bucket whose reservations
/// may run the balance negative, so concurrent waiters queue up in order.
pub struct Limiter {
    rate: f64,
    burst: f64,
    state: Mutex<(f64, Instant)>,
}

impl Limiter {
    /// newRequestLimiter: a non-positive rate means unlimited.
    pub fn new(rate: f64, burst: i64) -> Self {
        let burst = burst.max(1) as f64;
        Limiter { rate, burst, state: Mutex::new((burst, Instant::now())) }
    }

    pub async fn wait(&self) {
        if !self.rate.is_finite() || self.rate <= 0.0 {
            return;
        }
        let delay = {
            let mut s = self.state.lock().unwrap();
            let now = Instant::now();
            s.0 = (s.0 + now.duration_since(s.1).as_secs_f64() * self.rate).min(self.burst);
            s.1 = now;
            s.0 -= 1.0;
            if s.0 < 0.0 {
                let secs = -s.0 / self.rate;
                if secs.is_finite() { Duration::try_from_secs_f64(secs).unwrap_or(Duration::from_secs(3600)) } else { Duration::ZERO }
            } else {
                Duration::ZERO
            }
        };
        if !delay.is_zero() {
            const CHUNK: Duration = Duration::from_secs(3600);
            let mut left = delay;
            while !left.is_zero() {
                let step = left.min(CHUNK);
                tokio::time::sleep(step).await;
                left -= step;
            }
        }
    }
}

/// retryDelay: base * 2^attempt (capped at 2^10) plus up to a quarter of jitter.
pub fn retry_delay(base: Duration, attempt: u32) -> Duration {
    if base.is_zero() {
        return Duration::ZERO;
    }
    let delay = base * (1u32 << attempt.min(10));
    let jitter = (delay / 4).max(Duration::from_millis(1));
    delay + Duration::from_nanos(rand::random_range(0..jitter.as_nanos() as u64))
}

/// retryablePostgresError: 40P01 deadlock, 40001 serialization failure, 55P03 lock not available.
pub fn retryable_code(code: &str) -> bool {
    matches!(code, "40P01" | "40001" | "55P03")
}

pub fn retryable(err: &sqlx::Error) -> bool {
    match err {
        sqlx::Error::Database(db) => db.code().is_some_and(|c| retryable_code(&c)),
        _ => false,
    }
}

/// providerCircuit.
#[derive(Default, Clone)]
pub struct Circuit {
    pub failures: i64,
    pub open_until: Option<Instant>,
}

/// PostgresAdvisoryLease: the lock lives on one dedicated connection. The
/// connection is closed when the lease is dropped, so a cancelled cycle cannot
/// return a connection that still holds the lock to the pool.
pub struct Lease {
    conn: PoolConnection<Postgres>,
    key: String,
}

pub async fn acquire(db: &PgPool, key: &str) -> Result<Option<Lease>, String> {
    let mut conn = db.acquire().await.map_err(|e| format!("acquiring worker lease connection: {e}"))?;
    conn.close_on_drop();
    let acquired: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock(hashtext($1))").bind(key).fetch_one(&mut *conn).await.map_err(|e| format!("acquiring worker lease: {e}"))?;
    if !acquired {
        return Ok(None);
    }
    Ok(Some(Lease { conn, key: key.to_string() }))
}

impl Lease {
    pub async fn release(mut self) -> Result<(), String> {
        let released: bool = sqlx::query_scalar("SELECT pg_advisory_unlock(hashtext($1))").bind(&self.key).fetch_one(&mut *self.conn).await.map_err(|e| format!("releasing worker lease: {e}"))?;
        if !released {
            return Err("worker: advisory lease was not held".into());
        }
        Ok(())
    }
}

/// FailureRecord.
pub struct FailureRecord {
    pub occurred_at: chrono::DateTime<chrono::Utc>,
    pub operation: String,
    pub card_id: String,
    pub game: String,
    pub attempts: i64,
    pub error: String,
}

/// time.Time's JSON form: RFC 3339 with the fraction's trailing zeros trimmed.
fn go_time(t: &chrono::DateTime<chrono::Utc>) -> String {
    let frac = format!("{:09}", t.timestamp_subsec_nanos());
    let frac = frac.trim_end_matches('0');
    let dot = if frac.is_empty() { String::new() } else { format!(".{frac}") };
    format!("{}{dot}Z", t.format("%Y-%m-%dT%H:%M:%S"))
}

impl FailureRecord {
    /// encoding/json of the Go struct (field order, omitempty, trailing newline).
    pub fn to_json_line(&self) -> String {
        use crate::prices::go_json_str as s;
        let mut out = format!("{{\"occurred_at\":{},\"operation\":{}", s(&go_time(&self.occurred_at)), s(&self.operation));
        if !self.card_id.is_empty() {
            out += &format!(",\"card_id\":{}", s(&self.card_id));
        }
        if !self.game.is_empty() {
            out += &format!(",\"game\":{}", s(&self.game));
        }
        out += &format!(",\"attempts\":{},\"error\":{}}}\n", self.attempts, s(&self.error));
        out
    }
}

/// FileFailureSink.
pub struct FailureSink {
    path: std::path::PathBuf,
    lock: Mutex<()>,
}

impl FailureSink {
    pub fn new(path: &str) -> Result<Self, String> {
        let p = path.trim();
        if p.is_empty() || p == "." {
            return Err("worker: failure sink path is empty".into());
        }
        Ok(FailureSink { path: p.into(), lock: Mutex::new(()) })
    }

    pub fn store(&self, record: &FailureRecord) -> Result<(), String> {
        let _g = self.lock.lock().unwrap();
        if let Some(dir) = self.path.parent().filter(|d| !d.as_os_str().is_empty()) {
            let mut b = std::fs::DirBuilder::new();
            b.recursive(true);
            #[cfg(unix)]
            std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o750);
            b.create(dir).map_err(|e| format!("creating worker failure directory: {e}"))?;
        }
        const MAX_FAILURE_LOG_BYTES: u64 = 10 * 1024 * 1024;
        if std::fs::metadata(&self.path).is_ok_and(|m| m.len() >= MAX_FAILURE_LOG_BYTES) {
            let mut rotated = self.path.as_os_str().to_owned();
            rotated.push(".1");
            let _ = std::fs::rename(&self.path, rotated);
        }
        let mut o = std::fs::OpenOptions::new();
        o.append(true).create(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        let mut f = o.open(&self.path).map_err(|e| format!("opening worker failure sink: {e}"))?;
        f.write_all(record.to_json_line().as_bytes()).map_err(|e| format!("encoding worker failure: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retryable_codes() {
        for c in ["40P01", "40001", "55P03"] {
            assert!(retryable_code(c));
        }
        assert!(!retryable_code("23505"));
        assert!(!retryable(&sqlx::Error::RowNotFound));
    }

    #[test]
    fn retry_delay_doubles_with_bounded_jitter() {
        assert_eq!(retry_delay(Duration::ZERO, 3), Duration::ZERO);
        let d = retry_delay(Duration::from_millis(100), 2);
        assert!(d >= Duration::from_millis(400) && d < Duration::from_millis(500), "{d:?}");
    }

    #[test]
    fn failure_record_matches_go_json() {
        let t = chrono::DateTime::parse_from_rfc3339("2026-12-19T10:00:00.120Z").unwrap().with_timezone(&chrono::Utc);
        let r = FailureRecord { occurred_at: t, operation: "price".into(), card_id: "c<1".into(), game: String::new(), attempts: 3, error: "boom".into() };
        assert_eq!(r.to_json_line(), "{\"occurred_at\":\"2026-12-19T10:00:00.12Z\",\"operation\":\"price\",\"card_id\":\"c\\u003c1\",\"attempts\":3,\"error\":\"boom\"}\n");
    }

    #[tokio::test]
    async fn limiter_spaces_requests() {
        let l = Limiter::new(20.0, 1);
        let start = Instant::now();
        for _ in 0..3 {
            l.wait().await;
        }
        assert!(start.elapsed() >= Duration::from_millis(90));
        let unlimited = Limiter::new(0.0, 1);
        unlimited.wait().await;
        let nan = Limiter::new(f64::NAN, 1);
        nan.wait().await;
    }

    #[test]
    fn failure_sink_rotates_at_size_limit() {
        let dir = std::env::temp_dir().join(format!("rcard-sink-rot-{}", rand::random::<u32>()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("failures.jsonl");
        let f = std::fs::File::create(&path).unwrap();
        f.set_len(10 * 1024 * 1024).unwrap();
        drop(f);
        let sink = FailureSink::new(path.to_str().unwrap()).unwrap();
        sink.store(&FailureRecord { occurred_at: chrono::Utc::now(), operation: "price".into(), card_id: "c1".into(), game: "pokemon".into(), attempts: 1, error: "err".into() }).unwrap();
        assert!(dir.join("failures.jsonl.1").exists());
        assert!(std::fs::metadata(&path).unwrap().len() < 1024);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
