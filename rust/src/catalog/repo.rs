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

//! Go: internal/catalog/postgres.go and image_repository.go (same SQL; `::uuid` casts added
//! where Go compared a uuid column with an untyped string parameter).
use super::sync::RUN_LEASE_TTL;
use super::*;
use sqlx::{PgPool, Postgres, Row, Transaction};
use std::time::Duration;

const CATALOG_UPSERT_ATTEMPTS: usize = 4;
const CATALOG_UPSERT_BACKOFF: Duration = Duration::from_millis(250);
const MAX_IMAGE_LEASE_BATCH: i64 = 1000;
const LEASE_SECONDS: f64 = RUN_LEASE_TTL.as_secs() as f64;

#[derive(Clone)]
pub struct PostgresRepository {
    db: PgPool,
}

/// lib/pq prints database errors as "pq: <message>"; keep that shape in stored errors.
pub fn db_err(prefix: &str, e: sqlx::Error) -> Error {
    let (msg, retryable) = match &e {
        sqlx::Error::Database(d) => {
            let code = d.code().map(|c| c.to_string()).unwrap_or_default();
            (format!("pq: {}", d.message()), matches!(code.as_str(), "40P01" | "40001" | "55P03"))
        }
        other => (other.to_string(), false),
    };
    let mut err = Error::new(format!("{prefix}: {msg}"));
    if retryable {
        err.kinds.push(Kind::LockConflict);
    }
    err
}

type Tx = Transaction<'static, Postgres>;

async fn rollback(tx: Tx, cause: Error) -> Error {
    match tx.rollback().await {
        Ok(()) => cause,
        Err(e) => cause.join(db_err("catalog: rolling back transaction", e)),
    }
}

/// Go's (Time).date as lib/pq writes it into a DATE column: the date in its own offset.
fn date(t: &Option<Time>) -> Option<chrono::NaiveDate> {
    t.map(|t| t.date_naive())
}

impl PostgresRepository {
    pub fn new(db: PgPool) -> PostgresRepository {
        PostgresRepository { db }
    }

    async fn begin(&self, ctx: &Ctx, what: &str) -> Result<Tx> {
        ctx.run(self.db.begin()).await?.map_err(|e| db_err(&format!("catalog: beginning {what}"), e))
    }

    pub async fn source_state(&self, ctx: &Ctx, source_id: &str) -> Result<SourceState> {
        let row = ctx
            .run(
                sqlx::query(
                    "SELECT COALESCE(cursor, ''), COALESCE(etag, ''), COALESCE(last_modified, ''),
		       COALESCE(upstream_version, ''), last_success_at, last_full_sync_at,
		       (SELECT MAX(started_at) FROM catalog_sync_runs
		        WHERE source_id = $1 AND mode = 'full'),
		       last_record_count, COALESCE(last_error, '')
		FROM catalog_source_state
		WHERE source_id = $1",
                )
                .bind(source_id)
                .fetch_optional(&self.db),
            )
            .await?
            .map_err(|e| db_err("catalog: loading source state", e))?;
        let Some(row) = row else {
            return Err(Error::sentinel(Kind::SourceNotFound, q(source_id)));
        };
        Ok(SourceState {
            source_id: source_id.into(),
            cursor: row.get(0),
            etag: row.get(1),
            last_modified: row.get(2),
            upstream_version: row.get(3),
            last_success_at: row.get(4),
            last_full_sync_at: row.get(5),
            last_full_attempt_at: row.get(6),
            last_record_count: row.get(7),
            last_error: row.get(8),
        })
    }

