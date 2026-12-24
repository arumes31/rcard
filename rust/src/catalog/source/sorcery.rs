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

//! Go: source/sorcery.go
use super::tcgcsv::{F, pick};
use super::*;
use crate::catalog::{BoxFut, Game, ImageRecord, PrintingRecord, Provider, sync::Emit};

#[derive(Clone, Default)]
pub struct SorceryProvider {
    pub http: HttpOptions,
    pub base_url: String,
}

const PRINTING: &[(&str, F)] = &[
    ("id", F::S),
    ("slug", F::S),
    ("printedAt", F::S),
    ("set", F::O(&[("name", F::S), ("code", F::S), ("releasedAt", F::S)])),
    ("meta", F::O(&[("finish", F::S), ("product", F::S), ("typeline", F::S), ("flavor", F::S), ("artist", F::O(&[("name", F::S)]))])),
];
const CARD: &[(&str, F)] = &[
    ("id", F::S),
    ("name", F::S),
    ("slug", F::S),
    ("engine", F::O(&[("type", F::S), ("category", F::S), ("rarity", F::S), ("slot", F::S), ("rules", F::S)])),
    ("printings", F::L(PRINTING)),
];
const FC_PRINTING: &[(&str, F)] = &[("id", F::I), ("setCode", F::S), ("artist", F::S), ("finishes", F::L(&[("type", F::S)]))];
const FC_CARD: &[(&str, F)] = &[("name", F::S), ("rarity", F::S), ("category", F::S), ("rulesText", F::S), ("printings", F::L(FC_PRINTING))];
const REALM: &str = "Sorcery: Contested Realm";

fn first_set(values: [String; 3]) -> String {
    values.into_iter().find(|v| !v.is_empty()).unwrap_or_default()
}

