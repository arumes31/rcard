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

//! internal/service/price_categories.go plus the TCGCSV category tables of
//! price_bulk.go. No crate dependencies: bin/pricegaps includes this file by path.

/// tcgPlayerPriceCategories: game -> TCGplayer category mirrored by TCGCSV.
pub const TCGPLAYER_PRICE_CATEGORIES: &[(&str, i64)] = &[
    ("magic", 1),
    ("pokemon", 3),
    ("vanguard", 16),
    ("force_of_will", 17),
    ("weiss_schwarz", 20),
    ("fftcg", 24),
    ("universus", 25),
    ("dragon_ball_super", 27),
    ("world_of_warcraft", 13),
    ("flesh_and_blood", 62),
    ("digimon", 63),
    ("grand_archive", 74),
    ("wixoss", 67),
    ("one_piece", 68),
    ("lorcana", 71),
    ("battlespirits_saga", 72),
    ("shadowverse_evolve", 73),
    ("sorcery", 77),
    ("alpha_clash", 78),
    ("star_wars_unlimited", 79),
    ("dbs_fusion_world", 80),
    ("union_arena", 81),
    ("gundam", 86),
    ("hololive", 87),
    ("godzilla", 88),
    ("riftbound", 89),
    ("cookie_run", 90),
];

/// tcgPlayerLanguageCategories: (game, languages, category).
pub const TCGPLAYER_LANGUAGE_CATEGORIES: &[(&str, &[&str], i64)] = &[("pokemon", &["ja", "ko", "zh-cn", "zh-tw"], 85)];

/// PriceCategory.
#[derive(Debug, Clone, PartialEq)]
#[allow(dead_code)] // used by bin/pricegaps
pub struct PriceCategory {
    pub game: String,
    pub languages: Vec<String>,
    pub category: i64,
}

/// PriceCategories: every category, sorted by game, languages, category.
#[allow(dead_code)] // used by bin/pricegaps
pub fn price_categories() -> Vec<PriceCategory> {
    let mut out: Vec<PriceCategory> = TCGPLAYER_PRICE_CATEGORIES.iter().map(|(g, c)| PriceCategory { game: g.to_string(), languages: Vec::new(), category: *c }).collect();
    for (g, l, c) in TCGPLAYER_LANGUAGE_CATEGORIES {
        out.push(PriceCategory { game: g.to_string(), languages: l.iter().map(|s| s.to_string()).collect(), category: *c });
    }
    out.sort_by(|a, b| a.game.cmp(&b.game).then_with(|| a.languages.join(",").cmp(&b.languages.join(","))).then(a.category.cmp(&b.category)));
    out
}

/// HasMarketPriceSource.
pub fn has_market_price_source(game: &str) -> bool {
    let n = game.trim().to_lowercase();
    n == "magic"
        || n == "yugioh"
        || TCGPLAYER_PRICE_CATEGORIES.iter().any(|(g, _)| *g == n)
        || TCGPLAYER_LANGUAGE_CATEGORIES.iter().any(|(g, _, _)| *g == n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_market_price_source_separates_games_from_gaps() {
        for g in ["pokemon", "magic", "yugioh", "one_piece", "POKEMON"] {
            assert!(has_market_price_source(g), "{g}");
        }
        for g in ["altered", "duel_masters", ""] {
            assert!(!has_market_price_source(g), "{g}");
        }
    }

    #[test]
    fn categories_are_sorted() {
        let c = price_categories();
        assert_eq!(c.len(), 28);
        assert_eq!(c[0].game, "alpha_clash");
        let p: Vec<_> = c.iter().filter(|c| c.game == "pokemon").map(|c| c.category).collect();
        assert_eq!(p, vec![3, 85]);
    }
}
