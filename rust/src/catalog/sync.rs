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

//! Go: internal/catalog/sync.go (Syncer).
use super::*;
use futures_util::FutureExt;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// How long a source lease lasts without renewal (Go: RunLeaseTTL).
pub const RUN_LEASE_TTL: Duration = Duration::from_secs(10 * 60);
const FAIL_RUN_TIMEOUT: Duration = Duration::from_secs(10);

/// The record sink a provider writes to (Go: the emit callback). A send waits while
/// the syncer flushes a batch, like Go's synchronous callback.
pub struct Emit {
    tx: mpsc::Sender<CardRecord>,
    failure: Arc<Mutex<Option<Error>>>,
}

impl Emit {
    /// Returns the syncer's error (invalid record, failed upsert) like Go's emit does.
    pub async fn emit(&self, record: CardRecord) -> Result<()> {
        if self.tx.send(record).await.is_err() {
            return Err(self.failure.lock().unwrap().clone().unwrap_or_else(|| Error::new("catalog: record sink closed")));
        }
        Ok(())
    }

    /// A sink that collects every record (tests and callers that need the records).
    #[cfg(test)]
    pub fn collector() -> (Emit, mpsc::Receiver<CardRecord>) {
        let (tx, rx) = mpsc::channel(1 << 16);
        (Emit { tx, failure: Arc::new(Mutex::new(None)) }, rx)
    }
}

pub struct Syncer<'r> {
    pub repository: &'r dyn Repository,
    pub batch_size: usize,
    /// Go's leaseRenewInterval (RunLeaseTTL / 5); tests shorten it.
    pub renew_interval: Duration,
}

