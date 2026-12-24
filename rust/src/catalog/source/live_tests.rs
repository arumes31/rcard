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

//! Live provider contract (Go: providers_live_test.go, build tag `integration`).
//! Ignored by default; the Catalog Source Health workflow runs it per source:
//! `RCARD_CATALOG_SOURCE=tcgdex cargo test --locked default_providers_live -- --ignored`.
use super::{HttpOptions, default_providers, new_client};
use crate::catalog::{CardRecord, Ctx, FetchRequest, SyncMode, sync::Emit};
use std::time::Duration;

const LIVE_PROBE_RECORD_LIMIT: usize = 5;

#[tokio::test]
#[ignore = "calls live catalog providers"]
async fn default_providers_live() {
    let options = HttpOptions {
        client: Some(new_client(Duration::from_secs(120))),
        user_agent: "rcard-catalog-live-test/1.0".into(),
        max_body_bytes: 512 << 20,
        request_delay: Duration::from_millis(20),
    };
    let mut providers = default_providers(&options, "en", 1);
    let requested = std::env::var("RCARD_CATALOG_SOURCE").unwrap_or_default().trim().to_string();
    if !requested.is_empty() {
        providers.retain(|p| p.id() == requested);
        assert!(!providers.is_empty(), "RCARD_CATALOG_SOURCE {requested:?} is not a registered provider");
    }
    let mut failures = Vec::new();
    for provider in &providers {
        let id = provider.id();
        let ctx = Ctx::background().with_timeout(Duration::from_secs(120));
        let (emit, mut rx) = Emit::collector();
        // The consumer stops after the probe limit; dropping the receiver makes the
        // provider's next emit fail, which ends the fetch (Go: errLiveProbeComplete).
        let consume = async move {
            let mut records: Vec<CardRecord> = Vec::with_capacity(LIVE_PROBE_RECORD_LIMIT);
            while let Some(record) = rx.recv().await {
                if let Err(err) = record.validate() {
                    return Err(format!("validating live record: {err}"));
                }
                records.push(record);
                if records.len() == LIVE_PROBE_RECORD_LIMIT {
                    break;
                }
            }
            Ok(records)
        };
        let fetch = async {
            let res = provider.fetch(&ctx, FetchRequest { mode: Some(SyncMode::Full), ..FetchRequest::default() }, &emit).await;
            drop(emit);
            res
        };
        let (fetched, consumed) = tokio::join!(fetch, consume);
        match consumed {
            Err(err) => failures.push(format!("{id}: Fetch() error = {err}")),
            Ok(records) if records.len() != LIVE_PROBE_RECORD_LIMIT => {
                let err = fetched.err().map(|e| e.msg).unwrap_or_default();
                failures.push(format!("{id}: live records = {}, want {LIVE_PROBE_RECORD_LIMIT} (fetch error: {err:?})", records.len()));
            }
            Ok(records) => eprintln!(
                "{id}: validated {} live records; first={:?} last={:?}",
                records.len(),
                records[0].source_card_id,
                records[records.len() - 1].source_card_id
            ),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
