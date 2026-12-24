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

//! Go: source/dbs.go (Masters and Fusion World official sites).
use super::onepiece_official::*;
use super::*;
use crate::catalog::{BoxFut, Game, Provider, sync::Emit};
use scraper::Html;
use serde_json::json;
use std::collections::HashSet;

#[derive(Clone, Default)]
pub struct DbsMastersOfficialProvider {
    pub http: HttpOptions,
    pub base_url: String,
}

struct MastersCard {
    number: String,
    name: String,
    image_path: String,
    rarity: String,
    series_name: String,
}

fn masters_cards(doc: &Html) -> Vec<MastersCard> {
    static CARD_LIST: std::sync::LazyLock<scraper::Selector> = std::sync::LazyLock::new(|| sel("dl.cardListCol"));
    doc.select(&CARD_LIST)
        .map(|card| MastersCard {
            number: first_text(card, "dt.cardNumber"),
            name: first_text(card, "dd.cardName"),
            image_path: first_attr(card, ".cardimg img", "src"),
            rarity: first_text(card, "dl.rarityCol dd"),
            series_name: first_text(card, "dl.seriesCol dd"),
        })
        .collect()
}

/// The series list plus the cards of the root page (used when a series has no id).
fn masters_root(body: &str) -> (Vec<Series>, Vec<MastersCard>) {
    let doc = Html::parse_document(body);
    let mut series = series_options(&doc, r#"select[name="category_exp"] option[value]"#, &["value"]);
    if series.is_empty() {
        for a in doc.select(&sel(r#"#snaviList a[href*="category="]"#)) {
            let id = query_param(&attr(a, "href"), "category");
            if id.is_empty() {
                continue;
            }
            let name = series_display_name(&a.text().collect::<String>());
            let code = bracketed_code(&name).unwrap_or_else(|| id.clone());
            series.push(Series { id, name, code });
        }
    }
    if series.is_empty() && count(&doc, "dl.cardListCol") > 0 {
        series.push(Series { id: String::new(), name: "Dragon Ball Super Card Game".into(), code: "DBS".into() });
    }
    (series, masters_cards(&doc))
}

impl Provider for DbsMastersOfficialProvider {
    fn id(&self) -> String {
        "dbs_official".into()
    }
    fn game(&self) -> Game {
        Game::DragonBallSuper
    }
    fn fetch<'a>(&'a self, ctx: &'a Ctx, request: FetchRequest, emit: &'a Emit) -> BoxFut<'a, Result<FetchResult>> {
        Box::pin(async move {
            let base = base_url(&self.base_url, "https://www.dbs-cardgame.com/us-en/cardlist");
            let root = format!("{base}/?search=true");
            let (body, meta) = get_document(ctx, &self.http, &root, &request).await?;
            let mut result = first_result(&meta);
            let Some(body) = body else { return Ok(result) };
            let (series, mut root_cards) = masters_root(&body);
            if series.is_empty() {
                return Err(Error::new("dbs official: no series options found; upstream layout may have changed"));
            }
            let mut seen = HashSet::new();
            for (index, item) in series.iter().enumerate() {
                if index > 0 {
                    wait_request_delay(ctx, self.http.request_delay).await?;
                }
                let mut series_url = root.clone();
                let cards = if item.id.is_empty() {
                    std::mem::take(&mut root_cards)
                } else {
                    series_url = format!("{base}/?search=true&category={}", query_escape(&item.id));
                    let (page, _) = get_document(ctx, &self.http, &series_url, &FetchRequest::default())
                        .await
                        .map_err(|e| e.wrap(format!("dbs official series {}", item.id)))?;
                    masters_cards(&Html::parse_document(&page.unwrap_or_default()))
                };
                for card in cards {
                    if card.number.is_empty() || card.name.is_empty() || !seen.insert(card.number.clone()) {
                        continue;
                    }
                    let visual_id = card.number.clone();
                    let image_url = resolve(&series_url, &card.image_path);
                    let series_name = if card.series_name.is_empty() { item.name.clone() } else { card.series_name };
                    let mut set_code = item.code.clone();
                    if set_code.is_empty() || set_code == item.id {
                        set_code = card.number.split_once('-').map_or("DBS".to_string(), |(a, _)| a.to_string());
                    }
                    let collector_number = card.number.split('_').next().unwrap_or("").to_string();
                    let variant = if card.number.contains('_') { "Parallel" } else { "Normal" };
                    let record = bandai_record(
                        &visual_id,
                        &card.name,
                        &set_code,
                        &series_name,
                        &collector_number,
                        &card.rarity,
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

#[derive(Clone, Default)]
pub struct DbsFusionWorldOfficialProvider {
    pub http: HttpOptions,
    pub base_url: String,
}

/// Raw fields of an `li.cardItem` (shared with Gundam's identical markup).
pub(super) struct CardItem {
    pub alt: String,
    pub image_path: String,
    pub detail_href: String,
}

pub(super) fn card_items(doc: &Html) -> Vec<CardItem> {
    static CARD_ITEM: std::sync::LazyLock<scraper::Selector> = std::sync::LazyLock::new(|| sel("li.cardItem"));
    doc.select(&CARD_ITEM)
        .map(|card| {
            let mut image_path = first_attr(card, "img", "data-src");
            if image_path.is_empty() {
                image_path = first_attr(card, "img", "src");
            }
            let mut detail_href = first_attr(card, "a.cardStr", "data-src");
            if detail_href.is_empty() {
                detail_href = first_attr(card, "a.cardStr", "href");
            }
            CardItem { alt: first_attr(card, "img", "alt"), image_path, detail_href }
        })
        .collect()
}

fn fusion_root(body: &str) -> (Vec<Series>, Vec<CardItem>) {
    let doc = Html::parse_document(body);
    let mut series = series_options(&doc, r#".filterListItems li a[data-val], select[name="category[]"] option[value]"#, &["data-val", "value"]);
    if series.is_empty() && count(&doc, "li.cardItem") > 0 {
        series.push(Series { id: String::new(), name: "Fusion World".into(), code: "FB01".into() });
    }
    (series, card_items(&doc))
}

impl Provider for DbsFusionWorldOfficialProvider {
    fn id(&self) -> String {
        "dbs_fusion_world_official".into()
    }
    fn game(&self) -> Game {
        Game::DragonBallFusionWorld
    }
    fn fetch<'a>(&'a self, ctx: &'a Ctx, request: FetchRequest, emit: &'a Emit) -> BoxFut<'a, Result<FetchResult>> {
        Box::pin(async move {
            let base = base_url(&self.base_url, "https://www.dbs-cardgame.com/fw/en/cardlist");
            let root = format!("{base}/");
            let (body, meta) = get_document(ctx, &self.http, &root, &request).await?;
            let mut result = first_result(&meta);
            let Some(body) = body else { return Ok(result) };
            let (categories, mut root_cards) = fusion_root(&body);
            if categories.is_empty() {
                return Err(Error::new("dbs fusion world: no category options found; upstream layout may have changed"));
            }
            let mut seen = HashSet::new();
            for (index, item) in categories.iter().enumerate() {
                if index > 0 {
                    wait_request_delay(ctx, self.http.request_delay).await?;
                }
                let mut page_url = root.clone();
                let cards = if item.id.is_empty() {
                    std::mem::take(&mut root_cards)
                } else {
                    page_url = format!("{base}/?search=true&category%5B0%5D={}", query_escape(&item.id));
                    let (page, _) = get_document(ctx, &self.http, &page_url, &FetchRequest::default())
                        .await
                        .map_err(|e| e.wrap(format!("dbs fusion world category {}", item.id)))?;
                    card_items(&Html::parse_document(&page.unwrap_or_default()))
                };
                for card in cards {
                    let alt = card.alt.trim();
                    let image_url = resolve(&page_url, &card.image_path);
                    let (mut collector_number, mut name) = (String::new(), String::new());
                    if !alt.is_empty() {
                        let mut parts = alt.splitn(2, ' ');
                        collector_number = parts.next().unwrap_or("").to_string();
                        name = parts.next().map(|s| s.trim().to_string()).unwrap_or_default();
                    }
                    let mut p_suffix = String::new();
                    if !card.detail_href.is_empty() {
                        let cn = query_param(&card.detail_href, "card_no");
                        if !cn.is_empty() && collector_number.is_empty() {
                            collector_number = cn;
                        }
                        p_suffix = query_param(&card.detail_href, "p");
                    }
                    if collector_number.is_empty() {
                        continue;
                    }
                    if name.is_empty() {
                        name = collector_number.clone();
                    }
                    let mut visual_id = collector_number.clone();
                    if !p_suffix.is_empty() && !visual_id.ends_with(&p_suffix) {
                        visual_id.push_str(&p_suffix);
                    }
                    if !seen.insert(visual_id.clone()) {
                        continue;
                    }
                    let mut set_code = item.code.clone();
                    if set_code.is_empty() || set_code == item.id {
                        set_code = collector_number.split_once('-').map_or("FB".to_string(), |(a, _)| a.to_string());
                    }
                    let variant = if !p_suffix.is_empty() || visual_id.contains("_p") { "Parallel" } else { "Normal" };
                    let record = bandai_record(
                        &visual_id,
                        &name,
                        &set_code,
                        &item.name,
                        &collector_number,
                        "",
                        variant,
                        &image_url,
                        json!({"category_id": item.id, "visual_id": visual_id}),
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
    async fn masters() {
        let base = serve(|r| {
            if r.query_get("category") == "428001" {
                return Resp::ok(
                    r#"
				<dl class="cardListCol">
					<dt class="cardNumber">BT1-001</dt>
					<dd class="cardName">Champa</dd>
					<dd class="leftCol">
						<div class="cardimg"><img src="../../images/cardimg/BT1-001.png" alt="Champa"></div>
						<dl class="seriesCol"><dt>Series</dt><dd>Series 1 Booster ~GALACTIC BATTLE~</dd></dl>
						<dl class="rarityCol"><dt>Rarity</dt><dd>Rare[R]</dd></dl>
					</dd>
				</dl>
				<dl class="cardListCol">
					<dt class="cardNumber">BT1-031_SPR</dt>
					<dd class="cardName">God Break Son Goku</dd>
					<dd class="leftCol">
						<div class="cardimg"><img src="../../images/cardimg/BT1-031_SPR.png" alt="God Break Son Goku"></div>
						<dl class="seriesCol"><dt>Series</dt><dd>Series 1 Booster ~GALACTIC BATTLE~</dd></dl>
						<dl class="rarityCol"><dt>Rarity</dt><dd>Special Rare[SPR]</dd></dl>
					</dd>
				</dl>
			"#,
                );
            }
            Resp::ok(
                r#"
			<select name="category_exp">
				<option value="">Unspecified</option>
				<option value="428001">Series 1 Booster [BT1]</option>
			</select>
		"#,
            )
        })
        .await;
        let p = DbsMastersOfficialProvider { http: test_http(), base_url: base.clone() };
        let (records, result) = fetch_records(&p).await;
        assert_eq!(result.count, 2);
        assert_eq!((records[0].rarity.as_str(), records[0].set_code.as_str()), ("Rare[R]", "BT1"));
        assert_eq!((records[1].collector_number.as_str(), records[1].printings[0].variant.as_str()), ("BT1-031", "Parallel"));
        assert_golden("TestDBSMastersOfficialProvider", &p, &records, &result, &base);
    }

    #[tokio::test]
    async fn fusion_world() {
        let base = serve(|r| {
            if r.query_get("category[0]") == "583011" {
                return Resp::ok(
                    r#"
				<ul class="cards">
					<li class="cardItem">
						<a class="cardStr" data-src="detail.php?card_no=FB11-123">
							<img data-src="../../images/cards/FB11-123.webp" alt="FB11-123 Bardock">
						</a>
					</li>
					<li class="cardItem">
						<a class="cardStr" data-src="detail.php?card_no=FB11-123&p=_p2">
							<img data-src="../../images/cards/FB11-123_p2.webp" alt="FB11-123 Bardock">
						</a>
					</li>
				</ul>
			"#,
                );
            }
            Resp::ok(
                r#"
			<ul class="filterListItems">
				<li><a href="javascript:void(0);" data-val="583011">BOOSTER PACK -BRIGHTNESS OF HOPE- [FB11]</a></li>
			</ul>
		"#,
            )
        })
        .await;
        let p = DbsFusionWorldOfficialProvider { http: test_http(), base_url: base.clone() };
        let (records, result) = fetch_records(&p).await;
        assert_eq!(result.count, 2);
        assert_eq!((records[1].source_card_id.as_str(), records[1].printings[0].variant.as_str()), ("FB11-123_p2", "Parallel"));
        assert_golden("TestDBSFusionWorldOfficialProvider", &p, &records, &result, &base);
    }
}
