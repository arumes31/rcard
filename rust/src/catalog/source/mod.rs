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

//! Catalog source adapters (Go: internal/catalog/source).
//!
//! Upstream JSON is read through `J` (a serde_json::Value view) instead of typed serde
//! structs: like encoding/json, a missing or null field reads as the zero value and keys
//! match case-insensitively (exact match first). HTML is parsed with `scraper`, whose
//! html5ever tree builder follows the same HTML5 algorithm as golang.org/x/net/html.
//! `scraper::Html` is not Send, so providers parse a page inside a sync helper.
use super::{CardRecord, Ctx, Error, FetchRequest, FetchResult, Kind, Result, Time, q};
use serde_json::Value;
use std::time::Duration;

pub mod altered;
pub mod battlespirits;
pub mod dbs;
pub mod digimon;
pub mod duelmasters;
pub mod fabcube;
pub mod fftcg;
pub mod godzilla;
pub mod grandarchive;
pub mod gundam;
pub mod hololive;
pub mod lorcanajson;
pub mod onepiece_official;
pub mod registry;
pub mod scryfall;
pub mod shadowverse;
pub mod sorcery;
pub mod swudb;
pub mod tcgcsv;
pub mod tcgdex;
pub mod unionarena;
pub mod universus;
pub mod vanguard;
pub mod weiss;
pub mod wowtcg;
pub mod ygoprodeck;

#[cfg(test)]
mod live_tests;
#[cfg(test)]
pub mod testutil;

pub use registry::{default_image_hosts, default_providers};

pub const DEFAULT_LANGUAGES: &str = "en,de,ja,fr,zh-cn,zh-tw,ko,es";
const DEFAULT_MAX_JSON_BYTES: i64 = 512 << 20;

/// Go: source.HTTPOptions.
#[derive(Clone, Default)]
pub struct HttpOptions {
    pub client: Option<reqwest::Client>,
    pub user_agent: String,
    pub max_body_bytes: i64,
    pub request_delay: Duration,
}

impl HttpOptions {
    pub fn client(&self) -> reqwest::Client {
        self.client.clone().unwrap_or_else(|| new_client(Duration::from_secs(120)))
    }
    pub fn max_body_bytes(&self) -> i64 {
        if self.max_body_bytes > 0 { self.max_body_bytes } else { DEFAULT_MAX_JSON_BYTES }
    }

    /// Go: newRequest (Accept JSON, User-Agent, conditional headers).
    pub fn request(&self, url: &str, fetch: &FetchRequest) -> reqwest::RequestBuilder {
        self.request_accepting(url, fetch, "application/json")
    }

    /// newRequest with Go's later Header.Set("Accept", …): reqwest's header() appends,
    /// so the Accept value is set once here instead of being overridden afterwards.
    pub fn request_accepting(&self, url: &str, fetch: &FetchRequest, accept: &str) -> reqwest::RequestBuilder {
        let mut req = self.client().get(url).header("Accept", accept);
        if !self.user_agent.trim().is_empty() {
            req = req.header("User-Agent", &self.user_agent);
        }
        if !fetch.etag.is_empty() {
            req = req.header("If-None-Match", &fetch.etag);
        }
        if !fetch.last_modified.is_empty() {
            req = req.header("If-Modified-Since", &fetch.last_modified);
        }
        req
    }
}

/// An http.Client{Timeout} equivalent; Go's transport also asks for and decodes gzip.
pub fn new_client(timeout: Duration) -> reqwest::Client {
    reqwest::Client::builder().timeout(timeout).build().expect("http client")
}

/// Sends a request, retrying once when a pooled keep-alive connection was already
/// closed by the server: Go's http.Transport retries idempotent requests the same way.
pub async fn send_idempotent(req: reqwest::RequestBuilder) -> reqwest::Result<reqwest::Response> {
    let retry = req.try_clone();
    match req.send().await {
        Err(e) if retry.is_some() && stale_connection(&e) => retry.unwrap().send().await,
        r => r,
    }
}

