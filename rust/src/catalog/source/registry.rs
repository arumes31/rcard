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

//! Go: source/registry.go and image_hosts.go.
use super::HttpOptions;
use crate::catalog::Provider;
use std::collections::HashMap;

pub fn default_providers(options: &HttpOptions, language: &str, max_weiss_pages: i64) -> Vec<Box<dyn Provider>> {
    use super::*;
    use crate::catalog::Game;
    let o = || options.clone();
    let tcgcsv = |id: i64, provider: &str, game: Game, default_set: &str| -> Box<dyn Provider> { Box::new(tcgcsv::TcgcsvProvider::new(o(), id, provider, game, default_set)) };
    vec![
        Box::new(tcgdex::TcgdexProvider { http: o(), base_url: String::new(), language: language.into() }),
        Box::new(scryfall::ScryfallProvider { http: o(), ..Default::default() }),
        Box::new(onepiece_official::OnePieceOfficialProvider { http: o(), ..Default::default() }),
        Box::new(lorcanajson::LorcanaJsonProvider { http: o(), language: language.into(), ..Default::default() }),
        Box::new(weiss::WeissProvider { http: o(), max_pages: max_weiss_pages, ..Default::default() }),
        Box::new(ygoprodeck::YgoprodeckProvider { http: o(), ..Default::default() }),
        Box::new(swudb::SwudbProvider { http: o(), ..Default::default() }),
        Box::new(fabcube::FabCubeProvider { http: o(), ..Default::default() }),
        Box::new(digimon::DigimonCardIoProvider { http: o(), ..Default::default() }),
        Box::new(grandarchive::GatcgProvider { http: o(), ..Default::default() }),
        Box::new(altered::AlteredProvider { http: o(), language: language.into(), ..Default::default() }),
        Box::new(sorcery::SorceryProvider { http: o(), ..Default::default() }),
        Box::new(dbs::DbsMastersOfficialProvider { http: o(), ..Default::default() }),
        Box::new(dbs::DbsFusionWorldOfficialProvider { http: o(), ..Default::default() }),
        Box::new(unionarena::UnionArenaOfficialProvider { http: o(), ..Default::default() }),
        Box::new(gundam::GundamOfficialProvider { http: o(), ..Default::default() }),
        Box::new(battlespirits::BattleSpiritsSagaOfficialProvider { http: o(), ..Default::default() }),
        Box::new(wowtcg::WowTcgProvider { http: o(), ..Default::default() }),
        Box::new(fftcg::FftcgProvider { http: o(), language: language.into(), ..Default::default() }),
        Box::new(shadowverse::ShadowverseEvolveProvider { http: o(), ..Default::default() }),
        Box::new(godzilla::GodzillaProvider { http: o(), ..Default::default() }),
        Box::new(universus::UniVersusProvider { http: o(), ..Default::default() }),
        Box::new(vanguard::VanguardProvider { http: o(), ..Default::default() }),
        Box::new(hololive::HololiveProvider { http: o(), ..Default::default() }),
        Box::new(duelmasters::DuelMastersProvider { http: o(), ..Default::default() }),
        tcgcsv(90, "cookierun_braverse", Game::CookieRun, "CookieRun"),
        tcgcsv(17, "force_of_will", Game::ForceOfWill, "ForceOfWill"),
        tcgcsv(67, "wixoss", Game::WIXOSS, "WIXOSS"),
        tcgcsv(78, "alpha_clash", Game::AlphaClash, "AlphaClash"),
        tcgcsv(89, "riftbound", Game::Riftbound, "Riftbound"),
    ]
}

