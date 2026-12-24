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

//! internal/service/price_bulk.go: the free daily bulk exports (Scryfall,
//! YGOPRODeck, TCGCSV). Go hands every row to an emit callback; here a source
//! sends rows into a bounded channel, and a closed channel is the failed emit.
use super::{DEFAULT_MAX_JSON_BYTES, PriceError, categories, decode_first, fetch_json, first_positive_price, first_variant_price, get, parse_optional_price, read_limited};
use futures_util::{StreamExt, TryStreamExt, stream};
use serde::Deserialize;
use std::{
    collections::HashMap,
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};
use tokio::{io::{AsyncBufReadExt, AsyncReadExt}, sync::mpsc};

/// BulkPriceUpdate.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Update {
    pub source_id: String,
    pub source_card_id: String,
    pub game: String,
    pub languages: Vec<String>,
    pub set_code: String,
    pub set_name: String,
    pub number: String,
    pub product_name: String,
    pub variant: String,
    pub rarity: String,
    pub usd: f64,
    pub eur: f64,
}

pub type Emit = mpsc::Sender<Update>;

/// One configured BulkPriceSource.
pub enum BulkSource {
    Scryfall { base_url: String },
    Ygoprodeck { base_url: String },
    Tcgcsv(Tcgcsv),
}

pub struct Tcgcsv {
    pub base_url: String,
    /// game -> category. None means the default table.
    pub categories: Option<Vec<(String, i64)>>,
    pub language_categories: Vec<(String, Vec<String>, i64)>,
    pub concurrency: usize,
}

/// cmd/rcard defaultBulkPriceSources.
pub fn default_sources() -> Vec<BulkSource> {
    vec![
        BulkSource::Scryfall { base_url: "https://api.scryfall.com".into() },
        BulkSource::Ygoprodeck { base_url: "https://db.ygoprodeck.com/api/v7".into() },
        BulkSource::Tcgcsv(Tcgcsv::new()),
    ]
}

fn emit_failed() -> PriceError {
    PriceError::other("emit: price writer stopped")
}

impl BulkSource {
    pub fn name(&self) -> &'static str {
        match self {
            BulkSource::Scryfall { .. } => "scryfall-bulk",
            BulkSource::Ygoprodeck { .. } => "ygoprodeck-bulk",
            BulkSource::Tcgcsv(_) => "tcgcsv-bulk",
        }
    }

    /// The optional BoundLanguages method (only TCGCSV has one).
    pub fn bound_languages(&self) -> Option<HashMap<String, Vec<String>>> {
        match self {
            BulkSource::Tcgcsv(t) => Some(t.bound_languages()),
            _ => None,
        }
    }

    pub async fn fetch_prices(&self, emit: &Emit) -> Result<(), PriceError> {
        match self {
            BulkSource::Scryfall { base_url } => scryfall(base_url, emit).await,
            BulkSource::Ygoprodeck { base_url } => ygoprodeck(base_url, emit).await,
            BulkSource::Tcgcsv(t) => t.fetch_prices(emit).await,
        }
    }
}

fn base_or(base: &str, default: &str) -> String {
    let b = base.trim_end_matches('/');
    if b.is_empty() { default.into() } else { b.into() }
}

#[derive(Deserialize, Default)]
struct ManifestEntry {
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    jsonl_download_uri: Option<String>,
}

#[derive(Deserialize, Default)]
struct Manifest {
    #[serde(default)]
    data: Option<Vec<Option<ManifestEntry>>>,
}

#[derive(Deserialize, Default)]
struct ScryfallPrices {
    usd: Option<String>,
    usd_foil: Option<String>,
    usd_etched: Option<String>,
    eur: Option<String>,
    eur_foil: Option<String>,
}

#[derive(Deserialize, Default)]
struct ScryfallCard {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    prices: Option<ScryfallPrices>,
}

