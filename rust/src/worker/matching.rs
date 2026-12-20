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

//! internal/worker/price_match.go and price_set_aliases.go: the normalizers both
//! sides of the fallback price match run through. Key order is behaviour (first
//! writer wins in the indexes), so every function returns a Vec in Go's order.

/// priceMatchKeys: every lookup key a (set code, number) pair can be indexed under.
pub fn price_match_keys(set_code: &str, number: &str) -> Vec<String> {
    let numbers = price_number_keys(number, &canonical_price_token(set_code));
    let mut keys: Vec<String> = Vec::with_capacity(numbers.len() * 2);
    for set in price_set_variants(set_code) {
        for n in &numbers {
            let key = format!("{set}|{n}");
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
    }
    keys
}

/// priceSetVariants: the canonical set plus the form without TCGplayer's locale suffix.
pub fn price_set_variants(set_code: &str) -> Vec<String> {
    let canonical = canonical_price_token(set_code);
    let mut variants = vec![canonical.clone()];
    if let Some(trimmed) = trim_locale_suffix(&canonical) {
        variants.push(trimmed);
    }
    variants
}

/// trimLocaleSuffix drops a trailing "e" that follows a digit.
pub fn trim_locale_suffix(canonical: &str) -> Option<String> {
    let b = canonical.as_bytes();
    if b.len() < 4 || !canonical.ends_with('e') {
        return None;
    }
    if !b[b.len() - 2].is_ascii_digit() {
        return None;
    }
    Some(canonical[..canonical.len() - 1].to_string())
}

/// priceNumberOnlyKey: composite numbers that carry the set code themselves.
pub fn price_number_only_key(number: &str) -> String {
    let token = trim_variant_letters(number);
    if token.len() < 6 {
        return String::new();
    }
    let letters = token.bytes().filter(u8::is_ascii_lowercase).count();
    let digits = token.bytes().filter(u8::is_ascii_digit).count();
    if letters == 0 || digits < 3 {
        return String::new();
    }
    token
}

/// priceNameKey: set + card name, for products without a collector number.
pub fn price_name_key(set_code: &str, name: &str) -> String {
    let set = canonical_price_token(set_code);
    let card = canonical_price_token(name);
    if set.is_empty() || card.len() < 3 {
        return String::new();
    }
    format!("{set}|{card}")
}

/// priceNumberKeys: the spellings a marketplace may use for one collector number.
pub fn price_number_keys(number: &str, set: &str) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    let mut add = |raw: &str| {
        let token = canonical_price_token(raw);
        if !token.is_empty() && !keys.contains(&token) {
            keys.push(token);
        }
    };
    let has_digits = |s: &str| s.bytes().any(|b| b.is_ascii_digit());
    let fields: Vec<&str> = number.split_whitespace().collect();
    let has_digit = fields.iter().any(|f| has_digits(f));
    for field in fields {
        // "BT27-084 SR": a word without a digit next to a real number is never the number.
        if has_digit && !has_digits(field) {
            continue;
        }
        add(field);
        let segment = field.split('/').next().unwrap_or("");
        add(segment);
        add(&trim_variant_letters(field));
        if !set.is_empty() {
            add(&price_strip_set_prefix(segment, set));
            add(&price_strip_set_prefix(&trim_variant_letters(field), set));
        }
    }
    keys
}

/// trimVariantLetters removes a short letter block that directly follows a digit.
pub fn trim_variant_letters(field: &str) -> String {
    let token = canonical_price_token(field);
    let b = token.as_bytes();
    let mut end = b.len();
    while end > 0 && b[end - 1].is_ascii_lowercase() {
        end -= 1;
    }
    if end == 0 || b.len() - end > 3 {
        return token;
    }
    if !b[end - 1].is_ascii_digit() {
        return token;
    }
    token[..end].to_string()
}

/// priceStripSetPrefix: "hbp01001" + "hbp01" -> "001" (canonicalized).
pub fn price_strip_set_prefix(number: &str, set: &str) -> String {
    let token = canonical_price_token(number);
    if set.is_empty() || token.is_empty() || token.len() <= set.len() || !token.starts_with(set) {
        return String::new();
    }
    let rest = &token[set.len()..];
    if !rest.bytes().any(|b| b.is_ascii_digit()) {
        return String::new();
    }
    rest.to_string()
}

/// canonicalPriceToken lower-cases, drops separators and leading zeros of digit runs.
pub fn canonical_price_token(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut String| {
        if run.is_empty() {
            return;
        }
        let trimmed = run.trim_start_matches('0');
        out.push_str(if trimmed.is_empty() { "0" } else { trimmed });
        run.clear();
    };
    for r in value.to_lowercase().chars() {
        if r.is_ascii_digit() {
            run.push(r);
            continue;
        }
        flush(&mut run, &mut out);
        if r.is_ascii_lowercase() {
            out.push(r);
        }
    }
    flush(&mut run, &mut out);
    out
}

