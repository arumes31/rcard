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

//! Go: source/duelmasters.go
use super::tcgcsv::{F, pick};
use super::*;
use crate::catalog::{BoxFut, Game, PrintingRecord, Provider, sync::Emit};

#[derive(Clone, Default)]
pub struct DuelMastersProvider {
    pub http: HttpOptions,
    pub base_url: String,
}

const PRINTING: &[(&str, F)] = &[("set", F::S), ("id", F::S), ("rarity", F::S), ("illustrator", F::S), ("flavor", F::S)];

fn set_code(set_name: &str) -> String {
    set_name.split_whitespace().next().unwrap_or("DM").to_string()
}

impl Provider for DuelMastersProvider {
    fn id(&self) -> String {
        "duel_masters".into()
    }
    fn game(&self) -> Game {
        Game::DuelMasters
    }
    fn fetch<'a>(&'a self, ctx: &'a Ctx, request: FetchRequest, emit: &'a Emit) -> BoxFut<'a, Result<FetchResult>> {
        Box::pin(async move {
            let mut base = self.base_url.trim_end_matches('/').to_string();
            if base.is_empty() {
                base = "https://raw.githubusercontent.com/Latepate64/duel-masters-json/master".into();
            }
            let (db, meta) = get_json(ctx, &self.http, &format!("{base}/DuelMastersCards.json"), &request).await?;
            let mut result = FetchResult { etag: meta.etag, last_modified: meta.last_modified, complete_snapshot: true, not_modified: meta.not_modified, ..Default::default() };
            if meta.not_modified {
                return Ok(result);
            }
            let default_printing = serde_json::json!({"set": "Duel Masters", "id": "1", "rarity": "Common"});
            let mut seen = std::collections::HashSet::new();
            for card in J(&db).arr("cards") {
                let name = card.s("name").trim().to_string();
                if name.is_empty() {
                    continue;
                }
                let mut printings = card.arr("printings");
                // Go assigns the default printing back into the card, so metadata sees it too.
                let mut card_meta = pick(card, &[("name", F::S), ("civilizations", F::A), ("cost", F::A), ("power", F::S), ("type", F::S), ("text", F::S), ("printings", F::A)]);
                if printings.is_empty() {
                    printings = vec![J(&default_printing)];
                    card_meta["printings"] = serde_json::json!([pick(J(&default_printing), PRINTING)]);
                } else {
                    card_meta["printings"] = serde_json::Value::Array(printings.iter().map(|p| pick(*p, PRINTING)).collect());
                }
                for (idx, printing) in printings.into_iter().enumerate() {
                    let mut set = printing.s("set");
                    if set.trim().is_empty() {
                        set = "Duel Masters".into();
                    }
                    let code = set_code(&set);
                    let mut num = printing.s("id").trim().to_string();
                    if num.is_empty() {
                        num = (idx + 1).to_string();
                    }
                    let base_sid = format!("{code}-{num}");
                    let mut sid = base_sid.clone();
                    if seen.contains(&sid) {
                        // Start from the legacy idx-based suffix so unchanged feeds keep existing card IDs.
                        sid = format!("{base_sid}-{idx}");
                        let mut suffix = 1usize;
                        while seen.contains(&sid) {
                            sid = format!("{base_sid}-{suffix}");
                            suffix += 1;
                        }
                    }
                    seen.insert(sid.clone());
                    let mut rarity = printing.s("rarity").trim().to_string();
                    if rarity.is_empty() {
                        rarity = "Normal".into();
                    }
                    let record = CardRecord {
                        source_card_id: sid.clone(),
                        name: name.clone(),
                        set_code: code.clone(),
                        set_name: set.clone(),
                        collector_number: num.clone(),
                        language: "en".into(),
                        rarity: rarity.clone(),
                        metadata: Some(card_meta.clone()),
                        printings: vec![PrintingRecord {
                            source_printing_id: sid,
                            set_code: code,
                            set_name: set,
                            collector_number: num,
                            language: "en".into(),
                            rarity,
                            metadata: Some(pick(printing, PRINTING)),
                            ..Default::default()
                        }],
                        ..Default::default()
                    };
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
    async fn provider() {
        let base = serve(|r| {
            if r.path != "/DuelMastersCards.json" {
                return Resp::not_found();
            }
            Resp::ok(r#"{"cards": [{"name": "Abduction Charger","cost": 7,"civilizations": ["Water"],"type": "Spell","text": "Choose up to 2 creatures","printings": [{"set": "DM-09 Fatal Brood","id": "16/55","rarity": "Rare"}]}]}"#)
        })
        .await;
        let p = DuelMastersProvider { http: test_http(), base_url: base.clone() };
        let (records, result) = fetch_records(&p).await;
        assert_eq!((records[0].collector_number.as_str(), records[0].set_code.as_str(), records[0].rarity.as_str()), ("16/55", "DM-09", "Rare"));
        assert_golden("TestDuelMastersProvider", &p, &records, &result, &base);
    }

    #[tokio::test]
    async fn duplicate_ids_preserve_legacy_idx_suffix() {
        let base = serve(|_| {
            Resp::ok(
                r#"{"cards":[
                    {"name":"A","printings":[{"set":"DM-01","id":"1"}]},
                    {"name":"B","printings":[{"set":"DM-01","id":"1"}]},
                    {"name":"C","printings":[{"set":"DM-01","id":"2"},{"set":"DM-01","id":"1"}]},
                    {"name":"D","printings":[{"set":"DM-01","id":"1"}]}
                ]}"#,
            )
        })
        .await;
        let p = DuelMastersProvider { http: test_http(), base_url: base };
        let (records, _) = fetch_records(&p).await;
        let ids: Vec<&str> = records.iter().map(|r| r.source_card_id.as_str()).collect();
        assert_eq!(ids, vec!["DM-01-1", "DM-01-1-0", "DM-01-2", "DM-01-1-1", "DM-01-1-2"]);
    }
}
