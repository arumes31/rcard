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

//! Go: source/universus.go (UVS Ultra listing, POST pages of 50).
use super::hololive::{first_attr, first_text, sel, text_all};
use super::*;
use crate::catalog::{BoxFut, Game, ImageRecord, PrintingRecord, Provider, SyncMode, sync::Emit};
use scraper::Html;
use serde_json::json;
use std::collections::HashSet;

#[derive(Clone, Default)]
pub struct UniVersusProvider {
    pub http: HttpOptions,
    pub base_url: String,
    pub image_base_url: String,
    pub max_pages: i64,
}

const BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";

impl Provider for UniVersusProvider {
    fn id(&self) -> String {
        "universus".into()
    }
    fn game(&self) -> Game {
        Game::UniVersus
    }
    fn fetch<'a>(&'a self, ctx: &'a Ctx, request: FetchRequest, emit: &'a Emit) -> BoxFut<'a, Result<FetchResult>> {
        Box::pin(async move {
            let mut base = self.base_url.trim_end_matches('/').to_string();
            if base.is_empty() {
                base = "https://uvsultra.online".into();
            }
            let mut image_base = self.image_base_url.trim_end_matches('/').to_string();
            if image_base.is_empty() {
                image_base = format!("{base}/images/extensions");
            }
            let mut result = FetchResult { complete_snapshot: true, ..Default::default() };
            let (doc, meta) = self.post_page(ctx, &base, 0, &request).await?;
            result.etag = meta.etag;
            result.last_modified = meta.last_modified;
            result.not_modified = meta.not_modified;
            let Some(doc) = doc else { return Ok(result) };

            let mut total_items = total_count(&doc);
            if total_items < 1 {
                total_items = 50;
                result.complete_snapshot = false; // unknown catalog size: the first page proves nothing
            }
            let mut total_pages = total_items.saturating_add(49) / 50;
            if self.max_pages > 0 && total_pages > self.max_pages {
                total_pages = self.max_pages;
                result.complete_snapshot = false;
            } else if request.mode == Some(SyncMode::Incremental) && self.max_pages <= 0 && total_pages > 5 {
                total_pages = 5; // incremental mode checks the first 5 pages (250 cards)
                result.complete_snapshot = false;
            }

            let mut seen = HashSet::new();
            for record in parse_page(&doc, &image_base, &mut seen) {
                emit_record(emit, record, &mut result).await?;
            }
            for page in 1..total_pages {
                ctx.check()?;
                wait_request_delay(ctx, self.http.request_delay).await?;
                let (doc, _) = self.post_page(ctx, &base, page, &FetchRequest::default()).await.map_err(|e| e.wrap(format!("universus page {page}")))?;
                for record in parse_page(&doc.unwrap_or_default(), &image_base, &mut seen) {
                    emit_record(emit, record, &mut result).await?;
                }
            }
            Ok(result)
        })
    }
}

impl UniVersusProvider {
    async fn post_page(&self, ctx: &Ctx, base: &str, page: i64, fetch: &FetchRequest) -> Result<(Option<String>, ResponseMeta)> {
        let endpoint = format!("{base}/listing_cards.php");
        let ua = if self.http.user_agent.trim().is_empty() { BROWSER_UA } else { &self.http.user_agent };
        let mut req = self
            .http
            .client()
            .post(&endpoint)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .header("User-Agent", ua)
            .body(encode_query(&[("page", &page.to_string())]));
        if !fetch.etag.is_empty() {
            req = req.header("If-None-Match", &fetch.etag);
        }
        if !fetch.last_modified.is_empty() {
            req = req.header("If-Modified-Since", &fetch.last_modified);
        }
        let mut resp = ctx.run(req.send()).await?.map_err(|e| Error::new(format!("universus: POST {endpoint}: {}", transport_error(&e))))?;
        let header = |n: &str| resp.headers().get(n).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        let meta = ResponseMeta { etag: header("ETag"), last_modified: header("Last-Modified"), not_modified: resp.status() == reqwest::StatusCode::NOT_MODIFIED };
        if meta.not_modified {
            return Ok((None, meta));
        }
        if !resp.status().is_success() {
            return Err(Error::new(format!("universus: POST {endpoint} returned status {}", status_text(resp.status()))));
        }
        let max = self.http.max_body_bytes();
        let body = read_limited(ctx, &mut resp, max.saturating_add(1))
            .await?
            .map_err(|e| Error::new(format!("universus: reading {endpoint}: {e}")))?;
        if body.len() as i64 > max {
            return Err(Error::new(format!("universus: response from {endpoint} exceeds {max} bytes")));
        }
        Ok((Some(String::from_utf8_lossy(&body).into_owned()), meta))
    }
}

/// Go: regexp `(\d+)\s*(?:cartes|Results)` + Atoi.
fn total_count(html: &str) -> i64 {
    let b = html.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if !b[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        let mut j = i;
        while j < b.len() && b[j].is_ascii_whitespace() {
            j += 1;
        }
        if b[j..].starts_with(b"cartes") || b[j..].starts_with(b"Results") {
            return html[start..i].parse().unwrap_or(0);
        }
    }
    0
}

