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

//! Go: source/weiss.go
use super::onepiece_official::{attr, first_attr, first_result, first_text, resolve, sel, text_all};
use super::*;
use crate::catalog::{BoxFut, Game, ImageRecord, PrintingRecord, Provider, SyncMode, sync::Emit};
use futures_util::StreamExt;
use scraper::{ElementRef, Html, Selector};
use serde_json::json;
use std::collections::HashSet;
use std::sync::LazyLock;

#[derive(Clone, Default)]
pub struct WeissProvider {
    pub http: HttpOptions,
    pub base_url: String,
    pub max_pages: i64,
}

/// Go: weissMaxPagePattern `max_page\s*=\s*(\d+)` (first match).
fn max_page(html: &str) -> Option<i64> {
    for (i, _) in html.match_indices("max_page") {
        let rest = html[i + "max_page".len()..].trim_start();
        let Some(rest) = rest.strip_prefix('=') else { continue };
        let digits: String = rest.trim_start().chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() {
            return Some(digits.parse().unwrap_or(0));
        }
    }
    None
}

struct WeissCard {
    href: Option<String>,
    number_text: String,
    name: String,
    image_path: String,
    rarity: String,
}

fn definition_value(item: ElementRef, label: &str) -> String {
    static DL: LazyLock<Selector> = LazyLock::new(|| sel("dl"));
    for definition in item.select(&DL) {
        if text_all(definition, "dt").trim().eq_ignore_ascii_case(label) {
            return text_all(definition, "dd").trim().to_string();
        }
    }
    String::new()
}