    async fn begin_run_impl(&self, ctx: &Ctx, source_id: &str, mode: SyncMode) -> Result<String> {
        if source_id.is_empty() {
            return Err(Error::new("catalog: source id is required"));
        }
        let mut tx = self.begin(ctx, "sync run transaction").await?;
        // The app worker and the catalog CLI may sync the same source; the short,
        // renewed lease lets only one of them run it.
        let res = ctx
            .run(
                sqlx::query(
                    "UPDATE catalog_source_state
		 SET last_attempt_at = NOW(), updated_at = NOW(),
		     lease_owner = NULL, lease_until = NOW() + $2 * INTERVAL '1 second'
		 WHERE source_id = $1 AND (lease_until IS NULL OR lease_until < NOW())",
                )
                .bind(source_id)
                .bind(LEASE_SECONDS)
                .execute(&mut *tx),
            )
            .await?;
        let rows = match res {
            Ok(r) => r.rows_affected(),
            Err(e) => return Err(rollback(tx, db_err("catalog: acquiring source lease", e)).await),
        };
        if rows == 0 {
            let exists = ctx
                .run(sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT 1 FROM catalog_source_state WHERE source_id = $1)").bind(source_id).fetch_one(&mut *tx))
                .await?;
            let cause = match exists {
                Err(e) => db_err("catalog: checking source state", e),
                Ok(true) => Error::sentinel(Kind::SourceBusy, q(source_id)),
                Ok(false) => Error::sentinel(Kind::SourceNotFound, q(source_id)),
            };
            return Err(rollback(tx, cause).await);
        }
        // The lease was free, so a run still marked running lost its process.
        if let Err(e) = ctx
            .run(
                sqlx::query(
                    "UPDATE catalog_sync_runs
		 SET status = 'failed', finished_at = NOW(), error = 'abandoned: the sync process stopped'
		 WHERE source_id = $1 AND status = 'running'",
                )
                .bind(source_id)
                .execute(&mut *tx),
            )
            .await?
        {
            return Err(rollback(tx, db_err("catalog: closing abandoned sync runs", e)).await);
        }
        let run = ctx
            .run(
                sqlx::query_scalar::<_, String>(
                    "WITH run AS (
		     INSERT INTO catalog_sync_runs (source_id, mode, status)
		     VALUES ($1, $2, 'running')
		     RETURNING id
		 ), lease AS (
		     UPDATE catalog_source_state
		     SET lease_owner = (SELECT id::text FROM run)
		     WHERE source_id = $1
		 )
		 SELECT id::text FROM run",
                )
                .bind(source_id)
                .bind(mode.as_str())
                .fetch_one(&mut *tx),
            )
            .await?;
        let run_id = match run {
            Ok(id) => id,
            Err(e) => return Err(rollback(tx, db_err("catalog: inserting sync run", e)).await),
        };
        ctx.run(tx.commit()).await?.map_err(|e| db_err("catalog: committing sync run", e))?;
        Ok(run_id)
    }

    /// Extends the source lease held by run_id; LeaseLost when another process took it over.
    pub async fn renew(&self, ctx: &Ctx, run_id: &str) -> Result<()> {
        let res = ctx
            .run(
                sqlx::query(
                    "UPDATE catalog_source_state
		 SET lease_until = NOW() + $2 * INTERVAL '1 second'
		 WHERE lease_owner = $1",
                )
                .bind(run_id)
                .bind(LEASE_SECONDS)
                .execute(&self.db),
            )
            .await?
            .map_err(|e| db_err("catalog: renewing source lease", e))?;
        if res.rows_affected() == 0 {
            return Err(Error::sentinel(Kind::LeaseLost, format!("run {}", q(run_id))));
        }
        Ok(())
    }

    async fn upsert_batch_impl(&self, ctx: &Ctx, batch: &Batch<'_>) -> Result<ChangeCounts> {
        validate_batch(batch)?;
        if batch.records.is_empty() {
            return Ok(ChangeCounts::default());
        }
        let mut attempt = 0;
        loop {
            match self.upsert_batch_once(ctx, batch).await {
                Ok(c) => return Ok(c),
                Err(e) if !e.is(Kind::LockConflict) || attempt == CATALOG_UPSERT_ATTEMPTS => return Err(e),
                Err(e) => {
                    crate::log::warn(
                        "Catalog: retrying batch after a lock conflict",
                        &[("source", batch.source_id), ("game", batch.game.map_or("", |g| g.as_str())), ("attempt", &(attempt + 1).to_string()), ("error", &e.msg)],
                    );
                    ctx.sleep(CATALOG_UPSERT_BACKOFF * (attempt as u32 + 1)).await?;
                }
            }
            attempt += 1;
        }
    }

    async fn upsert_batch_once(&self, ctx: &Ctx, batch: &Batch<'_>) -> Result<ChangeCounts> {
        let mut tx = self.begin(ctx, "batch transaction").await?;
        let mut counts = ChangeCounts::default();
        let out = async {
            verify_run(ctx, &mut tx, batch).await?;
            for record in batch.records {
                let (card_id, inserted) = upsert_card(ctx, &mut tx, batch, record).await?;
                if inserted {
                    counts.cards_inserted += 1;
                } else {
                    counts.cards_updated += 1;
                }
                let (image_ids, ic) = upsert_images(ctx, &mut tx, &card_id, &record.images).await?;
                counts.images_inserted += ic.images_inserted;
                counts.images_updated += ic.images_updated;
                let pc = upsert_printings(ctx, &mut tx, batch, &card_id, record, &image_ids).await?;
                counts.printings_inserted += pc.printings_inserted;
                counts.printings_updated += pc.printings_updated;
            }
            Ok::<(), Error>(())
        }
        .await;
        if let Err(e) = out {
            return Err(rollback(tx, e).await);
        }
        ctx.run(tx.commit()).await?.map_err(|e| db_err("catalog: committing batch", e))?;
        Ok(counts)
    }

    async fn complete_run_impl(&self, ctx: &Ctx, run_id: &str, completion: &Completion) -> Result<ChangeCounts> {
        let mut counts = completion.changes;
        if run_id.is_empty() {
            return Err(Error::new("catalog: run id is required"));
        }
        let mut tx = self.begin(ctx, "completion transaction").await?;
        let out = async {
            let (source_id, mode, previous) = lock_source_and_run(ctx, &mut tx, run_id).await?;
            let fetch = &completion.fetch;
            let mut complete = fetch.complete_snapshot;
            if complete && !fetch.not_modified {
                complete = !shrunk_snapshot(fetch.count, previous);
                if !complete {
                    crate::log::warn(
                        "Catalog: snapshot shrank by more than half, treating it as partial (no deactivation)",
                        &[("source", &source_id), ("mode", mode.as_str()), ("records", &fetch.count.to_string()), ("previous_records", &previous.to_string())],
                    );
                }
            }
            if mode == SyncMode::Full && complete && !fetch.not_modified {
                counts.cards_deactivated += deactivate(ctx, &mut tx, "cards", &source_id, run_id).await?;
                counts.printings_deactivated += deactivate(ctx, &mut tx, "catalog_printings", &source_id, run_id).await?;
            }
            let status = if fetch.not_modified { "not_modified" } else { "succeeded" };
            ctx.run(
                sqlx::query(
                    "UPDATE catalog_sync_runs
		 SET status = $2, finished_at = NOW(), upstream_version = $3,
		     fetched_count = $4, inserted_count = $5, updated_count = $6,
		     deactivated_count = $7, image_count = $8, error = NULL
		 WHERE id = $1::uuid",
                )
                .bind(run_id)
                .bind(status)
                .bind(&fetch.upstream_version)
                .bind(fetch.count)
                .bind(counts.cards_inserted + counts.printings_inserted)
                .bind(counts.cards_updated + counts.printings_updated)
                .bind(counts.cards_deactivated + counts.printings_deactivated)
                .bind(counts.images_inserted + counts.images_updated)
                .execute(&mut *tx),
            )
            .await?
            .map_err(|e| db_err("catalog: completing sync run", e))?;
            ctx.run(
                sqlx::query(
                    "UPDATE catalog_source_state
		 SET cursor = $2,
		     etag = CASE WHEN $9 OR $7 THEN $3 ELSE NULL END,
		     last_modified = CASE WHEN $9 OR $7 THEN $4 ELSE NULL END,
		     upstream_version = CASE WHEN $7 THEN COALESCE(NULLIF($5, ''), upstream_version) ELSE $5 END,
		     last_success_at = NOW(),
		     last_full_sync_at = CASE
		         WHEN $6 = 'full' AND NOT $7 AND $9 THEN NOW()
		         ELSE last_full_sync_at
		     END,
		     last_record_count = CASE WHEN NOT $7 AND $9 THEN $8 ELSE last_record_count END,
		     last_error = NULL, consecutive_failures = 0,
		     lease_owner = CASE WHEN lease_owner = $10 THEN NULL ELSE lease_owner END,
		     lease_until = CASE WHEN lease_owner = $10 THEN NULL ELSE lease_until END,
		     updated_at = NOW()
		 WHERE source_id = $1",
                )
                .bind(&source_id)
                .bind(&fetch.cursor)
                .bind(&fetch.etag)
                .bind(&fetch.last_modified)
                .bind(&fetch.upstream_version)
                .bind(mode.as_str())
                .bind(fetch.not_modified)
                .bind(fetch.count)
                .bind(complete)
                .bind(run_id)
                .execute(&mut *tx),
            )
            .await?
            .map_err(|e| db_err("catalog: updating successful source state", e))?;
            Ok::<(), Error>(())
        }
        .await;
        if let Err(e) = out {
            return Err(rollback(tx, e).await);
        }
        ctx.run(tx.commit()).await?.map_err(|e| db_err("catalog: committing sync completion", e))?;
        Ok(counts)
    }

    async fn fail_run_impl(&self, ctx: &Ctx, run_id: &str, cause: &Error) -> Result<()> {
        if run_id.is_empty() {
            return Err(Error::new("catalog: run id is required"));
        }
        let mut tx = self.begin(ctx, "failure transaction").await?;
        let out = async {
            let (source_id, _, _) = lock_source_and_run(ctx, &mut tx, run_id).await?;
            ctx.run(
                sqlx::query(
                    "UPDATE catalog_sync_runs
		 SET status = 'failed', finished_at = NOW(), error = $2
		 WHERE id = $1::uuid",
                )
                .bind(run_id)
                .bind(&cause.msg)
                .execute(&mut *tx),
            )
            .await?
            .map_err(|e| db_err("catalog: failing sync run", e))?;
            ctx.run(
                sqlx::query(
                    "UPDATE catalog_source_state
		 SET last_error = $2, consecutive_failures = consecutive_failures + 1,
		     lease_owner = CASE WHEN lease_owner = $3 THEN NULL ELSE lease_owner END,
		     lease_until = CASE WHEN lease_owner = $3 THEN NULL ELSE lease_until END,
		     updated_at = NOW()
		 WHERE source_id = $1",
                )
                .bind(&source_id)
                .bind(&cause.msg)
                .bind(run_id)
                .execute(&mut *tx),
            )
            .await?
            .map_err(|e| db_err("catalog: updating failed source state", e))?;
            Ok::<(), Error>(())
        }
        .await;
        if let Err(e) = out {
            return Err(rollback(tx, e).await);
        }
        ctx.run(tx.commit()).await?.map_err(|e| db_err("catalog: committing sync failure", e))?;
        Ok(())
    }

    // ---- images ----

    #[allow(dead_code)] // used by bin/catalog
    pub async fn lease_image_jobs_for_card(&self, ctx: &Ctx, owner: &str, card_id: &str, limit: i64, lease: Duration) -> Result<Vec<ImageJob>> {
        let card_id = card_id.trim();
        if card_id.is_empty() {
            return Err(Error::new("catalog: card id is required for a targeted image lease"));
        }
        self.lease_jobs(ctx, owner, card_id, limit, lease).await
    }

    async fn lease_jobs(&self, ctx: &Ctx, owner: &str, card_id: &str, limit: i64, lease: Duration) -> Result<Vec<ImageJob>> {
        let owner = owner.trim();
        if owner.is_empty() {
            return Err(Error::new("catalog: image lease owner is required"));
        }
        if limit <= 0 || limit > MAX_IMAGE_LEASE_BATCH {
            return Err(Error::new(format!("catalog: image lease limit must be between 1 and {MAX_IMAGE_LEASE_BATCH}")));
        }
        if lease.is_zero() {
            return Err(Error::new("catalog: image lease duration must be positive"));
        }
        let lease_seconds = lease.as_secs_f64().ceil() as i64;
        let mut tx = self.begin(ctx, "image lease transaction").await?;
        let rows = ctx
            .run(
                sqlx::query(
                    "WITH candidates AS (
		     SELECT image.id
		     FROM card_images AS image
		     JOIN cards AS card ON card.id = image.card_id
		     JOIN catalog_sources AS source ON source.id = card.source_id
		     WHERE card.catalog_active = TRUE
		       AND source.enabled = TRUE
		       AND ($4 = '' OR image.card_id = $4)
		       AND (
		         image.status = 'pending'
		         OR (image.status = 'failed' AND image.next_attempt_at <= NOW())
		         OR (image.status = 'processing' AND image.lease_until < NOW())
		       )
		     ORDER BY COALESCE(image.next_attempt_at, image.first_seen_at), image.id
		     FOR UPDATE OF image SKIP LOCKED
		     LIMIT $1
		 )
		 UPDATE card_images AS image
		 SET status = 'processing', attempts = image.attempts + 1,
		     lease_owner = $2, lease_until = NOW() + ($3 * INTERVAL '1 second'),
		     next_attempt_at = NULL, last_error = NULL
		 FROM candidates, cards AS card
		 WHERE image.id = candidates.id AND card.id = image.card_id
		 RETURNING image.id, image.card_id, card.source_id, image.remote_url, image.attempts",
                )
                .bind(limit)
                .bind(owner)
                .bind(lease_seconds as f64)
                .bind(card_id)
                .fetch_all(&mut *tx),
            )
            .await?;
        let rows = match rows {
            Ok(r) => r,
            Err(e) => return Err(rollback(tx, db_err("catalog: leasing image jobs", e)).await),
        };
        let mut jobs = Vec::with_capacity(rows.len());
        for row in rows {
            jobs.push(ImageJob { id: row.get(0), card_id: row.get(1), source_id: row.get(2), remote_url: row.get(3), attempts: row.get(4) });
        }
        ctx.run(tx.commit()).await?.map_err(|e| db_err("catalog: committing image leases", e))?;
        Ok(jobs)
    }

    pub async fn image_progress(&self, ctx: &Ctx) -> Result<ImageProgress> {
        let row = ctx
            .run(
                sqlx::query(
                    "WITH eligible_images AS MATERIALIZED (
			SELECT image.id, image.status, image.next_attempt_at
			FROM card_images AS image
			JOIN cards AS card ON card.id = image.card_id
			JOIN catalog_sources AS source ON source.id = card.source_id
			WHERE card.catalog_active = TRUE
			  AND source.enabled = TRUE
		), image_counts AS (
			SELECT COUNT(*) AS total,
			       COUNT(*) FILTER (WHERE status = 'ready') AS ready,
			       COUNT(*) FILTER (WHERE status = 'pending') AS pending,
			       COUNT(*) FILTER (WHERE status = 'processing') AS processing,
			       COUNT(*) FILTER (WHERE status = 'failed' AND next_attempt_at IS NOT NULL) AS retryable,
			       COUNT(*) FILTER (WHERE status = 'failed' AND next_attempt_at IS NULL) AS failed,
			       COUNT(*) FILTER (WHERE status = 'unavailable') AS unavailable
			FROM eligible_images
		)
		SELECT image_counts.total, image_counts.ready, image_counts.pending,
		       image_counts.processing, image_counts.retryable, image_counts.failed,
		       image_counts.unavailable,
		       (SELECT COUNT(*)
		        FROM card_fingerprints AS fingerprint
		        JOIN eligible_images AS image ON image.id = fingerprint.image_id
		        WHERE fingerprint.algorithm = $1 AND fingerprint.algorithm_version = $2)
		FROM image_counts",
                )
                .bind(FINGERPRINT_ALGORITHM)
                .bind(FINGERPRINT_ALGORITHM_VERSION)
                .fetch_one(&self.db),
            )
            .await?
            .map_err(|e| db_err("catalog: loading image fingerprint progress", e))?;
        Ok(ImageProgress {
            total: row.get(0),
            ready: row.get(1),
            pending: row.get(2),
            processing: row.get(3),
            retryable: row.get(4),
            failed: row.get(5),
            unavailable: row.get(6),
            fingerprints: row.get(7),
        })
    }

    async fn mark_ready_impl(&self, ctx: &Ctx, ready: &ReadyImage) -> Result<()> {
        validate_ready_image(ready)?;
        let mut attempt = 0;
        loop {
            match self.mark_ready_once(ctx, ready).await {
                Ok(()) => return Ok(()),
                Err(e) if !e.is(Kind::LockConflict) || attempt == CATALOG_UPSERT_ATTEMPTS => return Err(e),
                Err(e) => {
                    crate::log::warn(
                        "Catalog: retrying mark_ready after a lock conflict",
                        &[("image_id", &ready.image_id.to_string()), ("attempt", &(attempt + 1).to_string()), ("error", &e.msg)],
                    );
                    ctx.sleep(CATALOG_UPSERT_BACKOFF * (attempt as u32 + 1)).await?;
                }
            }
            attempt += 1;
        }
    }

    async fn mark_ready_once(&self, ctx: &Ctx, ready: &ReadyImage) -> Result<()> {
        let mut tx = self.begin(ctx, "ready image transaction").await?;
        let out = async {
            let card_id = lock_image_lease(ctx, &mut tx, ready.image_id, &ready.lease_owner).await?;
            ctx.run(
                sqlx::query(
                    "UPDATE card_images
		 SET local_path = $2, content_sha256 = $3, remote_etag = NULLIF($4, ''),
		     remote_last_modified = NULLIF($5, ''), mime_type = $6, width = $7,
		     height = $8, byte_size = $9, status = 'ready', next_attempt_at = NULL,
		     lease_owner = NULL, lease_until = NULL, last_error = NULL, downloaded_at = NOW()
		 WHERE id = $1",
                )
                .bind(ready.image_id)
                .bind(&ready.local_path)
                .bind(&ready.content_sha256)
                .bind(&ready.remote_etag)
                .bind(&ready.remote_last_modified)
                .bind(&ready.mime_type)
                .bind(ready.width)
                .bind(ready.height)
                .bind(ready.byte_size)
                .execute(&mut *tx),
            )
            .await?
            .map_err(|e| db_err("catalog: marking image ready", e))?;
            let mut fingerprints = ready.fingerprints.clone();
            if fingerprints.is_empty() {
                fingerprints.push(ImageFingerprint { algorithm: FINGERPRINT_ALGORITHM.into(), algorithm_version: FINGERPRINT_ALGORITHM_VERSION, transform: FINGERPRINT_TRANSFORM.into(), hash: ready.phash });
            }
            for f in &fingerprints {
                ctx.run(
                    sqlx::query(
                        "INSERT INTO card_fingerprints (image_id, algorithm, algorithm_version, transform, hash)
			 VALUES ($1, $2, $3, $4, $5)
			 ON CONFLICT (image_id, algorithm, algorithm_version, transform)
			 DO UPDATE SET hash = EXCLUDED.hash, created_at = NOW()",
                    )
                    .bind(ready.image_id)
                    .bind(&f.algorithm)
                    .bind(f.algorithm_version)
                    .bind(&f.transform)
                    .bind(f.hash)
                    .execute(&mut *tx),
                )
                .await?
                .map_err(|e| db_err(&format!("catalog: storing image fingerprint {}", q(&f.transform)), e))?;
            }
            ctx.run(sqlx::query("UPDATE cards SET phash = $2 WHERE id = $1 AND phash IS NULL").bind(&card_id).bind(ready.phash).execute(&mut *tx))
                .await?
                .map_err(|e| db_err("catalog: storing legacy card fingerprint", e))?;
            Ok::<(), Error>(())
        }
        .await;
        if let Err(e) = out {
            return Err(rollback(tx, e).await);
        }
        ctx.run(tx.commit()).await?.map_err(|e| db_err("catalog: committing ready image", e))?;
        Ok(())
    }

    async fn mark_failed_impl(&self, ctx: &Ctx, failure: &ImageFailure) -> Result<()> {
        validate_image_failure(failure)?;
        let status = if failure.kind == ImageFailureKind::Unavailable { "unavailable" } else { "failed" };
        let mut message = failure.cause.msg.clone();
        const MAX_ERROR_LENGTH: usize = 4000;
        if message.len() > MAX_ERROR_LENGTH {
            // Go slices bytes; a cut inside a UTF-8 sequence is stored as Postgres rejects it,
            // so back off to the previous character boundary.
            let mut end = MAX_ERROR_LENGTH;
            while !message.is_char_boundary(end) {
                end -= 1;
            }
            message.truncate(end);
        }
        let res = ctx
            .run(
                sqlx::query(
                    "UPDATE card_images
		 SET status = $3, next_attempt_at = $4, lease_owner = NULL,
		     lease_until = NULL, last_error = $5
		 WHERE id = $1 AND status = 'processing' AND lease_owner = $2
		   AND lease_until > NOW()",
                )
                .bind(failure.image_id)
                .bind(&failure.lease_owner)
                .bind(status)
                .bind(failure.retry_at)
                .bind(&message)
                .execute(&self.db),
            )
            .await?
            .map_err(|e| db_err("catalog: marking image failed", e))?;
        if res.rows_affected() == 0 {
            return Err(Error::sentinel(Kind::ImageLeaseLost, format!("image {}", failure.image_id)));
        }
        Ok(())
    }
}

