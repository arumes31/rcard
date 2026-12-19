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

//! Ports of internal/service detection_claude_test.go, detection_claude_prefix_test.go,
//! detection_claude_crops_test.go and detection_pipeline_test.go. A Go mock detector
//! maps to `Pipeline::resolve` with the info the mock would have returned.
use super::*;
use crate::scan::goimg::decode;

fn card(id: &str, name: &str, num: &str, set: &str, code: &str, lang: &str, game: &str) -> Card {
    Card { id: id.into(), name: name.into(), collector_number: num.into(), set: set.into(), set_code: code.into(), language: lang.into(), game: game.into(), ..Default::default() }
}

fn info(game: &str, name: &str, num: &str, set: &str, code: &str, lang: &str, confidence: f64) -> DetectedCardInfo {
    DetectedCardInfo { game: game.into(), name: name.into(), collector_number: num.into(), set: set.into(), set_code: code.into(), language: lang.into(), confidence, ..Default::default() }
}

fn scope(tcg: &str, language: Language) -> ScanScope {
    ScanScope { tcg: tcg.into(), language }
}

/// Go's zero ScanScope (no TCG, invalid language) never conflicts; ANY + "" is the Rust equivalent.
fn no_scope() -> ScanScope {
    scope("", ANY)
}

/// testCardImageSize: a transparent image.NewRGBA encoded as PNG.
fn test_card_image_size(w: u32, h: u32) -> Vec<u8> {
    encode_png(&image::RgbaImage::new(w, h))
}

fn test_card_image() -> Vec<u8> {
    test_card_image_size(120, 168)
}

fn encode_png(img: &image::RgbaImage) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

/// fingerprint.CalculateHash(image.Decode(bytes)).
fn raw_hash(data: &[u8]) -> i64 {
    let h = crate::scan::goimg::decode_config(data).unwrap();
    perception_hash(&decode(data, h.format).unwrap())
}

fn fingerprints() -> Option<Fingerprint> {
    Some(Fingerprint { high_conf: 5, potential: 10 })
}

/// detectClaude with a mock detector: matching, tie-break, conflict and status.
fn resolve(fp: Option<Fingerprint>, image: &[u8], info: &DetectedCardInfo, cards: &[Card], s: &ScanScope) -> DetectionResult {
    let (_, prepared) = claude_prepared_variants(image, &PrepareConfig::default()).unwrap();
    let mut r = DetectionResult::new(Status::Unknown);
    Pipeline { fingerprint: fp, claude: None }.resolve(&mut r, info, cards, s, &prepared);
    r
}

/// DetectScoped with a mock detector: cardsForScope first.
fn resolve_scoped(fp: Option<Fingerprint>, image: &[u8], info: &DetectedCardInfo, cards: &[Card], s: &ScanScope) -> DetectionResult {
    resolve(fp, image, info, &cards_for_scope(cards, s), s)
}

fn best_id(r: &DetectionResult) -> &str {
    r.best().map(|c| c.id.as_str()).unwrap_or("")
}

fn ids(m: &[CardMatch]) -> Vec<&str> {
    m.iter().map(|m| m.card.id.as_str()).collect()
}

// ---- detection_claude_test.go ----

#[test]
fn exact_match() {
    let i = DetectedCardInfo { variant: "Holo Delta Species".into(), cache_read_tokens: 1774, ..info("pokemon", "Rayquaza", "16/110", "EX Holon Phantoms", "HP", "deu", 0.98) };
    let cards = [card("rayquaza-hp-16", "Rayquaza", "16/110", "EX Holon Phantoms", "HP", "deu", "pokemon"), card("pikachu-hp-78", "Pikachu", "78/110", "EX Holon Phantoms", "", "", "pokemon")];
    let r = resolve_scoped(None, &test_card_image(), &i, &cards, &scope("pokemon", "de"));
    assert_eq!(r.status, Status::Matched);
    assert_eq!(best_id(&r), "rayquaza-hp-16");
    assert!(r.best_confidence() >= 95.0);
    assert!(!r.best_needs_review());
}

#[test]
fn uncataloged_synthetic_card() {
    let i = DetectedCardInfo { variant: "Leader Parallel".into(), ..info("one_piece", "Monkey.D.Luffy", "OP01-001", "Romance Dawn", "", "eng", 0.95) };
    let r = resolve(None, &test_card_image(), &i, &[], &no_scope());
    assert_eq!(r.status, Status::NeedsReview);
    assert_eq!(best_id(&r), "");
    assert_eq!(r.best_name(), "Monkey.D.Luffy");
    assert_eq!(r.best().unwrap().collector_number, "OP01-001");
}

#[test]
fn synthetic_no_secondary_fallback() {
    let i = info("one_piece", "Unknown Secret Card", "OP99-999", "", "", "", 0.85);
    let r = resolve(None, &test_card_image(), &i, &[card("card-pika", "Pikachu", "25", "", "", "", "")], &no_scope());
    assert_eq!(best_id(&r), "");
    assert_eq!(r.best_name(), "Unknown Secret Card");
    assert_eq!(r.status, Status::NeedsReview);
}

#[test]
fn matches_localized_printed_name() {
    let i = info("magic", "イモエン、神秘のトリックスター", "385", "統率者レジェンズ：バルダーズ・ゲートの戦い", "", "ja", 0.93);
    let cards = [
        Card { localized_names: vec!["イモエン、神秘のトリックスター".into()], ..card("clb-385", "Imoen, Mystic Trickster", "385", "Commander Legends: Battle for Baldur's Gate", "clb", "ja", "magic") },
        card("cmr-385", "Spirit Mantle", "385", "Commander Legends", "cmr", "ja", "magic"),
    ];
    let r = resolve_scoped(None, &test_card_image(), &i, &cards, &scope("magic", "ja"));
    assert_eq!(best_id(&r), "clb-385");
    assert!(!r.best_needs_review());
}

#[test]
fn variant_suffix_collector_is_partial_evidence() {
    let i = info("magic", "Mirrex", "254", "Phyrexia: All Will Be One", "", "en", 0.95);
    let cards = [Card { source_card_id: "254p".into(), ..card("pone-254p", "Mirrex", "254p", "Phyrexia: All Will Be One", "pone", "en", "magic") }];
    let m = match_cards_with_claude(&i, &cards);
    assert_eq!(m.len(), 1);
    assert_eq!(m[0].confidence, 94.0);
    assert!(!m[0].needs_review);
}