fn stale_connection(e: &reqwest::Error) -> bool {
    let mut src: Option<&(dyn std::error::Error + 'static)> = std::error::Error::source(e);
    while let Some(s) = src {
        if let Some(h) = s.downcast_ref::<hyper::Error>() {
            return h.is_incomplete_message() || h.is_canceled();
        }
        src = s.source();
    }
    false
}

/// Go's resp.Status ("404 Not Found").
pub fn status_text(s: reqwest::StatusCode) -> String {
    format!("{} {}", s.as_u16(), s.canonical_reason().unwrap_or(""))
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ResponseMeta {
    pub etag: String,
    pub last_modified: String,
    pub not_modified: bool,
}

fn header(resp: &reqwest::Response, name: &str) -> String {
    resp.headers().get(name).and_then(|v| v.to_str().ok()).unwrap_or("").to_string()
}

fn meta_of(resp: &reqwest::Response) -> ResponseMeta {
    ResponseMeta {
        etag: header(resp, "ETag"),
        last_modified: header(resp, "Last-Modified"),
        not_modified: resp.status() == reqwest::StatusCode::NOT_MODIFIED,
    }
}

/// Reads at most `limit` bytes of the body (Go: io.LimitReader).
pub async fn read_limited(ctx: &Ctx, resp: &mut reqwest::Response, limit: i64) -> Result<std::result::Result<Vec<u8>, String>> {
    let mut out = Vec::new();
    loop {
        match ctx.run(resp.chunk()).await? {
            Ok(Some(chunk)) => {
                let room = (limit as usize).saturating_sub(out.len());
                out.extend_from_slice(&chunk[..chunk.len().min(room)]);
                if out.len() >= limit as usize {
                    return Ok(Ok(out));
                }
            }
            Ok(None) => return Ok(Ok(out)),
            Err(e) => return Ok(Err(e.to_string())),
        }
    }
}

/// Go: getJSON. Returns the decoded value (Null when not modified).
pub async fn get_json(ctx: &Ctx, options: &HttpOptions, url: &str, fetch: &FetchRequest) -> Result<(Value, ResponseMeta)> {
    let (body, meta) = get_body(ctx, options, options.request(url, fetch), url, "GET").await?;
    let Some(body) = body else { return Ok((Value::Null, meta)) };
    if body.len() as i64 > options.max_body_bytes() {
        return Err(Error::new(format!("catalog source: response from {url} exceeds {} bytes", options.max_body_bytes())));
    }
    let value = decode_json(&body).map_err(|e| Error::new(format!("catalog source: decode {url}: {e}")))?;
    Ok((value, meta))
}

/// json.Unmarshal of upstream bytes; invalid UTF-8 is replaced like Go does.
pub fn decode_json(body: &[u8]) -> std::result::Result<Value, String> {
    match serde_json::from_slice(body) {
        Ok(v) => Ok(v),
        Err(e) if std::str::from_utf8(body).is_err() => serde_json::from_str(&String::from_utf8_lossy(body)).map_err(|_| e.to_string()),
        Err(e) => Err(e.to_string()),
    }
}

/// Sends a request and returns the body (None when 304), failing on non-2xx like getJSON/getDocument.
pub async fn get_body(ctx: &Ctx, options: &HttpOptions, req: reqwest::RequestBuilder, url: &str, _method: &str) -> Result<(Option<Vec<u8>>, ResponseMeta)> {
    let mut resp = ctx.run(send_idempotent(req)).await?.map_err(|e| Error::new(format!("catalog source: GET {url}: {}", transport_error(&e))))?;
    let meta = meta_of(&resp);
    if meta.not_modified {
        return Ok((None, meta));
    }
    let status = resp.status();
    if !status.is_success() {
        return Err(Error {
            msg: format!("catalog source: GET {url} returned {}", status_text(status)),
            kinds: if status == reqwest::StatusCode::NOT_FOUND { vec![Kind::NotFound] } else { vec![] },
        });
    }
    let body = read_limited(ctx, &mut resp, options.max_body_bytes() + 1)
        .await?
        .map_err(|e| Error::new(format!("catalog source: decode {url}: {e}")))?;
    Ok((Some(body), meta))
}

/// Go: getDocument. Returns the HTML text (None when not modified); parse it with scraper.
pub async fn get_document(ctx: &Ctx, options: &HttpOptions, url: &str, fetch: &FetchRequest) -> Result<(Option<String>, ResponseMeta)> {
    let req = options.request_accepting(url, fetch, "text/html,application/xhtml+xml");
    let (body, meta) = get_body(ctx, options, req, url, "GET").await?;
    Ok((body.map(|b| String::from_utf8_lossy(&b).into_owned()), meta))
}

/// reqwest's error chain, closest to Go's *url.Error text.
pub fn transport_error(e: &reqwest::Error) -> String {
    let mut msg = e.to_string();
    let mut source = std::error::Error::source(e);
    while let Some(s) = source {
        msg = format!("{msg}: {s}");
        source = s.source();
    }
    msg
}

pub fn is_not_found(err: &Error) -> bool {
    err.is(Kind::NotFound)
}

/// Go: parseDate (DateOnly, RFC3339, RFC3339Nano).
pub fn parse_date(value: &str) -> Option<Time> {
    if value.is_empty() {
        return None;
    }
    if value.len() == 10
        && let Ok(d) = chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d")
    {
        return Some(d.and_hms_opt(0, 0, 0)?.and_utc().fixed_offset());
    }
    // Go's RFC3339 parse needs "T" and an offset or Z; chrono's parser is close enough.
    if value.contains('T') {
        return chrono::DateTime::parse_from_rfc3339(value).ok();
    }
    None
}

/// Go: waitRequestDelay.
pub async fn wait_request_delay(ctx: &Ctx, delay: Duration) -> Result<()> {
    if delay.is_zero() {
        return Ok(());
    }
    ctx.sleep(delay).await
}

/// Go: catalogLanguages.
pub fn catalog_languages(value: &str) -> Vec<String> {
    let mut languages: Vec<String> = Vec::new();
    for language in value.split(',') {
        let mut language = language.trim().to_lowercase();
        if language == "spanish" {
            language = "es".into();
        }
        if !language.is_empty() && !languages.contains(&language) {
            languages.push(language);
        }
    }
    if languages.is_empty() {
        return vec!["en".into()];
    }
    languages
}

/// Go: fetchLanguages. Every language is fetched without conditional headers; a partial
/// or empty language makes the whole snapshot partial.
pub async fn fetch_languages<'a, F>(ctx: &'a Ctx, languages: &[String], request: &FetchRequest, mut fetch: F) -> Result<FetchResult>
where
    F: FnMut(String, FetchRequest) -> super::BoxFut<'a, Result<FetchResult>>,
{
    let mut result = FetchResult::default();
    let mut partial = false;
    for language in languages {
        ctx.check()?;
        let part = fetch(language.clone(), FetchRequest { mode: request.mode, ..Default::default() })
            .await
            .map_err(|e| e.wrap(format!("catalog language {language}")))?;
        result.count += part.count;
        if part.not_modified || !part.complete_snapshot || part.count == 0 {
            crate::log::warn(
                "Catalog: language snapshot is partial",
                &[("language", language), ("records", &part.count.to_string()), ("not_modified", &part.not_modified.to_string())],
            );
            partial = true;
        }
    }
    result.complete_snapshot = !partial;
    Ok(result)
}

/// Go: imageIDs.
pub fn image_ids(images: &[super::ImageRecord]) -> Vec<String> {
    images.iter().map(|i| i.source_image_id.clone()).collect()
}

/// Validate + emit + count, the tail every Go provider repeats.
pub async fn emit_record(emit: &super::sync::Emit, record: CardRecord, result: &mut FetchResult) -> Result<()> {
    record.validate()?;
    emit.emit(record).await?;
    result.count += 1;
    Ok(())
}

/// url.PathEscape
pub fn path_escape(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        let c = b as char;
        let keep = c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~' | '$' | '&' | '+' | ':' | '=' | '@');
        if keep { out.push(c) } else { out.push_str(&format!("%{b:02X}")) }
    }
    out
}