impl Repository for PostgresRepository {
    fn begin_run<'a>(&'a self, ctx: &'a Ctx, source_id: &'a str, mode: SyncMode) -> BoxFut<'a, Result<String>> {
        Box::pin(self.begin_run_impl(ctx, source_id, mode))
    }
    fn upsert_batch<'a>(&'a self, ctx: &'a Ctx, batch: Batch<'a>) -> BoxFut<'a, Result<ChangeCounts>> {
        Box::pin(async move { self.upsert_batch_impl(ctx, &batch).await })
    }
    fn complete_run<'a>(&'a self, ctx: &'a Ctx, run_id: &'a str, completion: &'a Completion) -> BoxFut<'a, Result<ChangeCounts>> {
        Box::pin(self.complete_run_impl(ctx, run_id, completion))
    }
    fn fail_run<'a>(&'a self, ctx: &'a Ctx, run_id: &'a str, cause: &'a Error) -> BoxFut<'a, Result<()>> {
        Box::pin(self.fail_run_impl(ctx, run_id, cause))
    }
    fn renew_lease<'a>(&'a self, ctx: &'a Ctx, run_id: &'a str) -> Option<BoxFut<'a, Result<()>>> {
        Some(Box::pin(self.renew(ctx, run_id)))
    }
}

impl ImageQueue for PostgresRepository {
    fn lease_image_jobs<'a>(&'a self, ctx: &'a Ctx, owner: &'a str, limit: i64, lease: Duration) -> BoxFut<'a, Result<Vec<ImageJob>>> {
        Box::pin(self.lease_jobs(ctx, owner, "", limit, lease))
    }
    fn mark_image_ready<'a>(&'a self, ctx: &'a Ctx, ready: ReadyImage) -> BoxFut<'a, Result<()>> {
        Box::pin(async move { self.mark_ready_impl(ctx, &ready).await })
    }
    fn mark_image_failed<'a>(&'a self, ctx: &'a Ctx, failure: ImageFailure) -> BoxFut<'a, Result<()>> {
        Box::pin(async move { self.mark_failed_impl(ctx, &failure).await })
    }
}

