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

//! Go: source/altered.go
use super::tcgcsv::{F, pick};
use super::*;
use crate::catalog::{BoxFut, Game, ImageRecord, PrintingRecord, Provider, sync::Emit};
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Default)]
pub struct AlteredProvider {
    pub http: HttpOptions,
    pub base_url: String,
    pub language: String,
}

const CARD: &[(&str, F)] = &[
    ("id", F::S),
    ("reference", F::S),
    ("name", F::S),
    ("collectorNumber", F::S),
    ("imagePath", F::S),
    ("cardSet", F::O(&[("id", F::S), ("reference", F::S), ("name", F::S), ("code", F::S)])),
    ("rarity", F::O(&[("id", F::S), ("reference", F::S), ("name", F::S)])),
    ("allImagePath", F::A),
];

const DEFAULT_SETS: [&str; 21] = [
    "CORE", "COREKS", "ALIZE", "BISE", "CYCLONE", "DUSTER", "DUSTERCB", "DUSTEROP", "DUSTERTOP", "EOLE", "EOLECB", "EOLEOP", "EOLETOP", "FUGUE", "MUSUBI", "JUDGE", "TCS3", "WCF25", "WCQ25", "WCS25", "WCS26",
];

/// Go: parseAlteredCards (a bare array, or hydra:member, else data).
fn parse_cards(raw: &serde_json::Value) -> Vec<J<'_>> {
    let v = J(raw);
    if raw.is_array() {
        return v.items();
    }
    let member = v.arr("hydra:member");
    if !member.is_empty() { member } else { v.arr("data") }
}

fn first(values: &[String]) -> String {
    values.iter().map(|s| s.trim()).find(|s| !s.is_empty()).unwrap_or("").to_string()
}

fn card_ref(card: J) -> String {
    let r = card.s("reference");
    if r.is_empty() { card.s("id") } else { r }
}

fn build_record(card: J, language: &str, fallback_set: &str, fallback_name: &str) -> CardRecord {
    let source_id = card_ref(card);
    let mut name = first(&[card.s("name"), fallback_name.into(), card.s("reference"), card.s("id")]);
    if name.is_empty() {
        name = "Unknown Card".into();
    }
    let set = card.get("cardSet");
    let mut set_ref = set.s("reference");
    if set_ref.is_empty() {
        set_ref = set.s("code");
    }
    let set_name = [set.s("name"), fallback_set.into(), set_ref.clone(), "Altered TCG".into()].into_iter().find(|s| !s.is_empty()).unwrap();
    let mut num = card.s("collectorNumber");
    if num.is_empty() {
        num = card.s("reference");
    }
    let rarity = [card.get("rarity").s("name"), card.get("rarity").s("reference"), "Common".into()].into_iter().find(|s| !s.is_empty()).unwrap();
    let language = language.to_lowercase();
    let mut image = format!("https://cdn.alteredcore.org/cards/{language}/{set_ref}/{}.webp", card.s("reference"));
    if card.s("reference").is_empty() && !card.s("imagePath").is_empty() {
        image = card.s("imagePath");
    }
    let meta = pick(card, CARD);
    let images = vec![ImageRecord { source_image_id: format!("{source_id}:front"), kind: "front".into(), url: image }];
    CardRecord {
        source_card_id: source_id.clone(),
        name,
        set_code: set_ref.clone(),
        set_name: set_name.clone(),
        collector_number: num.clone(),
        language: language.clone(),
        rarity: rarity.clone(),
        variant: "Normal".into(),
        metadata: Some(meta.clone()),
        printings: vec![PrintingRecord {
            source_printing_id: source_id,
            set_code: set_ref,
            set_name,
            collector_number: num,
            rarity,
            language,
            variant: "Normal".into(),
            source_image_ids: image_ids(&images),
            metadata: Some(meta),
            ..Default::default()
        }],
        images,
        ..Default::default()
    }
}

