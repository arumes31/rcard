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

//! Go: source/wowtcg.go (tcgbrowser cards.dat: LZW-compressed JSON, or plain JSON).
use super::*;
use crate::catalog::{BoxFut, Game, ImageRecord, PrintingRecord, Provider, sync::Emit};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Clone, Default)]
pub struct WowTcgProvider {
    pub http: HttpOptions,
    pub base_url: String,
    pub image_base_url: String,
}

/// Go: parseAnyString (string trimmed, integral float as integer).
fn any_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => match n.as_i64() {
            Some(i) => i.to_string(),
            None => {
                let f = n.as_f64().unwrap_or(0.0);
                if f == (f as i64) as f64 { (f as i64).to_string() } else { f.to_string() }
            }
        },
        _ => String::new(),
    }
}

fn map_rarity(r: &str) -> String {
    match r.trim().to_lowercase().as_str() {
        "c" => "Common".into(),
        "u" => "Uncommon".into(),
        "r" => "Rare".into(),
        "e" => "Epic".into(),
        "l" => "Legendary".into(),
        "p" => "Promo".into(),
        _ if r.is_empty() => "Common".into(),
        _ => r.into(),
    }
}

fn map_variant(card: J) -> String {
    let rarity = card.s("rarity").trim().to_lowercase();
    let set_name = card.s("setname").to_lowercase();
    let img = card.s("image").to_lowercase();
    if rarity == "l" || set_name.contains("loot") || img.ends_with("_loot") {
        return "Loot".into();
    }
    if set_name.contains("foil") || img.ends_with("_foil") {
        return "Foil".into();
    }
    if set_name.contains("(ea)") || img.ends_with("_ea") {
        return "Extended Art".into();
    }
    "Normal".into()
}

/// rawMetadata(wowCard): the Go struct's fields, `any` ones as decoded.
fn card_metadata(card: J) -> Value {
    let mut m = serde_json::Map::new();
    for k in ["name", "type", "subtype", "subtype2", "faction", "image", "setname", "setcode", "rarity", "artist", "rules", "flavour"] {
        m.insert(k.into(), json!(card.s(k)));
    }
    for k in ["cardid", "no", "cost", "health", "atk", "reprinted", "reprintedid", "popularity", "price"] {
        m.insert(k.into(), card.get(k).value());
    }
    m.insert("classIcons".into(), card.slice_or_null("classIcons"));
    Value::Object(m)
}

const MAX_LZW_OUTPUT_BYTES: usize = 128 << 20;
const MAX_LZW_DICT_LEN: usize = 1 << 20;

/// Go: decompressWoWLZW, bounded against zip-bomb inputs.
fn decompress_lzw(data: &str) -> std::result::Result<String, String> {
    let trimmed = data.trim();
    if trimmed.is_empty() {
        return Err("empty data".into());
    }
    let parts: Vec<&str> = trimmed.split(',').collect();
    let mut h: Vec<String> = (0..256u32).map(|i| char::from_u32(i).unwrap().to_string()).collect();
    let first: i64 = parts[0].parse().map_err(|e| format!("invalid initial token {}: strconv.Atoi: parsing {}: {e}", q(parts[0]), q(parts[0])))?;
    let Some(first) = u32::try_from(first).ok().filter(|v| *v <= 0x10FFFF) else {
        return Err(format!("initial token out of rune range: {first}"));
    };
    // Go's string(rune(x)) maps surrogates to U+FFFD.
    let mut c = char::from_u32(first).unwrap_or('\u{FFFD}').to_string();
    let mut b = String::with_capacity(parts.len().saturating_mul(2).min(MAX_LZW_OUTPUT_BYTES));
    b.push_str(&c);
    for (i, token) in parts.iter().enumerate().skip(1) {
        if token.is_empty() {
            continue;
        }
        let d: usize = token.parse().map_err(|e| format!("invalid token {} at {i}: strconv.Atoi: parsing {}: {e}", q(token), q(token)))?;
        let g = if d < h.len() {
            h[d].clone()
        } else if d == h.len() {
            let Some(fc) = c.chars().next() else { return Err(format!("invalid token {} at {i}", q(token))) };
            format!("{c}{fc}")
        } else {
            return Err(format!("invalid token {} at {i}", q(token)));
        };
        if b.len().saturating_add(g.len()) > MAX_LZW_OUTPUT_BYTES {
            return Err("decompressed data exceeds limit".into());
        }
        b.push_str(&g);
        if let Some(fc) = g.chars().next()
            && h.len() < MAX_LZW_DICT_LEN
        {
            h.push(format!("{c}{fc}"));
        }
        c = g;
    }
    Ok(b)
}