fn validate_batch(batch: &Batch<'_>) -> Result<()> {
    if batch.run_id.is_empty() {
        return Err(Error::new("catalog: run id is required"));
    }
    if batch.source_id.is_empty() {
        return Err(Error::new("catalog: source id is required"));
    }
    if batch.game.is_none() {
        return Err(Error::new("catalog: invalid game \"\""));
    }
    for r in batch.records {
        r.validate()?;
    }
    Ok(())
}

async fn verify_run(ctx: &Ctx, tx: &mut Tx, batch: &Batch<'_>) -> Result<()> {
    let row = ctx
        .run(
            sqlx::query(
                "SELECT run.source_id, source.game
		 FROM catalog_sync_runs AS run
		 JOIN catalog_sources AS source ON source.id = run.source_id
		 WHERE run.id = $1::uuid AND run.status = 'running'
		 FOR UPDATE OF run",
            )
            .bind(batch.run_id)
            .fetch_optional(&mut **tx),
        )
        .await?
        .map_err(|e| db_err("catalog: loading sync run source", e))?;
    let Some(row) = row else {
        return Err(Error::sentinel(Kind::RunNotRunning, q(batch.run_id)));
    };
    let (source_id, game): (String, String) = (row.get(0), row.get(1));
    if source_id != batch.source_id {
        return Err(Error::new(format!("catalog: run source {} does not match batch source {}", q(&source_id), q(batch.source_id))));
    }
    let batch_game = batch.game.map_or("", |g| g.as_str());
    if game != batch_game {
        return Err(Error::new(format!("catalog: source game {} does not match batch game {}", q(&game), q(batch_game))));
    }
    Ok(())
}