impl Provider for AlteredProvider {
    fn id(&self) -> String {
        "altered".into()
    }
    fn game(&self) -> Game {
        Game::Altered
    }
    fn fetch<'a>(&'a self, ctx: &'a Ctx, request: FetchRequest, emit: &'a Emit) -> BoxFut<'a, Result<FetchResult>> {
        Box::pin(async move {
            let mut languages = catalog_languages(&self.language);
            if languages.len() > 1 {
                let mut supported: Vec<String> = languages.iter().filter(|l| ["en", "fr", "de", "it", "es"].contains(&l.as_str())).cloned().collect();
                if supported.is_empty() {
                    supported = vec!["en".into()];
                }
                if supported.len() > 1 {
                    return fetch_languages(ctx, &supported, &request, |language, request| {
                        let localized = AlteredProvider { language, ..self.clone() };
                        Box::pin(async move { localized.fetch(ctx, request, emit).await })
                    })
                    .await;
                }
                languages = supported;
            }
            let language = languages.first().cloned().unwrap_or_else(|| "en".into());
            self.fetch_one(ctx, request, emit, &language).await
        })
    }
}

impl AlteredProvider {
    async fn fetch_one(&self, ctx: &Ctx, request: FetchRequest, emit: &Emit, language: &str) -> Result<FetchResult> {
        let mut base = self.base_url.trim_end_matches('/').to_string();
        if base.is_empty() {
            base = "https://raw.githubusercontent.com/PolluxTroy0/Altered-TCG-Card-Database/main".into();
        }
        let mut result = FetchResult { complete_snapshot: true, ..Default::default() };
        if base.ends_with(".json") {
            let (raw, meta) = get_json(ctx, &self.http, &base, &request).await?;
            result.etag = meta.etag;
            result.last_modified = meta.last_modified;
            if meta.not_modified {
                result.not_modified = true;
                return Ok(result);
            }
            if !(raw.is_array() || raw.is_object()) {
                return Err(Error::new(format!("altered: parse cards from {base}: json: cannot unmarshal into Go value")));
            }
            for card in parse_cards(&raw) {
                emit_record(emit, build_record(card, language, "", ""), &mut result).await?;
            }
            return Ok(result);
        }

        // Go iterates a map (random order); a sorted map keeps runs reproducible.
        let mut set_refs: BTreeMap<String, String> = BTreeMap::new();
        match get_json(ctx, &self.http, &format!("{base}/META/card_sets_en.json"), &FetchRequest::default()).await {
            Ok((meta, _)) => {
                for s in J(&meta).arr("hydra:member") {
                    if !s.s("reference").is_empty() {
                        set_refs.insert(s.s("reference"), s.s("name"));
                    }
                }
            }
            Err(e) => crate::log::warn("Catalog: altered set metadata unavailable, using the built-in set list", &[("error", &e.msg)]),
        }
        if set_refs.is_empty() {
            // A hard-coded list misses newer sets, so it never proves a complete snapshot.
            result.complete_snapshot = false;
            for s in DEFAULT_SETS {
                set_refs.insert(s.into(), s.into());
            }
        }
        let upper = language.to_uppercase();
        for (set_ref, set_name) in &set_refs {
            ctx.check()?;
            let url = format!("{base}/SETS/{set_ref}/{set_ref}_{upper}.json");
            let raw = match get_json(ctx, &self.http, &url, &FetchRequest::default()).await {
                Ok((raw, _)) => raw,
                Err(e) => {
                    if language == "en" {
                        return Err(e.wrap(format!("altered: fetch set {set_ref}")));
                    }
                    ctx.check()?;
                    // Some sets only exist in English (404); any other failure is missing data.
                    if !is_not_found(&e) {
                        crate::log::warn("Catalog: skipping altered set due to fetch error", &[("set", set_ref), ("language", language), ("error", &e.msg)]);
                        result.complete_snapshot = false;
                    }
                    continue;
                }
            };
            let cards = parse_cards(&raw);
            let has_empty = cards.iter().any(|c| c.s("name").trim().is_empty());
            let mut en_names: Option<HashMap<String, String>> = None;
            let en_raw;
            if has_empty && language != "en"
                && let Ok((raw, _)) = get_json(ctx, &self.http, &format!("{base}/SETS/{set_ref}/{set_ref}_EN.json"), &FetchRequest::default()).await
            {
                en_raw = raw;
                en_names = Some(parse_cards(&en_raw).into_iter().filter(|c| !c.s("name").is_empty() && !card_ref(*c).is_empty()).map(|c| (card_ref(c), c.s("name"))).collect());
            }
            for card in cards {
                let fallback = en_names.as_ref().and_then(|m| m.get(&card_ref(card)).cloned()).unwrap_or_default();
                emit_record(emit, build_record(card, language, set_name, &fallback), &mut result).await?;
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
    async fn provider() {
        let base = serve(|r| match r.path.as_str() {
            "/META/card_sets_en.json" => Resp::ok(r#"{"hydra:member": [{"id": "set-core","reference": "CORE","name": "Beyond the Gates","code": "BTG"}]}"#),
            "/SETS/CORE/CORE_EN.json" => Resp::ok(r#"[{"id": "alt-card-1","reference": "ALT_CORE_A_AX_22_C","name": "Mechanical Training","collectorNumber": "BTG-021-C-EN","imagePath": "https://images.example/card.jpg","cardSet": {"reference": "CORE","name": "Beyond the Gates","code": "BTG"},"rarity": {"reference": "COMMON","name": "Common"}}]"#),
            _ => Resp::not_found(),
        })
        .await;
        let p = AlteredProvider { http: test_http(), base_url: base.clone(), language: "en".into() };
        let (records, result) = fetch_records(&p).await;
        assert_eq!(records[0].images[0].url, "https://cdn.alteredcore.org/cards/en/CORE/ALT_CORE_A_AX_22_C.webp");
        assert_golden("TestAlteredProvider", &p, &records, &result, &base);
    }

    #[tokio::test]
    async fn empty_name_fallback() {
        let card = |id: &str, name: &str, num: &str| format!(r#"[{{"id": "{id}","reference": "ALT_FUGUE_B_AX_133_C","name": "{name}","collectorNumber": "{num}","cardSet": {{"reference": "FUGUE","name": "Neverending Journey","code": "NEJ"}},"rarity": {{"reference": "COMMON","name": "Common"}}}}]"#);
        let de = card("alt-card-de-1", "", "NEJ-003-C-DE");
        let en = card("alt-card-en-1", "Axiom Recoverer", "NEJ-003-C-EN");
        let base = serve(move |r| match r.path.as_str() {
            "/META/card_sets_en.json" => Resp::ok(r#"{"hydra:member": [{"id": "set-fugue","reference": "FUGUE","name": "Neverending Journey","code": "NEJ"}]}"#),
            "/SETS/FUGUE/FUGUE_DE.json" => Resp::ok(de.clone()),
            "/SETS/FUGUE/FUGUE_EN.json" => Resp::ok(en.clone()),
            _ => Resp::not_found(),
        })
        .await;
        let p = AlteredProvider { http: test_http(), base_url: base.clone(), language: "de".into() };
        let (records, result) = fetch_records(&p).await;
        assert_eq!((records[0].name.as_str(), records[0].language.as_str()), ("Axiom Recoverer", "de"));
        assert_golden("TestAlteredProviderEmptyNameFallback", &p, &records, &result, &base);
    }

    #[tokio::test]
    async fn set_errors_make_snapshot_partial() {
        async fn run(metadata: bool, de_status: u16) -> FetchResult {
            let set = r#"[{"reference":"ALT_CORE_B_AX_01_C","name":"Card","cardSet":{"reference":"CORE","name":"Core"}}]"#;
            let base = serve(move |r| match r.path.as_str() {
                "/META/card_sets_en.json" if !metadata => Resp::error("unavailable", 503),
                "/META/card_sets_en.json" => Resp::ok(r#"{"hydra:member":[{"reference":"CORE","name":"Core"}]}"#),
                "/SETS/CORE/CORE_EN.json" => Resp::ok(set),
                "/SETS/CORE/CORE_DE.json" if de_status != 200 => Resp::error("nope", de_status),
                "/SETS/CORE/CORE_DE.json" => Resp::ok(set),
                _ => Resp::not_found(),
            })
            .await;
            let p = AlteredProvider { http: test_http(), base_url: base, language: "de".into() };
            fetch_with(&p, FetchRequest { mode: Some(crate::catalog::SyncMode::Full), ..Default::default() }).await.0.unwrap()
        }
        let r = run(true, 200).await;
        assert!(r.complete_snapshot && r.count == 1);
        assert!(run(true, 404).await.complete_snapshot);
        assert!(!run(true, 503).await.complete_snapshot);
        let r = run(false, 200).await;
        assert!(!r.complete_snapshot && r.count == 1);
    }
}
