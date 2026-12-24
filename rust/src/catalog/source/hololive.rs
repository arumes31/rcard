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

//! Go: source/hololive.go. Also holds the "max_page" listing loop that hololive,
//! shadowverse and vanguard share in Go as three copies of the same code.
use super::*;
use crate::catalog::{BoxFut, Game, ImageRecord, PrintingRecord, Provider, SyncMode, sync::Emit};
use futures_util::StreamExt;
use scraper::{ElementRef, Html, Selector};
use serde_json::json;
use std::collections::HashSet;
use std::sync::LazyLock;

#[derive(Clone, Default)]
pub struct HololiveProvider {
    pub http: HttpOptions,
    pub base_url: String,
    pub max_pages: i64,
}

impl Provider for HololiveProvider {
    fn id(&self) -> String {
        "hololive".into()
    }
    fn game(&self) -> Game {
        Game::Hololive
    }
    fn fetch<'a>(&'a self, ctx: &'a Ctx, request: FetchRequest, emit: &'a Emit) -> BoxFut<'a, Result<FetchResult>> {
        Box::pin(async move {
            let mut base = self.base_url.trim_end_matches('/').to_string();
            if base.is_empty() {
                base = "https://hololive-official-cardgame.com".into();
            }
            let site = PagedSite {
                label: "hololive",
                first_url: format!("{base}/cardlist/cardsearch/"),
                page_url: format!("{base}/cardlist/cardsearch_ex?view=text&page="),
                max_pages: self.max_pages,
                parse: parse_holo_page,
            };
            site.fetch(ctx, &self.http, request, emit).await
        })
    }
}

/// Parses one listing page into records, skipping card numbers already seen.
pub(super) type PageParser = fn(&str, &str, &mut HashSet<String>) -> Vec<CardRecord>;

pub(super) struct PagedSite {
    pub label: &'static str,
    pub first_url: String,
    /// Prefix the page number is appended to.
    pub page_url: String,
    pub max_pages: i64,
    pub parse: PageParser,
}

impl PagedSite {
    pub async fn fetch(&self, ctx: &Ctx, http: &HttpOptions, request: FetchRequest, emit: &Emit) -> Result<FetchResult> {
        let (body, meta) = get_document(ctx, http, &self.first_url, &request).await?;
        let mut result = FetchResult { etag: meta.etag, last_modified: meta.last_modified, complete_snapshot: true, not_modified: meta.not_modified, ..Default::default() };
        let Some(body) = body else { return Ok(result) };

        let mut page_count = 1;
        match max_page(&body) {
            Some(n) => page_count = n,
            None => result.complete_snapshot = false, // unknown catalog size: the first page proves nothing
        }
        if page_count < 1 {
            return Err(Error::new(format!("{}: invalid page count", self.label)));
        }
        let mut max_pages = self.max_pages;
        if max_pages <= 0 && request.mode == Some(SyncMode::Incremental) {
            max_pages = 25;
        }
        if max_pages > 0 && page_count > max_pages {
            page_count = max_pages;
            result.complete_snapshot = false;
        }

        let mut seen = HashSet::new();
        for record in (self.parse)(&body, &self.first_url, &mut seen) {
            emit_record(emit, record, &mut result).await?;
        }
        if page_count <= 1 {
            return Ok(result);
        }
        // Collect all pages with 5 workers before emitting in page order so failures do not publish partial later pages.
        let pages: Vec<Result<(String, String)>> = futures_util::stream::iter(2..=page_count)
            .map(|page| async move {
                ctx.check()?;
                wait_request_delay(ctx, http.request_delay).await?;
                let endpoint = format!("{}{page}", self.page_url);
                let (doc, _) = get_document(ctx, http, &endpoint, &FetchRequest::default())
                    .await
                    .map_err(|e| e.wrap(format!("{} page {page}", self.label)))?;
                Ok((endpoint, doc.unwrap_or_default()))
            })
            .buffered(5)
            .collect()
            .await;
        for res in pages {
            let (endpoint, doc) = res?;
            for record in (self.parse)(&doc, &endpoint, &mut seen) {
                emit_record(emit, record, &mut result).await?;
            }
        }
        Ok(result)
    }
}

