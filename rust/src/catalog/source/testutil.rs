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

//! Test helpers: an httptest.Server stand-in and Go golden record comparison.
use super::super::{CardRecord, Ctx, FetchRequest, FetchResult, Provider, Result, SyncMode, card_id, printing_id, sync::Emit};
use super::HttpOptions;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use std::sync::Arc;

pub struct Req {
    pub method: String,
    pub path: String,
    pub query: String,
    /// Path and query as sent (Go: r.RequestURI).
    pub raw_uri: String,
    pub headers: HeaderMap,
}

impl Req {
    /// r.URL.Query().Get(key)
    pub fn query_get(&self, key: &str) -> String {
        url::form_urlencoded::parse(self.query.as_bytes()).find(|(k, _)| k == key).map(|(_, v)| v.into_owned()).unwrap_or_default()
    }
    pub fn header(&self, key: &str) -> String {
        self.headers.get(key).and_then(|v| v.to_str().ok()).unwrap_or("").to_string()
    }
}

pub struct Resp {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Resp {
    pub fn ok(body: impl Into<Vec<u8>>) -> Resp {
        Resp { status: 200, headers: vec![], body: body.into() }
    }
    pub fn status(status: u16, body: impl Into<Vec<u8>>) -> Resp {
        Resp { status, headers: vec![], body: body.into() }
    }
    /// http.NotFound
    pub fn not_found() -> Resp {
        Resp::status(404, "404 page not found\n")
    }
    /// http.Error
    pub fn error(msg: &str, status: u16) -> Resp {
        Resp::status(status, format!("{msg}\n"))
    }
    pub fn header(mut self, k: &str, v: &str) -> Resp {
        self.headers.push((k.into(), v.into()));
        self
    }
}

/// Starts a server on 127.0.0.1 and returns its base URL ("http://127.0.0.1:port").
pub async fn serve<F>(handler: F) -> String
where
    F: Fn(Req) -> Resp + Send + Sync + 'static,
{
    let handler = Arc::new(handler);
    let app = axum::Router::new().fallback(move |req: axum::extract::Request| {
        let handler = handler.clone();
        async move {
            let uri = req.uri().clone();
            let r = Req {
                method: req.method().to_string(),
                path: percent_decode(uri.path()),
                query: uri.query().unwrap_or("").to_string(),
                raw_uri: uri.path_and_query().map(|p| p.to_string()).unwrap_or_default(),
                headers: req.headers().clone(),
            };
            let out = handler(r);
            let mut res: Response = (StatusCode::from_u16(out.status).unwrap(), out.body).into_response();
            for (k, v) in out.headers {
                res.headers_mut().insert(axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(), v.parse().unwrap());
            }
            res
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

fn percent_decode(s: &str) -> String {
    url::form_urlencoded::parse(s.replace('+', "%2B").as_bytes()).map(|(k, _)| k.into_owned()).next().unwrap_or_default()
}

/// Go: testHTTP(server).
pub fn test_http() -> HttpOptions {
    HttpOptions { client: Some(reqwest::Client::new()), user_agent: "rcard-test/1.0".into(), max_body_bytes: 4 << 20, ..Default::default() }
}

/// Runs a fetch and collects every record (Go: provider.Fetch with an appending callback).
pub async fn fetch_with(provider: &dyn Provider, request: FetchRequest) -> (Result<FetchResult>, Vec<CardRecord>) {
    let (emit, mut rx) = Emit::collector();
    let result = provider.fetch(&Ctx::background(), request, &emit).await;
    drop(emit);
    let mut records = Vec::new();
    while let Some(r) = rx.recv().await {
        records.push(r);
    }
    (result, records)
}

/// Go: fetchRecords (full mode, fails the test on error).
pub async fn fetch_records(provider: &dyn Provider) -> (Vec<CardRecord>, FetchResult) {
    let (result, records) = fetch_with(provider, FetchRequest { mode: Some(SyncMode::Full), ..Default::default() }).await;
    (records, result.unwrap_or_else(|e| panic!("Fetch() error = {e}")))
}

fn time(t: &Option<super::super::Time>) -> Value {
    match t {
        Some(t) => Value::String(t.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true)),
        None => Value::Null,
    }
}


/// The Go golden shape of one run (see rust/testdata/catalog/providers).
pub fn golden_shape(provider: &dyn Provider, records: &[CardRecord], result: &FetchResult) -> Value {
    let id = provider.id();
    let recs: Vec<Value> = records
        .iter()
        .map(|r| {
            let printings: Vec<Value> = r
                .printings
                .iter()
                .map(|p| {
                    let lang = if p.language.is_empty() { &r.language } else { &p.language };
                    json!({
                        "SourcePrintingID": p.source_printing_id, "SetCode": p.set_code, "SetName": p.set_name,
                        "CollectorNumber": p.collector_number, "Rarity": p.rarity, "Language": p.language, "Variant": p.variant,
                        "ReleasedAt": time(&p.released_at), "Metadata": p.metadata.clone().unwrap_or(Value::Null),
                        "SourceImageIDs": p.source_image_ids,
                        "PrintingID": printing_id(&id, &p.source_printing_id, lang, &p.variant).unwrap_or_default(),
                    })
                })
                .collect();
            json!({
                "SourceCardID": r.source_card_id, "Name": r.name, "SetCode": r.set_code, "SetName": r.set_name,
                "CollectorNumber": r.collector_number, "Language": r.language, "Variant": r.variant, "Rarity": r.rarity,
                "ReleasedAt": time(&r.released_at), "SourceUpdatedAt": time(&r.source_updated_at),
                "Images": r.images.iter().map(|i| json!({"SourceImageID": i.source_image_id, "Kind": i.kind, "URL": i.url})).collect::<Vec<_>>(),
                "Metadata": r.metadata.clone().unwrap_or(Value::Null),
                "CardID": card_id(&id, &r.source_card_id, &r.language).unwrap_or_default(),
                "Printings": printings,
            })
        })
        .collect();
    json!({
        "Source": id, "Game": provider.game().as_str(),
        "Result": {"Cursor": result.cursor, "ETag": result.etag, "LastModified": result.last_modified,
                   "UpstreamVersion": result.upstream_version, "CompleteSnapshot": result.complete_snapshot,
                   "NotModified": result.not_modified, "Count": result.count},
        "Records": recs,
    })
}

/// Go's nil slices marshal as null; Rust has no nil Vec, so null and [] compare equal.
fn normalize(v: &mut Value, base: &str) {
    match v {
        Value::Object(m) => {
            for (k, val) in m.iter_mut() {
                if (k == "Images" || k == "SourceImageIDs" || k == "Printings") && val.is_null() {
                    *val = json!([]);
                }
                normalize(val, base);
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|x| normalize(x, base)),
        // Go fixtures embed the httptest URL; replace the port-specific base.
        Value::String(s) if !base.is_empty() && s.contains(base) => *s = s.replace(base, "{{BASE}}"),
        _ => {}
    }
}

/// Compares a run with rust/testdata/catalog/providers/<name>.json. `go_base` is the
/// Go httptest URL found in the golden file (or "") and `base` this run's server URL.
pub fn assert_golden(name: &str, provider: &dyn Provider, records: &[CardRecord], result: &FetchResult, base: &str) {
    let path = format!("{}/testdata/catalog/providers/{name}.json", env!("CARGO_MANIFEST_DIR"));
    let data = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let mut want: Value = serde_json::from_str(&data).unwrap();
    let go_base = find_base(&want);
    normalize(&mut want, &go_base);
    let mut got = golden_shape(provider, records, result);
    normalize(&mut got, base);
    if want != got {
        let w = serde_json::to_string_pretty(&want).unwrap();
        let g = serde_json::to_string_pretty(&got).unwrap();
        let first = w.lines().zip(g.lines()).position(|(a, b)| a != b).unwrap_or(0);
        panic!("{name}: golden mismatch at line {first}\n--- want (Go)\n{}\n--- got (Rust)\n{}", ctx_lines(&w, first), ctx_lines(&g, first));
    }
}

fn ctx_lines(s: &str, at: usize) -> String {
    s.lines().skip(at.saturating_sub(8)).take(16).collect::<Vec<_>>().join("\n")
}

/// The Go httptest server URL ("http://127.0.0.1:NNNNN") used inside a golden file.
fn find_base(v: &Value) -> String {
    let text = v.to_string();
    if let Some(i) = text.find("http://127.0.0.1:") {
        let rest = &text[i + "http://127.0.0.1:".len()..];
        let port: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        return format!("http://127.0.0.1:{port}");
    }
    String::new()
}