/// scryfallBulkSource.FetchPrices: streams the gzipped JSONL export.
async fn scryfall(base_url: &str, emit: &Emit) -> Result<(), PriceError> {
    let base = base_or(base_url, "https://api.scryfall.com");
    let timeout = Some(Duration::from_secs(30 * 60));
    let manifest: Manifest = fetch_json::<Option<Manifest>>(&format!("{base}/bulk-data"), timeout, DEFAULT_MAX_JSON_BYTES).await.map_err(|e| e.wrap("scryfall bulk manifest"))?.unwrap_or_default();
    let entries: Vec<ManifestEntry> = manifest.data.unwrap_or_default().into_iter().map(Option::unwrap_or_default).collect();
    let url = ["all_cards", "default_cards"].iter().find_map(|w| entries.iter().find(|e| e.kind.as_deref() == Some(*w) && !e.jsonl_download_uri.as_deref().unwrap_or("").is_empty()).map(|e| e.jsonl_download_uri.clone().unwrap_or_default()));
    let Some(url) = url else {
        return Err(PriceError::other("scryfall bulk manifest: no all_cards or default_cards download"));
    };
    let res = get(&url, timeout).await.map_err(|e| e.wrap("scryfall bulk download"))?;
    if res.status().as_u16() != 200 {
        return Err(PriceError::other(format!("scryfall bulk download: HTTP {}", res.status().as_u16())));
    }
    let body = tokio_util::io::StreamReader::new(res.bytes_stream().map_err(std::io::Error::other));
    let mut gz = async_compression::tokio::bufread::GzipDecoder::new(body);
    gz.multiple_members(true);
    let mut lines = tokio::io::BufReader::with_capacity(256 << 10, gz);
    let mut buf = Vec::new();
    const MAX_LINE_BYTES: usize = 4 << 20;
    loop {
        buf.clear();
        let n = (&mut lines).take((MAX_LINE_BYTES as u64) + 1).read_until(b'\n', &mut buf).await.map_err(|e| PriceError::other(format!("scryfall bulk read: {e}")))?;
        if n == 0 {
            return Ok(());
        }
        if buf.len() > MAX_LINE_BYTES {
            return Err(PriceError::other("scryfall bulk read: bufio.Scanner: token too long"));
        }
        let line = String::from_utf8_lossy(&buf);
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(card) = serde_json::from_str::<ScryfallCard>(line) else {
            continue; // tolerate a single malformed line
        };
        let id = card.id.unwrap_or_default();
        if id.is_empty() {
            continue;
        }
        let p = card.prices.unwrap_or_default();
        let (usd, variant) = first_variant_price(&[p.usd.as_deref()], &[(p.usd_foil.as_deref(), "foil"), (p.usd_etched.as_deref(), "etched")]);
        let eur = first_positive_price(&[p.eur.as_deref(), p.eur_foil.as_deref()]);
        if usd <= 0.0 && eur <= 0.0 {
            continue;
        }
        let u = Update { source_id: "scryfall".into(), source_card_id: id, usd, eur, variant: variant.into(), ..Default::default() };
        emit.send(u).await.map_err(|_| emit_failed())?;
    }
}

#[derive(Deserialize, Default)]
struct YgoCard {
    #[serde(default)]
    id: Option<i64>,
    #[serde(default)]
    card_prices: Option<Vec<Option<super::api::YgoCardPrice>>>,
}

#[derive(Deserialize, Default)]
struct YgoPayload {
    #[serde(default)]
    data: Option<Vec<Option<YgoCard>>>,
}

/// ygoprodeckBulkSource.FetchPrices: one request for the whole database.
async fn ygoprodeck(base_url: &str, emit: &Emit) -> Result<(), PriceError> {
    let base = base_or(base_url, "https://db.ygoprodeck.com/api/v7");
    let res = get(&format!("{base}/cardinfo.php"), Some(Duration::from_secs(600))).await.map_err(|e| e.wrap("ygoprodeck bulk"))?;
    if res.status().as_u16() != 200 {
        return Err(PriceError::other(format!("ygoprodeck bulk: HTTP {}", res.status().as_u16())));
    }
    const MAX_YGO_BYTES: usize = 128 << 20;
    let body = read_limited(res, MAX_YGO_BYTES + 1).await.map_err(|e| e.wrap("ygoprodeck bulk decode"))?;
    if body.len() > MAX_YGO_BYTES {
        return Err(PriceError::other(format!("ygoprodeck bulk: response exceeds {MAX_YGO_BYTES} bytes")));
    }
    let payload: YgoPayload = decode_first::<Option<YgoPayload>>(&body).map_err(|e| PriceError::other(format!("ygoprodeck bulk decode: {e}")))?.unwrap_or_default();
    drop(body);
    for card in payload.data.unwrap_or_default().into_iter().map(Option::unwrap_or_default) {
        let id = card.id.unwrap_or(0);
        let prices = card.card_prices.unwrap_or_default();
        let Some(first) = prices.first().filter(|_| id > 0).map(|p| p.clone().unwrap_or_default()) else {
            continue;
        };
        let usd = parse_optional_price(Some(first.tcgplayer_price.as_deref().unwrap_or("")));
        let eur = parse_optional_price(Some(first.cardmarket_price.as_deref().unwrap_or("")));
        if usd <= 0.0 && eur <= 0.0 {
            continue;
        }
        let u = Update { source_id: "ygoprodeck".into(), source_card_id: id.to_string(), usd, eur, ..Default::default() };
        emit.send(u).await.map_err(|_| emit_failed())?;
    }
    Ok(())
}

