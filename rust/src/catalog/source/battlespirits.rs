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

//! Go: source/battlespirits.go
use super::onepiece_official::*;
use super::*;
use crate::catalog::{BoxFut, Game, Provider, sync::Emit};
use scraper::Html;
use serde_json::json;
use std::collections::HashSet;

#[derive(Clone, Default)]
pub struct BattleSpiritsSagaOfficialProvider {
    pub http: HttpOptions,
    pub base_url: String,
}

struct BssCard {
    image_path: String,
    detail_href: String,
    alt: String,
}

fn cards(doc: &Html) -> Vec<BssCard> {
    static CARD_IMG: std::sync::LazyLock<scraper::Selector> = std::sync::LazyLock::new(|| sel("li.cardImg"));
    doc.select(&CARD_IMG)
        .map(|card| {
            let mut image_path = first_attr(card, "img", "src");
            if image_path.is_empty() {
                image_path = first_attr(card, "img", "data-src");
            }
            let mut detail_href = first_attr(card, "a", "data-src");
            if detail_href.is_empty() {
                detail_href = first_attr(card, "a", "href");
            }
            BssCard { image_path, detail_href, alt: first_attr(card, "img", "alt") }
        })
        .collect()
}

fn root(body: &str) -> (Vec<Series>, Vec<BssCard>) {
    let doc = Html::parse_document(body);
    let mut series = series_options(&doc, r#"select[name="category"] option[value]"#, &["value"]);
    if series.is_empty() && count(&doc, "li.cardImg") > 0 {
        series.push(Series { id: String::new(), name: "Battle Spirits Saga".into(), code: "BSS01".into() });
    }
    (series, cards(&doc))
}

/// Name and rarity from a card detail page.
fn detail(body: &str) -> (String, String) {
    let doc = Html::parse_document(body);
    let root = doc.root_element();
    let name = first_text(root, ".cardName");
    let rarity = if doc.select(&sel(".infoCol span")).count() > 1 { nth_text(root, ".infoCol span", 1) } else { String::new() };
    (name, rarity)
}

impl Provider for BattleSpiritsSagaOfficialProvider {
    fn id(&self) -> String {
        "battlespirits_official".into()
    }
    fn game(&self) -> Game {
        Game::BattleSpiritsSaga
    }
    fn fetch<'a>(&'a self, ctx: &'a Ctx, request: FetchRequest, emit: &'a Emit) -> BoxFut<'a, Result<FetchResult>> {
        Box::pin(async move {
            let base = base_url(&self.base_url, "https://battlespirits-saga.com/cards");
            let root_url = format!("{base}/");
            let (body, meta) = get_document(ctx, &self.http, &root_url, &request).await?;
            let mut result = first_result(&meta);
            let Some(body) = body else { return Ok(result) };
            let (series, mut root_cards) = root(&body);
            if series.is_empty() {
                return Err(Error::new("battle spirits official: no series options found; upstream layout may have changed"));
            }
            let mut seen = HashSet::new();
            for (index, item) in series.iter().enumerate() {
                if index > 0 {
                    wait_request_delay(ctx, self.http.request_delay).await?;
                }
                let mut series_url = root_url.clone();
                let page_cards = if item.id.is_empty() {
                    std::mem::take(&mut root_cards)
                } else {
                    series_url = format!("{base}/?search=true&category={}&p_flg=on", query_escape(&item.id));
                    let (page, _) = get_document(ctx, &self.http, &series_url, &FetchRequest::default())
                        .await
                        .map_err(|e| e.wrap(format!("battle spirits official series {}", item.id)))?;
                    cards(&Html::parse_document(&page.unwrap_or_default()))
                };
                for card in page_cards {
                    let image_url = resolve(&series_url, &card.image_path);
                    let mut card_no = if card.detail_href.is_empty() { String::new() } else { query_param(&card.detail_href, "card_no") };
                    if card_no.is_empty() && !card.image_path.is_empty() {
                        let filename = card.image_path.rsplit('/').next().unwrap_or("");
                        let trimmed = filename.strip_suffix(".png").unwrap_or(filename);
                        card_no = trimmed.strip_suffix(".webp").unwrap_or(trimmed).to_string();
                    }
                    if card_no.is_empty() || !seen.insert(card_no.clone()) {
                        continue;
                    }
                    let visual_id = card_no;
                    let collector_number = visual_id.split('_').next().unwrap_or("").to_string();
                    let mut name = card.alt.trim().to_string();
                    let mut rarity = String::new();
                    // A generic alt ("CARD") means the name lives on the detail page.
                    if (name.eq_ignore_ascii_case("CARD") || name.is_empty()) && !card.detail_href.is_empty() {
                        ctx.check()?;
                        wait_request_delay(ctx, self.http.request_delay).await?;
                        let detail_url = resolve(&series_url, &card.detail_href);
                        match get_document(ctx, &self.http, &detail_url, &FetchRequest::default()).await {
                            Ok((Some(page), _)) => {
                                let (dn, dr) = detail(&page);
                                if !dn.is_empty() {
                                    name = dn;
                                }
                                rarity = dr;
                            }
                            Ok((None, _)) => {}
                            Err(e) => {
                                if let Some(ce) = ctx.err() {
                                    return Err(ce);
                                }
                                if !is_not_found(&e) {
                                    result.complete_snapshot = false;
                                }
                            }
                        }
                    }
                    if name.is_empty() || name.eq_ignore_ascii_case("CARD") {
                        name = collector_number.clone();
                    }
                    let variant = if visual_id.contains("_p") { "Parallel" } else { "Normal" };
                    let mut set_code = item.code.clone();
                    if set_code.is_empty() || set_code == item.id {
                        set_code = collector_number.split_once('-').map_or("BSS".to_string(), |(a, _)| a.to_string());
                    }
                    let record = bandai_record(
                        &visual_id,
                        &name,
                        &set_code,
                        &item.name,
                        &collector_number,
                        &rarity,
                        variant,
                        &image_url,
                        json!({"series_id": item.id, "visual_id": visual_id}),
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

    const DETAIL: &str = r#"
					<dl class="modalInfoCol">
						<dt>
							<div class="infoCol"><span>BSS06-001</span> | <span>X</span></div>
							<div class="cardName">Absolute Divinity Amaterasu Dragon</div>
						</dt>
					</dl>
				"#;

    #[tokio::test]
    async fn battle_spirits() {
        let base = serve(|r| {
            if r.path.contains("detail.php") {
                return Resp::ok(DETAIL);
            }
            if r.query_get("category") == "575006" {
                return Resp::ok(
                    r#"
				<ul class="cardImgList">
					<li class="cardImg">
						<a class="modalOpen" data-src="detail.php?card_no=BSS06-001" href="javascript:;">
							<img src="../images/cards/card/BSS06-001.png" alt="CARD">
						</a>
					</li>
					<li class="cardImg">
						<a class="modalOpen" data-src="detail.php?card_no=BSS06-001_p4" href="javascript:;">
							<img src="../images/cards/card/BSS06-001_p4.png" alt="CARD">
						</a>
					</li>
				</ul>
			"#,
                );
            }
            Resp::ok(
                r#"
			<select name="category">
				<option value="">Select series</option>
				<option value="575006">[BSS06] GENERATIONAL LINK</option>
			</select>
		"#,
            )
        })
        .await;
        let p = BattleSpiritsSagaOfficialProvider { http: test_http(), base_url: base.clone() };
        let (records, result) = fetch_records(&p).await;
        assert_eq!(result.count, 2);
        assert_eq!((records[0].name.as_str(), records[0].set_code.as_str(), records[0].rarity.as_str()), ("Absolute Divinity Amaterasu Dragon", "BSS06", "X"));
        assert_eq!((records[1].collector_number.as_str(), records[1].printings[0].variant.as_str()), ("BSS06-001", "Parallel"));
        assert_golden("TestBattleSpiritsSagaOfficialProvider", &p, &records, &result, &base);
    }
}
