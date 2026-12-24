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

//! Go: source/unionarena.go
use super::onepiece_official::*;
use super::*;
use crate::catalog::{BoxFut, Game, Provider, sync::Emit};
use scraper::Html;
use serde_json::json;
use std::collections::HashSet;

#[derive(Clone, Default)]
pub struct UnionArenaOfficialProvider {
    pub http: HttpOptions,
    pub base_url: String,
}

/// Format A (modal list, like One Piece) or format B (grid list).
enum Page {
    Modal(Vec<ModalCard>),
    Grid(Vec<GridCard>),
}

struct ModalCard {
    visual_id: String,
    collector_number: String,
    rarity: String,
    name: String,
    image_path: String,
}

struct GridCard {
    alt: String,
    image_path: String,
    href: String,
}

fn parse_page(doc: &Html) -> Page {
    static MODAL: std::sync::LazyLock<scraper::Selector> = std::sync::LazyLock::new(|| sel("dl.modalCol[id]"));
    static GRID: std::sync::LazyLock<scraper::Selector> = std::sync::LazyLock::new(|| sel("li.cardImgCol"));
    if doc.select(&MODAL).next().is_some() {
        return Page::Modal(
            doc.select(&MODAL)
                .map(|card| {
                    let mut image_path = first_attr(card, ".frontCol img[data-src]", "data-src");
                    if image_path.is_empty() {
                        image_path = first_attr(card, ".frontCol img[src]", "src");
                    }
                    ModalCard {
                        visual_id: attr(card, "id").trim().to_string(),
                        collector_number: nth_text(card, ".infoCol span", 0),
                        rarity: nth_text(card, ".infoCol span", 1),
                        name: first_text(card, ".cardName"),
                        image_path,
                    }
                })
                .collect(),
        );
    }
    Page::Grid(
        doc.select(&GRID)
            .map(|card| {
                let mut image_path = first_attr(card, "img", "data-src");
                if image_path.is_empty() {
                    image_path = first_attr(card, "img", "src");
                }
                GridCard { alt: first_attr(card, "img", "alt"), image_path, href: first_attr(card, "a.modalCardDataOpen", "href") }
            })
            .collect(),
    )
}

