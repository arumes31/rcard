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

//! Port of cmd/ui_scan_test/collection_pagination_test.go (the fixture pages live in mod.rs).
use super::*;

/// loadCollectionRoute: the public vault is a standalone page, the rest load into the shell.
async fn load_collection_route(b: &B, route: &str) -> R {
    if !route.starts_with("/vault/") {
        return load_review_route(b, route).await;
    }
    let current = url::Url::parse(&b.location().await?).map_err(|e| e.to_string())?;
    b.navigate(&format!("{}{route}", current.origin().ascii_serialization())).await?;
    b.wait_visible("main").await
}

/// clickCollectionPage.
async fn click_collection_page(b: &B, standalone: bool, relation: &str) -> R {
    let sel = format!(r#"nav[aria-label="Collection pages"] a[rel="{relation}"]"#);
    if standalone {
        // A full navigation: the next poll waits for the new page's content.
        return b.click(&sel).await;
    }
    // The new cards appear before HTMX initializes the next page's links.
    // Wait for settlement so the next click cannot fall through to a full load.
    b.run(
        r#"(() => {
			window.collectionPageSettled = false;
			const settled = event => {
				if (event.detail.target?.id !== 'main-content') return;
				window.collectionPageSettled = true;
				document.body.removeEventListener('htmx:afterSettle', settled);
			};
			document.body.addEventListener('htmx:afterSettle', settled);
		})()"#,
    )
    .await?;
    b.click(&sel).await?;
    b.poll_for("window.collectionPageSettled", Duration::from_secs(3)).await
}

#[test]
#[ignore = "needs Chromium"]
fn mobile_collections_paginate_without_losing_totals() {
    let mut failures = Vec::new();
    for (name, route) in [("vault", "/dashboard"), ("binder", "/binders/test"), ("public-vault", "/vault/test")] {
        run_test(40, async {
            let Some(b) = hardening_page("/?filled=1&collection=1").await else { return };
            load_collection_route(&b, route).await.unwrap_or_else(|e| panic!("{name}: {e}"));
            for page in 1..=3 {
                let want = if page == 3 { 2 } else { 24 };
                b.poll_for(
                    &format!("document.querySelectorAll('[data-collection-item]').length==={want} && document.body.innerText.includes('Collection card {:02}')", (page - 1) * 24 + 1),
                    Duration::from_secs(3),
                )
                .await
                .unwrap_or_else(|e| panic!("{name}: page{page} does not render its bounded collection slice: {e}"));
                let total = b.text("[data-collection-total]").await.unwrap_or_else(|e| panic!("{name}: {e}"));
                if total.split_whitespace().next() != Some("50") {
                    failures.push(format!("{name}: page{page} displays page size instead of collection total: {total:?}"));
                }
                if page < 3 {
                    click_collection_page(&b, name == "public-vault", "next").await.unwrap_or_else(|e| panic!("{name}: {e}"));
                }
            }
            click_collection_page(&b, name == "public-vault", "prev").await.unwrap_or_else(|e| panic!("{name}: {e}"));
            b.poll_for("document.querySelectorAll('[data-collection-item]').length===24 && document.body.innerText.includes('Collection card 25')", Duration::from_secs(3))
                .await
                .unwrap_or_else(|e| panic!("{name}: previous page did not return to the second collection slice: {e}"));
        });
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[derive(serde::Deserialize, Debug)]
#[serde(rename_all = "PascalCase")]
struct NameCard {
    name: String,
    text: String,
    white_space: String,
    width: f64,
    scroll_width: f64,
    height: f64,
    line_height: f64,
}

#[test]
#[ignore = "needs Chromium"]
fn mobile_collection_names_and_missing_prices_remain_clear() {
    let mut failures = Vec::new();
    for (name, route) in [("vault", "/dashboard"), ("binder", "/binders/test"), ("public-vault", "/vault/test"), ("grails", "/wantlist")] {
        run_test(40, async {
            let Some(b) = hardening_page("/?filled=1&collection=prices").await else { return };
            load_collection_route(&b, route).await.unwrap_or_else(|e| panic!("{name}: {e}"));
            for font in [16, 32] {
                b.viewport(320, 844).await.unwrap();
                b.run(&format!("document.documentElement.style.setProperty('font-size','{font}px','important')")).await.unwrap();
                let cards: Vec<NameCard> = b.eval(r#"(() => {return [...document.querySelectorAll('h3')].filter(e=>/^(Unpriced|Known zero|Custom zero) card/.test(e.textContent.trim())).map(e=>{const style=getComputedStyle(e); return {Name:e.textContent.trim(),Text:e.closest('[data-collection-item],article,.card').innerText,WhiteSpace:style.whiteSpace,Width:e.clientWidth,ScrollWidth:e.scrollWidth,Height:e.clientHeight,LineHeight:parseFloat(style.lineHeight)}})})()"#).await.unwrap();
                assert!(cards.len() >= 2, "{name}: price fixture is missing its contrasting cards: {cards:?}");
                for card in &cards {
                    let compact: String = card.text.split_whitespace().collect();
                    if card.white_space == "nowrap" || card.scroll_width > card.width + 1.0 || card.height < card.line_height * 2.0 {
                        failures.push(format!("{name}: full name cannot be read at {font}px base font: {card:?}"));
                    }
                    if card.name.starts_with("Unpriced") {
                        if !card.text.contains("Price unavailable") || compact.contains("€0.00") || card.text.contains("Market / target") {
                            failures.push(format!("{name}: missing market data is presented as a zero or ratio: {}", card.text));
                        }
                    } else if (card.name.starts_with("Known zero") || card.name.starts_with("Custom zero") && name != "public-vault")
                        && (card.text.contains("Price unavailable") || !compact.contains("€0.00"))
                    {
                        failures.push(format!("{name}: explicit zero value was treated as missing: {}", card.text));
                    }
                }
            }
        });
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
