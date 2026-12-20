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

//! Go: source/vanguard.go
use super::hololive::{PagedSite, first_attr, first_text, href_query, listing_record, name_or_image, resolve, sel, text_all};
use super::*;
use crate::catalog::{BoxFut, Game, Provider, sync::Emit};
use scraper::Html;
use std::collections::HashSet;

#[derive(Clone, Default)]
pub struct VanguardProvider {
    pub http: HttpOptions,
    pub base_url: String,
    pub max_pages: i64,
}

impl Provider for VanguardProvider {
    fn id(&self) -> String {
        "cardfight_vanguard".into()
    }
    fn game(&self) -> Game {
        Game::CardfightVanguard
    }
    fn fetch<'a>(&'a self, ctx: &'a Ctx, request: FetchRequest, emit: &'a Emit) -> BoxFut<'a, Result<FetchResult>> {
        Box::pin(async move {
            let mut base = self.base_url.trim_end_matches('/').to_string();
            if base.is_empty() {
                base = "https://en.cf-vanguard.com".into();
            }
            let site = PagedSite {
                label: "vanguard",
                first_url: format!("{base}/cardlist/cardsearch/"),
                page_url: format!("{base}/cardlist/cardsearch_ex?view=text&page="),
                max_pages: self.max_pages,
                parse: parse_page,
            };
            site.fetch(ctx, &self.http, request, emit).await
        })
    }
}

fn parse_page(html: &str, page_url: &str, seen: &mut HashSet<String>) -> Vec<CardRecord> {
    let doc = Html::parse_document(html);
    let (li, link, number_sel, h5, img, status) = (sel("li"), sel(r#"a[href*="cardno="]"#), sel(".number"), sel("h5"), sel("img"), sel(".status"));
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
        let name = name_or_image(item, first_text(item, &h5), &number);
        let image_path = first_attr(item, &img, "src");
        let rarity = rarity(&text_all(item, &status));
        out.push(listing_record(&number, name, set_code(&number), "en", rarity, &href, resolve(page_url, &image_path)));
    }
    out
}

fn rarity(status: &str) -> String {
    for part in status.split('｜') {
        let p = part.trim();
        for r in ["SEC", "FFR", "FR", "DSR", "SP", "RRR", "RR", "R", "C", "PR", "ORR", "SR", "Re"] {
            if p.to_lowercase() == r.to_lowercase() {
                return r.into();
            }
        }
    }
    "Normal".into()
}

fn set_code(number: &str) -> String {
    for sep in ['/', '-'] {
        if let Some(i) = number.find(sep)
            && i > 0
        {
            return number[..i].to_string();
        }
    }
    "Vanguard".into()
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    #[tokio::test]
    async fn vanguard_provider() {
        let base = serve(|r| match r.path.as_str() {
            "/cardlist/cardsearch/" => Resp::ok(
                r#"
				<html>
				<script>var max_page = 1;</script>
				<ul>
					<li class="ex-item">
						<a href="/cardlist/?cardno=BCS2022/VGV01EN&view=text">
							<div class="image">
								<img src="/wordpress/wp-content/images/cardlist/bcs2022/bcs2022_vgv01.png" class="cardimage" alt="Nightmare Doll, Tosca">
							</div>
							<div class="text">
								<div class="number">BCS2022/VGV01EN</div>
								<h5>Nightmare Doll, Tosca</h5>
								<div class="status">Normal Unit｜Pale Moon｜Grade 1｜RRR</div>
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
        let p = VanguardProvider { http: test_http(), base_url: base.clone(), ..Default::default() };
        let (records, result) = fetch_records(&p).await;
        assert_eq!(records.len(), 1);
        assert_eq!((records[0].rarity.as_str(), records[0].set_code.as_str()), ("RRR", "BCS2022"));
        assert_golden("TestVanguardProvider", &p, &records, &result, &base);
    }

    #[tokio::test]
    async fn without_page_count_is_partial() {
        let base = serve(|_| Resp::ok("<html><ul></ul></html>")).await;
        let p = VanguardProvider { http: test_http(), base_url: base.clone(), ..Default::default() };
        let (records, result) = fetch_records(&p).await;
        assert!(!result.complete_snapshot);
        assert_golden("TestPagedProvidersWithoutPageCountArePartial__cardfight_vanguard", &p, &records, &result, &base);
    }
}