/// Locks the source state row before the run row (the order BeginRun uses).
async fn lock_source_and_run(ctx: &Ctx, tx: &mut Tx, run_id: &str) -> Result<(String, SyncMode, i64)> {
    let row = ctx
        .run(
            sqlx::query(
                "SELECT source_id, last_record_count
		 FROM catalog_source_state
		 WHERE source_id = (SELECT source_id FROM catalog_sync_runs WHERE id = $1::uuid)
		 FOR UPDATE",
            )
            .bind(run_id)
            .fetch_optional(&mut **tx),
        )
        .await?
        .map_err(|e| db_err("catalog: locking source state", e))?;
    let Some(row) = row else {
        return Err(Error::sentinel(Kind::RunNotRunning, q(run_id)));
    };
    let (state_source, previous): (String, i64) = (row.get(0), row.get(1));
    let run = ctx
        .run(
            sqlx::query(
                "SELECT source_id, mode
		 FROM catalog_sync_runs
		 WHERE id = $1::uuid AND status = 'running'
		 FOR UPDATE",
            )
            .bind(run_id)
            .fetch_optional(&mut **tx),
        )
        .await?
        .map_err(|e| db_err("catalog: locking sync run", e))?;
    let Some(run) = run else {
        return Err(Error::sentinel(Kind::RunNotRunning, q(run_id)));
    };
    let (source_id, mode): (String, String) = (run.get(0), run.get(1));
    if source_id != state_source {
        return Err(Error::new(format!("catalog: run {} changed source", q(run_id))));
    }
    // The CHECK constraint only allows 'full' and 'incremental'.
    let mode = SyncMode::parse(&mode).unwrap_or(SyncMode::Incremental);
    Ok((source_id, mode, previous))
}

