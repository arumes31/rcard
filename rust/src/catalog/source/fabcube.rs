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

//! Go: source/fabcube.go
use super::scryfall::{F, go_struct};
use super::*;
use crate::catalog::{BoxFut, Game, ImageRecord, PrintingRecord, Provider, sync::Emit};
use std::collections::HashMap;

#[derive(Clone, Default)]
pub struct FabCubeProvider {
    pub http: HttpOptions,
    pub base_url: String,
}

const PRINTING: &[(&str, F)] = &[
    ("unique_id", F::S),
    ("set_printing_unique_id", F::S),
    ("id", F::S),
    ("set_id", F::S),
    ("edition", F::S),
    ("foiling", F::S),
    ("rarity", F::S),
    ("artists", F::Strs),
    ("image_url", F::S),
    ("tcgplayer_product_id", F::S),
    ("tcgplayer_url", F::S),
];
const CARD: &[(&str, F)] = &[
    ("unique_id", F::S),
    ("name", F::S),
    ("pitch", F::S),
    ("cost", F::S),
    ("power", F::S),
    ("defense", F::S),
    ("health", F::S),
    ("intelligence", F::S),
    ("types", F::Strs),
    ("card_keywords", F::Strs),
    ("functional_text_plain", F::S),
    ("type_text", F::S),
    ("printings", F::List(PRINTING)),
];

fn foiling(f: &str) -> &'static str {
    match f.to_uppercase().as_str() {
        "R" => "Rainbow Foil",
        "C" => "Cold Foil",
        "G" => "Gold Foil",
        _ => "Normal",
    }
}

fn rarity(r: &str) -> String {
    match r.to_uppercase().as_str() {
        "T" => "Token",
        "C" => "Common",
        "R" => "Rare",
        "S" => "Super Rare",
        "M" => "Majestic",
        "L" => "Legendary",
        "F" => "Fabled",
        "P" => "Promo",
        "V" => "Marvel",
        _ => return r.to_string(),
    }
    .to_string()
}

fn endpoint(base: &str, file: &str) -> String {
    if base.ends_with(".json") {
        base.to_string()
    } else if base.ends_with("/json/english") {
        format!("{base}/{file}")
    } else {
        format!("{base}/json/english/{file}")
    }
}

impl Provider for FabCubeProvider {
    fn id(&self) -> String {
        "fabcube".into()
    }
    fn game(&self) -> Game {
        Game::FleshAndBlood
    }
    fn fetch<'a>(&'a self, ctx: &'a Ctx, request: FetchRequest, emit: &'a Emit) -> BoxFut<'a, Result<FetchResult>> {
        Box::pin(self.run(ctx, request, emit))
    }
}

impl FabCubeProvider {
    async fn run(&self, ctx: &Ctx, request: FetchRequest, emit: &Emit) -> Result<FetchResult> {
        let mut base = self.base_url.trim_end_matches('/').to_string();
        if base.is_empty() {
            base = "https://raw.githubusercontent.com/the-fab-cube/flesh-and-blood-cards/refs/heads/main".into();
        }
        let mut set_names = HashMap::new();
        if !base.ends_with(".json")
            && let Ok((sets, _)) = get_json(ctx, &self.http, &endpoint(&base, "set.json"), &FetchRequest::default()).await
        {
            for s in J(&sets).items() {
                if !s.s("id").is_empty() && !s.s("name").is_empty() {
                    set_names.insert(s.s("id"), s.s("name"));
                }
            }
        }
        let (cards, meta) = get_json(ctx, &self.http, &endpoint(&base, "card.json"), &request).await?;
        let mut result = FetchResult { etag: meta.etag, last_modified: meta.last_modified, complete_snapshot: true, not_modified: meta.not_modified, ..Default::default() };
        if meta.not_modified {
            return Ok(result);
        }
        for card in J(&cards).items() {
            let name = card.s("name");
            if name.is_empty() {
                continue;
            }
            let metadata = go_struct(card, CARD);
            let printings = card.arr("printings");
            if printings.is_empty() {
                let record = CardRecord {
                    source_card_id: card.s("unique_id"),
                    name,
                    set_name: "Uncatalogued".into(),
                    language: "en".into(),
                    metadata: Some(metadata),
                    ..Default::default()
                };
                emit_record(emit, record, &mut result).await?;
                continue;
            }
            for p in printings {
                let (set_id, number) = (p.s("set_id"), p.s("id"));
                let mut pid = p.s("unique_id");
                if pid.is_empty() {
                    pid = format!("{}-{set_id}-{number}", card.s("unique_id"));
                }
                let mut set_name = set_names.get(&set_id).cloned().unwrap_or_default();
                if set_name.is_empty() {
                    set_name = set_id.clone();
                }
                if set_name.is_empty() {
                    set_name = "Uncatalogued".into();
                }
                let variant = foiling(&p.s("foiling")).to_string();
                let rarity = rarity(&p.s("rarity"));
                let mut record = CardRecord {
                    source_card_id: pid.clone(),
                    name: name.clone(),
                    set_code: set_id.clone(),
                    set_name: set_name.clone(),
                    collector_number: number.clone(),
                    language: "en".into(),
                    variant: variant.clone(),
                    rarity: rarity.clone(),
                    metadata: Some(metadata.clone()),
                    ..Default::default()
                };
                let image = p.s("image_url");
                if !image.is_empty() {
                    record.images = vec![ImageRecord { source_image_id: format!("{pid}:front"), kind: "front".into(), url: image }];
                }
                record.printings = vec![PrintingRecord {
                    source_printing_id: pid,
                    set_code: set_id,
                    set_name,
                    collector_number: number,
                    rarity,
                    language: "en".into(),
                    variant,
                    source_image_ids: image_ids(&record.images),
                    metadata: Some(go_struct(p, PRINTING)),
                    ..Default::default()
                }];
                emit_record(emit, record, &mut result).await?;
            }
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    #[tokio::test]
    async fn basic() {
        let base = serve(|r| match r.path.as_str() {
            "/json/english/set.json" => Resp::ok(r#"[{"id":"MST","name":"Part the Mistveil"}]"#),
            "/json/english/card.json" => Resp::ok(r#"[{"unique_id":"c1","name":"10,000 Year Reunion","printings":[{"unique_id":"p1","id":"MST131","set_id":"MST","edition":"N","foiling":"R","rarity":"M","image_url":"https://storage.googleapis.com/fabmaster/cardfaces/MST131.png"}]}]"#),
            _ => Resp::not_found(),
        })
        .await;
        let p = FabCubeProvider { http: test_http(), base_url: base.clone() };
        let (records, result) = fetch_records(&p).await;
        assert_eq!((records[0].variant.as_str(), records[0].rarity.as_str(), records[0].set_name.as_str()), ("Rainbow Foil", "Majestic", "Part the Mistveil"));
        assert_golden("TestFabCubeProvider", &p, &records, &result, &base);
    }
}