impl Provider for SorceryProvider {
    fn id(&self) -> String {
        "sorcery".into()
    }
    fn game(&self) -> Game {
        Game::Sorcery
    }
    fn fetch<'a>(&'a self, ctx: &'a Ctx, request: FetchRequest, emit: &'a Emit) -> BoxFut<'a, Result<FetchResult>> {
        Box::pin(async move {
            let mut base = self.base_url.trim_end_matches('/').to_string();
            if base.is_empty() {
                base = "https://api.sorcerytcg.com".into();
            }
            let mut endpoint = base.clone();
            if !endpoint.ends_with(".json") && !endpoint.contains("/cards") {
                endpoint = format!("{base}/api/cards");
            }
            let (raw, meta) = get_json(ctx, &self.http, &endpoint, &request).await?;
            let mut result = FetchResult { etag: meta.etag, last_modified: meta.last_modified, complete_snapshot: true, not_modified: meta.not_modified, ..Default::default() };
            if meta.not_modified {
                return Ok(result);
            }
            let cards = J(&raw).items();
            // shortcut: Go's typed Unmarshal also rejects type mismatches here; the Value view only checks the shape.
            let official = cards.iter().any(|c| !c.get("engine").is_null())
                || (cards.first().is_some_and(|c| !c.arr("printings").is_empty())
                    && cards.first().is_some_and(|c| c.arr("printings").first().is_none_or(|p| p.get("id").0.is_string() || p.get("id").is_null())));
            if official {
                for card in cards {
                    let name = card.s("name");
                    if name.is_empty() {
                        continue;
                    }
                    let card_meta = pick(card, CARD);
                    let printings = card.arr("printings");
                    if printings.is_empty() {
                        let record = CardRecord { source_card_id: card.s("id"), name, set_name: REALM.into(), language: "en".into(), rarity: card.get("engine").s("rarity"), variant: "Normal".into(), metadata: Some(card_meta), ..Default::default() };
                        emit_record(emit, record, &mut result).await?;
                        continue;
                    }
                    for printing in printings {
                        let slug = printing.s("slug");
                        let sid = first_set([printing.s("id"), slug.clone(), card.s("id")]);
                        let set_name = first_set([printing.get("set").s("name"), printing.get("set").s("code"), REALM.into()]);
                        let set_code = printing.get("set").s("code");
                        let num = first_set([slug.clone(), card.s("slug"), String::new()]);
                        let rarity = first_set([card.get("engine").s("rarity"), "Ordinary".into(), String::new()]);
                        let variant = if printing.get("meta").s("finish").eq_ignore_ascii_case("foil") { "Foil" } else { "Normal" };
                        let mut record = CardRecord {
                            source_card_id: sid.clone(),
                            name: name.clone(),
                            set_code: set_code.clone(),
                            set_name: set_name.clone(),
                            collector_number: num.clone(),
                            language: "en".into(),
                            rarity: rarity.clone(),
                            variant: variant.into(),
                            metadata: Some(card_meta.clone()),
                            ..Default::default()
                        };
                        if !slug.is_empty() {
                            record.images = vec![ImageRecord { source_image_id: format!("{sid}:front"), kind: "front".into(), url: format!("https://d27a44hjr9gen3.cloudfront.net/cards/{slug}.png") }];
                        }
                        record.printings = vec![PrintingRecord {
                            source_printing_id: sid,
                            set_code,
                            set_name,
                            collector_number: num,
                            rarity,
                            language: "en".into(),
                            variant: variant.into(),
                            source_image_ids: image_ids(&record.images),
                            metadata: Some(pick(printing, PRINTING)),
                            ..Default::default()
                        }];
                        emit_record(emit, record, &mut result).await?;
                    }
                }
                return Ok(result);
            }
            if !cards.is_empty() {
                for card in cards {
                    let name = card.s("name");
                    if name.is_empty() {
                        continue;
                    }
                    let card_meta = pick(card, FC_CARD);
                    let printings = card.arr("printings");
                    if printings.is_empty() {
                        let record = CardRecord { source_card_id: name.clone(), name, set_name: REALM.into(), language: "en".into(), rarity: card.s("rarity"), variant: "Normal".into(), metadata: Some(card_meta), ..Default::default() };
                        emit_record(emit, record, &mut result).await?;
                        continue;
                    }
                    for printing in printings {
                        let id = printing.i("id");
                        let sid = id.to_string();
                        let set_code = printing.s("setCode");
                        let set_name = if set_code.is_empty() { REALM.to_string() } else { set_code.clone() };
                        let mut record = CardRecord {
                            source_card_id: sid.clone(),
                            name: name.clone(),
                            set_code: set_code.clone(),
                            set_name: set_name.clone(),
                            collector_number: sid.clone(),
                            language: "en".into(),
                            rarity: card.s("rarity"),
                            variant: "Normal".into(),
                            metadata: Some(card_meta.clone()),
                            ..Default::default()
                        };
                        record.images = vec![ImageRecord { source_image_id: format!("{sid}:front"), kind: "front".into(), url: format!("https://fourcores-home.netlify.app/images/cards/{id}.webp") }];
                        record.printings = vec![PrintingRecord {
                            source_printing_id: sid.clone(),
                            set_code,
                            set_name,
                            collector_number: sid,
                            rarity: card.s("rarity"),
                            language: "en".into(),
                            variant: "Normal".into(),
                            source_image_ids: image_ids(&record.images),
                            metadata: Some(pick(printing, FC_PRINTING)),
                            ..Default::default()
                        }];
                        emit_record(emit, record, &mut result).await?;
                    }
                }
                return Ok(result);
            }
            Err(Error::new("sorcery: unrecognized card data format"))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    #[tokio::test]
    async fn provider() {
        let base = serve(|r| {
            if !r.path.contains("cards") {
                return Resp::not_found();
            }
            Resp::ok(r#"[{"id": "cmt865vva04mqnwcyrl8c2h8l","name": "13 Treasures of Britain","slug": "13_treasures_of_britain","engine": {"category": "Spell","type": "Artifact","rarity": "Unique"},"printings": [{"id": "cmt865x7l04ninwcyyju3668s","slug": "004-13_treasures_of_britain-b-s","set": {"name": "Arthurian Legends","code": "004"},"meta": {"finish": "Standard","product": "Booster","typeline": "A Unique collection of Relics"}},{"id": "cmt865wcd04n1nwcy6l8uye2o","slug": "004-13_treasures_of_britain-b-f","set": {"name": "Arthurian Legends","code": "004"},"meta": {"finish": "Foil","product": "Booster","typeline": "A Unique collection of Relics"}}]}]"#)
        })
        .await;
        let p = SorceryProvider { http: test_http(), base_url: base.clone() };
        let (records, result) = fetch_records(&p).await;
        assert_eq!((records[0].variant.as_str(), records[1].variant.as_str()), ("Normal", "Foil"));
        assert_golden("TestSorceryProvider", &p, &records, &result, &base);
    }
}