async fn deactivate(ctx: &Ctx, tx: &mut Tx, table: &str, source_id: &str, run_id: &str) -> Result<i64> {
    let (what, count_what) = if table == "cards" { ("cards", "card") } else { ("printings", "printing") };
    let _ = count_what;
    let sql = format!(
        "UPDATE {table}
		 SET catalog_active = FALSE
		 WHERE source_id = $1 AND catalog_active = TRUE
		   AND last_seen_run_id IS DISTINCT FROM $2::uuid"
    );
    let res = ctx
        .run(sqlx::query(&sql).bind(source_id).bind(run_id).execute(&mut **tx))
        .await?
        .map_err(|e| db_err(&format!("catalog: deactivating unseen {what}"), e))?;
    Ok(res.rows_affected() as i64)
}

/// A complete snapshot holding less than half of the previous one; a first sync never is.
pub fn shrunk_snapshot(count: i64, previous: i64) -> bool {
    previous > 0 && count * 2 < previous
}

fn metadata_string(m: &Option<serde_json::Value>) -> String {
    match m {
        None => "{}".into(),
        Some(v) => v.to_string(),
    }
}

async fn upsert_card(ctx: &Ctx, tx: &mut Tx, batch: &Batch<'_>, record: &CardRecord) -> Result<(String, bool)> {
    let card_id = card_id(batch.source_id, &record.source_card_id, &record.language).map_err(|e| e.wrap("catalog: creating card id"))?;
    let image_url = record.images.first().map(|i| i.url.as_str()).unwrap_or("");
    let inserted = ctx
        .run(
            sqlx::query_scalar::<_, bool>(
                "INSERT INTO cards (
		     id, name, set_name, image_url, price_usd, price_eur, variant,
		     language, game, rarity, source_id, source_card_id, set_code,
		     collector_number, source_updated_at, source_metadata,
		     catalog_active, first_seen_at, last_seen_at, last_seen_run_id
		 ) VALUES (
		     $1, $2, $3, NULLIF($4, ''), 0, 0, $5,
		     $6, $7, NULLIF($8, ''), $9, $10, NULLIF($11, ''),
		     NULLIF($12, ''), $13, $14::jsonb,
		     TRUE, NOW(), NOW(), $15::uuid
		 )
		 ON CONFLICT (id) DO UPDATE SET
		     name = EXCLUDED.name,
		     set_name = EXCLUDED.set_name,
		     image_url = COALESCE(EXCLUDED.image_url, cards.image_url),
		     variant = EXCLUDED.variant,
		     language = EXCLUDED.language,
		     game = EXCLUDED.game,
		     rarity = COALESCE(EXCLUDED.rarity, cards.rarity),
		     source_id = EXCLUDED.source_id,
		     source_card_id = EXCLUDED.source_card_id,
		     set_code = EXCLUDED.set_code,
		     collector_number = EXCLUDED.collector_number,
		     source_updated_at = EXCLUDED.source_updated_at,
		     source_metadata = EXCLUDED.source_metadata,
		     catalog_active = TRUE,
		     last_seen_at = NOW(),
		     last_seen_run_id = EXCLUDED.last_seen_run_id
		 RETURNING (xmax = 0)",
            )
            .bind(&card_id)
            .bind(&record.name)
            .bind(&record.set_name)
            .bind(image_url)
            .bind(default_variant(&record.variant))
            .bind(&record.language)
            .bind(batch.game.map_or("", |g| g.as_str()))
            .bind(&record.rarity)
            .bind(batch.source_id)
            .bind(&record.source_card_id)
            .bind(&record.set_code)
            .bind(&record.collector_number)
            .bind(record.source_updated_at)
            .bind(metadata_string(&record.metadata))
            .bind(batch.run_id)
            .fetch_one(&mut **tx),
        )
        .await?
        .map_err(|e| db_err(&format!("catalog: upserting card {}", q(&record.source_card_id)), e))?;
    Ok((card_id, inserted))
}