/// priceSetAliases, keyed by "<game>|<catalog set code>": (marketplace code, marketplace name).
const PRICE_SET_ALIASES: &[(&str, &str, &str)] = &[
    ("universus|PLATINUM", "CPS", "Capcom Platinum Series"),
    ("universus|CAPCOMLEAGUEKIT", "UFSCLK", "Capcom Casual League Kit"),
    ("universus|MHA01", "MHA", "UniVersus: My Hero Academia"),
    ("universus|YYHDT", "YDT", "Yu Yu Hakusho: Dark Tournament"),
    ("universus|TMNT01", "TMNT", "Teenage Mutant Ninja Turtles"),
    ("universus|TK802", "TK8", "TEKKEN 8"),
    ("universus|FT01", "", "Fairy Tail: All Fired Up!"),
];

/// setAliasKeys: the keys a marketplace row would use for this catalog set.
pub fn set_alias_keys(game: &str, set_code: &str, number: &str) -> (Vec<String>, Vec<String>) {
    let key = alias_lookup_key(game, set_code);
    let Some((_, code, name)) = PRICE_SET_ALIASES.iter().find(|a| a.0 == key) else {
        return (Vec::new(), Vec::new());
    };
    let code_keys = if code.is_empty() { Vec::new() } else { price_match_keys(code, number) };
    let name_keys = if name.is_empty() { Vec::new() } else { price_match_keys(name, number) };
    (code_keys, name_keys)
}

pub fn alias_lookup_key(game: &str, set_code: &str) -> String {
    format!("{}|{}", game.trim().to_lowercase(), set_code.trim().to_uppercase())
}

/// knownSetAliases: how many mappings exist for a game.
#[allow(dead_code)] // Go uses it in the coverage report only
pub fn known_set_aliases(game: &str) -> usize {
    let prefix = format!("{}|", game.trim().to_lowercase());
    PRICE_SET_ALIASES.iter().filter(|a| a.0.starts_with(&prefix)).count()
}