/// Go: regexp `max_page\s*=\s*(\d+)` + strconv.Atoi (overflow reads as 0).
pub(super) fn max_page(html: &str) -> Option<i64> {
    let mut rest = html;
    while let Some(i) = rest.find("max_page") {
        rest = &rest[i + "max_page".len()..];
        let s = rest.trim_start_matches(|c: char| c.is_ascii_whitespace());
        if let Some(s) = s.strip_prefix('=') {
            let s = s.trim_start_matches(|c: char| c.is_ascii_whitespace());
            let digits: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !digits.is_empty() {
                return Some(digits.parse().unwrap_or(0));
            }
        }
    }
    None
}

pub(super) fn sel(s: &str) -> Selector {
    Selector::parse(s).expect("selector")
}

/// goquery .Text() of every match, concatenated.
pub(super) fn text_all(el: ElementRef, s: &Selector) -> String {
    el.select(s).flat_map(|e| e.text()).collect()
}

/// strings.TrimSpace(sel.First().Text())
pub(super) fn first_text(el: ElementRef, s: &Selector) -> String {
    el.select(s).next().map(|e| e.text().collect::<String>()).unwrap_or_default().trim().to_string()
}

/// sel.First().Attr(name), "" when missing.
pub(super) fn first_attr(el: ElementRef, s: &Selector, name: &str) -> String {
    el.select(s).next().and_then(|e| e.attr(name)).unwrap_or("").to_string()
}

/// Go: resolveURL ("" for a blank reference).
pub(super) fn resolve(base: &str, reference: &str) -> String {
    if reference.trim().is_empty() {
        return String::new();
    }
    resolve_url(base, reference)
}