/// url.QueryEscape
pub fn query_escape(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        let c = b as char;
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~') {
            out.push(c)
        } else if c == ' ' {
            out.push('+')
        } else {
            out.push_str(&format!("%{b:02X}"))
        }
    }
    out
}

/// url.Values{...}.Encode(): keys sorted, values query-escaped.
pub fn encode_query(pairs: &[(&str, &str)]) -> String {
    let mut sorted: Vec<_> = pairs.to_vec();
    sorted.sort_by(|a, b| a.0.cmp(b.0));
    sorted.iter().map(|(k, v)| format!("{}={}", query_escape(k), query_escape(v))).collect::<Vec<_>>().join("&")
}

/// Resolves `reference` against `base` (Go: base.ResolveReference / url.Parse).
pub fn resolve_url(base: &str, reference: &str) -> String {
    match url::Url::parse(base).and_then(|b| b.join(reference)) {
        Ok(u) => u.to_string(),
        Err(_) => reference.to_string(),
    }
}

/// Go's %q for messages.
pub fn quote(s: &str) -> String {
    q(s)
}

/// A read-only view of decoded JSON with encoding/json's zero-value semantics.
#[derive(Clone, Copy)]
pub struct J<'a>(pub &'a Value);

static NULL: Value = Value::Null;