fn parse_page(html: &str) -> Vec<WeissCard> {
    static LI: LazyLock<Selector> = LazyLock::new(|| sel("li"));
    static LINK: LazyLock<Selector> = LazyLock::new(|| sel(r#"a[href*="cardno="]"#));
    let doc = Html::parse_document(html);
    doc.select(&LI)
        .map(|item| WeissCard {
            href: item.select(&LINK).next().map(|a| attr(a, "href")),
            number_text: first_text(item, ".number"),
            name: first_text(item, ".ttl"),
            image_path: first_attr(item, "img", "src"),
            rarity: definition_value(item, "Rarity"),
        })
        .collect()
}

fn set_code(card_number: &str) -> String {
    match card_number.rfind('-') {
        Some(i) if i > 0 => card_number[..i].to_string(),
        _ => card_number.to_string(),
    }
}

async fn emit_page(html: &str, page_url: &str, seen: &mut HashSet<String>, emit: &Emit, result: &mut FetchResult) -> Result<()> {
    for card in parse_page(html) {
        let Some(href) = card.href else { continue };
        let parsed = resolve(page_url, &href);
        let Ok(card_url) = url::Url::parse(&parsed) else { continue };
        let mut number = card_url.query_pairs().find(|(k, _)| k == "cardno").map(|(_, v)| v.trim().to_string()).unwrap_or_default();
        if number.is_empty() {
            number = card.number_text;
        }
        if number.is_empty() || !seen.insert(number.clone()) {
            continue;
        }
        let code = set_code(&number);
        let name = if card.name.is_empty() { number.clone() } else { card.name };
        let mut record = CardRecord {
            source_card_id: number.clone(),
            name,
            set_code: code.clone(),
            set_name: code.clone(),
            collector_number: number.clone(),
            language: "en".into(),
            rarity: card.rarity.clone(),
            metadata: Some(json!({"detail_url": parsed})),
            ..Default::default()
        };
        let image_url = resolve(page_url, &card.image_path);
        if !image_url.is_empty() {
            record.images = vec![ImageRecord { source_image_id: format!("{number}:front"), kind: "front".into(), url: image_url }];
        }
        record.printings = vec![PrintingRecord {
            source_printing_id: number.clone(),
            set_code: code.clone(),
            set_name: code,
            collector_number: number,
            rarity: card.rarity,
            language: "en".into(),
            source_image_ids: image_ids(&record.images),
            ..Default::default()
        }];
        emit_record(emit, record, result).await?;
    }
    Ok(())
}

impl Provider for WeissProvider {
    fn id(&self) -> String {
        "weiss_official".into()
    }
    fn game(&self) -> Game {
        Game::WeissSchwarz
    }
    fn fetch<'a>(&'a self, ctx: &'a Ctx, request: FetchRequest, emit: &'a Emit) -> BoxFut<'a, Result<FetchResult>> {
        Box::pin(async move {
            let mut base = self.base_url.trim_end_matches('/').to_string();
            if base.is_empty() {
                base = "https://en.ws-tcg.com".into();
            }
            let first_url = format!("{base}/cardlist/searchresults/?sort=new");
            let (body, meta) = get_document(ctx, &self.http, &first_url, &request).await?;
            let mut result = first_result(&meta);
            let Some(body) = body else { return Ok(result) };
            let mut page_count = 1;
            match max_page(&body) {
                Some(n) => page_count = n,
                None => result.complete_snapshot = false, // unknown catalog size
            }
            if page_count < 1 {
                return Err(Error::new("weiss: invalid page count"));
            }
            let mut max_pages = self.max_pages;
            if max_pages <= 0 && request.mode == Some(SyncMode::Incremental) {
                // Newest first: 25 pages capture new releases.
                max_pages = 25;
            }
            if max_pages > 0 && page_count > max_pages {
                page_count = max_pages;
                result.complete_snapshot = false;
            }
            let mut seen = HashSet::new();
            emit_page(&body, &first_url, &mut seen, emit, &mut result).await?;
            if page_count <= 1 {
                return Ok(result);
            }
            // Five pages in flight, emitted in page order like Go's worker pool.
            let mut pages = futures_util::stream::iter(2..=page_count)
                .map(|page| {
                    let base = base.clone();
                    async move {
                        ctx.check()?;
                        wait_request_delay(ctx, self.http.request_delay).await?;
                        let endpoint = format!("{base}/cardlist/cardsearch_ex?view=text&page={page}");
                        let (doc, _) = get_document(ctx, &self.http, &endpoint, &FetchRequest::default()).await?;
                        Ok::<_, Error>((doc.unwrap_or_default(), endpoint))
                    }
                })
                .buffered(5);
            let mut page = 2;
            while let Some(res) = pages.next().await {
                let (doc, endpoint) = res.map_err(|e| e.wrap(format!("weiss page {page}")))?;
                emit_page(&doc, &endpoint, &mut seen, emit, &mut result).await?;
                page += 1;
            }
            Ok(result)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    fn card(number: &str, name: &str) -> String {
        format!(r#"<li><a href="/cardlist/?cardno={number}"><img src="/images/{number}.png"></a><p class="number">{number}</p><p class="ttl">{name}</p><dl><dt>Rarity</dt><dd>RR</dd></dl></li>"#)
    }

    #[tokio::test]
    async fn incremental_caps_pages() {
        let base = serve(|r| {
            if r.path.contains("cardsearch_ex") {
                return Resp::ok(card(&format!("SET/W01-{}", r.query_get("page")), "Second"));
            }
            Resp::ok(format!("<script>var max_page = 100;</script>{}", card("SET/W01-001", "First")))
        })
        .await;
        let p = WeissProvider { http: test_http(), base_url: base, max_pages: 0 };
        let (result, _) = fetch_with(&p, FetchRequest { mode: Some(SyncMode::Incremental), ..Default::default() }).await;
        let result = result.unwrap();
        assert!(!result.complete_snapshot);
        assert_eq!(result.count, 25);
    }

    #[tokio::test]
    async fn pagination() {
        let base = serve(|r| {
            if r.path.contains("cardsearch_ex") {
                return Resp::ok(card("SET/W01-002", "Second"));
            }
            Resp::ok(format!("<script>var max_page = 2;</script>{}", card("SET/W01-001", "First")))
        })
        .await;
        let p = WeissProvider { http: test_http(), base_url: base.clone(), max_pages: 0 };
        let (records, result) = fetch_records(&p).await;
        assert_eq!((result.count, records[1].source_card_id.as_str()), (2, "SET/W01-002"));
        assert_golden("TestWeissProviderPagination", &p, &records, &result, &base);
    }

    #[tokio::test]
    async fn without_page_count_is_partial() {
        let base = serve(|_| Resp::ok("<html><ul></ul></html>")).await;
        let p = WeissProvider { http: test_http(), base_url: base.clone(), max_pages: 0 };
        let (records, result) = fetch_records(&p).await;
        assert!(!result.complete_snapshot);
        assert_golden("TestPagedProvidersWithoutPageCountArePartial__weiss_official", &p, &records, &result, &base);
    }
}
