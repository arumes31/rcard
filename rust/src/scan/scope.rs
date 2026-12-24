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

//! internal/models game.go and card_scope.go (TCG and language scope).

/// NormalizeGame.
pub fn normalize_game(game: &str) -> String {
    let trimmed = game.trim();
    // Zero-alloc fast path for already-canonical lowercase slugs.
    if !trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') && !trimmed.starts_with('_') && !trimmed.ends_with('_') && !trimmed.contains("__") {
        if let Some(slug) = game_alias(trimmed) {
            return slug.to_string();
        }
        return trimmed.to_string();
    }
    let mut n = super::text::go_lower(trimmed).replace(['-', ' '], "_").replace([':', '!'], "");
    while n.contains("__") {
        n = n.replace("__", "_");
    }
    let n = n.trim_matches('_').to_string();
    match game_alias(&n) {
        Some(slug) => slug.to_string(),
        None => n,
    }
}

fn game_alias(n: &str) -> Option<&'static str> {
    Some(match n {
        "pokemon" | "pokémon" | "pokemon_tcg" => "pokemon",
        "magic" | "mtg" | "magic_the_gathering" => "magic",
        "one_piece" | "onepiece" => "one_piece",
        "lorcana" | "disney_lorcana" => "lorcana",
        "weiss_schwarz" | "weissschwarz" | "weiss" => "weiss_schwarz",
        "yugioh" | "yu_gi_oh" | "yu_gi_oh!" => "yugioh",
        "star_wars" | "star_wars_unlimited" | "swu" | "starwars" => "star_wars_unlimited",
        "flesh_and_blood" | "fab" => "flesh_and_blood",
        "digimon" | "digimon_card_game" => "digimon",
        "grand_archive" | "gatcg" => "grand_archive",
        "dragon_ball_super" | "dragonball_super" | "dragon_ball" | "dbs" | "dbs_masters" | "dbs_cg" => "dragon_ball_super",
        "dbs_fusion_world" | "fusion_world" | "dragon_ball_super_fusion_world" | "dbsfw" => "dbs_fusion_world",
        "union_arena" | "unionarena" | "ua" => "union_arena",
        "gundam" | "gundam_tcg" | "gundam_card_game" | "gcg" => "gundam",
        "battlespirits_saga" | "battle_spirits_saga" | "battlespirits" | "battle_spirits" | "bss" => "battlespirits_saga",
        "altered" | "altered_tcg" => "altered",
        "sorcery" | "sorcery_contested_realm" | "sorcerytcg" => "sorcery",
        "world_of_warcraft" | "wow_tcg" | "wow" | "warcraft" => "world_of_warcraft",
        "fftcg" | "final_fantasy" | "final_fantasy_tcg" => "fftcg",
        "godzilla" | "godzilla_tcg" | "godzilla_card_game" => "godzilla",
        "shadowverse_evolve" | "shadowverse" | "sve" => "shadowverse_evolve",
        "universus" | "uvs" => "universus",
        "vanguard" | "cardfight_vanguard" | "cardfight!!_vanguard" | "cf_vanguard" | "vg" => "vanguard",
        "hololive" | "hololive_ocg" | "hololive_tcg" => "hololive",
        "duel_masters" | "duelmasters" | "dm" => "duel_masters",
        "cookie_run" | "cookierun" | "cookierun_braverse" => "cookie_run",
        "force_of_will" | "fow" => "force_of_will",
        "wixoss" => "wixoss",
        "alpha_clash" | "alphaclash" => "alpha_clash",
        "riftbound" | "rift_bound" => "riftbound",
        _ => return None,
    })
}

const TCGS: &[&str] = &[
    "pokemon", "magic", "one_piece", "lorcana", "weiss_schwarz", "yugioh", "star_wars_unlimited", "flesh_and_blood", "digimon", "grand_archive", "dragon_ball_super", "dbs_fusion_world", "union_arena", "gundam",
    "battlespirits_saga", "altered", "sorcery", "world_of_warcraft", "fftcg", "godzilla", "shadowverse_evolve", "universus", "vanguard", "hololive", "duel_masters", "cookie_run", "force_of_will", "wixoss", "alpha_clash", "riftbound",
];

/// ParseTCG: the slug, or None ("" is TCGUnknown).
pub fn parse_tcg(value: &str) -> Option<String> {
    let n = normalize_game(value);
    TCGS.contains(&n.as_str()).then_some(n)
}

/// models.Language values ("any", "en", "ja", ...).
pub type Language = &'static str;
pub const ANY: Language = "any";

/// ParseLanguage.
pub fn parse_language(value: &str) -> Option<Language> {
    let n = super::text::go_lower(value.trim()).replace('_', "-");
    Some(match n.as_str() {
        "any" | "auto" | "eng+jpn+deu+fra+chi-sim+chi-tra+kor" | "eng+jpn+deu+fra+chi-sim+chi-tra+kor+spa" => ANY,
        "en" | "eng" | "english" => "en",
        "ja" | "jp" | "jpn" | "japanese" => "ja",
        "de" | "deu" | "ger" | "german" => "de",
        "fr" | "fra" | "fre" | "french" => "fr",
        "es" | "esp" | "spa" | "spanish" => "es",
        "it" | "ita" | "italian" => "it",
        "zh" | "zho" | "zh-cn" | "zh-hans" | "chi-sim" | "zhs" => "zh-hans",
        "zh-tw" | "zh-hant" | "chi-tra" | "zht" => "zh-hant",
        "ko" | "kor" | "korean" => "ko",
        _ => return None,
    })
}

pub fn iso639(l: Language) -> &'static str {
    match l {
        "en" => "eng",
        "ja" => "jpn",
        "de" => "deu",
        "fr" => "fra",
        "zh-hans" => "zh-cn",
        "zh-hant" => "zh-tw",
        "ko" => "kor",
        "es" => "spa",
        "it" => "ita",
        _ => "",
    }
}

/// Language.Matches.
pub fn language_matches(l: Language, value: &str) -> bool {
    parse_language(value).is_some_and(|p| l == ANY || p == l)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn games_and_languages() {
        assert_eq!(normalize_game(" Pokémon "), "pokemon");
        assert_eq!(normalize_game("Yu-Gi-Oh!"), "yugioh");
        assert_eq!(normalize_game("Magic: The Gathering"), "magic");
        assert_eq!(normalize_game("Cardfight!! Vanguard"), "vanguard");
        assert_eq!(parse_tcg("unknown"), None);
        assert_eq!(parse_language("ENG"), Some("en"));
        assert_eq!(parse_language("zh_cn"), Some("zh-hans"));
        assert_eq!(parse_language("eng+jpn+deu+fra+chi_sim+chi_tra+kor"), Some(ANY));
        assert_eq!(parse_language("xx"), None);
        assert!(language_matches(ANY, "de"));
        assert!(!language_matches("en", "de"));
    }
}
