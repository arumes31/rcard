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

//! Go: source/shadowverse.go
use super::hololive::{PagedSite, first_attr, first_text, href_query, listing_record, name_or_image, resolve, sel};
use super::*;
use crate::catalog::{BoxFut, Game, Provider, sync::Emit};
use scraper::Html;
use std::collections::HashSet;

#[derive(Clone, Default)]
pub struct ShadowverseEvolveProvider {
    pub http: HttpOptions,
    pub base_url: String,
    pub max_pages: i64,
}

impl Provider for ShadowverseEvolveProvider {
    fn id(&self) -> String {
        "shadowverse_evolve".into()
    }
    fn game(&self) -> Game {
        Game::ShadowverseEvolve
    }
    fn fetch<'a>(&'a self, ctx: &'a Ctx, request: FetchRequest, emit: &'a Emit) -> BoxFut<'a, Result<FetchResult>> {
        Box::pin(async move {
            let mut base = self.base_url.trim_end_matches('/').to_string();
            if base.is_empty() {
                base = "https://en.shadowverse-evolve.com".into();
            }
            let site = PagedSite {
                label: "shadowverse",
                first_url: format!("{base}/cards/searchresults/?sort=new"),
                page_url: format!("{base}/cards/searchresults_ex?view=text&page="),
                max_pages: self.max_pages,
                parse: parse_page,
            };
            site.fetch(ctx, &self.http, request, emit).await
        })
    }
}

fn parse_page(html: &str, page_url: &str, seen: &mut HashSet<String>) -> Vec<CardRecord> {
    let doc = Html::parse_document(html);
    let (li, link, number_sel, ttl, img, status) = (sel("li"), sel(r#"a[href*="cardno="]"#), sel(".number"), sel(".ttl"), sel("img"), sel(".status .status-Item"));
    let mut out = Vec::new();
    for item in doc.select(&li) {
        let href = first_attr(item, &link, "href");
        let mut number = first_text(item, &number_sel);
        if number.is_empty() && !href.is_empty() {
            number = href_query(page_url, &href, "cardno");
        }
        if number.is_empty() || !seen.insert(number.clone()) {
            continue;
        }
        let name = name_or_image(item, first_text(item, &ttl), &number);
        let image_path = first_attr(item, &img, "src");
        let mut rarity = String::new();
        for s in item.select(&status) {
            let txt = s.text().collect::<String>().trim().to_string();
            if matches!(txt.as_str(), "Bronze" | "Silver" | "Gold" | "Legendary" | "Leader" | "Token" | "Special" | "PR") {
                rarity = txt;
            }
        }
        if rarity.is_empty() {
            rarity = "Normal".into();
        }
        let set_code = match number.find('-') {
            Some(i) if i > 0 => number[..i].to_string(),
            _ => "Shadowverse".into(),
        };
        out.push(listing_record(&number, name, set_code, "en", rarity, &href, resolve(page_url, &image_path)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    #[tokio::test]
    async fn shadowverse_provider() {
        let base = serve(|r| match r.path.as_str() {
            "/cards/searchresults/" => Resp::ok(
                r#"
				<html>
				<script>var max_page = 1;</script>
				<ul class="cardlist-Result_List">
					<li class="ex-item">
						<a href="/cards/?cardno=BP20-008EN&view=text">
							<div class="img w100"><img src="/wordpress/wp-content/images/cardlist/BP20/BP20-008EN.png" alt="Eradicating Arrow" title="Eradicating Arrow"></div>
							<div class="center-Txtarea txt">
								<p class="number">BP20-008EN</p>
								<p class="ttl">Eradicating Arrow</p>
								<div class="status"><span class="status-Item">Spell</span><span class="status-Item">Gold</span></div>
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
        let p = ShadowverseEvolveProvider { http: test_http(), base_url: base.clone(), ..Default::default() };
        let (records, result) = fetch_records(&p).await;
        assert_eq!(records.len(), 1);
        assert_eq!((records[0].rarity.as_str(), records[0].set_code.as_str()), ("Gold", "BP20"));
        assert_golden("TestShadowverseProvider", &p, &records, &result, &base);
    }

    #[tokio::test]
    async fn without_page_count_is_partial() {
        let base = serve(|_| Resp::ok("<html><ul></ul></html>")).await;
        let p = ShadowverseEvolveProvider { http: test_http(), base_url: base.clone(), ..Default::default() };
        let (records, result) = fetch_records(&p).await;
        assert!(!result.complete_snapshot);
        assert_golden("TestPagedProvidersWithoutPageCountArePartial__shadowverse_evolve", &p, &records, &result, &base);
    }
}