#[test]
fn duplicate_printings_require_review() {
    let i = info("one_piece", "Boa Hancock", "ST17-004", "ST-17", "", "en", 0.96);
    let cards = [
        Card { source_card_id: "ST17-004_p1".into(), ..card("card-alt", "Boa Hancock", "ST17-004", "ST-17", "ST-17", "en", "one_piece") },
        Card { source_card_id: "ST17-004".into(), ..card("card-base", "Boa Hancock", "ST17-004", "ST-17", "ST-17", "en", "one_piece") },
    ];
    let m = match_cards_with_claude(&i, &cards);
    assert_eq!(m.len(), 2);
    assert_eq!(m[0].card.id, "card-base");
    assert!(m[0].needs_review && m[1].needs_review);
}

#[test]
fn normalizes_set_prefixed_collector_numbers() {
    for (detected, catalog) in [("TAEV EN027", "TAEV-EN027"), ("TAEV_EN27", "TAEV-EN027"), ("LON 78", "LON-078"), ("OP01 001", "OP01-001")] {
        let i = info("yugioh", "Crystal Beast Ruby Carbuncle", detected, "Force of the Breaker", "", "en", 0.95);
        let cards = [card("card-1", "Crystal Beast Ruby Carbuncle", catalog, "Force of the Breaker", "TAEV", "en", "yugioh")];
        let m = match_cards_with_claude(&i, &cards);
        assert_eq!(m.len(), 1, "{detected}");
        assert_eq!(m[0].confidence, 99.0, "{detected}");
    }
}

#[test]
fn ignores_whitespace_in_printed_name() {
    let i = info("pokemon", "かがやくヒスイオオニューラ", "046/071", "S10a", "", "ja", 0.93);
    let m = match_cards_with_claude(&i, &[card("s10a-046", "かがやくヒスイ オオニューラ", "046/071", "S10a", "S10a", "ja", "pokemon")]);
    assert_eq!(m.len(), 1);
    assert_eq!(m[0].confidence, 99.0);
}

#[test]
fn printed_fraction_matches_bare_catalog_number() {
    let i = info("pokemon", "Alakazam", "1/102", "Base Set", "", "en", 0.95);
    let cards = [
        card("base-1", "Alakazam", "1", "Base Set", "bs", "en", "pokemon"),
        card("base2-1", "Alakazam", "1", "Base Set 2", "bs2", "en", "pokemon"),
        card("exp-1", "Alakazam", "1", "Expedition Base Set", "ex", "en", "pokemon"),
    ];
    let m = match_cards_with_claude(&i, &cards);
    assert_eq!(m.len(), 3);
    assert_eq!(m[0].card.id, "base-1");
    assert_eq!(m[0].confidence, 99.0);
    assert!(!m[0].needs_review);
}

#[test]
fn cross_set_number_tie_requires_review() {
    let i = info("pokemon", "Alakazam", "1/102", "", "", "en", 0.95);
    let cards = [card("base-1", "Alakazam", "1", "Base Set", "bs", "en", "pokemon"), card("base2-1", "Alakazam", "1", "Base Set 2", "bs2", "en", "pokemon")];
    let m = match_cards_with_claude(&i, &cards);
    assert_eq!(m.len(), 2);
    assert!(m[0].needs_review && m[1].needs_review);
}

#[test]
fn variant_ambiguity_requires_review() {
    let i = info("one_piece", "Monkey.D.Luffy", "OP01-001", "Romance Dawn", "", "en", 0.96);
    let cards = [
        Card { variant: "Normal".into(), source_card_id: "OP01-001".into(), ..card("base", "Monkey.D.Luffy", "OP01-001", "Romance Dawn", "OP01", "en", "one_piece") },
        Card { variant: "Parallel".into(), source_card_id: "OP01-001_p1".into(), ..card("alt", "Monkey.D.Luffy", "OP01-001", "Romance Dawn", "OP01", "en", "one_piece") },
    ];
    let m = match_cards_with_claude(&i, &cards);
    assert_eq!(m.len(), 2);
    assert_eq!(m[0].card.id, "base");
    assert!(m[0].needs_review);
}

#[test]
fn auto_uses_printed_language() {
    let i = info("pokemon", "Pikachu", "58", "Base Set", "", "deu", 0.94);
    let cards = [
        card("de-58", "Pikachu", "58", "Base Set", "bs", "de", "pokemon"),
        card("en-58", "Pikachu", "58", "Base Set", "bs", "en", "pokemon"),
        card("fr-58", "Pikachu", "58", "Base Set", "bs", "fr", "pokemon"),
    ];
    let m = match_cards_with_claude(&i, &cards);
    assert_eq!(ids(&m), ["de-58"]);
}

#[test]
fn language_hint_conflict_is_explicit() {
    let i = info("pokemon", "ピカチュウ", "58", "Base Set", "", "jpn", 0.93);
    let r = resolve(None, &test_card_image(), &i, &[card("en-58", "Pikachu", "58", "Base Set", "", "en", "pokemon")], &scope("pokemon", "en"));
    assert_eq!(r.status, Status::LanguageConflict);
    let c = r.conflict.as_ref().unwrap();
    assert_eq!((c.field.as_str(), c.detected.as_str()), ("language", "jpn"));
    assert!(r.best_needs_review());
}

#[test]
fn generic_set_substring_does_not_confirm_unknown_name() {
    let i = info("magic", "Unleserlicher Name", "385", "Commander Legends", "", "ja", 0.9);
    let m = match_cards_with_claude(&i, &[card("cmr-385", "Spirit Mantle", "385", "Commander Legends: Battle for Baldur's Gate", "cmr", "ja", "magic")]);
    assert_eq!(m.len(), 1);
    assert_eq!(m[0].confidence, 65.0);
    assert!(m[0].needs_review);
}

