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

//! internal/service/metadata.go: the TCGdex card list and the per-card pHash backfill.
#![allow(dead_code)] // called by the metadata worker once it is ported
use super::fingerprint::perception_hash;
use super::goimg::{decode, decode_config};
use crate::models::Card;
use std::time::Duration;

pub struct TcgDexClient {
    pub base_url: String,
}

impl Default for TcgDexClient {
    fn default() -> Self {
        TcgDexClient { base_url: "https://api.tcgdex.net/v2".into() }
    }
}

#[derive(serde::Deserialize)]
struct TcgDexCard {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    image: String,
}

fn http() -> reqwest::Client {
    reqwest::Client::builder().timeout(Duration::from_secs(15)).build().unwrap_or_default()
}

impl TcgDexClient {
    /// FetchCards: only Pokémon is supported.
    pub async fn fetch_cards(&self, game: &str, lang: &str) -> Result<Vec<Card>, String> {
        if game.to_lowercase() != "pokemon" {
            return Ok(Vec::new());
        }
        let resp = http().get(format!("{}/{lang}/cards", self.base_url)).send().await.map_err(|e| e.to_string())?;
        let status = resp.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(format!("TCGDex API returned status: {status}"));
        }
        let body = resp.bytes().await.map_err(|e| e.to_string())?;
        let raw: Vec<TcgDexCard> = serde_json::from_slice(&body[..body.len().min(64 << 20)]).map_err(|e| e.to_string())?;
        Ok(raw
            .into_iter()
            .filter(|c| !c.image.is_empty())
            .map(|c| Card { id: c.id, name: c.name, image_url: format!("{}/high.webp", c.image), game: "Pokemon".into(), language: lang.into(), ..Default::default() })
            .collect())
    }
}

/// MetadataService.ProcessCard: downloads the card image and stores its pHash.
pub async fn process_card(mut card: Card) -> Result<Card, String> {
    crate::log::info("Metadata: Processing card", &[("id", &card.id), ("name", &card.name)]);
    let resp = http().get(&card.image_url).send().await.map_err(|e| format!("failed to download image: {e}"))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("failed to download image: status {} {}", status.as_u16(), status));
    }
    let data = resp.bytes().await.map_err(|e| format!("failed to download image: {e}"))?;
    let header = decode_config(&data).map_err(|e| format!("failed to decode image: {e}"))?;
    if header.format == "gif" {
        return Err("failed to decode image: image: unknown format".into());
    }
    let img = decode(&data, header.format).map_err(|e| format!("failed to decode image: {e}"))?;
    card.phash = Some(perception_hash(&img));
    Ok(card)
}
