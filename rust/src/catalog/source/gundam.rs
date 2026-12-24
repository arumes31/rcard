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

//! Go: source/gundam.go
use super::dbs::{CardItem, card_items};
use super::onepiece_official::*;
use super::*;
use crate::catalog::{BoxFut, Game, Provider, sync::Emit};
use scraper::Html;
use serde_json::json;
use std::collections::HashSet;

#[derive(Clone, Default)]
pub struct GundamOfficialProvider {
    pub http: HttpOptions,
    pub base_url: String,
}

fn root(body: &str) -> (Vec<Series>, Vec<CardItem>) {
    let doc = Html::parse_document(body);
    let mut packages = series_options(&doc, r#".js-selectBtn-package[data-val], select[name="package"] option[value]"#, &["data-val", "value"]);
    if packages.is_empty() && count(&doc, "li.cardItem") > 0 {
        packages.push(Series { id: String::new(), name: "Gundam Card Game".into(), code: "GD01".into() });
    }
    (packages, card_items(&doc))
}

impl Provider for GundamOfficialProvider {
    fn id(&self) -> String {
        "gundam_official".into()
    }
    fn game(&self) -> Game {
        Game::Gundam
    }
    fn fetch<'a>(&'a self, ctx: &'a Ctx, request: FetchRequest, emit: &'a Emit) -> BoxFut<'a, Result<FetchResult>> {
        Box::pin(async move {
            let base = base_url(&self.base_url, "https://www.gundam-gcg.com/en/cards");
            let root_url = format!("{base}/");
            let (body, meta) = get_document(ctx, &self.http, &root_url, &request).await?;
            let mut result = first_result(&meta);
            let Some(body) = body else { return Ok(result) };
            let (packages, mut root_cards) = root(&body);
            if packages.is_empty() {
                return Err(Error::new("gundam official: no package options found; upstream layout may have changed"));
            }
            let mut seen = HashSet::new();
            for (index, item) in packages.iter().enumerate() {
                if index > 0 {
                    wait_request_delay(ctx, self.http.request_delay).await?;
                }
                let mut package_url = root_url.clone();
                let cards = if item.id.is_empty() {
                    std::mem::take(&mut root_cards)
                } else {
                    package_url = format!("{base}/index.php?package={}", query_escape(&item.id));
                    let (page, _) = get_document(ctx, &self.http, &package_url, &FetchRequest::default())
                        .await
                        .map_err(|e| e.wrap(format!("gundam official package {}", item.id)))?;
                    card_items(&Html::parse_document(&page.unwrap_or_default()))
                };
                for card in cards {
                    let mut name = card.alt.trim().to_string();
                    let image_url = resolve(&package_url, &card.image_path);
                    let mut card_id = String::new();
                    if !card.detail_href.is_empty() {
                        card_id = query_param(&card.detail_href, "detailSearch");
                        if card_id.is_empty() {
                            card_id = query_param(&card.detail_href, "card_no");
                        }
                    }
                    if card_id.is_empty() && !card.image_path.is_empty() {
                        // Fallback: the image file name (strip query string before extension).
                        let filename = card.image_path.rsplit('/').next().unwrap_or("").split('?').next().unwrap_or("");
                        let trimmed = filename.strip_suffix(".webp").or_else(|| filename.strip_suffix(".png")).unwrap_or(filename);
                        card_id = trimmed.to_string();
                    }
                    if card_id.is_empty() || !seen.insert(card_id.clone()) {
                        continue;
                    }
                    let visual_id = card_id;
                    let collector_number = visual_id.split('_').next().unwrap_or("").to_string();
                    if name.is_empty() {
                        name = collector_number.clone();
                    }
                    let variant = if visual_id.contains("_p") { "Parallel" } else { "Normal" };
                    let mut set_code = item.code.clone();
                    if set_code.is_empty() || set_code == item.id {
                        set_code = collector_number.split_once('-').map_or("GD".to_string(), |(a, _)| a.to_string());
                    }
                    let record = bandai_record(
                        &visual_id,
                        &name,
                        &set_code,
                        &item.name,
                        &collector_number,
                        "",
                        variant,
                        &image_url,
                        json!({"package_id": item.id, "visual_id": visual_id}),
                    );
                    emit_record(emit, record, &mut result).await?;
                }
            }
            Ok(result)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    #[tokio::test]
    async fn gundam() {
        let base = serve(|r| {
            if r.query_get("package") == "616101" {
                return Resp::ok(
                    r#"
				<div class="resultTxt"><span class="num">2</span>cards found.</div>
				<ul class="cardList">
					<li class="cardItem">
						<a class="cardStr" data-src="detail.php?detailSearch=GD01-001">
							<img data-src="../images/cards/card/GD01-001.webp?261016" alt="Gundam">
						</a>
					</li>
					<li class="cardItem">
						<a class="cardStr" data-src="detail.php?detailSearch=GD01-001_p1">
							<img data-src="../images/cards/card/GD01-001_p1.webp?261016" alt="Gundam">
						</a>
					</li>
				</ul>
			"#,
                );
            }
            Resp::ok(
                r#"
			<div class="filterListItems">
				<a href="javascript:void(0);" class="js-selectBtn-package" data-val="616101">Newtype Rising [GD01]</a>
			</div>
		"#,
            )
        })
        .await;
        let p = GundamOfficialProvider { http: test_http(), base_url: base.clone() };
        let (records, result) = fetch_records(&p).await;
        assert_eq!(result.count, 2);
        assert_eq!((records[0].set_code.as_str(), records[1].collector_number.as_str()), ("GD01", "GD01-001"));
        assert_golden("TestGundamOfficialProvider", &p, &records, &result, &base);
    }
}