#[test]
fn fingerprint_resolves_identical_printings() {
    let img = test_card_image();
    let hash = raw_hash(&img);
    let i = info("one_piece", "Boa Hancock", "ST17-004", "ST-17", "", "en", 0.96);
    let cards = [
        Card { source_card_id: "ST17-004".into(), phash: Some(hash ^ 0xFF), ..card("card-base", "Boa Hancock", "ST17-004", "ST-17", "ST-17", "en", "one_piece") },
        Card { source_card_id: "ST17-004_p1".into(), phash: Some(hash), ..card("card-alt", "Boa Hancock", "ST17-004", "ST-17", "ST-17", "en", "one_piece") },
    ];
    let r = resolve(fingerprints(), &img, &i, &cards, &scope("one_piece", "en"));
    assert_eq!(best_id(&r), "card-alt");
    assert!(!r.best_needs_review());
    assert_eq!(r.status, Status::Matched);
}

#[test]
fn unique_name_without_number_matches() {
    let i = info("magic", "Generous Visitor", "", "", "", "eng", 0.9);
    let cards = [card("gv-185", "Generous Visitor", "185", "Kamigawa: Neon Dynasty", "neo", "en", "magic"), card("other", "Other Card", "12", "Kamigawa: Neon Dynasty", "neo", "en", "magic")];
    let m = match_cards_with_claude(&i, &cards);
    assert_eq!(m[0].card.id, "gv-185");
    assert!(!m[0].needs_review);
}

fn meeting_cards(base_hash: Option<i64>, variant_hash: Option<i64>) -> [Card; 2] {
    [
        Card { source_card_id: "202".into(), phash: base_hash, ..card("snc-202", "Meeting of the Five", "202", "Streets of New Capenna", "snc", "en", "magic") },
        Card { source_card_id: "202s".into(), phash: variant_hash, ..card("snc-202s", "Meeting of the Five", "202s", "Streets of New Capenna", "snc", "en", "magic") },
    ]
}

#[test]
fn dropped_variant_suffix_requires_review() {
    let i = info("magic", "Meeting of the Five", "202", "Streets of New Capenna", "snc", "eng", 0.95);
    let m = match_cards_with_claude(&i, &meeting_cards(None, None));
    assert_eq!(m.len(), 2);
    assert!(m[0].needs_review);
}

#[test]
fn fingerprint_overrides_set_evidence() {
    let img = test_card_image();
    let hash = raw_hash(&img);
    let i = info("one_piece", "Boa Hancock", "ST17-004", "ST-17", "ST-17", "eng", 0.96);
    let cards = [
        Card { source_card_id: "ST17-004".into(), phash: Some(hash ^ 0xFF), ..card("card-base", "Boa Hancock", "ST17-004", "ST-17", "ST-17", "en", "one_piece") },
        Card { source_card_id: "ST17-004_p1".into(), phash: Some(hash), ..card("card-alt", "Boa Hancock", "ST17-004", "EB-05", "EB-05", "en", "one_piece") },
    ];
    let r = resolve(fingerprints(), &img, &i, &cards, &scope("one_piece", "en"));
    assert_eq!(best_id(&r), "card-alt");
    assert!(!r.best_needs_review() && r.status == Status::Matched, "status={:?}", r.status);
}

#[test]
fn name_variant_sibling_blocks_unique_auto() {
    let i = info("alpha_clash", "Sadistic Strategy", "", "", "", "eng", 0.92);
    let cards = [card("base", "Sadistic Strategy", "AC4-092", "Alpha Clash 4", "AC4", "en", "alpha_clash"), card("iconic", "Sadistic Strategy Iconic Art", "AC4-161", "Alpha Clash 4", "AC4", "en", "alpha_clash")];
    let m = match_cards_with_claude(&i, &cards);
    assert!(m[0].needs_review);
}

#[test]
fn plus_variant_suffix_requires_review() {
    let i = info("godzilla", "Operation Wadatsumi", "ESD01-015", "Godzilla", "ESD01", "eng", 0.95);
    let cards = [card("base", "Operation Wadatsumi", "ESD01-015", "Godzilla", "ESD01", "en", "godzilla"), card("plus", "Operation Wadatsumi", "ESD01-015+", "Godzilla", "ESD01", "en", "godzilla")];
    let m = match_cards_with_claude(&i, &cards);
    assert_eq!(m.len(), 2);
    assert!(m[0].needs_review);
}

fn rumble(extra: bool) -> Vec<Card> {
    let mut v = vec![card("base", "Rumble Hotheaded", "026/221", "Origins", "OGN", "en", "riftbound")];
    if extra {
        v.push(card("alt-b", "Rumble Hotheaded Signature", "026b/221", "Origins", "OGN", "en", "riftbound"));
    }
    v.push(card("alt", "Rumble Hotheaded Alternate Art", "026a/221", "Origins", "OGN", "en", "riftbound"));
    v
}

#[test]
fn variant_letter_before_slash_requires_review() {
    let m = match_cards_with_claude(&info("riftbound", "Rumble Hotheaded", "026/221", "Origins", "OGN", "eng", 0.95), &rumble(false));
    assert_eq!(m.len(), 2);
    assert!(m[0].needs_review);
}

#[test]
fn lettered_fraction_matches_variant_row() {
    let m = match_cards_with_claude(&info("riftbound", "Rumble Hotheaded", "026a/221", "Origins", "OGN", "eng", 0.95), &rumble(false));
    assert_eq!(m[0].card.id, "alt");
}

#[test]
fn lettered_fraction_ignores_leading_zeros() {
    let m = match_cards_with_claude(&info("riftbound", "Rumble Hotheaded", "26a/221", "Origins", "OGN", "eng", 0.95), &rumble(true));
    assert_eq!(m[0].card.id, "alt");
    for x in &m[1..] {
        assert!(!(x.card.id == "alt-b" && x.confidence >= m[0].confidence), "26a must not match 026b ({})", x.confidence);
    }
}

#[test]
fn name_suffix_with_same_number_requires_review() {
    let i = info("cookie_run", "Blue Slushy Cookie", "BS6-007", "Braverse 6", "BS6", "eng", 0.95);
    let cards = [card("base", "Blue Slushy Cookie", "BS6-007", "Braverse 6", "BS6", "en", "cookie_run"), card("sec", "Blue Slushy Cookie SEC", "BS6-007", "Braverse 6", "BS6", "en", "cookie_run")];
    let m = match_cards_with_claude(&i, &cards);
    assert_eq!(m.len(), 2);
    assert!(m[0].needs_review);
}