/// Go: regexp `preview2\('([^']+)',\s*'([^']+)'`.
fn preview(onmouse: &str) -> Option<(String, String)> {
    let mut rest = onmouse;
    while let Some(i) = rest.find("preview2('") {
        rest = &rest[i + "preview2('".len()..];
        let end = rest.find('\'')?;
        let ext = &rest[..end];
        if ext.is_empty() {
            continue;
        }
        let after = &rest[end + 1..];
        let Some(after) = after.strip_prefix(',') else { continue };
        let after = after.trim_start_matches(|c: char| c.is_ascii_whitespace());
        let Some(after) = after.strip_prefix('\'') else { continue };
        if let Some(e2) = after.find('\'')
            && e2 > 0
        {
            return Some((ext.to_string(), after[..e2].to_string()));
        }
    }
    None
}

fn parse_page(html: &str, image_base: &str, seen: &mut HashSet<String>) -> Vec<CardRecord> {
    static CARD_SEL: std::sync::LazyLock<scraper::Selector> = std::sync::LazyLock::new(|| sel("div.card"));
    static HOVER: std::sync::LazyLock<scraper::Selector> = std::sync::LazyLock::new(|| sel(r#"div[onmouseover*="preview"]"#));
    static TITLE: std::sync::LazyLock<scraper::Selector> = std::sync::LazyLock::new(|| sel(".card_title h1"));
    static INFO: std::sync::LazyLock<scraper::Selector> = std::sync::LazyLock::new(|| sel(".card-important-info"));
    let doc = Html::parse_document(html);
    let mut out = Vec::new();
    for card in doc.select(&CARD_SEL) {
        let onmouse = first_attr(card, &HOVER, "onmouseover");
        let (ext, num) = preview(&onmouse).map(|(e, n)| (e.trim().to_string(), n.trim().to_string())).unwrap_or_default();
        let card_id = if !ext.is_empty() && !num.is_empty() { format!("{ext}-{num}") } else { first_text(card, &TITLE) };
        if card_id.is_empty() || !seen.insert(card_id.clone()) {
            continue;
        }
        let mut name = first_text(card, &TITLE);
        if name.is_empty() {
            name = card_id.clone();
        }
        let rarity = rarity(&text_all(card, &INFO));
        let mut set_code = ext.to_uppercase();
        if set_code.is_empty() {
            set_code = "UniVersus".into();
        }
        let mut record = CardRecord {
            source_card_id: card_id.clone(),
            name,
            set_code: set_code.clone(),
            set_name: set_code.clone(),
            collector_number: num.clone(),
            language: "en".into(),
            rarity: rarity.clone(),
            metadata: Some(json!({"extension": ext, "number": num})),
            ..Default::default()
        };
        if !ext.is_empty() && !num.is_empty() {
            record.images = vec![ImageRecord { source_image_id: format!("{card_id}:front"), kind: "front".into(), url: format!("{image_base}/{ext}/{num}-preview.jpg") }];
        }
        record.printings = vec![PrintingRecord {
            source_printing_id: card_id,
            set_code: set_code.clone(),
            set_name: set_code,
            collector_number: num,
            language: "en".into(),
            rarity,
            source_image_ids: image_ids(&record.images),
            ..Default::default()
        }];
        out.push(record);
    }
    out
}

fn rarity(info: &str) -> String {
    for r in ["Ultra Rare", "Secret Rare", "Super Rare", "Extra Rare", "Starter Exclusive", "Rare", "Uncommon", "Common", "Promo"] {
        if info.contains(r) {
            return r.into();
        }
    }
    "Normal".into()
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    #[tokio::test]
    async fn universus_provider() {
        let base = serve(|r| {
            if r.path != "/listing_cards.php" {
                return Resp::not_found();
            }
            assert_eq!(r.method, "POST");
            Resp::ok(
                r#"
			<div class="debug">1 cartes</div>
			<div class="card even">
				<div onmouseover="preview2('ft01', '051', 'attack');">
					<div class="card_infos">
						<div class="card_title">
							<h1>Iron Dragon's Scales</h1>
							<div class="card-important-info">
								<span class="label lc-label card-list-attack">Attack</span><br />
								Common
							</div>
						</div>
					</div>
				</div>
			</div>
		"#,
            )
        })
        .await;
        let p = UniVersusProvider { http: test_http(), base_url: base.clone(), image_base_url: "https://uvsultra.online/images/extensions".into(), ..Default::default() };
        let (records, result) = fetch_records(&p).await;
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].images[0].url, "https://uvsultra.online/images/extensions/ft01/051-preview.jpg");
        assert_golden("TestUniVersusProvider", &p, &records, &result, &base);
    }

    #[tokio::test]
    async fn without_page_count_is_partial() {
        let base = serve(|_| Resp::ok("<html><ul></ul></html>")).await;
        let p = UniVersusProvider { http: test_http(), base_url: base.clone(), ..Default::default() };
        let (records, result) = fetch_records(&p).await;
        assert!(!result.complete_snapshot);
        assert_golden("TestPagedProvidersWithoutPageCountArePartial__universus", &p, &records, &result, &base);
    }

    #[test]
    fn patterns() {
        assert_eq!(total_count("page 2 of 1234 Results"), 1234);
        assert_eq!(total_count("12x 7\n cartes"), 7);
        assert_eq!(total_count("none"), 0);
        assert_eq!(preview("preview2('ft01', '051', 'x')"), Some(("ft01".into(), "051".into())));
        assert_eq!(preview("preview2('', 'a') preview2('b',  'c')"), Some(("b".into(), "c".into())));
    }
}