async fn upsert_images(ctx: &Ctx, tx: &mut Tx, card_id: &str, images: &[ImageRecord]) -> Result<(std::collections::HashMap<String, i64>, ChangeCounts)> {
    let mut ids = std::collections::HashMap::new();
    let mut counts = ChangeCounts::default();
    for image in images {
        let kind = default_string(&image.kind, "front");
        let row = ctx
            .run(
                sqlx::query(
                    "WITH old AS (
			     SELECT remote_url FROM card_images
			     WHERE card_id = $1 AND source_image_id = $2
			 ), up AS (
			     INSERT INTO card_images (
			         card_id, source_image_id, kind, remote_url, status,
			         first_seen_at, last_seen_at
			     ) VALUES ($1, $2, $3, $4, 'pending', NOW(), NOW())
			     ON CONFLICT (card_id, source_image_id) DO UPDATE SET
			         kind = EXCLUDED.kind,
			         remote_url = EXCLUDED.remote_url,
			         local_path = CASE
			             WHEN card_images.remote_url IS DISTINCT FROM EXCLUDED.remote_url THEN NULL
			             ELSE card_images.local_path
			         END,
			         content_sha256 = CASE
			             WHEN card_images.remote_url IS DISTINCT FROM EXCLUDED.remote_url THEN NULL
			             ELSE card_images.content_sha256
			         END,
			         remote_etag = CASE
			             WHEN card_images.remote_url IS DISTINCT FROM EXCLUDED.remote_url THEN NULL
			             ELSE card_images.remote_etag
			         END,
			         remote_last_modified = CASE
			             WHEN card_images.remote_url IS DISTINCT FROM EXCLUDED.remote_url THEN NULL
			             ELSE card_images.remote_last_modified
			         END,
			         mime_type = CASE
			             WHEN card_images.remote_url IS DISTINCT FROM EXCLUDED.remote_url THEN NULL
			             ELSE card_images.mime_type
			         END,
			         width = CASE
			             WHEN card_images.remote_url IS DISTINCT FROM EXCLUDED.remote_url THEN NULL
			             ELSE card_images.width
			         END,
			         height = CASE
			             WHEN card_images.remote_url IS DISTINCT FROM EXCLUDED.remote_url THEN NULL
			             ELSE card_images.height
			         END,
			         byte_size = CASE
			             WHEN card_images.remote_url IS DISTINCT FROM EXCLUDED.remote_url THEN NULL
			             ELSE card_images.byte_size
			         END,
			         status = CASE
			             WHEN card_images.remote_url IS DISTINCT FROM EXCLUDED.remote_url THEN 'pending'
			             ELSE card_images.status
			         END,
			         attempts = CASE
			             WHEN card_images.remote_url IS DISTINCT FROM EXCLUDED.remote_url THEN 0
			             ELSE card_images.attempts
			         END,
			         next_attempt_at = CASE
			             WHEN card_images.remote_url IS DISTINCT FROM EXCLUDED.remote_url THEN NULL
			             ELSE card_images.next_attempt_at
			         END,
			         lease_owner = CASE
			             WHEN card_images.remote_url IS DISTINCT FROM EXCLUDED.remote_url THEN NULL
			             ELSE card_images.lease_owner
			         END,
			         lease_until = CASE
			             WHEN card_images.remote_url IS DISTINCT FROM EXCLUDED.remote_url THEN NULL
			             ELSE card_images.lease_until
			         END,
			         last_error = CASE
			             WHEN card_images.remote_url IS DISTINCT FROM EXCLUDED.remote_url THEN NULL
			             ELSE card_images.last_error
			         END,
			         downloaded_at = CASE
			             WHEN card_images.remote_url IS DISTINCT FROM EXCLUDED.remote_url THEN NULL
			             ELSE card_images.downloaded_at
			         END,
			         last_seen_at = NOW()
			     RETURNING id, (xmax = 0) AS inserted, remote_url
			 )
			 SELECT up.id, up.inserted,
			        COALESCE((SELECT old.remote_url IS DISTINCT FROM up.remote_url FROM old), FALSE) AS url_changed
			 FROM up",
                )
                .bind(card_id)
                .bind(&image.source_image_id)
                .bind(kind)
                .bind(&image.url)
                .fetch_one(&mut **tx),
            )
            .await?
            .map_err(|e| db_err(&format!("catalog: upserting image {}", q(&image.source_image_id)), e))?;
        let (image_id, inserted, url_changed): (i64, bool, bool) = (row.get(0), row.get(1), row.get(2));
        ids.insert(image.source_image_id.clone(), image_id);
        // Only an image whose URL actually changed can hold stale fingerprints.
        if !inserted && url_changed {
            ctx.run(sqlx::query("DELETE FROM card_fingerprints WHERE image_id = $1").bind(image_id).execute(&mut **tx))
                .await?
                .map_err(|e| db_err(&format!("catalog: clearing stale fingerprints for image {}", q(&image.source_image_id)), e))?;
            ctx.run(
                sqlx::query(
                    "UPDATE cards SET phash = NULL
                     WHERE id = $1
                       AND NOT EXISTS (
                           SELECT 1 FROM card_images ci
                           JOIN card_fingerprints cf ON cf.image_id = ci.id
                           WHERE ci.card_id = $1 AND ci.id <> $2 AND ci.status = 'ready'
                       )",
                )
                .bind(card_id)
                .bind(image_id)
                .execute(&mut **tx),
            )
            .await?
            .map_err(|e| db_err(&format!("catalog: clearing stale card fingerprint for image {}", q(&image.source_image_id)), e))?;
        }
        if inserted {
            counts.images_inserted += 1;
        } else {
            counts.images_updated += 1;
        }
    }
    Ok((ids, counts))
}