#[test]
fn fingerprint_resolves_dropped_variant_suffix() {
    let img = test_card_image();
    let hash = raw_hash(&img);
    let i = info("magic", "Meeting of the Five", "202", "Streets of New Capenna", "snc", "eng", 0.95);
    let r = resolve(fingerprints(), &img, &i, &meeting_cards(Some(hash ^ 0xFF), Some(hash)), &scope("magic", "en"));
    assert_eq!(best_id(&r), "snc-202s");
    assert!(!r.best_needs_review() && r.status == Status::Matched, "status={:?}", r.status);
}

fn calliope(phash: i64) -> [Card; 1] {
    [Card { source_card_id: "hSD18-008".into(), phash: Some(phash), ..card("card-008", "森カリオペ", "hSD18-008", "hSD18", "hSD18", "ja", "hololive") }]
}

#[test]
fn artwork_mismatch_forces_review() {
    let img = test_card_image();
    let hash = raw_hash(&img);
    let i = info("hololive", "森カリオペ", "hSD18-008", "hSD18", "hSD18", "jpn", 0.96);
    let r = resolve(fingerprints(), &img, &i, &calliope(hash ^ 0xFFFF), &scope("hololive", "ja"));
    assert!(r.best_needs_review() && r.status == Status::NeedsReview, "status={:?}", r.status);
}

#[test]
fn artwork_match_keeps_auto_match() {
    let img = test_card_image();
    let hash = raw_hash(&img);
    let i = info("hololive", "森カリオペ", "hSD18-008", "hSD18", "hSD18", "jpn", 0.96);
    let r = resolve(fingerprints(), &img, &i, &calliope(hash), &scope("hololive", "ja"));
    assert_eq!(r.status, Status::Matched);
}

fn short_and_sharp(rainbow: bool) -> Vec<Card> {
    let mut v = vec![Card { variant: "Normal".into(), source_card_id: "OUT155".into(), ..card("normal", "Short and Sharp", "OUT155", "Outsiders", "OUT", "en", "flesh_and_blood") }];
    if rainbow {
        v.push(Card { variant: "Rainbow Foil".into(), source_card_id: "OUT155-RF".into(), ..card("rainbow", "Short and Sharp", "OUT155", "Outsiders", "OUT", "en", "flesh_and_blood") });
    }
    v
}

fn with_variant(i: DetectedCardInfo, v: &str) -> DetectedCardInfo {
    DetectedCardInfo { variant: v.into(), ..i }
}

#[test]
fn variant_match_selects_foil_printing() {
    let i = with_variant(info("flesh_and_blood", "Short and Sharp", "OUT155", "Outsiders", "OUT", "eng", 0.95), "Rainbow Foil");
    let m = match_cards_with_claude(&i, &short_and_sharp(true));
    assert_eq!(m.len(), 2);
    assert_eq!(m[0].card.id, "rainbow");
    assert!(!m[0].needs_review);
}

#[test]
fn generic_foil_does_not_pick_specific_foil() {
    let i = with_variant(info("flesh_and_blood", "Short and Sharp", "OUT155", "Outsiders", "OUT", "eng", 0.95), "Foil");
    let m = match_cards_with_claude(&i, &short_and_sharp(true));
    assert_eq!(m.len(), 2);
    assert!(m[0].needs_review);
}

#[test]
fn variant_conflict_with_single_candidate_keeps_match() {
    let i = with_variant(info("flesh_and_blood", "Short and Sharp", "OUT155", "Outsiders", "OUT", "eng", 0.95), "Rainbow Foil");
    let m = match_cards_with_claude(&i, &short_and_sharp(false));
    assert_eq!(m.len(), 1);
    assert!(!m[0].needs_review);
}

fn yveltal() -> [Card; 1] {
    [Card { variant: "Normal".into(), ..card("yveltal-78", "Yveltal", "78", "XY", "XY", "en", "pokemon") }]
}

#[test]
fn generic_holo_on_normal_card_does_not_block_auto() {
    let m = match_cards_with_claude(&with_variant(info("pokemon", "Yveltal", "78", "XY", "XY", "eng", 0.95), "Holo"), &yveltal());
    assert_eq!(m.len(), 1);
    assert!(!m[0].needs_review);
}

#[test]
fn specific_finish_on_only_normal_row_keeps_match() {
    let m = match_cards_with_claude(&with_variant(info("pokemon", "Yveltal", "78", "XY", "XY", "eng", 0.95), "Rainbow Rare"), &yveltal());
    assert_eq!(m.len(), 1);
    assert!(!m[0].needs_review);
}

#[test]
fn secret_rare_on_normal_row_keeps_auto() {
    let i = with_variant(info("pokemon", "Rare Candy", "105/101", "Plasma Blast", "PLB", "eng", 0.9), "Secret Rare (Gold)");
    let m = match_cards_with_claude(&i, &[Card { variant: "Normal".into(), ..card("rare-candy-105", "Rare Candy", "105", "Plasma Blast", "bw10", "en", "pokemon") }]);
    assert_eq!(m.len(), 1);
    assert_eq!(m[0].confidence, 99.0);
    assert!(!m[0].needs_review);
}

#[test]
fn wrapped_reprint_number_requires_review() {
    let i = info("magic", "Coffin Purge", "124", "Odyssey", "ody", "eng", 0.95);
    let cards = [
        Card { variant: "Normal".into(), source_card_id: "ody-124".into(), ..card("ody-124", "Coffin Purge", "124", "Odyssey", "ody", "en", "magic") },
        Card { variant: "Normal".into(), source_card_id: "wc02-cr124sb".into(), ..card("wc02-cr124sb", "Coffin Purge", "cr124sb", "World Championship Decks 2002", "wc02", "en", "magic") },
    ];
    let m = match_cards_with_claude(&i, &cards);
    assert_eq!(m.len(), 2);
    assert!(m[0].needs_review);
}

