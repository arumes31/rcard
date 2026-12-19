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

//! internal/models card_scope.go and game.go: TCG ids and card languages.
#![allow(dead_code)]

/// Every supported catalog id (models.TCG constants).
pub const TCGS: &[&str] = &[
    "pokemon", "magic", "one_piece", "lorcana", "weiss_schwarz", "yugioh", "star_wars_unlimited",
    "flesh_and_blood", "digimon", "grand_archive", "dragon_ball_super", "dbs_fusion_world",
    "union_arena", "gundam", "battlespirits_saga", "altered", "sorcery", "world_of_warcraft",
    "fftcg", "godzilla", "shadowverse_evolve", "universus", "vanguard",
    "hololive", "duel_masters", "cookie_run", "force_of_will", "wixoss", "alpha_clash", "riftbound",
];

/// TCG.Valid.
pub fn tcg_valid(t: &str) -> bool {
    TCGS.contains(&t)
}

/// ParseTCG: a user-facing game label to a supported catalog id.
pub fn parse_tcg(value: &str) -> Result<String, String> {
    let n = normalize_game(value);
    if !tcg_valid(&n) {
        return Err(format!("models: unsupported tcg {value:?}"));
    }
    Ok(n)
}

/// NormalizeGame.
pub fn normalize_game(game: &str) -> String {
    let mut n = game.trim().to_lowercase().replace(['-', ' '], "_").replace([':', '!'], "");
    while n.contains("__") {
        n = n.replace("__", "_");
    }
    let n = n.trim_matches('_');
    match n {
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
        other => other,
    }
    .to_string()
}

/// models.Language.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Unknown,
    Any,
    English,
    Japanese,
    German,
    French,
    ChineseSimplified,
    ChineseTraditional,
    Korean,
    Spanish,
    Italian,
}

impl Language {
    pub fn as_str(self) -> &'static str {
        use Language::*;
        match self {
            Unknown => "",
            Any => "any",
            English => "en",
            Japanese => "ja",
            German => "de",
            French => "fr",
            ChineseSimplified => "zh-hans",
            ChineseTraditional => "zh-hant",
            Korean => "ko",
            Spanish => "es",
            Italian => "it",
        }
    }

    pub fn valid(self) -> bool {
        self != Language::Unknown
    }

    /// ISO639Code: three-letter code; "" means detect automatically.
    pub fn iso639_code(self) -> &'static str {
        use Language::*;
        match self {
            English => "eng",
            Japanese => "jpn",
            German => "deu",
            French => "fra",
            ChineseSimplified | ChineseTraditional => "zho",
            Korean => "kor",
            Spanish => "spa",
            Italian => "ita",
            Any | Unknown => "",
        }
    }

    /// Matches: whether a catalog language label identifies this language.
    pub fn matches(self, value: &str) -> bool {
        parse_language(value).is_ok_and(|p| self == Language::Any || p == self)
    }
}