#[derive(Deserialize, Default)]
struct Group {
    #[serde(default, rename = "groupId")]
    group_id: Option<i64>,
    #[serde(default)]
    abbreviation: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Deserialize, Default)]
struct Results<T> {
    #[serde(default = "Option::default")]
    results: Option<Vec<Option<T>>>,
}

#[derive(Deserialize, Default)]
struct Ext {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    value: Option<String>,
}

#[derive(Deserialize, Default)]
struct Product {
    #[serde(default, rename = "productId")]
    product_id: Option<i64>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default, rename = "extendedData")]
    extended_data: Option<Vec<Option<Ext>>>,
}

#[derive(Deserialize, Default)]
struct Price {
    #[serde(default, rename = "productId")]
    product_id: Option<i64>,
    #[serde(default, rename = "marketPrice")]
    market_price: Option<f64>,
    #[serde(default, rename = "subTypeName")]
    sub_type_name: Option<String>,
}

/// slog's rendering of a []string attribute.
pub fn slog_list(v: &[String]) -> String {
    format!("[{}]", v.join(" "))
}

impl Tcgcsv {
    /// NewTCGCSVBulkSource.
    pub fn new() -> Self {
        Tcgcsv {
            base_url: "https://tcgcsv.com/tcgplayer".into(),
            categories: None,
            language_categories: categories::TCGPLAYER_LANGUAGE_CATEGORIES.iter().map(|(g, l, c)| (g.to_string(), l.iter().map(|s| s.to_string()).collect(), *c)).collect(),
            concurrency: 4,
        }
    }

    pub fn bound_languages(&self) -> HashMap<String, Vec<String>> {
        let mut bound: HashMap<String, Vec<String>> = HashMap::new();
        for (g, l, _) in &self.language_categories {
            bound.entry(g.clone()).or_default().extend(l.iter().cloned());
        }
        bound
    }

    async fn fetch_prices(&self, emit: &Emit) -> Result<(), PriceError> {
        let base = base_or(&self.base_url, "https://tcgcsv.com/tcgplayer");
        let categories: Vec<(String, i64)> = self.categories.clone().unwrap_or_else(|| categories::TCGPLAYER_PRICE_CATEGORIES.iter().map(|(g, c)| (g.to_string(), *c)).collect());
        let concurrency = self.concurrency.max(1);
        let mut errs: Vec<PriceError> = Vec::new();
        let all = categories.into_iter().map(|(g, c)| (g, Vec::new(), c)).chain(self.language_categories.iter().cloned());
        for (game, languages, category) in all {
            if let Err(e) = self.fetch_category(&base, &game, &languages, category, concurrency, emit).await {
                errs.push(e);
            }
            // A failed write is terminal (Go: emitErr).
            if emit.is_closed() {
                errs.push(PriceError::other(format!("tcgcsv emit {game}: {}", emit_failed())));
                return Err(super::join(&errs));
            }
        }
        if errs.is_empty() { Ok(()) } else { Err(super::join(&errs)) }
    }