#[test]
fn bracketed_language_suffix_in_catalog_number() {
    let i = info("wixoss", "Yuki Authentic Miko", "WXDi-P12-013", "", "WXDi-P12", "eng", 0.93);
    let m = match_cards_with_claude(&i, &[Card { variant: "Normal".into(), ..card("wixoss-013", "Yuki Authentic Miko", "WXDi-P12-013[EN]", "Wixoss Diva", "WXDi-P12", "en", "wixoss") }]);
    assert_eq!(m.len(), 1);
    assert_eq!(m[0].confidence, 99.0);
    assert!(!m[0].needs_review);
}

#[test]
fn catalog_number_with_edition_suffix_is_partial() {
    let i = info("sorcery", "Cage of Sidrak", "006", "Beta", "BETA", "eng", 0.92);
    let m = match_cards_with_claude(&i, &[Card { variant: "Foil".into(), ..card("sorcery-006-f", "Cage of Sidrak", "006-cage_of_sidrak-b-f", "Beta", "BETA", "en", "sorcery") }]);
    assert_eq!(m.len(), 1);
    assert_eq!(m[0].confidence, 94.0);
    assert!(!m[0].needs_review);
}

#[test]
fn unique_name_in_exact_set_auto_matches() {
    let i = info("magic", "Overrun", "", "Tempest", "TMP", "eng", 0.92);
    let cards = [card("tmp-243", "Overrun", "243", "Tempest", "TMP", "en", "magic"), card("tmp2-243", "Overrun", "243", "Tempest Remastered", "TPR", "en", "magic")];
    let m = match_cards_with_claude(&i, &cards);
    assert_eq!(m[0].card.id, "tmp-243");
    assert!(!m[0].needs_review);
}

#[test]
fn ambiguous_name_inside_set_stays_review() {
    let i = info("magic", "Overrun", "", "Tempest", "TMP", "eng", 0.92);
    let cards = [card("tmp-243", "Overrun", "243", "Tempest", "TMP", "en", "magic"), card("tmp-244", "Overrun", "244", "Tempest", "TMP", "en", "magic")];
    let m = match_cards_with_claude(&i, &cards);
    assert!(m.len() >= 2);
    assert!(m[0].needs_review);
}

#[test]
fn identical_artwork_duplicates_keep_text_match() {
    let img = test_card_image();
    let hash = raw_hash(&img);
    let i = info("altered", "Kelon-Generator", "BTG-027-R-DE", "CORE", "CORE", "deu", 0.95);
    let cards = [
        Card { source_card_id: "ALT_CORE_B_AX_27_R1".into(), phash: Some(hash), ..card("core", "Kelon-Generator", "BTG-027-R-DE", "CORE", "CORE", "de", "altered") },
        Card { source_card_id: "ALT_COREKS_B_AX_27_R1".into(), phash: Some(hash), ..card("coreks", "Kelon-Generator", "BTG-027-R-DE", "COREKS", "COREKS", "de", "altered") },
    ];
    let r = resolve(fingerprints(), &img, &i, &cards, &scope("altered", "de"));
    assert_eq!(best_id(&r), "core");
    assert!(!r.best_needs_review() && r.status == Status::Matched, "status={:?}", r.status);
}

#[test]
fn artwork_resolves_name_only_printing() {
    let img = test_card_image();
    let hash = raw_hash(&img);
    let i = info("pokemon", "Pikachu", "", "", "", "eng", 0.9);
    let cards = [
        Card { phash: Some(hash ^ 0xFF), ..card("pika-58", "Pikachu", "58", "Base Set", "", "en", "pokemon") },
        Card { phash: Some(hash), ..card("pika-60", "Pikachu", "60", "Base Set 2", "", "en", "pokemon") },
    ];
    let r = resolve(fingerprints(), &img, &i, &cards, &scope("pokemon", "en"));
    assert_eq!(best_id(&r), "pika-60");
    assert!(!r.best_needs_review() && r.status == Status::Matched, "status={:?}", r.status);
    assert_eq!(r.best_confidence(), 92.0);
}

#[test]
fn read_variant_suffix_does_not_match_base_row() {
    let i = info("riftbound", "Body Rune", "R04c", "Unleashed", "UNL", "eng", 0.85);
    let cards = [card("base", "Body Rune", "R04", "Unleashed", "UNL", "en", "riftbound"), card("variant", "Body Rune R04c", "R04c", "Unleashed", "UNL", "en", "riftbound")];
    let m = match_cards_with_claude(&i, &cards);
    assert!(!m.iter().any(|x| x.card.id == "base" && !x.needs_review));
    assert_eq!(m[0].card.id, "variant");
    assert!(!m[0].needs_review);
}

fn focalor(num_base: &str, num_parallel: &str, parallel_name: &str) -> [Card; 2] {
    let set = "WIXOSS Diva Booster Pack P01";
    [
        Card { variant: "Normal".into(), ..card("base", "Focalor Azure Evil", num_base, set, "WXDi-P01", "en", "wixoss") },
        Card { variant: "Parallel Foil".into(), ..card("parallel", parallel_name, num_parallel, set, "WXDi-P01", "en", "wixoss") },
    ]
}

#[test]
fn name_variant_sibling_in_set_stays_review() {
    let i = info("wixoss", "Focalor Azure Evil", "", "WIXOSS Diva Booster Pack P01", "WXDi-P01", "eng", 0.9);
    let m = match_cards_with_claude(&i, &focalor("WXDi-P01-066[EN]", "WXDi-P01-066P[EN]", "Focalor Azure Evil Parallel Foil"));
    assert!(m[0].needs_review);
}

fn spears(normal: bool) -> Vec<Card> {
    let mut v = Vec::new();
    if normal {
        v.push(Card { variant: "Normal".into(), source_card_id: "MON102".into(), ..card("normal", "Spears of Surreality", "MON102", "Monarch", "MON", "en", "flesh_and_blood") });
    }
    v.push(Card { variant: "Rainbow Foil".into(), source_card_id: "MON102-RF".into(), ..card("rainbow", "Spears of Surreality", "MON102", "Monarch", "MON", "en", "flesh_and_blood") });
    v
}

#[test]
fn standard_finish_selects_normal_row() {
    let i = with_variant(info("flesh_and_blood", "Spears of Surreality", "MON102", "Monarch", "MON", "eng", 0.96), "Standard");
    let m = match_cards_with_claude(&i, &spears(true));
    assert_eq!(m[0].card.id, "normal");
    assert!(!m[0].needs_review);
}