/// The exact HTTPS hostnames each source's images may come from (redirects included).
pub fn default_image_hosts() -> HashMap<String, Vec<String>> {
    let table: &[(&str, &[&str])] = &[
        ("tcgdex", &["assets.tcgdex.net"]),
        ("scryfall", &["cards.scryfall.io"]),
        ("onepiece_official", &["en.onepiece-cardgame.com"]),
        ("lorcanajson", &["api.lorcana.ravensburger.com"]),
        ("weiss_official", &["en.ws-tcg.com", "ws-tcg.com", "www.ws-tcg.com"]),
        ("ygoprodeck", &["images.ygoprodeck.com", "tcgplayer-cdn.tcgplayer.com"]),
        ("swudb", &["cdn.swu-db.com"]),
        ("fabcube", &["storage.googleapis.com"]),
        ("digimoncardio", &["images.digimoncard.io"]),
        ("gatcg", &["api.gatcg.com"]),
        ("altered", &["cdn.alteredcore.org", "altered-prod-eu.s3.amazonaws.com", "img.altered-db.com"]),
        ("sorcery", &["d27a44hjr9gen3.cloudfront.net", "fourcores-home.netlify.app", "sorcerytcg.com", "curiosa.io"]),
        ("dbs_official", &["www.dbs-cardgame.com", "dbs-cardgame.com"]),
        ("dbs_fusion_world_official", &["www.dbs-cardgame.com", "dbs-cardgame.com", "www.dbs-fusionworld.com", "dbs-fusionworld.com"]),
        ("unionarena_official", &["www.unionarena-tcg.com", "unionarena-tcg.com"]),
        ("gundam_official", &["www.gundam-gcg.com", "gundam-gcg.com", "images.gundam-tcg.com"]),
        ("battlespirits_official", &["battlespirits-saga.com", "www.battlespirits-saga.com"]),
        ("wowtcg", &["wow.tcgbrowser.com", "tcgbrowser.com", "tcgplayer-cdn.tcgplayer.com"]),
        ("fftcg", &["fftcg.cdn.sewest.net", "fftcg.square-enix-games.com"]),
        ("shadowverse_evolve", &["en.shadowverse-evolve.com", "shadowverse-evolve.com"]),
        ("godzilla", &["en.godzilla-cardgame.com", "godzilla-cardgame.com", "godzillatcg-images.s3.amazonaws.com"]),
        ("universus", &["uvsultra.online", "www.uvsultra.online"]),
        ("cardfight_vanguard", &["en.cf-vanguard.com", "cf-vanguard.com"]),
        ("hololive", &["hololive-official-cardgame.com", "www.hololive-official-cardgame.com"]),
        ("duel_masters", &["tcgplayer-cdn.tcgplayer.com"]),
        ("cookierun_braverse", &["tcgplayer-cdn.tcgplayer.com"]),
        ("force_of_will", &["tcgplayer-cdn.tcgplayer.com"]),
        ("wixoss", &["tcgplayer-cdn.tcgplayer.com"]),
        ("alpha_clash", &["tcgplayer-cdn.tcgplayer.com"]),
        ("riftbound", &["tcgplayer-cdn.tcgplayer.com"]),
    ];
    table.iter().map(|(k, v)| (k.to_string(), v.iter().map(|h| h.to_string()).collect())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Go: TestDefaultImageHostsCoversPrimaryProviders, plus the Go registry order.
    #[test]
    fn image_hosts_cover_every_provider_in_go_order() {
        let hosts = default_image_hosts();
        let providers = default_providers(&HttpOptions::default(), "en", 1);
        let ids: Vec<String> = providers.iter().map(|p| p.id()).collect();
        for id in &ids {
            let h = hosts.get(id).unwrap_or_else(|| panic!("primary provider {id:?} has no image hostname allowlist"));
            assert!(!h.is_empty() && h.iter().all(|x| !x.is_empty()), "{id}");
        }
        assert_eq!(ids.len(), 30);
        assert_eq!(ids[..3], ["tcgdex", "scryfall", "onepiece_official"]);
        assert!(hosts["ygoprodeck"].iter().any(|h| h == "tcgplayer-cdn.tcgplayer.com"));
    }
}