impl<'r> Syncer<'r> {
    pub fn new(repository: &'r dyn Repository, batch_size: usize) -> Syncer<'r> {
        Syncer { repository, batch_size, renew_interval: RUN_LEASE_TTL / 5 }
    }

    pub async fn sync(&self, ctx: &Ctx, provider: &dyn Provider, mode: SyncMode, mut request: FetchRequest) -> Result<Completion> {
        let batch_size = if self.batch_size == 0 { 500 } else { self.batch_size };
        let source_id = provider.id();
        let run_id = self.repository.begin_run(ctx, &source_id, mode).await?;
        let run_ctx = ctx.with_cancel();
        let stop_renew = CancellationToken::new();

        let renew = async {
            loop {
                tokio::select! {
                    _ = stop_renew.cancelled() => return,
                    _ = run_ctx.done() => return,
                    _ = tokio::time::sleep(self.renew_interval) => {}
                }
                let Some(fut) = self.repository.renew_lease(&run_ctx, &run_id) else { return };
                match fut.await {
                    Err(e) if e.is(Kind::LeaseLost) => {
                        run_ctx.cancel(Some(e));
                        return;
                    }
                    Err(e) if run_ctx.err().is_none() => {
                        crate::log::warn("Catalog: renewing sync lease failed", &[("run", &run_id), ("error", &e.msg)]);
                    }
                    _ => {}
                }
            }
        };

        let main = async {
            let out = self.run(&run_ctx, provider, mode, &mut request, &run_id, &source_id, batch_size).await;
            stop_renew.cancel();
            out
        };
        let (out, ()) = tokio::join!(main, renew);
        match out {
            Ok(completion) => Ok(completion),
            Err(Failure::Error(cause)) => Err(self.fail(&run_ctx, &run_id, cause).await),
            Err(Failure::Panic(payload, msg)) => {
                let _ = self.fail(&run_ctx, &run_id, Error::new(msg)).await;
                std::panic::resume_unwind(payload)
            }
        }
    }

    async fn fail(&self, run_ctx: &Ctx, run_id: &str, mut cause: Error) -> Error {
        if let Some(lost) = run_ctx.cause()
            && lost.is(Kind::LeaseLost)
            && !cause.is(Kind::LeaseLost)
        {
            cause = cause.join(lost);
        }
        // A fresh, short context: on shutdown the run must still release its lease.
        let fail_ctx = Ctx::detached_timeout(FAIL_RUN_TIMEOUT);
        match self.repository.fail_run(&fail_ctx, run_id, &cause).await {
            Err(fail_err) => cause.join(fail_err),
            Ok(()) => cause,
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn run(
        &self,
        ctx: &Ctx,
        provider: &dyn Provider,
        mode: SyncMode,
        request: &mut FetchRequest,
        run_id: &str,
        source_id: &str,
        batch_size: usize,
    ) -> std::result::Result<Completion, Failure> {
        request.mode = Some(mode);
        let game = provider.game();
        let mut changes = ChangeCounts::default();
        let (tx, mut rx) = mpsc::channel::<CardRecord>(1);
        let failure = Arc::new(Mutex::new(None::<Error>));
        let emit = Emit { tx, failure: failure.clone() };
        let fetch_ctx = ctx.with_cancel();
        let req = request.clone();

        let fetch = async {
            let emit = emit;
            AssertUnwindSafe(provider.fetch(&fetch_ctx, req, &emit)).catch_unwind().await
        };
        let consume = async {
            let mut records: Vec<CardRecord> = Vec::with_capacity(batch_size);
            let mut emitted: i64 = 0;
            while let Some(record) = rx.recv().await {
                if let Err(e) = record.validate() {
                    let e = e.wrap(format!("catalog: source {} emitted invalid record {}", q(source_id), emitted + 1));
                    *failure.lock().unwrap() = Some(e.clone());
                    fetch_ctx.cancel(Some(e.clone()));
                    return Err(e);
                }
                emitted += 1;
                records.push(record);
                if records.len() >= batch_size {
                    let batch = Batch { run_id, source_id, game: Some(game), records: &records };
                    match self.repository.upsert_batch(ctx, batch).await {
                        Ok(c) => changes.add(c),
                        Err(e) => {
                            *failure.lock().unwrap() = Some(e.clone());
                            fetch_ctx.cancel(Some(e.clone()));
                            return Err(e);
                        }
                    }
                    records.clear();
                }
            }
            Ok((records, emitted))
        };
        let (fetched, consumed) = tokio::join!(fetch, consume);
        let fetch = match fetched {
            Err(payload) => {
                let detail = panic_message(&payload);
                return Err(Failure::Panic(payload, format!("catalog: source {} panicked: {detail}", q(source_id))));
            }
            Ok(Err(e)) => {
                if let Some(ce) = failure.lock().unwrap().take() {
                    return Err(Failure::Error(ce));
                }
                return Err(Failure::Error(e));
            }
            Ok(Ok(f)) => f,
        };
        let (records, emitted) = consumed.map_err(Failure::Error)?;

        // A full run that read nothing failed, even when the provider marked the
        // snapshot partial because every set errored.
        if !fetch.not_modified && emitted == 0 && (fetch.complete_snapshot || mode == SyncMode::Full) {
            return Err(Failure::Error(Error::sentinel(Kind::EmptySnapshot, q(source_id))));
        }
        if fetch.not_modified && emitted != 0 {
            return Err(Failure::Error(Error::sentinel(
                Kind::RecordCountMismatch,
                format!("source {} emitted {} records for a not-modified response", q(source_id), emitted),
            )));
        }
        if !fetch.not_modified && fetch.count != emitted {
            return Err(Failure::Error(Error::sentinel(
                Kind::RecordCountMismatch,
                format!("source {} emitted {} records but reported {}", q(source_id), emitted, fetch.count),
            )));
        }
        let mut completion = Completion { fetch, changes };
        if !records.is_empty() {
            let batch = Batch { run_id, source_id, game: Some(game), records: &records };
            completion.changes.add(self.repository.upsert_batch(ctx, batch).await.map_err(Failure::Error)?);
        }
        completion.changes = self.repository.complete_run(ctx, run_id, &completion).await.map_err(Failure::Error)?;
        Ok(completion)
    }
}

enum Failure {
    Error(Error),
    Panic(Box<dyn std::any::Any + Send>, String),
}

pub fn panic_message(payload: &Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "panic".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct TestProvider {
        records: Vec<CardRecord>,
        result: Option<FetchResult>,
        err: Option<Error>,
        block: bool,
    }

    impl TestProvider {
        fn new(records: Vec<CardRecord>) -> TestProvider {
            TestProvider { records, result: None, err: None, block: false }
        }
    }

    impl Provider for TestProvider {
        fn id(&self) -> String {
            "source".into()
        }
        fn game(&self) -> Game {
            Game::Pokemon
        }
        fn fetch<'a>(&'a self, ctx: &'a Ctx, _: FetchRequest, emit: &'a Emit) -> BoxFut<'a, Result<FetchResult>> {
            Box::pin(async move {
                if self.block {
                    return Err(ctx.done().await);
                }
                for r in &self.records {
                    emit.emit(r.clone()).await?;
                }
                if let Some(e) = &self.err {
                    return Err(e.clone());
                }
                Ok(self.result.clone().unwrap_or(FetchResult { count: self.records.len() as i64, complete_snapshot: true, ..Default::default() }))
            })
        }
    }

    #[derive(Default)]
    struct TestRepo {
        batches: Mutex<Vec<usize>>,
        failed: AtomicBool,
        completed: AtomicBool,
        lose_lease: bool,
    }

    impl Repository for TestRepo {
        fn begin_run<'a>(&'a self, _: &'a Ctx, _: &'a str, _: SyncMode) -> BoxFut<'a, Result<String>> {
            Box::pin(async { Ok("run".to_string()) })
        }
        fn upsert_batch<'a>(&'a self, _: &'a Ctx, batch: Batch<'a>) -> BoxFut<'a, Result<ChangeCounts>> {
            let n = batch.records.len();
            self.batches.lock().unwrap().push(n);
            Box::pin(async move { Ok(ChangeCounts { cards_inserted: n as i64, ..Default::default() }) })
        }
        fn complete_run<'a>(&'a self, _: &'a Ctx, _: &'a str, _: &'a Completion) -> BoxFut<'a, Result<ChangeCounts>> {
            self.completed.store(true, Ordering::SeqCst);
            Box::pin(async { Ok(ChangeCounts { cards_inserted: 3, ..Default::default() }) })
        }
        fn fail_run<'a>(&'a self, _: &'a Ctx, _: &'a str, _: &'a Error) -> BoxFut<'a, Result<()>> {
            self.failed.store(true, Ordering::SeqCst);
            Box::pin(async { Ok(()) })
        }
        fn renew_lease<'a>(&'a self, _: &'a Ctx, run: &'a str) -> Option<BoxFut<'a, Result<()>>> {
            if !self.lose_lease {
                return None;
            }
            Some(Box::pin(async move { Err(Error::sentinel(Kind::LeaseLost, format!("run {}", q(run)))) }))
        }
    }

    fn rec(id: &str) -> CardRecord {
        CardRecord { source_card_id: id.into(), name: format!("Card {id}"), set_name: "Test Set".into(), language: "en".into(), ..Default::default() }
    }

    async fn run(repo: &TestRepo, p: &TestProvider, mode: SyncMode, batch: usize) -> Result<Completion> {
        let mut s = Syncer::new(repo, batch);
        s.renew_interval = Duration::from_millis(1);
        s.sync(&Ctx::background(), p, mode, FetchRequest::default()).await
    }

    fn state(r: &TestRepo) -> (bool, bool) {
        (r.failed.load(Ordering::SeqCst), r.completed.load(Ordering::SeqCst))
    }

    #[tokio::test]
    async fn batches_and_completes() {
        let repo = TestRepo::default();
        let c = run(&repo, &TestProvider::new(vec![rec("1"), rec("2"), rec("3")]), SyncMode::Full, 2).await.unwrap();
        assert_eq!(*repo.batches.lock().unwrap(), vec![2, 1]);
        assert_eq!(state(&repo), (false, true));
        assert_eq!(c.changes.cards_inserted, 3);
    }

    #[tokio::test]
    async fn stops_when_lease_is_lost() {
        let repo = TestRepo { lose_lease: true, ..Default::default() };
        let p = TestProvider { block: true, ..TestProvider::new(vec![]) };
        let err = tokio::time::timeout(Duration::from_secs(5), run(&repo, &p, SyncMode::Full, 0)).await.expect("sync kept running").unwrap_err();
        assert!(err.is(Kind::LeaseLost), "{err}");
        assert_eq!(err.msg, "context canceled\ncatalog: sync lease was lost: run \"run\"");
        assert_eq!(state(&repo), (true, false));
    }

    #[tokio::test]
    async fn marks_failed_run() {
        let repo = TestRepo::default();
        let p = TestProvider { err: Some(Error::new("upstream failed")), ..TestProvider::new(vec![]) };
        let err = run(&repo, &p, SyncMode::Full, 0).await.unwrap_err();
        assert_eq!(err.msg, "upstream failed");
        assert_eq!(state(&repo), (true, false));
    }

    #[tokio::test]
    async fn accepts_not_modified() {
        let repo = TestRepo::default();
        let p = TestProvider { result: Some(FetchResult { complete_snapshot: true, not_modified: true, ..Default::default() }), ..TestProvider::new(vec![]) };
        let c = run(&repo, &p, SyncMode::Incremental, 0).await.unwrap();
        assert!(c.fetch.not_modified);
        assert_eq!(state(&repo), (false, true));
        assert!(repo.batches.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn rejects_invalid_record() {
        let repo = TestRepo::default();
        let p = TestProvider::new(vec![CardRecord { source_card_id: "invalid".into(), ..Default::default() }]);
        let err = run(&repo, &p, SyncMode::Full, 0).await.unwrap_err();
        assert_eq!(err.msg, "catalog: source \"source\" emitted invalid record 1: catalog: card name is required");
        assert_eq!(state(&repo), (true, false));
    }

    #[tokio::test]
    async fn rejects_empty_complete_snapshot_and_count_mismatch() {
        let repo = TestRepo::default();
        let p = TestProvider { result: Some(FetchResult { complete_snapshot: true, ..Default::default() }), ..TestProvider::new(vec![]) };
        let err = run(&repo, &p, SyncMode::Full, 0).await.unwrap_err();
        assert_eq!(err.msg, "catalog: complete snapshot contains no records: \"source\"");
        assert_eq!(state(&repo), (true, false));

        let repo = TestRepo::default();
        let p = TestProvider { result: Some(FetchResult { count: 2, complete_snapshot: true, ..Default::default() }), ..TestProvider::new(vec![rec("one")]) };
        let err = run(&repo, &p, SyncMode::Full, 0).await.unwrap_err();
        assert!(err.is(Kind::RecordCountMismatch));
        assert_eq!(err.msg, "catalog: source record count mismatch: source \"source\" emitted 1 records but reported 2");
    }

    #[tokio::test]
    async fn empty_partial_full_fails_incremental_succeeds() {
        let repo = TestRepo::default();
        let p = TestProvider { result: Some(FetchResult::default()), ..TestProvider::new(vec![]) };
        assert!(run(&repo, &p, SyncMode::Full, 0).await.unwrap_err().is(Kind::EmptySnapshot));
        let repo = TestRepo::default();
        run(&repo, &p, SyncMode::Incremental, 0).await.unwrap();
        assert_eq!(state(&repo), (false, true));
    }

    struct PanicProvider;
    impl Provider for PanicProvider {
        fn id(&self) -> String {
            "source".into()
        }
        fn game(&self) -> Game {
            Game::Pokemon
        }
        fn fetch<'a>(&'a self, _: &'a Ctx, _: FetchRequest, _: &'a Emit) -> BoxFut<'a, Result<FetchResult>> {
            Box::pin(async { panic!("boom") })
        }
    }

    #[tokio::test]
    async fn panicking_provider_fails_run_and_repanics() {
        let repo = TestRepo::default();
        let s = Syncer::new(&repo, 0);
        let out = AssertUnwindSafe(s.sync(&Ctx::background(), &PanicProvider, SyncMode::Full, FetchRequest::default())).catch_unwind().await;
        assert!(out.is_err());
        assert_eq!(state(&repo), (true, false));
    }

    struct CancelAwareInvalidProvider;
    impl Provider for CancelAwareInvalidProvider {
        fn id(&self) -> String {
            "source".into()
        }
        fn game(&self) -> Game {
            Game::Pokemon
        }
        fn fetch<'a>(&'a self, ctx: &'a Ctx, _: FetchRequest, emit: &'a Emit) -> BoxFut<'a, Result<FetchResult>> {
            Box::pin(async move {
                let _ = emit.emit(CardRecord { source_card_id: "bad".into(), ..Default::default() }).await;
                ctx.done().await;
                Err(Error::bare(Kind::Canceled))
            })
        }
    }

    #[tokio::test]
    async fn consumer_error_wins_over_provider_cancellation() {
        let repo = TestRepo::default();
        let s = Syncer::new(&repo, 0);
        let err = s.sync(&Ctx::background(), &CancelAwareInvalidProvider, SyncMode::Full, FetchRequest::default()).await.unwrap_err();
        assert!(!err.is(Kind::Canceled), "{err}");
        assert!(err.msg.contains("invalid record 1"), "{err}");
        assert_eq!(state(&repo), (true, false));
    }
}