    async fn fetch_category(&self, base: &str, game: &str, languages: &[String], category: i64, concurrency: usize, emit: &Emit) -> Result<(), PriceError> {
        let started = Instant::now();
        let finished = || {
            let d = Duration::from_secs((started.elapsed().as_millis() as u64 + 500) / 1000);
            crate::log::info("tcgcsv: category finished", &[("game", game), ("category", &category.to_string()), ("languages", &slog_list(languages)), ("duration", &crate::log::go_duration(d))]);
        };
        const MAX_GROUPS_BYTES: usize = 64 << 20;
        let groups: Results<Group> = match fetch_json::<Option<Results<Group>>>(&format!("{base}/{category}/groups"), Some(Duration::from_secs(60)), MAX_GROUPS_BYTES).await {
            Ok(g) => g.unwrap_or_default(),
            Err(e) => {
                finished();
                return Err(e.wrap(&format!("tcgcsv groups {game}")));
            }
        };
        let groups: Vec<Group> = groups.results.unwrap_or_default().into_iter().map(Option::unwrap_or_default).collect();
        let failed = AtomicUsize::new(0);
        let total = groups.len();
        let errors: Vec<PriceError> = stream::iter(groups)
            .map(|g| {
                let failed = &failed;
                async move {
                    if emit.is_closed() {
                        return Some(emit_failed());
                    }
                    let res = self.emit_group(base, category, game, languages, g.group_id.unwrap_or(0), g.abbreviation.unwrap_or_default(), g.name.unwrap_or_default(), emit).await;
                    if let Err(e) = &res
                        && !emit.is_closed()
                        && failed.fetch_add(1, Ordering::SeqCst) < 3
                    {
                        crate::log::warn("tcgcsv: skipping group", &[("game", game), ("languages", &slog_list(languages)), ("group", &g.group_id.unwrap_or(0).to_string()), ("error", &e.msg)]);
                    }
                    res.err()
                }
            })
            .buffer_unordered(concurrency)
            .filter_map(|e| async move { e })
            .collect()
            .await;
        finished();
        if failed.load(Ordering::SeqCst) == total && !errors.is_empty() {
            return Err(errors[0].clone().wrap(&format!("tcgcsv category {game}")));
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn emit_group(&self, base: &str, category: i64, game: &str, languages: &[String], group_id: i64, abbreviation: String, set_name: String, emit: &Emit) -> Result<(), PriceError> {
        if emit.is_closed() {
            return Err(emit_failed());
        }
        let url = format!("{base}/{category}/{group_id}");
        let products: Results<Product> = get_group_json(&format!("{url}/products")).await.map_err(|e| e.wrap(&format!("tcgcsv products {group_id}")))?;
        let prices: Results<Price> = get_group_json(&format!("{url}/prices")).await.map_err(|e| e.wrap(&format!("tcgcsv prices {group_id}")))?;
        let mut by_id: HashMap<i64, (f64, String)> = HashMap::new();
        for p in prices.results.unwrap_or_default().into_iter().map(Option::unwrap_or_default) {
            let pid = p.product_id.unwrap_or(0);
            let market = p.market_price.unwrap_or(0.0);
            if market <= 0.0 {
                continue;
            }
            let sub = p.sub_type_name.unwrap_or_default();
            // Prefer the non-foil market price when a product has several printings.
            if let Some((_, existing)) = by_id.get(&pid)
                && (existing.eq_ignore_ascii_case("normal") || !sub.eq_ignore_ascii_case("normal"))
            {
                continue;
            }
            by_id.insert(pid, (market, sub));
        }
        for product in products.results.unwrap_or_default().into_iter().map(Option::unwrap_or_default) {
            let pid = product.product_id.unwrap_or(0);
            let Some((market, _)) = by_id.get(&pid) else {
                continue;
            };
            let (mut number, mut rarity) = (String::new(), String::new());
            for ext in product.extended_data.unwrap_or_default().into_iter().map(Option::unwrap_or_default) {
                match ext.name.as_deref() {
                    Some("Number") => number = ext.value.unwrap_or_default().trim().to_string(),
                    Some("Rarity") => rarity = ext.value.unwrap_or_default().trim().to_string(),
                    _ => {}
                }
            }
            let u = Update {
                source_id: "tcgcsv".into(),
                source_card_id: pid.to_string(),
                game: game.into(),
                languages: languages.to_vec(),
                set_code: abbreviation.clone(),
                set_name: set_name.clone(),
                number,
                product_name: product.name.unwrap_or_default().trim().to_string(),
                rarity,
                usd: *market,
                ..Default::default()
            };
            emit.send(u).await.map_err(|_| emit_failed())?;
        }
        Ok(())
    }
}

/// getGroupJSON: up to three attempts with 1 s, 2 s pauses; 400/403/404 are terminal.
async fn get_group_json<T: serde::de::DeserializeOwned + Default>(url: &str) -> Result<T, PriceError> {
    const MAX_GROUP_BYTES: usize = 64 << 20;
    let mut last = None;
    for attempt in 0..3u64 {
        match fetch_json::<Option<T>>(url, Some(Duration::from_secs(60)), MAX_GROUP_BYTES).await {
            Ok(v) => return Ok(v.unwrap_or_default()),
            Err(e) if matches!(e.status, Some(400 | 403 | 404)) => return Err(e),
            Err(e) => last = Some(e),
        }
        if attempt < 2 {
            tokio::time::sleep(Duration::from_secs(attempt + 1)).await;
        }
    }
    Err(last.unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prices::api::tests::serve;
    use axum::{Router, http::StatusCode, response::IntoResponse, routing::get};

    async fn collect(src: &BulkSource) -> (Result<(), PriceError>, Vec<Update>) {
        let (tx, mut rx) = mpsc::channel(16);
        let (res, rows) = tokio::join!(async { src.fetch_prices(&tx).await.map(|_| drop(tx)) }, async {
            let mut v = Vec::new();
            while let Some(u) = rx.recv().await {
                v.push(u);
            }
            v
        });
        (res, rows)
    }

    fn tcgcsv(base: String, cats: Vec<(&str, i64)>, langs: Vec<(String, Vec<String>, i64)>) -> BulkSource {
        BulkSource::Tcgcsv(Tcgcsv { base_url: base, categories: Some(cats.into_iter().map(|(g, c)| (g.to_string(), c)).collect()), language_categories: langs, concurrency: 1 })
    }

    #[tokio::test]
    async fn scryfall_streams_prices() {
        use std::io::Write;
        let mut gz = flate_writer();
        gz.write_all(b"{\"id\":\"card-a\",\"prices\":{\"usd\":\"1.25\",\"eur\":\"1.10\"}}\n{\"id\":\"card-b\",\"prices\":{\"usd\":null,\"eur\":\"2.00\"}}\n{\"id\":\"card-c\",\"prices\":{\"usd\":null,\"eur\":null}}\nnot-json\n").unwrap();
        let body = gz.finish();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let b2 = base.clone();
        let router = Router::new()
            .route("/bulk-data", get(move || async move { format!(r#"{{"data":[{{"type":"oracle_cards","jsonl_download_uri":"{b2}/oracle.jsonl.gz"}},{{"type":"default_cards","jsonl_download_uri":"{b2}/default.jsonl.gz"}}]}}"#) }))
            .route("/default.jsonl.gz", get(move || async move { ([("content-type", "application/gzip")], body.clone()).into_response() }));
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let (res, rows) = collect(&BulkSource::Scryfall { base_url: base }).await;
        res.unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[0].source_card_id.as_str(), rows[0].usd, rows[0].eur, rows[0].variant.as_str()), ("card-a", 1.25, 1.10, "normal"));
        assert_eq!((rows[1].source_card_id.as_str(), rows[1].usd, rows[1].eur), ("card-b", 0.0, 2.0));
    }

    /// A tiny stored-block gzip writer, so the test needs no compression crate.
    struct Gz(Vec<u8>, Vec<u8>);
    fn flate_writer() -> Gz {
        Gz(Vec::new(), Vec::new())
    }
    impl std::io::Write for Gz {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.1.extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    impl Gz {
        fn finish(mut self) -> Vec<u8> {
            let data = std::mem::take(&mut self.1);
            self.0.extend_from_slice(&[0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 255]);
            self.0.push(1); // final stored block
            let len = data.len() as u16;
            self.0.extend_from_slice(&len.to_le_bytes());
            self.0.extend_from_slice(&(!len).to_le_bytes());
            self.0.extend_from_slice(&data);
            self.0.extend_from_slice(&crc32(&data).to_le_bytes());
            self.0.extend_from_slice(&(data.len() as u32).to_le_bytes());
            self.0
        }
    }
    fn crc32(d: &[u8]) -> u32 {
        let mut c = !0u32;
        for b in d {
            c ^= *b as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
            }
        }
        !c
    }

    #[tokio::test]
    async fn ygoprodeck_reads_prices() {
        let base = serve(Router::new().route("/cardinfo.php", get(|| async {
            r#"{"data":[{"id":46986414,"card_prices":[{"cardmarket_price":"0.10","tcgplayer_price":"0.25"}]},{"id":0,"card_prices":[{"cardmarket_price":"1","tcgplayer_price":"1"}]},{"id":7,"card_prices":[{"cardmarket_price":"0","tcgplayer_price":""}]}]}"#
        })))
        .await;
        let (res, rows) = collect(&BulkSource::Ygoprodeck { base_url: base }).await;
        res.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].source_card_id.as_str(), rows[0].usd, rows[0].eur), ("46986414", 0.25, 0.10));
    }

    #[tokio::test]
    async fn tcgcsv_emits_category_prices() {
        let base = serve(
            Router::new()
                .route("/1/groups", get(|| async { r#"{"results":[{"groupId":77,"abbreviation":"OP-01","name":"One Piece OP-01"}]}"# }))
                .route("/1/77/products", get(|| async { r#"{"results":[{"productId":1001,"extendedData":[{"name":"Number","value":"016"}]},{"productId":1002,"extendedData":[{"name":"Number","value":"017"}]}]}"# }))
                .route("/1/77/prices", get(|| async { r#"{"results":[{"productId":1001,"marketPrice":2.5},{"productId":1002,"marketPrice":0}]}"# })),
        )
        .await;
        let (res, rows) = collect(&tcgcsv(base, vec![("one_piece", 1)], vec![])).await;
        res.unwrap();
        assert_eq!(rows.len(), 1);
        let u = &rows[0];
        assert_eq!((u.source_id.as_str(), u.source_card_id.as_str(), u.game.as_str(), u.set_code.as_str(), u.number.as_str(), u.usd, u.set_name.as_str()), ("tcgcsv", "1001", "one_piece", "OP-01", "016", 2.5, "One Piece OP-01"));
    }

    #[tokio::test]
    async fn tcgcsv_reports_group_errors() {
        let base = serve(
            Router::new()
                .route("/1/groups", get(|| async { r#"{"results":[{"groupId":77,"abbreviation":"OP-01"}]}"# }))
                .fallback(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "broken") }),
        )
        .await;
        let (res, _) = collect(&tcgcsv(base, vec![("one_piece", 1)], vec![])).await;
        assert!(res.is_err());
    }

    #[tokio::test]
    async fn tcgcsv_continues_past_a_failing_category_and_tags_languages() {
        let base = serve(
            Router::new()
                .route("/85/groups", get(|| async { r#"{"results":[{"groupId":7,"abbreviation":"SV3","name":"SV3: Ruler of the Black Flame"}]}"# }))
                .route("/85/7/products", get(|| async { r#"{"results":[{"productId":1,"name":"Oddish","extendedData":[{"name":"Number","value":"001/108"}]}]}"# }))
                .route("/85/7/prices", get(|| async { r#"{"results":[{"productId":1,"marketPrice":0.4,"subTypeName":"Normal"}]}"# }))
                .fallback(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "broken") }),
        )
        .await;
        let langs = vec![("pokemon".to_string(), vec!["ja".to_string(), "ko".to_string(), "zh-cn".to_string(), "zh-tw".to_string()], 85)];
        let (res, rows) = collect(&tcgcsv(base, vec![("one_piece", 1)], langs)).await;
        assert!(res.is_err());
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].game.as_str(), rows[0].languages.len(), rows[0].product_name.as_str(), rows[0].usd), ("pokemon", 4, "Oddish", 0.4));
    }

    #[test]
    fn tcgcsv_reports_bound_languages() {
        let b = Tcgcsv::new().bound_languages();
        assert_eq!(b["pokemon"], vec!["ja", "ko", "zh-cn", "zh-tw"]);
    }

    #[tokio::test]
    async fn tcgcsv_surfaces_emit_errors() {
        let base = serve(
            Router::new()
                .route("/1/groups", get(|| async { r#"{"results":[{"groupId":7},{"groupId":8}]}"# }))
                .route("/1/{g}/products", get(|| async { r#"{"results":[{"productId":1}]}"# }))
                .route("/1/{g}/prices", get(|| async { r#"{"results":[{"productId":1,"marketPrice":0.4}]}"# })),
        )
        .await;
        let (tx, rx) = mpsc::channel(1);
        drop(rx); // the writer failed
        let err = tcgcsv(base, vec![("one_piece", 1)], vec![]).fetch_prices(&tx).await.unwrap_err();
        assert!(err.msg.contains("tcgcsv emit one_piece"), "{err}");
    }

    #[tokio::test]
    async fn get_group_json_stops_immediately_on_404() {
        use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
        let hits = Arc::new(AtomicUsize::new(0));
        let h2 = hits.clone();
        let base = serve(Router::new().route("/x", get(move || {
            h2.fetch_add(1, Ordering::SeqCst);
            async { (StatusCode::NOT_FOUND, "missing") }
        })))
        .await;
        let err = get_group_json::<serde_json::Value>(&format!("{base}/x")).await.unwrap_err();
        assert_eq!(err.status, Some(404));
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }
}