impl Provider for WowTcgProvider {
    fn id(&self) -> String {
        "wowtcg".into()
    }
    fn game(&self) -> Game {
        Game::WorldOfWarcraft
    }
    fn fetch<'a>(&'a self, ctx: &'a Ctx, request: FetchRequest, emit: &'a Emit) -> BoxFut<'a, Result<FetchResult>> {
        Box::pin(async move {
            let mut base = self.base_url.trim_end_matches('/').to_string();
            if base.is_empty() {
                base = "https://wow.tcgbrowser.com".into();
            }
            let mut endpoint = base.clone();
            if !endpoint.ends_with(".dat") && !endpoint.ends_with(".json") {
                endpoint.push_str("/dl/cards.dat");
            }
            let mut image_base = self.image_base_url.trim_end_matches('/').to_string();
            if image_base.is_empty() {
                image_base = base.clone();
            }
            let mut req = self.http.request_accepting(&endpoint, &request, "*/*");
            if self.http.user_agent.trim().is_empty() {
                req = req.header("User-Agent", "RcardScanner/1.0");
            }
            let mut resp = ctx.run(req.send()).await?.map_err(|e| Error::new(format!("catalog source wowtcg: GET {endpoint}: {}", transport_error(&e))))?;
            let header = |n: &str| resp.headers().get(n).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
            let mut result = FetchResult {
                etag: header("ETag"),
                last_modified: header("Last-Modified"),
                complete_snapshot: true,
                not_modified: resp.status() == reqwest::StatusCode::NOT_MODIFIED,
                ..Default::default()
            };
            if result.not_modified {
                return Ok(result);
            }
            if !resp.status().is_success() {
                return Err(Error::new(format!("catalog source wowtcg: GET {endpoint} returned {}", status_text(resp.status()))));
            }
            let max = self.http.max_body_bytes();
            let body = read_limited(ctx, &mut resp, max.saturating_add(1))
                .await?
                .map_err(|e| Error::new(format!("catalog source wowtcg: reading {endpoint}: {e}")))?;
            if body.len() as i64 > max {
                return Err(Error::new(format!("catalog source wowtcg: response from {endpoint} exceeds {max} bytes")));
            }
            let cards = tokio::task::spawn_blocking(move || -> Result<BTreeMap<String, Value>> {
                let text = String::from_utf8_lossy(&body);
                let trimmed = text.trim();
                let mut cards: BTreeMap<String, Value> = BTreeMap::new();
                if trimmed.starts_with('{') {
                    let v = decode_json(trimmed.as_bytes()).map_err(|e| Error::new(format!("catalog source wowtcg: decode json map: {e}")))?;
                    cards.extend(v.as_object().cloned().unwrap_or_default());
                } else if trimmed.starts_with('[') {
                    let v = decode_json(trimmed.as_bytes()).map_err(|e| Error::new(format!("catalog source wowtcg: decode json array: {e}")))?;
                    for (i, c) in J(&v).items().into_iter().enumerate() {
                        let mut key = any_string(c.get("cardid").0);
                        if key.is_empty() {
                            key = (i + 1).to_string();
                        }
                        cards.insert(key, c.value());
                    }
                } else {
                    let decompressed = decompress_lzw(trimmed).map_err(|e| Error::new(format!("catalog source wowtcg: decompress lzw: {e}")))?;
                    let v = decode_json(decompressed.as_bytes()).map_err(|e| Error::new(format!("catalog source wowtcg: decode decompressed json: {e}")))?;
                    cards.extend(v.as_object().cloned().unwrap_or_default());
                }
                Ok(cards)
            })
            .await
            .map_err(|e| Error::new(format!("catalog source wowtcg: decode task failed: {e}")))??;

            // shortcut: Go sorts numeric keys by value and others as strings with a
            // non-total comparator; numeric keys first then strings matches it for the real feed.
            let mut keys: Vec<&String> = cards.keys().collect();
            keys.sort_by_key(|k| match k.parse::<i64>() {
                Ok(n) => (0, n, String::new()),
                Err(_) => (1, 0, (*k).clone()),
            });
            for k in keys {
                let card = J(&cards[k]);
                let name = card.s("name");
                if name.trim().is_empty() {
                    continue;
                }
                let mut source_card_id = any_string(card.get("cardid").0);
                if source_card_id.is_empty() {
                    source_card_id = k.clone();
                }
                let or = |v: String, d: &str| if v.is_empty() { d.to_string() } else { v };
                let set_code = or(card.s("setcode").trim().to_string(), "WoW");
                let set_name = or(card.s("setname").trim().to_string(), &set_code);
                let mut collector = any_string(card.get("no").0);
                if collector.is_empty() || collector == "0" {
                    collector = source_card_id.clone();
                }
                let rarity = map_rarity(&card.s("rarity"));
                let variant = map_variant(card);
                let image = card.s("image");
                let mut images = Vec::new();
                if !image.trim().is_empty() {
                    let url = if image.starts_with("http://") || image.starts_with("https://") {
                        image.clone()
                    } else {
                        format!("{image_base}/images/cards/medium/{image}.jpg")
                    };
                    images.push(ImageRecord { source_image_id: format!("{source_card_id}:front"), kind: "front".into(), url });
                }
                let metadata = card_metadata(card);
                let record = CardRecord {
                    source_card_id: source_card_id.clone(),
                    name,
                    set_code: set_code.clone(),
                    set_name: set_name.clone(),
                    collector_number: collector.clone(),
                    language: "en".into(),
                    rarity: rarity.clone(),
                    variant: variant.clone(),
                    printings: vec![PrintingRecord {
                        source_printing_id: source_card_id,
                        set_code,
                        set_name,
                        collector_number: collector,
                        language: "en".into(),
                        rarity,
                        variant,
                        source_image_ids: image_ids(&images),
                        metadata: Some(metadata.clone()),
                        ..Default::default()
                    }],
                    images,
                    metadata: Some(metadata),
                    ..Default::default()
                };
                emit_record(emit, record, &mut result).await?;
            }
            Ok(result)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;
    use std::collections::HashMap;

    /// Go test helper compressWoWLZW (wow.js-compatible).
    fn compress(input: &str) -> String {
        let mut dict: HashMap<String, usize> = (0..256u32).map(|i| (char::from_u32(i).unwrap().to_string(), i as usize)).collect();
        let mut w = String::new();
        let mut out = Vec::new();
        for r in input.chars() {
            let wc = format!("{w}{r}");
            if dict.contains_key(&wc) {
                w = wc;
            } else {
                out.push(dict[&w].to_string());
                let n = dict.len();
                dict.insert(wc, n);
                w = r.to_string();
            }
        }
        if !w.is_empty() {
            out.push(dict[&w].to_string());
        }
        out.join(",")
    }

    #[tokio::test]
    async fn lzw() {
        let payload = r#"{
		"2264": {
			"cardid": 2264,
			"name": "Spectral Tiger",
			"type": "Ally",
			"faction": "Neutral",
			"image": "spectral_tiger",
			"setname": "Fires of Outland",
			"setcode": "FoO",
			"rarity": "r",
			"no": 193,
			"artist": "Raven Mimura"
		},
		"6082": {
			"cardid": 6082,
			"name": "Spectral Tiger (Loot)",
			"type": "Ally",
			"faction": "Neutral",
			"image": "spectral_tiger_loot",
			"setname": "Fires of Outland (Loot)",
			"setcode": "FoO",
			"rarity": "l",
			"no": 193,
			"artist": "Raven Mimura"
		}
	}"#;
        let lzw = compress(payload);
        assert_eq!(decompress_lzw(&lzw).unwrap(), payload);
        let base = serve(move |r| match r.path.as_str() {
            "/dl/cards.dat" if r.header("If-None-Match") == "\"test-etag\"" => Resp::status(304, ""),
            "/dl/cards.dat" => Resp::ok(lzw.clone()).header("ETag", "\"test-etag\""),
            _ => Resp::not_found(),
        })
        .await;
        let p = WowTcgProvider { http: test_http(), base_url: base.clone(), ..Default::default() };
        let (records, result) = fetch_records(&p).await;
        assert_eq!(records.len(), 2);
        assert_eq!((records[1].rarity.as_str(), records[1].variant.as_str()), ("Legendary", "Loot"));
        assert_eq!(records[0].images[0].url, format!("{base}/images/cards/medium/spectral_tiger.jpg"));
        assert_golden("TestWoWTCGProviderLZW", &p, &records, &result, &base);
    }

    #[tokio::test]
    async fn json_direct() {
        let base = serve(|_| {
            Resp::ok(
                r#"[
		{
			"cardid": "1",
			"name": "Nature Resistance Totem",
			"type": "Ability Ally",
			"faction": "Neutral",
			"image": "nature_resistance_totem",
			"setname": "Worldbreaker",
			"setcode": "WBR",
			"rarity": "u",
			"no": "99"
		}
	]"#,
            )
            .header("Content-Type", "application/json")
        })
        .await;
        let p = WowTcgProvider { http: test_http(), base_url: format!("{base}/cards.json"), ..Default::default() };
        let (records, result) = fetch_records(&p).await;
        assert_eq!(records[0].rarity, "Uncommon");
        assert_golden("TestWoWTCGProviderJSONDirect", &p, &records, &result, &base);
    }

    #[test]
    fn lzw_rejects_out_of_range_code() {
        assert!(decompress_lzw("65,9999").is_err());
    }
}