async fn upsert_printings(ctx: &Ctx, tx: &mut Tx, batch: &Batch<'_>, card_id: &str, card: &CardRecord, image_ids: &std::collections::HashMap<String, i64>) -> Result<ChangeCounts> {
    let mut counts = ChangeCounts::default();
    for printing in &card.printings {
        let language = default_string(&printing.language, &card.language);
        let variant = default_variant(&printing.variant);
        let pid = printing_id(batch.source_id, &printing.source_printing_id, language, variant).map_err(|e| e.wrap("catalog: creating printing id"))?;
        let inserted = ctx
            .run(
                sqlx::query_scalar::<_, bool>(
                    "INSERT INTO catalog_printings (
			     id, card_id, source_id, source_printing_id, set_code, set_name,
			     collector_number, rarity, language, variant, released_at,
			     source_metadata, catalog_active, first_seen_at, last_seen_at,
			     last_seen_run_id
			 ) VALUES (
			     $1, $2, $3, $4, NULLIF($5, ''), $6,
			     NULLIF($7, ''), NULLIF($8, ''), $9, $10, $11,
			     $12::jsonb, TRUE, NOW(), NOW(), $13::uuid
			 )
			 ON CONFLICT (id) DO UPDATE SET
			     card_id = EXCLUDED.card_id,
			     set_code = EXCLUDED.set_code,
			     set_name = EXCLUDED.set_name,
			     collector_number = EXCLUDED.collector_number,
			     rarity = COALESCE(EXCLUDED.rarity, catalog_printings.rarity),
			     language = EXCLUDED.language,
			     variant = EXCLUDED.variant,
			     released_at = EXCLUDED.released_at,
			     source_metadata = EXCLUDED.source_metadata,
			     catalog_active = TRUE,
			     last_seen_at = NOW(),
			     last_seen_run_id = EXCLUDED.last_seen_run_id
			 RETURNING (xmax = 0)",
                )
                .bind(&pid)
                .bind(card_id)
                .bind(batch.source_id)
                .bind(&printing.source_printing_id)
                .bind(&printing.set_code)
                .bind(&printing.set_name)
                .bind(&printing.collector_number)
                .bind(&printing.rarity)
                .bind(language)
                .bind(variant)
                .bind(date(&printing.released_at))
                .bind(metadata_string(&printing.metadata))
                .bind(batch.run_id)
                .fetch_one(&mut **tx),
            )
            .await?
            .map_err(|e| db_err(&format!("catalog: upserting printing {}", q(&printing.source_printing_id)), e))?;
        if inserted {
            counts.printings_inserted += 1;
        } else {
            counts.printings_updated += 1;
        }
        ctx.run(sqlx::query("DELETE FROM catalog_printing_images WHERE printing_id = $1").bind(&pid).execute(&mut **tx))
            .await?
            .map_err(|e| db_err(&format!("catalog: clearing image links for printing {}", q(&printing.source_printing_id)), e))?;
        for source_image_id in &printing.source_image_ids {
            // Go reads a missing id as 0; validation already guarantees it exists.
            let image_id = image_ids.get(source_image_id).copied().unwrap_or(0);
            ctx.run(
                sqlx::query(
                    "INSERT INTO catalog_printing_images (printing_id, image_id)
				 VALUES ($1, $2)
				 ON CONFLICT DO NOTHING",
                )
                .bind(&pid)
                .bind(image_id)
                .execute(&mut **tx),
            )
            .await?
            .map_err(|e| db_err(&format!("catalog: linking printing {} to image {}", q(&printing.source_printing_id), q(source_image_id)), e))?;
        }
    }
    Ok(counts)
}

async fn lock_image_lease(ctx: &Ctx, tx: &mut Tx, image_id: i64, owner: &str) -> Result<String> {
    let row = ctx
        .run(
            sqlx::query(
                "SELECT card_id, lease_owner
		 FROM card_images
		 WHERE id = $1 AND status = 'processing' AND lease_until > NOW()
		 FOR UPDATE",
            )
            .bind(image_id)
            .fetch_optional(&mut **tx),
        )
        .await?
        .map_err(|e| db_err("catalog: locking image lease", e))?;
    let Some(row) = row else {
        return Err(Error::sentinel(Kind::ImageLeaseLost, format!("image {image_id}")));
    };
    let (card_id, lease_owner): (String, Option<String>) = (row.get(0), row.get(1));
    if lease_owner.as_deref() != Some(owner) {
        return Err(Error::sentinel(Kind::ImageLeaseLost, format!("image {image_id}")));
    }
    Ok(card_id)
}

fn validate_ready_image(r: &ReadyImage) -> Result<()> {
    let hash_ok = hex::decode(&r.content_sha256).is_ok_and(|d| d.len() == 32);
    if r.image_id <= 0 {
        return Err(Error::new("catalog: image id must be positive"));
    }
    if r.lease_owner.trim().is_empty() {
        return Err(Error::new("catalog: image lease owner is required"));
    }
    if r.local_path.trim().is_empty() {
        return Err(Error::new("catalog: local image path is required"));
    }
    if !hash_ok {
        return Err(Error::new("catalog: image SHA-256 must contain 64 hexadecimal characters"));
    }
    if !matches!(r.mime_type.as_str(), "image/jpeg" | "image/png" | "image/webp") {
        return Err(Error::new(format!("catalog: unsupported ready image MIME type {}", q(&r.mime_type))));
    }
    if r.width <= 0 || r.height <= 0 {
        return Err(Error::new("catalog: ready image dimensions must be positive"));
    }
    if r.byte_size <= 0 {
        return Err(Error::new("catalog: ready image size must be positive"));
    }
    let mut seen = std::collections::HashSet::new();
    for f in &r.fingerprints {
        if f.algorithm.is_empty() || f.algorithm_version <= 0 || f.transform.is_empty() {
            return Err(Error::new("catalog: invalid transformed image fingerprint"));
        }
        if !seen.insert((f.algorithm.clone(), f.algorithm_version, f.transform.clone())) {
            return Err(Error::new(format!("catalog: duplicate transformed image fingerprint {}", q(&f.transform))));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shrunk_snapshot_rule() {
        assert!(!shrunk_snapshot(10, 0));
        assert!(!shrunk_snapshot(5, 10));
        assert!(shrunk_snapshot(4, 10));
    }

    #[test]
    fn ready_image_validation() {
        let ok = ReadyImage {
            image_id: 1,
            lease_owner: "o".into(),
            local_path: "/x".into(),
            content_sha256: "ab".repeat(32),
            mime_type: "image/png".into(),
            width: 1,
            height: 1,
            byte_size: 1,
            ..Default::default()
        };
        assert!(validate_ready_image(&ok).is_ok());
        let bad = ReadyImage { content_sha256: "zz".into(), ..ok.clone() };
        assert_eq!(validate_ready_image(&bad).unwrap_err().msg, "catalog: image SHA-256 must contain 64 hexadecimal characters");
        let f = ImageFingerprint { algorithm: "a".into(), algorithm_version: 1, transform: "full".into(), hash: 0 };
        let dup = ReadyImage { fingerprints: vec![f.clone(), f], ..ok };
        assert_eq!(validate_ready_image(&dup).unwrap_err().msg, "catalog: duplicate transformed image fingerprint \"full\"");
    }
}