/// ParseLanguage.
pub fn parse_language(value: &str) -> Result<Language, String> {
    use Language::*;
    let n = value.trim().to_lowercase().replace('_', "-");
    Ok(match n.as_str() {
        "any" | "auto" | "eng+jpn+deu+fra+chi-sim+chi-tra+kor" | "eng+jpn+deu+fra+chi_sim+chi_tra+kor"
        | "eng+jpn+deu+fra+chi-sim+chi-tra+kor+spa" | "eng+jpn+deu+fra+chi_sim+chi_tra+kor+spa" => Any,
        "en" | "eng" | "english" => English,
        "ja" | "jp" | "jpn" | "japanese" => Japanese,
        "de" | "deu" | "ger" | "german" => German,
        "fr" | "fra" | "fre" | "french" => French,
        "es" | "esp" | "spa" | "spanish" => Spanish,
        "it" | "ita" | "italian" => Italian,
        "zh" | "zh-cn" | "zh-hans" | "chi-sim" | "zhs" => ChineseSimplified,
        "zh-tw" | "zh-hant" | "chi-tra" | "zht" => ChineseTraditional,
        "ko" | "kor" | "korean" => Korean,
        _ => return Err(format!("models: unsupported language {value:?}")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_tcg_table() {
        let t = [
            ("Pokemon TCG", "pokemon"), ("MTG", "magic"), ("One Piece", "one_piece"), ("Disney Lorcana", "lorcana"),
            ("Weiss Schwarz", "weiss_schwarz"), ("Yu-Gi-Oh!", "yugioh"), ("Star Wars: Unlimited", "star_wars_unlimited"),
            ("Flesh and Blood", "flesh_and_blood"), ("Digimon", "digimon"), ("Grand Archive", "grand_archive"),
            ("Altered", "altered"), ("Sorcery", "sorcery"), ("Sorcery: Contested Realm", "sorcery"),
            ("World of Warcraft", "world_of_warcraft"), ("WoW TCG", "world_of_warcraft"), ("FFTCG", "fftcg"),
            ("Godzilla", "godzilla"), ("Shadowverse: Evolve", "shadowverse_evolve"), ("UniVersus", "universus"),
            ("Cardfight!! Vanguard", "vanguard"), ("hololive", "hololive"), ("Duel Masters", "duel_masters"),
            ("CookieRun: Braverse", "cookie_run"), ("Force of Will", "force_of_will"), ("WIXOSS", "wixoss"),
            ("Alpha Clash", "alpha_clash"), ("Riftbound", "riftbound"),
        ];
        for (i, want) in t {
            assert_eq!(parse_tcg(i).unwrap(), want, "{i}");
        }
        assert!(parse_tcg("unsupported").is_err());
    }

    #[test]
    fn normalize_game_table() {
        let t = [
            ("Pokemon", "pokemon"), ("Pokémon", "pokemon"), ("MTG", "magic"), ("Magic the Gathering", "magic"),
            ("One Piece", "one_piece"), ("one-piece", "one_piece"), ("one_piece", "one_piece"), ("Disney Lorcana", "lorcana"),
            ("Weiss Schwarz", "weiss_schwarz"), ("weiss-schwarz", "weiss_schwarz"), ("Yu-Gi-Oh!", "yugioh"), ("yugioh", "yugioh"),
            ("Star Wars: Unlimited", "star_wars_unlimited"), ("swu", "star_wars_unlimited"), ("Flesh and Blood", "flesh_and_blood"),
            ("fab", "flesh_and_blood"), ("Digimon", "digimon"), ("digimon-card-game", "digimon"), ("Grand Archive", "grand_archive"),
            ("gatcg", "grand_archive"), ("Dragon Ball Super", "dragon_ball_super"), ("dbs", "dragon_ball_super"),
            ("dbs_masters", "dragon_ball_super"), ("DBS Fusion World", "dbs_fusion_world"), ("fusion_world", "dbs_fusion_world"),
            ("Union Arena", "union_arena"), ("unionarena", "union_arena"), ("Gundam", "gundam"), ("gundam-tcg", "gundam"),
            ("Battle Spirits Saga", "battlespirits_saga"), ("bss", "battlespirits_saga"), ("Altered", "altered"),
            ("altered_tcg", "altered"), ("Sorcery", "sorcery"), ("Sorcery: Contested Realm", "sorcery"),
            ("World of Warcraft", "world_of_warcraft"), ("WoW TCG", "world_of_warcraft"), ("wow", "world_of_warcraft"),
            ("FFTCG", "fftcg"), ("Final Fantasy", "fftcg"), ("Godzilla", "godzilla"), ("Shadowverse: Evolve", "shadowverse_evolve"),
            ("UniVersus", "universus"), ("Cardfight!! Vanguard", "vanguard"), ("hololive", "hololive"),
            ("Duel Masters", "duel_masters"), ("CookieRun: Braverse", "cookie_run"), ("Force of Will", "force_of_will"),
            ("WIXOSS", "wixoss"), ("Alpha Clash", "alpha_clash"), ("Riftbound", "riftbound"),
        ];
        for (i, want) in t {
            assert_eq!(normalize_game(i), want, "{i}");
        }
    }

    #[test]
    fn parse_language_and_iso() {
        use Language::*;
        let t = [
            ("eng", English), ("jp", Japanese), ("deu", German), ("French", French), ("chi_sim", ChineseSimplified),
            ("zh-Hant", ChineseTraditional), ("kor", Korean), ("spa", Spanish), ("Spanish", Spanish), ("es", Spanish),
            ("ita", Italian), ("Italian", Italian), ("it", Italian),
        ];
        for (i, want) in t {
            let got = parse_language(i).unwrap();
            assert_eq!(got, want, "{i}");
            assert!(!got.iso639_code().is_empty());
        }
        assert!(parse_language("klingon").is_err());
    }

    #[test]
    fn parse_language_auto_detect() {
        for i in ["auto", "any", "eng+jpn+deu+fra+chi_sim+chi_tra+kor", "eng+jpn+deu+fra+chi_sim+chi_tra+kor+spa"] {
            assert_eq!(parse_language(i).unwrap(), Language::Any, "{i}");
        }
        assert_eq!(Language::Any.iso639_code(), "");
        assert!(Language::Any.matches("jpn") && Language::Any.matches("de") && Language::Any.matches("es"));
    }
}