fn root(body: &str) -> (Vec<Series>, Page) {
    let doc = Html::parse_document(body);
    let mut series = series_options(&doc, r#"select[name="series"] option[value]"#, &["value"]);
    if series.is_empty() && (count(&doc, "li.cardImgCol") > 0 || count(&doc, "dl.modalCol[id]") > 0) {
        series.push(Series { id: String::new(), name: "Union Arena".into(), code: "UA".into() });
    }
    (series, parse_page(&doc))
}

impl Provider for UnionArenaOfficialProvider {
    fn id(&self) -> String {
        "unionarena_official".into()
    }
    fn game(&self) -> Game {
        Game::UnionArena
    }
    fn fetch<'a>(&'a self, ctx: &'a Ctx, request: FetchRequest, emit: &'a Emit) -> BoxFut<'a, Result<FetchResult>> {
        Box::pin(async move {
            let base = base_url(&self.base_url, "https://www.unionarena-tcg.com/na/cardlist");
            let root_url = format!("{base}/");
            let (body, meta) = get_document(ctx, &self.http, &root_url, &request).await?;
            let mut result = first_result(&meta);
            let Some(body) = body else { return Ok(result) };
            let (series, root_page) = root(&body);
            let mut root_page = Some(root_page);
            if series.is_empty() {
                return Err(Error::new("union arena official: no series options found; upstream layout may have changed"));
            }
            let mut seen = HashSet::new();
            for (index, item) in series.iter().enumerate() {
                if index > 0 {
                    wait_request_delay(ctx, self.http.request_delay).await?;
                }
                let mut series_url = root_url.clone();
                let page = if item.id.is_empty() {
                    root_page.take().unwrap_or(Page::Grid(vec![]))
                } else {
                    series_url = format!("{base}/?search=true&series={}", query_escape(&item.id));
                    let (page, _) = get_document(ctx, &self.http, &series_url, &FetchRequest::default())
                        .await
                        .map_err(|e| e.wrap(format!("union arena official series {}", item.id)))?;
                    parse_page(&Html::parse_document(&page.unwrap_or_default()))
                };
                match page {
                    Page::Modal(cards) => {
                        for card in cards {
                            if card.visual_id.is_empty() || !seen.insert(card.visual_id.clone()) {
                                continue;
                            }
                            let collector_number = if card.collector_number.is_empty() { card.visual_id.clone() } else { card.collector_number };
                            let name = if card.name.trim().is_empty() { collector_number.clone() } else { card.name };
                            let set_name = if item.name.trim().is_empty() { item.code.clone() } else { item.name.clone() };
                            let image_url = resolve(&series_url, &card.image_path);
                            let variant = if card.visual_id.contains("_p") { "Parallel" } else { "Normal" };
                            let record = bandai_record(
                                &card.visual_id,
                                &name,
                                &item.code,
                                &set_name,
                                &collector_number,
                                &card.rarity,
                                variant,
                                &image_url,
                                json!({"series_id": item.id, "visual_id": card.visual_id}),
                            );
                            emit_record(emit, record, &mut result).await?;
                        }
                    }
                    Page::Grid(cards) => {
                        for card in cards {
                            let alt = card.alt.trim();
                            let image_url = resolve(&series_url, &card.image_path);
                            let card_no = if card.href.is_empty() { String::new() } else { query_param(&card.href, "card_no") };
                            let (mut collector_number, mut name) = (String::new(), String::new());
                            if !alt.is_empty() {
                                let mut parts = alt.splitn(2, ' ');
                                collector_number = parts.next().unwrap_or("").to_string();
                                name = parts.next().map(|s| s.trim().to_string()).unwrap_or_default();
                            }
                            if collector_number.is_empty() {
                                collector_number = card_no.clone();
                            }
                            if collector_number.is_empty() {
                                continue;
                            }
                            if name.is_empty() {
                                name = collector_number.clone();
                            }
                            let visual_id = if card_no.is_empty() { collector_number.clone() } else { card_no };
                            if !seen.insert(visual_id.clone()) {
                                continue;
                            }
                            let base_number = collector_number.split('_').next().unwrap_or("").to_string();
                            let variant = if visual_id.contains("_p") { "Parallel" } else { "Normal" };
                            let mut set_code = item.code.clone();
                            if set_code.is_empty() || set_code == item.id {
                                set_code = base_number.split_once('/').map_or("UA".to_string(), |(a, _)| a.to_string());
                            }
                            let record = bandai_record(
                                &visual_id,
                                &name,
                                &set_code,
                                &item.name,
                                &base_number,
                                "",
                                variant,
                                &image_url,
                                json!({"series_id": item.id, "visual_id": visual_id}),
                            );
                            emit_record(emit, record, &mut result).await?;
                        }
                    }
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
    async fn union_arena() {
        let base = serve(|r| {
            if r.query_get("series") == "591117" {
                return Resp::ok(
                    r#"
				<ul class="cardlistCol">
					<li class="cardImgCol">
						<a class="modalCardDataOpen" href="./detail_iframe.php?card_no=UE17BT/SLG-1-001">
							<img data-src="/na/images/card/UE17BT_SLG-1-001.png?v3" alt="UE17BT/SLG-1-001 Han Song-yi">
						</a>
					</li>
					<li class="cardImgCol">
						<a class="modalCardDataOpen" href="./detail_iframe.php?card_no=UE17BT/SLG-1-003_p1">
							<img data-src="/na/images/card/UE17BT_SLG-1-003_p1.png?v3" alt="UE17BT/SLG-1-003 Han Song-yi">
						</a>
					</li>
				</ul>
			"#,
                );
            }
            Resp::ok(
                r#"
			<select name="series">
				<option value="">Select Product</option>
				<option value="591117">SOLO LEVELING [UE17BT]</option>
			</select>
		"#,
            )
        })
        .await;
        let p = UnionArenaOfficialProvider { http: test_http(), base_url: base.clone() };
        let (records, result) = fetch_records(&p).await;
        assert_eq!(result.count, 2);
        assert_eq!((records[0].name.as_str(), records[0].set_code.as_str()), ("Han Song-yi", "UE17BT"));
        assert_eq!((records[1].collector_number.as_str(), records[1].printings[0].variant.as_str()), ("UE17BT/SLG-1-003", "Parallel"));
        assert_golden("TestUnionArenaOfficialProvider", &p, &records, &result, &base);
    }
}