#[test]
fn standard_finish_without_normal_row_stays_review() {
    let i = with_variant(info("flesh_and_blood", "Spears of Surreality", "MON102", "Monarch", "MON", "eng", 0.96), "Standard");
    let m = match_cards_with_claude(&i, &spears(false));
    assert!(m[0].needs_review);
}

#[test]
fn parallel_finish_family_matches() {
    let i = with_variant(info("wixoss", "Focalor Azure Evil", "WXDi-P01-066P[EN]", "WIXOSS Diva Booster Pack P01", "WXDi-P01", "eng", 0.9), "Parallel (P) print");
    let m = match_cards_with_claude(&i, &focalor("WXDi-P01-066[EN]", "WXDi-P01-066P[EN]", "Focalor Azure Evil Parallel Foil"));
    assert_eq!(m[0].card.id, "parallel");
    assert!(!m[0].needs_review);
}

fn name_only(name: &str, confidence: f64) -> DetectedCardInfo {
    DetectedCardInfo { name: name.into(), confidence, ..Default::default() }
}

#[test]
fn unique_name_promotion_gated_by_confidence() {
    let cards = [card("c1", "Zxqwertycard", "018", "", "AAA", "en", "pokemon")];
    let hi = match_cards_with_claude(&name_only("Zxqwertycard", 0.85), &cards);
    assert!(!hi[0].needs_review);
    assert_eq!(hi[0].confidence, 85.0);
    assert!(match_cards_with_claude(&name_only("Zxqwertycard", 0.60), &cards)[0].needs_review);
    assert!(match_cards_with_claude(&name_only("Zxqwertycard", 0.0), &cards)[0].needs_review);
}

#[test]
fn unique_name_promotion_ignores_inactive_rows() {
    let cards = [card("active", "Yybbccname", "018", "", "AAA", "en", "pokemon"), Card { catalog_active: Some(false), ..card("retired", "Yybbccname", "999", "", "ZZZ", "en", "pokemon") }];
    let m = match_cards_with_claude(&name_only("Yybbccname", 0.9), &cards);
    assert!(!m[0].needs_review);
}

#[test]
fn unique_name_promotion_preserves_variant_conflict() {
    let cards = [
        Card { variant: "Etched".into(), ..card("active", "Qzvariantcard", "018", "", "AAA", "en", "pokemon") },
        Card { variant: "Normal".into(), catalog_active: Some(false), ..card("twin", "Qzvariantcard", "777", "", "ZZZ", "en", "pokemon") },
    ];
    let m = match_cards_with_claude(&with_variant(name_only("Qzvariantcard", 0.9), "Reverse Holo"), &cards);
    assert_eq!(m[0].card.id, "active");
    assert!(m[0].needs_review);
}

#[test]
fn unique_name_promotion_allowed_on_normal_row() {
    let cards = [Card { variant: "Normal".into(), ..card("active", "Qznormalcard", "018", "", "AAA", "en", "pokemon") }];
    let m = match_cards_with_claude(&with_variant(name_only("Qznormalcard", 0.9), "Reverse Holo"), &cards);
    assert!(!m[0].needs_review);
}

fn with_total(c: Card, t: i64) -> Card {
    Card { set_total: t, ..c }
}

fn set_total_info() -> DetectedCardInfo {
    info("pokemon", "Insécateur", "005/189", "Astral Radiance", "", "fr", 0.95)
}

#[test]
fn printed_set_total_resolves_cross_set_tie() {
    let cards = [
        with_total(card("swsh10-005", "Insécateur", "005", "Astres Radieux", "swsh10", "fr", "pokemon"), 189),
        with_total(card("sm115-5", "Insécateur", "5", "Destinées Occultes", "sm115", "fr", "pokemon"), 68),
    ];
    let m = match_cards_with_claude(&set_total_info(), &cards);
    assert!(m.len() >= 2);
    assert_eq!(m[0].card.id, "swsh10-005");
    assert!(!m[0].needs_review && m[0].confidence == 99.0, "review={} confidence={}", m[0].needs_review, m[0].confidence);
}

#[test]
fn printed_set_total_unknown_set_stays_in_review() {
    let cards = [with_total(card("swsh10-005", "Insécateur", "005", "Astres Radieux", "swsh10", "fr", "pokemon"), 189), card("partial-5", "Insécateur", "005", "Partial", "partial", "fr", "pokemon")];
    let m = match_cards_with_claude(&set_total_info(), &cards);
    assert!(m.len() >= 2 && m[0].needs_review);
}

#[test]
fn printed_set_total_both_consistent_stays_in_review() {
    let cards = [
        with_total(card("swsh10-005", "Insécateur", "005", "Astres Radieux", "swsh10", "fr", "pokemon"), 189),
        with_total(card("other-005", "Insécateur", "005", "Autre", "other", "fr", "pokemon"), 189),
    ];
    let m = match_cards_with_claude(&set_total_info(), &cards);
    assert!(m.len() >= 2 && m[0].needs_review);
}

#[test]
fn official_set_total_separates_sets_that_share_the_number() {
    let i = info("pokemon", "Electabuzz", "046/142", "Stellar Crown", "", "it", 0.95);
    let cards = [
        with_total(card("sv07-046", "Electabuzz", "046", "Corona Astrale", "sv07", "it", "pokemon"), 142),
        with_total(card("sv07-142", "Terapagos", "142", "Corona Astrale", "sv07", "it", "pokemon"), 142),
        with_total(card("swsh9-046", "Electabuzz", "046", "Astri Lucenti", "swsh9", "it", "pokemon"), 172),
        with_total(card("swsh9-142", "Bibarel", "142", "Astri Lucenti", "swsh9", "it", "pokemon"), 172),
    ];
    let m = match_cards_with_claude(&i, &cards);
    assert!(m.len() >= 2 && m[0].card.id == "sv07-046" && !m[0].needs_review, "{:?}", m[0]);
}

#[test]
fn official_set_total_rejects_promo_tie() {
    let i = info("pokemon", "Metang", "090/159", "Crown Zenith", "", "es", 0.95);
    let cards = [
        with_total(card("svp-090", "Metang", "090", "SVP Black Star Promos", "svp", "es", "pokemon"), 225),
        with_total(card("swsh12.5-090", "Metang", "090", "Cenit Supremo", "swsh12.5", "es", "pokemon"), 159),
    ];
    let m = match_cards_with_claude(&i, &cards);
    assert!(m.len() >= 2 && m[0].card.id == "swsh12.5-090" && !m[0].needs_review, "{:?}", m[0]);
}

