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

//! internal/handlers synthetic_card.go: uncataloged cards collectors add by hand.
use super::validation::text_too_long;
use crate::models::Card;
use sha2::{Digest, Sha256};
use sqlx::PgPool;

pub const MAX_SYNTHETIC_NAME_RUNES: usize = 200;
pub const MAX_SYNTHETIC_SET_RUNES: usize = 200;
pub const MAX_SYNTHETIC_NUMBER_RUNES: usize = 32;
pub const MAX_SYNTHETIC_LANG_RUNES: usize = 16;
pub const MAX_SYNTHETIC_GAME_RUNES: usize = 32;
/// Bounds a submitted catalog id that only feeds the synthetic id hash.
pub const MAX_SYNTHETIC_CARD_ID_RUNES: usize = 128;

/// validateSyntheticCardFields.
pub fn validate_synthetic_card_fields(c: &Card) -> Option<String> {
    text_too_long(&[
        ("card_name", &c.name, MAX_SYNTHETIC_NAME_RUNES),
        ("set_name", &c.set, MAX_SYNTHETIC_SET_RUNES),
        ("set_code", &c.set_code, MAX_SYNTHETIC_SET_RUNES),
        ("collector_number", &c.collector_number, MAX_SYNTHETIC_NUMBER_RUNES),
        ("language", &c.language, MAX_SYNTHETIC_LANG_RUNES),
        ("game", &c.game, MAX_SYNTHETIC_GAME_RUNES),
    ])
}

/// catalog.CanonicalID: kind + "_" + sha256 over length-prefixed parts; None for a blank part.
pub fn canonical_id(kind: &str, parts: &[&str]) -> Option<String> {
    if parts.is_empty() || parts.iter().any(|p| p.trim().is_empty()) {
        return None;
    }
    let mut h = Sha256::new();
    for p in parts {
        h.update((p.len() as u64).to_be_bytes());
        h.update(p.as_bytes());
    }
    Some(format!("{kind}_{}", hex(&h.finalize())))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn or<'a>(v: &'a str, d: &'a str) -> &'a str {
    if v.is_empty() { d } else { v }
}

/// generateSyntheticCardID: deterministic id of an uncataloged card.
pub fn generate_synthetic_card_id(c: &Card) -> String {
    let lower = |s: &str| s.trim().to_lowercase();
    let game = lower(&c.game);
    let mut set = lower(&c.set_code);
    if set.is_empty() {
        set = lower(&c.set);
    }
    let (num, lang, name) = (lower(&c.collector_number), lower(&c.language), lower(&c.name));
    let (game, set, num, lang) = (or(&game, "pokemon"), or(&set, "unknown"), or(&num, "0"), or(&lang, "en"));
    canonical_id("card", &["claude", game, set, num, lang, &name])
        .unwrap_or_else(|| format!("card_{}", hex(&Sha256::digest(format!("{game}:{set}:{num}:{lang}:{name}")))))
}

/// persistSyntheticCard: inserts the card so the collector can add it to a collection.
pub async fn persist_synthetic_card(db: &PgPool, c: &Card) {
    if c.id.is_empty() || c.name.is_empty() {
        return;
    }
    let set_name = or(or(&c.set, &c.set_code), "Uncataloged Set");
    // cards.source_id references catalog_sources; no catalog sync creates "claude".
    if let Err(e) = sqlx::query(
        "
		INSERT INTO catalog_sources (id, game, name, base_url, coverage_note)
		VALUES ('claude', 'multiple', 'Claude detection', 'https://rcard.local/claude',
			'Cards detected by the scan model that are not yet in a synced catalog.')
		ON CONFLICT (id) DO NOTHING
	",
    )
    .execute(db)
    .await
    {
        return crate::log::warn("Failed to ensure synthetic card source", &[("error", &e.to_string())]);
    }
    let r = sqlx::query(
        "
		INSERT INTO cards (
			id, name, set_name, set_code, collector_number, language, game, variant,
			source_id, source_card_id, catalog_active, source_metadata
		)
		VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'claude', $1, false, '{}')
		ON CONFLICT (id) DO NOTHING
	",
    )
    .bind(&c.id)
    .bind(&c.name)
    .bind(set_name)
    .bind(&c.set_code)
    .bind(&c.collector_number)
    .bind(&c.language)
    .bind(&c.game)
    .bind(&c.variant)
    .execute(db)
    .await;
    if let Err(e) = r {
        crate::log::warn("Failed to persist synthetic card", &[("card_id", &c.id), ("name", &c.name), ("error", &e.to_string())]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(name: &str, set: &str, code: &str, num: &str, game: &str, lang: &str) -> Card {
        Card { name: name.into(), set: set.into(), set_code: code.into(), collector_number: num.into(), game: game.into(), language: lang.into(), ..Default::default() }
    }

    #[test]
    fn ids_match_go_goldens() {
        assert_eq!(generate_synthetic_card_id(&card(" Pikachu ", "Base Set", "", "58", "", "")), "card_72dfc423bacbcdb4a312463480b60e8267b93fb3fceeedac2edb085c8607b491");
        assert_eq!(generate_synthetic_card_id(&card("", "", "SV1", "", "Magic", "DE")), "card_f39329b55b4327820558c43642e68c2e31b092b450c39d825ecda1cddc557cbc");
        assert_eq!(generate_synthetic_card_id(&card("Pikachu\0card-1", "Base Set", "", "", "", "")), "card_1b247c153b04f7da6522e9130b048612c87fccf7041905e05b752ad70178d377");
    }

    #[test]
    fn oversized_fields_rejected() {
        assert_eq!(validate_synthetic_card_fields(&card(&"x".repeat(201), "", "", "", "", "")).unwrap(), "card_name must be at most 200 characters");
        assert_eq!(validate_synthetic_card_fields(&card("ok", "", "", &"1".repeat(33), "", "")).unwrap(), "collector_number must be at most 32 characters");
        assert_eq!(validate_synthetic_card_fields(&card("ok", "s", "", "1", "pokemon", "en")), None);
    }
}