/// setNameAliases: the marketplace set name plus the bare name after "CODE:".
pub fn set_name_aliases(name: &str) -> Vec<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut aliases = vec![trimmed.to_string()];
    if let Some((_, after)) = trimmed.split_once(':') {
        let bare = after.trim();
        if !bare.is_empty() {
            aliases.push(bare.to_string());
        }
    }
    aliases
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shared(a: &[String], b: &[String]) -> bool {
        a.iter().any(|k| b.contains(k))
    }

    #[test]
    fn set_variants_drop_the_locale_suffix() {
        let catalog = price_match_keys("hBP01", "hBP01-001");
        let market = price_match_keys("hBP01e", "001");
        assert!(!catalog.is_empty() && !market.is_empty());
        assert!(shared(&catalog, &market), "{catalog:?} vs {market:?}");
    }

    #[test]
    fn trim_locale_suffix_leaves_real_codes_alone() {
        for (code, want) in [("hbp01e", Some("hbp1")), ("sd012e", Some("sd12")), ("sv3a", None), ("bt4", None), ("me02.5", None)] {
            assert_eq!(trim_locale_suffix(&canonical_price_token(code)).as_deref(), want, "{code}");
        }
    }

    #[test]
    fn name_key_ignores_formatting() {
        assert_eq!(price_name_key("Dungeon Treasure", "Lieutenant Horatio Laine"), price_name_key("dungeon-treasure", "Lieutenant  Horatio Laine"));
        assert_ne!(price_name_key("Dungeon Treasure", "Hogger"), price_name_key("Dungeon Treasure", "Vancleef"));
    }

    #[test]
    fn match_keys_handle_weiss_numbers() {
        assert!(shared(&price_match_keys("NIK/S135", "NIK/S135-E063S"), &price_match_keys("NIK/S135", "NIK/S135-E063")));
    }

    #[test]
    fn number_only_key_matches_across_set_abbreviations() {
        let catalog = price_number_only_key("NIK/S135-E063S");
        assert!(!catalog.is_empty());
        assert_eq!(catalog, price_number_only_key("NIK/S135-E063"));
        for plain in ["", "089", "1", "OP01"] {
            assert_eq!(price_number_only_key(plain), "", "{plain}");
        }
    }

    #[test]
    fn trim_variant_letters_table() {
        for (input, want) in [
            ("NIK/S135-E063SP", "niks135e63"),
            ("NIK/S135-E063", "niks135e63"),
            ("1-001H", "11"),
            ("006-aaj_kegon_ghost_crabs-b-f", "6aajkegonghostcrabsbf"),
            ("089/108", "89108"),
        ] {
            assert_eq!(trim_variant_letters(input), want, "{input}");
        }
    }

    #[test]
    fn name_key_rejects_unusable_names() {
        for name in ["", "  ", "ナゾノクサ", "妙蛙種子", "A"] {
            assert_eq!(price_name_key("Dungeon Treasure", name), "", "{name}");
        }
    }

    #[test]
    fn set_alias_keys_use_the_marketplace_spelling() {
        let (code_keys, name_keys) = set_alias_keys("universus", "TMNT01", "045");
        assert!(!code_keys.is_empty() && !name_keys.is_empty());
        assert!(code_keys.contains(&price_match_keys("TMNT", "045")[0]));
        assert_eq!(set_alias_keys("UniVersus", " tmnt01 ", "045").0.len(), code_keys.len());
        let (c, n) = set_alias_keys("pokemon", "SV3", "089");
        assert!(c.is_empty() && n.is_empty());
        let (c, n) = set_alias_keys("universus", "FT01", "001");
        assert!(c.is_empty() && !n.is_empty());
    }

    #[test]
    fn known_set_aliases_counts_per_game() {
        assert!(known_set_aliases("universus") > 0);
        assert_eq!(known_set_aliases("pokemon"), 0);
    }

    #[test]
    fn match_keys_cover_marketplace_spellings() {
        for [a, b, c, d] in [
            ["sv02", "001", "SV2", "001/198"],
            ["AOT01", "001", "AOT1", "1/246"],
            ["BT4", "BT4-001", "BT-04", "BT4-001 C"],
            ["hBP01", "hBP01-001", "HBP01", "001"],
            ["AOT1", "001", "AOT1", "AOT1 1/246"],
            ["KNK", "001", "KNK/", "001"],
            ["SV3", "089", "SV3", "089/108"],
        ] {
            let (catalog, market) = (price_match_keys(a, b), price_match_keys(c, d));
            assert!(shared(&catalog, &market), "({a},{b})={catalog:?} vs ({c},{d})={market:?}");
        }
    }

    #[test]
    fn match_keys_on_set_name_when_codes_disagree() {
        let catalog = price_match_keys("Opus I", "1-001H");
        assert_eq!(catalog[0], price_match_keys("Opus I", "1-001H")[0]);
        assert_eq!(catalog[0], "opusi|11h");
    }

    #[test]
    fn match_keys_drop_rarity_and_print_run() {
        let mut keys = price_match_keys("BT27", "BT27-084 SR");
        keys.sort();
        assert_eq!(keys, vec!["bt27|84".to_string(), "bt27|bt2784".to_string()]);
    }

    #[test]
    fn match_keys_keep_alphanumeric_numbers() {
        assert_eq!(price_match_keys("DM", "P"), vec!["dm|p".to_string()]);
        assert_eq!(price_match_keys("", "0001"), vec!["|1".to_string()]);
    }

    #[test]
    fn set_name_aliases_drop_the_set_code_prefix() {
        assert_eq!(set_name_aliases("SV01: Scarlet & Violet Base Set"), vec!["SV01: Scarlet & Violet Base Set", "Scarlet & Violet Base Set"]);
        assert!(set_name_aliases("  ").is_empty());
        assert_eq!(set_name_aliases("Promos"), vec!["Promos"]);
    }

    /// Golden output of the Go normalizers (generated with golang:1.27.5 from
    /// internal/worker; see testdata/price_match_golden.json).
    #[test]
    fn golden_values_from_go() {
        let raw = include_str!("../../testdata/price_match_golden.json");
        let cases: Vec<serde_json::Value> = serde_json::from_str(raw).unwrap();
        assert!(!cases.is_empty());
        for c in cases {
            let (set, number, name) = (c["set"].as_str().unwrap(), c["number"].as_str().unwrap(), c["name"].as_str().unwrap());
            let strs = |v: &serde_json::Value| v.as_array().map(|a| a.iter().map(|s| s.as_str().unwrap().to_string()).collect::<Vec<_>>()).unwrap_or_default();
            assert_eq!(price_match_keys(set, number), strs(&c["keys"]), "keys {set:?} {number:?}");
            assert_eq!(price_number_only_key(number), c["number_only"].as_str().unwrap(), "number_only {number:?}");
            assert_eq!(price_name_key(set, name), c["name_key"].as_str().unwrap(), "name_key {set:?} {name:?}");
            assert_eq!(canonical_price_token(number), c["canonical"].as_str().unwrap(), "canonical {number:?}");
            assert_eq!(trim_variant_letters(number), c["trimmed"].as_str().unwrap(), "trimmed {number:?}");
            assert_eq!(set_name_aliases(set), strs(&c["set_aliases"]), "aliases {set:?}");
            let (ck, nk) = set_alias_keys(c["game"].as_str().unwrap(), set, number);
            assert_eq!(ck, strs(&c["alias_code"]), "alias code {set:?}");
            assert_eq!(nk, strs(&c["alias_name"]), "alias name {set:?}");
        }
    }
}