#[test]
fn printed_total_rules_out_other_product_siblings() {
    let i = info("pokemon", "Azumarill", "068/128", "Pokémon TCG 30th Celebration", "", "de", 0.95);
    let mut cards = vec![
        with_total(card("30th-068", "Azumarill", "068", "30 Jahre", "30th", "de", "pokemon"), 128),
        with_total(card("sv08-068", "Marill", "068", "Stürmische Funken", "sv08", "de", "pokemon"), 191),
        with_total(card("pl1-sh68", "Azumarill", "SH68", "Platin", "pl1", "de", "pokemon"), 127),
    ];
    let m = match_cards_with_claude(&i, &cards);
    assert!(!m.is_empty() && m[0].card.id == "30th-068" && !m[0].needs_review, "{m:?}");
    for c in &mut cards {
        c.set_total = 0;
    }
    let m = match_cards_with_claude(&i, &cards);
    assert!(!m.is_empty() && m[0].needs_review, "{m:?}");
}

// ---- detection_claude_prefix_test.go ----

fn mew(id: &str, name: &str, num: &str, set: &str, code: &str) -> Card {
    Card { variant: "Normal".into(), ..card(id, name, num, set, code, "en", "pokemon") }
}

#[test]
fn prefix_name_in_other_set_is_not_a_variant() {
    let i = with_variant(info("pokemon", "Mew", "8", "Wizards Black Star Promos", "", "eng", 0.9), "Black Star Promo");
    let cards = [
        mew("mew8", "Mew", "8", "Wizards Black Star Promos", "basep"),
        mew("mew9", "Mew", "9", "Wizards Black Star Promos", "basep"),
        mew("mew47", "Mew", "47", "Wizards Black Star Promos", "basep"),
        mew("mewtwo8", "Rocket's Mewtwo", "8", "Best of game", "bog"),
    ];
    let m = match_cards_with_claude(&i, &cards);
    assert_eq!(m[0].card.id, "mew8");
    assert!(!m[0].needs_review);
}

#[test]
fn zero_padded_other_number_is_not_a_variant() {
    let i = with_variant(info("pokemon", "Mew", "8", "Wizards Black Star Promos", "", "eng", 0.9), "Black Star Promo");
    let cards = [
        mew("mew8", "Mew", "8", "Wizards Black Star Promos", "basep"),
        mew("whimsicott", "Whimsicott", "008", "Prismatic Evolutions", "sv8pt5"),
        mew("mew9", "Mew", "9", "Wizards Black Star Promos", "basep"),
    ];
    let m = match_cards_with_claude(&i, &cards);
    assert_eq!(m[0].card.id, "mew8");
    assert!(!m[0].needs_review);
}

#[test]
fn number_variant_suffix_still_needs_review() {
    let i = info("wixoss", "Focalor Azure Evil", "WXDi-P01-066", "WIXOSS Diva Booster Pack P01", "WXDi-P01", "eng", 0.9);
    let m = match_cards_with_claude(&i, &focalor("WXDi-P01-066", "WXDi-P01-066P", "Focalor Azure Evil"));
    assert!(m[0].needs_review);
}

fn body_rune(alt_code: &str) -> [Card; 2] {
    [
        Card { variant: "Normal".into(), ..card("base", "Body Rune", "R04", "Origins", "OGN", "en", "riftbound") },
        Card { variant: "Alternate Art".into(), ..card("alt", "Body Rune R04c", "R04", "Origins", alt_code, "en", "riftbound") },
    ]
}

#[test]
fn name_suffix_in_same_set_still_needs_review() {
    let m = match_cards_with_claude(&info("riftbound", "Body Rune", "R04", "Origins", "OGN", "eng", 0.9), &body_rune("OGN"));
    assert!(m[0].needs_review);
}

#[test]
fn symbol_variant_suffix_still_needs_review() {
    let set = "Warhammer 40,000 Commander";
    let i = info("magic", "And They Shall Know No Fear", "9", set, "40k", "eng", 0.9);
    let cards = [
        Card { variant: "Normal".into(), ..card("base", "And They Shall Know No Fear", "9", set, "40k", "en", "magic") },
        Card { variant: "Normal".into(), ..card("surge", "And They Shall Know No Fear", "9★", set, "40k", "en", "magic") },
    ];
    assert!(match_cards_with_claude(&i, &cards)[0].needs_review);
}

#[test]
fn same_set_name_different_set_code_still_needs_review() {
    let m = match_cards_with_claude(&info("riftbound", "Body Rune", "R04", "Origins", "OGN", "eng", 0.9), &body_rune(""));
    assert!(m[0].needs_review);
}

#[test]
fn prefix_sibling_without_set_stays_review() {
    let i = info("pokemon", "Mew", "8", "", "", "eng", 0.9);
    let cards = [mew("mew8", "Mew", "8", "Wizards Black Star Promos", "basep"), mew("mewtwo8", "Rocket's Mewtwo", "8", "Best of game", "bog")];
    assert!(match_cards_with_claude(&i, &cards)[0].needs_review);
}

#[test]
fn conflicting_set_codes_do_not_merge_by_name() {
    let i = info("pokemon", "Mew", "8", "Promo", "", "eng", 0.9);
    let cards = [mew("mew8", "Mew", "8", "Promo", "PR"), mew("mewtwo8", "Rocket's Mewtwo", "8", "Promo", "SVP")];
    let m = match_cards_with_claude(&i, &cards);
    assert_eq!(m[0].card.id, "mew8");
    assert!(!m[0].needs_review);
}

#[test]
fn has_collector_variant_suffix_boundaries() {
    for (n, want) in [("8", false), ("008", false), ("8.", false), ("8a", true), ("8+", true), ("8★", true), ("WXDi-P01-066P", true), ("026a/221", true)] {
        assert_eq!(has_collector_variant_suffix(n), want, "{n}");
    }
}

