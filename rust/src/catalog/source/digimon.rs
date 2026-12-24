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

//! Go: source/digimon.go
use super::*;
use crate::catalog::{BoxFut, Game, ImageRecord, PrintingRecord, Provider, sync::Emit};
use serde_json::json;

#[derive(Clone, Default)]
pub struct DigimonCardIoProvider {
    pub http: HttpOptions,
    pub base_url: String,
    pub image_base_url: String,
}

impl Provider for DigimonCardIoProvider {
    fn id(&self) -> String {
        "digimoncardio".into()
    }
    fn game(&self) -> Game {
        Game::Digimon
    }
    fn fetch<'a>(&'a self, ctx: &'a Ctx, request: FetchRequest, emit: &'a Emit) -> BoxFut<'a, Result<FetchResult>> {
        Box::pin(self.run(ctx, request, emit))
    }
}

impl DigimonCardIoProvider {
    async fn run(&self, ctx: &Ctx, request: FetchRequest, emit: &Emit) -> Result<FetchResult> {
        let mut endpoint = self.base_url.trim_end_matches('/').to_string();
        if endpoint.is_empty() {
            endpoint = "https://digimoncard.io/api-public".into();
        }
        if !endpoint.contains("getAllCards") {
            endpoint += "/getAllCards.php?sort=name&series=Digimon%20Card%20Game&sortdirection=asc";
        }
        let mut image_base = self.image_base_url.trim_end_matches('/').to_string();
        if image_base.is_empty() {
            image_base = "https://images.digimoncard.io/images/cards".into();
        }
        let (cards, meta) = get_json(ctx, &self.http, &endpoint, &request).await?;
        let mut result = FetchResult { etag: meta.etag, last_modified: meta.last_modified, complete_snapshot: true, not_modified: meta.not_modified, ..Default::default() };
        if meta.not_modified {
            return Ok(result);
        }
        for card in J(&cards).items() {
            let (name, number) = (card.s("name"), card.s("cardnumber"));
            if name.is_empty() || number.is_empty() {
                continue;
            }
            let set_code = number.split('-').next().unwrap_or("").to_string();
            let set_name = if set_code.is_empty() { "Digimon Card Game".to_string() } else { set_code.clone() };
            let metadata = json!({"name": name, "cardnumber": number});
            let record = CardRecord {
                source_card_id: number.clone(),
                name,
                set_code: set_code.clone(),
                set_name: set_name.clone(),
                collector_number: number.clone(),
                language: "en".into(),
                images: vec![ImageRecord { source_image_id: format!("{number}:front"), kind: "front".into(), url: format!("{image_base}/{number}.jpg") }],
                printings: vec![PrintingRecord {
                    source_printing_id: number.clone(),
                    set_code,
                    set_name,
                    collector_number: number.clone(),
                    language: "en".into(),
                    variant: "Normal".into(),
                    source_image_ids: vec![format!("{number}:front")],
                    metadata: Some(metadata.clone()),
                    ..Default::default()
                }],
                metadata: Some(metadata),
                ..Default::default()
            };
            emit_record(emit, record, &mut result).await?;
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
        let base = serve(|r| if r.path.contains("getAllCards") { Resp::ok(r#"[{"name":"A Blazing Storm of Metal!","cardnumber":"BT5-103"}]"#) } else { Resp::not_found() }).await;
        let p = DigimonCardIoProvider { http: test_http(), base_url: base.clone(), image_base_url: "https://images.digimoncard.io/images/cards".into() };
        let (records, result) = fetch_records(&p).await;
        assert_eq!(records[0].set_code, "BT5");
        assert_golden("TestDigimonCardIOProvider", &p, &records, &result, &base);
    }
}