impl<'a> J<'a> {
    pub fn get(self, key: &str) -> J<'a> {
        let Value::Object(map) = self.0 else { return J(&NULL) };
        if let Some(v) = map.get(key) {
            return J(v);
        }
        // encoding/json accepts a case-insensitive key match.
        map.iter().find(|(k, _)| k.eq_ignore_ascii_case(key) || k.to_lowercase() == key.to_lowercase()).map_or(J(&NULL), |(_, v)| J(v))
    }
    /// A string field; non-strings read as "" (Go would fail the decode on a type mismatch).
    pub fn s(self, key: &str) -> String {
        self.get(key).str()
    }
    pub fn str(self) -> String {
        match self.0 {
            Value::String(s) => s.clone(),
            _ => String::new(),
        }
    }
    pub fn i(self, key: &str) -> i64 {
        self.get(key).int()
    }
    pub fn int(self) -> i64 {
        match self.0 {
            Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)).unwrap_or(0),
            _ => 0,
        }
    }
    pub fn f(self, key: &str) -> f64 {
        match self.get(key).0 {
            Value::Number(n) => n.as_f64().unwrap_or(0.0),
            _ => 0.0,
        }
    }
    pub fn b(self, key: &str) -> bool {
        matches!(self.get(key).0, Value::Bool(true))
    }
    pub fn arr(self, key: &str) -> Vec<J<'a>> {
        self.get(key).items()
    }
    pub fn items(self) -> Vec<J<'a>> {
        match self.0 {
            Value::Array(a) => a.iter().map(J).collect(),
            _ => Vec::new(),
        }
    }
    /// Object entries in document order would need preserve_order; Go maps iterate
    /// randomly and callers sort, so sorted keys are fine.
    pub fn entries(self) -> Vec<(&'a String, J<'a>)> {
        match self.0 {
            Value::Object(m) => m.iter().map(|(k, v)| (k, J(v))).collect(),
            _ => Vec::new(),
        }
    }
    pub fn strings(self, key: &str) -> Vec<String> {
        self.arr(key).into_iter().map(|v| v.str()).collect()
    }
    pub fn is_null(self) -> bool {
        self.0.is_null()
    }
    pub fn value(self) -> Value {
        self.0.clone()
    }
    /// A Go []T field re-marshalled: nil (missing/null) is null, otherwise the array.
    pub fn slice_or_null(self, key: &str) -> Value {
        match self.get(key).0 {
            Value::Array(a) => Value::Array(a.clone()),
            _ => Value::Null,
        }
    }
}

#[cfg(test)]
mod send_tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn retries_a_get_once_after_the_server_drops_the_connection() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            for n in 0..2 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await;
                if n == 1 {
                    let _ = sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok").await;
                }
            }
        });
        let client = reqwest::Client::new();
        let resp = super::send_idempotent(client.get(format!("http://{addr}/"))).await.expect("retried");
        assert_eq!(resp.text().await.unwrap(), "ok");
    }
}

#[cfg(test)]
mod accept_tests {
    #[test]
    fn document_requests_send_a_single_accept_header() {
        let opts = super::HttpOptions::default();
        let req = opts.request_accepting("https://example.test/", &super::FetchRequest::default(), "text/html,application/xhtml+xml").build().unwrap();
        let accepts: Vec<_> = req.headers().get_all("accept").iter().collect();
        assert_eq!(accepts, ["text/html,application/xhtml+xml"]);
    }
}