#[test]
fn same_product_fallback_only_without_codes() {
    let base = Card { set: "Origins".into(), set_code: "OGN".into(), ..Default::default() };
    let missing = Card { set: "Origins".into(), ..Default::default() };
    let other = Card { set: "Origins".into(), set_code: "SVP".into(), ..Default::default() };
    assert!(same_product(&base, &missing));
    assert!(!same_product(&base, &other));
}

// ---- detection_claude_crops_test.go (the parts that do not need a mock HTTP detector) ----

#[test]
fn magnified_crops_and_scope_hints() {
    let img = test_card_image();
    let (variants, _) = claude_prepared_variants(&img, &PrepareConfig::default()).unwrap();
    assert_eq!(variants.len(), 3);
    assert!(variants.iter().all(|v| !v.is_empty()));
    assert_eq!(claude_language_hint("ja"), "Japanese (ja, jpn)");
    let i = DetectedCardInfo { name: "pikachu".into(), collector_number: "018".into(), set_code: "SV2a".into(), confidence: 0.95, ..Default::default() };
    let cards = [card("pika", "Pikachu", "018", "", "SV2a", "ja", "pokemon")];
    let r = resolve_scoped(None, &img, &i, &cards, &scope("pokemon", "ja"));
    assert_eq!(best_id(&r), "pika");
}

#[test]
fn recovers_voicing_only_difference() {
    let i = DetectedCardInfo { name: "ビジョットex".into(), collector_number: "136".into(), set_code: "SV3".into(), confidence: 0.8, ..Default::default() };
    let cards = [
        card("pidgeot-136", "ピジョットex", "136", "", "SV3", "ja", "pokemon"),
        card("pidgeot-089", "ピジョットex", "089", "", "SV3", "ja", "pokemon"),
        card("pidgeot-018", "ピジョット", "018", "", "SV2a", "ja", "pokemon"),
    ];
    let r = resolve_scoped(None, &test_card_image(), &i, &cards, &scope("pokemon", "ja"));
    assert_eq!(best_id(&r), "pidgeot-136");
    assert_eq!(r.status, Status::Matched);
}

#[test]
fn without_crop_support_keeps_single_image() {
    let i = DetectedCardInfo { name: "Pikachu".into(), collector_number: "018".into(), confidence: 0.95, ..Default::default() };
    let r = resolve_scoped(None, &test_card_image(), &i, &[card("pika", "Pikachu", "018", "", "", "ja", "pokemon")], &scope("pokemon", "ja"));
    assert_eq!(best_id(&r), "pika");
}

#[test]
fn image_variants_are_readable_jpeg() {
    let (variants, _) = claude_prepared_variants(&test_card_image(), &PrepareConfig::default()).unwrap();
    assert_eq!(variants.len(), 3);
    for (i, v) in variants.iter().enumerate() {
        assert!(v.len() >= 3 && v[0] == 0xFF && v[1] == 0xD8, "variant {i} is not a JPEG");
    }
    assert_eq!(claude_language_hint("ja"), "Japanese (ja, jpn)");
    assert_eq!(claude_language_hint(ANY), "");
}

#[test]
fn image_variants_skip_bands_for_sideways_photos() {
    let (variants, _) = claude_prepared_variants(&test_card_image_size(400, 220), &PrepareConfig::default()).unwrap();
    assert_eq!(variants.len(), 1);
}

#[test]
fn full_image_is_capped_at_vision_resolution() {
    let img = image::RgbaImage::from_fn(2000, 2800, |x, y| image::Rgba([(x % 256) as u8, (y % 256) as u8, 128, 255]));
    let (variants, _) = claude_prepared_variants(&encode_png(&img), &PrepareConfig::default()).unwrap();
    let full = image::load_from_memory(&variants[0]).unwrap();
    assert!(full.width().max(full.height()) <= 1568, "{}x{}", full.width(), full.height());
}

// ---- detection_pipeline_test.go ----

fn pipeline_card_png() -> Vec<u8> {
    encode_png(&image::RgbaImage::from_fn(120, 168, |x, y| image::Rgba([x as u8, y as u8, 120, 255])))
}

#[tokio::test]
async fn pipeline_requires_a_vision_detector() {
    let p = Pipeline { fingerprint: None, claude: None };
    let cards = [card("pika", "Pikachu", "025", "", "", "en", "pokemon")];
    let err = p.detect_scoped(&ScanLog::default(), &pipeline_card_png(), &cards, &scope("pokemon", "en"), &PrepareConfig::default()).await.unwrap_err();
    assert!(matches!(err, DetectError::Unavailable), "{err}");
}

#[tokio::test]
async fn pipeline_rejects_empty_image_before_detection() {
    let p = Pipeline { fingerprint: None, claude: None };
    let cards = [card("pika", "Pikachu", "", "", "", "en", "pokemon")];
    let err = p.detect_scoped(&ScanLog::default(), &[], &cards, &scope("pokemon", "en"), &PrepareConfig::default()).await.unwrap_err();
    assert!(matches!(err, DetectError::Invalid(_)), "{err}");
}

#[test]
fn cards_for_scope_keeps_only_matching_active_printings() {
    let cards = [
        card("keep", "Pikachu", "025", "", "", "en", "pokemon"),
        card("other-game", "Pikachu", "025", "", "", "en", "magic"),
        card("other-language", "Pikachu", "025", "", "", "ja", "pokemon"),
        Card { catalog_active: Some(false), ..card("inactive", "Pikachu", "025", "", "", "en", "pokemon") },
        card("", "Pikachu", "025", "", "", "en", "pokemon"),
    ];
    assert_eq!(ids(&cards_for_scope(&cards, &scope("pokemon", "en")).into_iter().map(|c| CardMatch { card: c, confidence: 0.0, needs_review: false }).collect::<Vec<_>>()), ["keep"]);
}

#[tokio::test]
async fn detect_scoped_rejects_mismatched_scope() {
    let p = Pipeline { fingerprint: None, claude: None };
    let cards = [card("pika", "Pikachu", "", "", "", "en", "magic")];
    let err = p.detect_scoped(&ScanLog::default(), &pipeline_card_png(), &cards, &scope("pokemon", "en"), &PrepareConfig::default()).await.unwrap_err();
    assert!(matches!(err, DetectError::NoEligible), "{err}");
}