/// url.Parse(resolveURL(page, href)).Query().Get(key)
pub(super) fn href_query(page: &str, href: &str, key: &str) -> String {
    url::Url::parse(&resolve(page, href))
        .ok()
        .and_then(|u| u.query_pairs().find(|(k, _)| k == key).map(|(_, v)| v.into_owned()))
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// The record every max_page listing builds from one `li`.
pub(super) fn listing_record(number: &str, name: String, set_code: String, language: &str, rarity: String, href: &str, image_url: String) -> CardRecord {
    let mut record = CardRecord {
        source_card_id: number.into(),
        name,
        set_code: set_code.clone(),
        set_name: set_code.clone(),
        collector_number: number.into(),
        language: language.into(),
        rarity: rarity.clone(),
        metadata: Some(json!({"detail_href": href})),
        ..Default::default()
    };
    if !image_url.is_empty() {
        record.images = vec![ImageRecord { source_image_id: format!("{number}:front"), kind: "front".into(), url: image_url }];
    }
    record.printings = vec![PrintingRecord {
        source_printing_id: number.into(),
        set_code: set_code.clone(),
        set_name: set_code,
        collector_number: number.into(),
        rarity,
        language: language.into(),
        source_image_ids: image_ids(&record.images),
        ..Default::default()
    }];
    record
}

/// Name fallbacks shared by the listings: img title, img alt, then the number.
pub(super) fn name_or_image(item: ElementRef, name: String, number: &str) -> String {
    static IMG: LazyLock<Selector> = LazyLock::new(|| sel("img"));
    let mut name = name;
    if name.is_empty() {
        name = first_attr(item, &IMG, "title");
    }
    if name.is_empty() {
        name = first_attr(item, &IMG, "alt");
    }
    if name.is_empty() {
        name = number.into();
    }
    name
}

fn parse_holo_page(html: &str, page_url: &str, seen: &mut HashSet<String>) -> Vec<CardRecord> {
    static LI: LazyLock<Selector> = LazyLock::new(|| sel("li"));
    static LINK: LazyLock<Selector> = LazyLock::new(|| sel(r#"a[href*="cardlist"]"#));
    static NUMBER: LazyLock<Selector> = LazyLock::new(|| sel(".number"));
    static NAME: LazyLock<Selector> = LazyLock::new(|| sel(".name"));
    static TTL: LazyLock<Selector> = LazyLock::new(|| sel(".ttl"));
    static IMG: LazyLock<Selector> = LazyLock::new(|| sel("img"));
    let doc = Html::parse_document(html);
    let mut out = Vec::new();
    for item in doc.select(&LI) {
        let href = first_attr(item, &LINK, "href");
        let mut number = first_text(item, &NUMBER);
        if number.is_empty() && !href.is_empty() {
            number = href_query(page_url, &href, "id");
        }
        if number.is_empty() || !seen.insert(number.clone()) {
            continue;
        }
        let mut name = first_text(item, &NAME);
        if name.is_empty() {
            name = first_text(item, &TTL);
        }
        let name = name_or_image(item, name, &number);
        let image_path = first_attr(item, &IMG, "src");
        let mut rarity = holo_definition_value(item, "レアリティ");
        if rarity.is_empty() {
            rarity = "Normal".into();
        }
        let set_code = match number.find('-') {
            Some(i) if i > 0 => number[..i].to_string(),
            _ => "hololive".into(),
        };
        out.push(listing_record(&number, name, set_code, "ja", rarity, &href, resolve(page_url, &image_path)));
    }
    out
}

fn holo_definition_value(item: ElementRef, label: &str) -> String {
    static DL: LazyLock<Selector> = LazyLock::new(|| sel("dl"));
    static DT: LazyLock<Selector> = LazyLock::new(|| sel("dt"));
    for definition in item.select(&DL) {
        let mut value = String::new();
        for term in definition.select(&DT) {
            if term.text().collect::<String>().trim() == label {
                // dt.NextFiltered("dd"): the next element sibling, if it is a dd.
                value = term
                    .next_siblings()
                    .find_map(ElementRef::wrap)
                    .filter(|e| e.value().name() == "dd")
                    .map(|e| e.text().collect::<String>().trim().to_string())
                    .unwrap_or_default();
                break;
            }
        }
        if !value.is_empty() {
            return value;
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    #[tokio::test]
    async fn hololive_provider() {
        let base = serve(|r| match r.path.as_str() {
            "/cardlist/cardsearch/" => Resp::ok(
                r#"
				<html>
				<script>var max_page = 1;</script>
				<ul>
					<li class="ex-item">
						<a href="/cardlist/?id=3041&view=text">
							<div class="img w100"><img src="/wp-content/images/cardlist/hSD20/hSD20-014_U.png" alt="Megaphone"></div>
							<div class="center-Txtarea txt">
								<p class="number">hSD20-014</p>
								<p class="name">百灯キョーコの拡声器</p>
								<div class="info">
									<dl>
										<dt>レアリティ</dt>
										<dd>U</dd>
									</dl>
								</div>
							</div>
						</a>
					</li>
				</ul>
				</html>
			"#,
            ),
            _ => Resp::not_found(),
        })
        .await;
        let p = HololiveProvider { http: test_http(), base_url: base.clone(), ..Default::default() };
        let (records, result) = fetch_records(&p).await;
        assert_eq!(records.len(), 1);
        assert_eq!((records[0].name.as_str(), records[0].rarity.as_str(), records[0].set_code.as_str()), ("百灯キョーコの拡声器", "U", "hSD20"));
        assert_eq!(records[0].images[0].url, format!("{base}/wp-content/images/cardlist/hSD20/hSD20-014_U.png"));
        assert_golden("TestHololiveProvider", &p, &records, &result, &base);
    }

    #[tokio::test]
    async fn without_page_count_is_partial() {
        let base = serve(|_| Resp::ok("<html><ul></ul></html>")).await;
        let p = HololiveProvider { http: test_http(), base_url: base.clone(), ..Default::default() };
        let (records, result) = fetch_records(&p).await;
        assert!(!result.complete_snapshot);
        assert_golden("TestPagedProvidersWithoutPageCountArePartial__hololive", &p, &records, &result, &base);
    }

    #[test]
    fn max_page_pattern() {
        assert_eq!(max_page("x max_page y; var max_page = 12;"), Some(12));
        assert_eq!(max_page("max_page=3"), Some(3));
        assert_eq!(max_page("no count"), None);
    }

    #[tokio::test]
    async fn pages_emit_in_order_and_dedupe() {
        let base = serve(|r| {
            let li = |n: &str| format!(r#"<li><p class="number">{n}</p><p class="name">N{n}</p></li>"#);
            if r.path == "/cardlist/cardsearch/" {
                Resp::ok(format!("<script>var max_page = 4;</script>{}", li("A-1")))
            } else {
                let page = r.query_get("page");
                Resp::ok(format!("{}{}", li(&format!("A-{page}")), li("A-1")))
            }
        })
        .await;
        let p = HololiveProvider { http: test_http(), base_url: base, ..Default::default() };
        let (records, result) = fetch_records(&p).await;
        let ids: Vec<_> = records.iter().map(|r| r.source_card_id.as_str()).collect();
        assert_eq!(ids, ["A-1", "A-2", "A-3", "A-4"]);
        assert!(result.complete_snapshot);
    }
}
