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

//! Port of cmd/ui_scan_test/scanner_menu_test.go.
use super::*;
use serde::Deserialize;

#[derive(Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
struct MenuGeometry {
    position: String,
    top: f64,
    bottom: f64,
    left: f64,
    right: f64,
    height: f64,
    #[serde(rename = "viewportWidth")]
    viewport_w: f64,
    #[serde(rename = "viewportHeight")]
    viewport_h: f64,
    hit_inside: bool,
    scrolls: bool,
    trigger_top: f64,
}

async fn inspect_scanner_menu(b: &B, menu: &str, trigger: &str) -> R<MenuGeometry> {
    b.click(trigger).await?;
    b.wait_visible(&format!(r#"[data-testid="{menu}"]"#)).await?;
    b.eval(&format!(
        r#"(() => {{
			const menu = document.querySelector('[data-testid="{menu}"]');
			const trigger = document.querySelector('{trigger}');
			const rect = menu.getBoundingClientRect();
			const style = getComputedStyle(menu);
			const hit = document.elementFromPoint(rect.left + rect.width / 2, rect.top + Math.min(rect.height / 2, 16));
			return {{
				position: style.position,
				top: rect.top,
				bottom: rect.bottom,
				left: rect.left,
				right: rect.right,
				height: rect.height,
				viewportWidth: innerWidth,
				viewportHeight: innerHeight,
				hitInside: Boolean(hit && menu.contains(hit)),
				scrolls: style.overflowY === 'auto' || style.overflowY === 'scroll',
				triggerTop: trigger.getBoundingClientRect().top
			}};
		}})()"#
    ))
    .await
}

async fn open_scanner(b: &B, url: &str, extra: &[&str]) {
    let r: R = async {
        b.viewport(390, 844).await?;
        b.navigate(url).await?;
        b.wait_visible(r#"[data-testid="scanner-mode-scan"]"#).await?;
        for sel in extra {
            b.wait_visible(sel).await?;
        }
        // Let the camera start settle first: its error banner shifts the controls, and a
        // click computed before that shift misses the trigger. chromedp's slower click
        // sequence hid this race.
        b.poll("(() => { const s = window.Alpine && Alpine.$data(document.querySelector('.scanner-shell')); return !!s && (s.cameraError !== '' || !!s.activeStream); })()").await?;
        b.poll("new Promise(r => requestAnimationFrame(() => requestAnimationFrame(() => r(true))))").await?;
        Ok(())
    }
    .await;
    r.unwrap_or_else(|e| panic!("open scanner: {e}"));
}

#[test]
#[ignore = "needs Chromium"]
fn scanner_game_menu_renders_inside_the_viewport() {
    run_test(45, async {
        let Some(b) = browser().await else { return };
        let server = serve_handler(scanner_progress()).await;
        open_scanner(&b, &server.url, &[]).await;
        let g = inspect_scanner_menu(&b, "scanner-game-menu", r#"button[aria-label="Select Trading Card Game"]"#).await.unwrap_or_else(|e| panic!("open game menu: {e}"));
        let mut errors = Vec::new();
        if g.position != "fixed" {
            errors.push(format!("game menu position = {:?}, want fixed so the scrolling control pane cannot clip it: {g:?}", g.position));
        }
        if g.height < 44.0 {
            errors.push(format!("game menu has no usable height: {g:?}"));
        }
        if g.top < -1.0 || g.bottom > g.viewport_h + 1.0 || g.left < -1.0 || g.right > g.viewport_w + 1.0 {
            errors.push(format!("game menu escapes the viewport: {g:?}"));
        }
        if !g.hit_inside {
            errors.push(format!("game menu is covered by another element at its centre: {g:?}"));
        }
        if !g.scrolls {
            errors.push(format!("game menu cannot scroll its games: {g:?}"));
        }
        if g.top >= g.trigger_top {
            errors.push(format!("game menu should open above its trigger: {g:?}"));
        }
        let r: R<String> = async {
            b.run(
                r#"(() => {
			const button = [...document.querySelectorAll('[data-testid="scanner-game-menu"] button')]
				.find((entry) => entry.textContent.includes('Magic: The Gathering'));
			button.click();
		})()"#,
            )
            .await?;
            b.poll(
                r#"(() => {
			const state = Alpine.$data(document.querySelector('.scanner-shell'));
			window.__selectedGame = state.game;
			return state.game === 'magic' && !state.showGamePopover;
		})()"#,
            )
            .await?;
            b.eval("window.__selectedGame").await
        }
        .await;
        let selected = r.unwrap_or_else(|e| panic!("select a game from the menu: {e}"));
        if selected != "magic" {
            errors.push(format!("selected game = {selected:?}, want magic"));
        }
        assert!(errors.is_empty(), "{}", errors.join("\n"));
    });
}

#[test]
#[ignore = "needs Chromium"]
fn scanner_language_menu_renders_inside_the_viewport() {
    run_test(45, async {
        let Some(b) = browser().await else { return };
        let server = serve_handler(scanner_progress()).await;
        open_scanner(&b, &server.url, &[r#"button[aria-label="Select card language"]"#]).await;
        let g = inspect_scanner_menu(&b, "scanner-language-menu", r#"button[aria-label="Select card language"]"#).await.unwrap_or_else(|e| panic!("open language menu: {e}"));
        let mut errors = Vec::new();
        if g.position != "fixed" {
            errors.push(format!("language menu position = {:?}, want fixed: {g:?}", g.position));
        }
        if g.top < -1.0 || g.bottom > g.viewport_h + 1.0 || g.left < -1.0 || g.right > g.viewport_w + 1.0 {
            errors.push(format!("language menu escapes the viewport: {g:?}"));
        }
        if !g.hit_inside || g.height < 44.0 {
            errors.push(format!("language menu is not interactable: {g:?}"));
        }
        let r: R = async {
            b.run(r#"document.querySelector('[data-testid="scanner-language-menu"] button').click()"#).await?;
            b.poll("!Alpine.$data(document.querySelector('.scanner-shell')).showLangPopover").await
        }
        .await;
        r.unwrap_or_else(|e| panic!("select a language from the menu: {e}"));
        assert!(errors.is_empty(), "{}", errors.join("\n"));
    });
}

#[test]
#[ignore = "needs Chromium"]
fn scanner_accent_colour_follows_selected_game() {
    #[derive(Deserialize)]
    struct Current {
        value: String,
        border: String,
    }
    run_test(40, async {
        let Some(b) = browser().await else { return };
        let server = serve_handler(scanner_progress()).await;
        open_scanner(&b, &server.url, &[]).await;
        let mut accents = HashMap::new();
        for (game, accent) in [("pokemon", "#ef4444"), ("magic", "#f59e0b"), ("digimon", "#22d3ee")] {
            let r: R<Current> = async {
                b.run(&format!("Alpine.$data(document.querySelector('.scanner-shell')).setGame({})", js(game))).await?;
                b.poll(&format!("getComputedStyle(document.querySelector('.scanner-shell')).getPropertyValue('--tcg-accent').trim() === {}", js(accent))).await?;
                b.eval(
                    r#"(() => {
				const shell = document.querySelector('.scanner-shell');
				const line = document.querySelector('.scanner-accent-line');
				return {
					value: getComputedStyle(shell).getPropertyValue('--tcg-accent').trim(),
					border: getComputedStyle(line).backgroundColor
				};
			})()"#,
                )
                .await
            }
            .await;
            let c = r.unwrap_or_else(|e| panic!("apply {game} accent: {e}"));
            accents.insert(game, format!("{}|{}", c.value, c.border));
        }
        let a = |g: &str| accents.get(g).cloned().unwrap_or_default();
        assert!(!(a("pokemon").is_empty() || a("magic").is_empty() || a("digimon").is_empty()), "scanner accents missing: {accents:?}");
        let mut errors = Vec::new();
        if a("pokemon") == a("magic") || a("magic") == a("digimon") || a("pokemon") == a("digimon") {
            errors.push(format!("each TCG must get its own scanner colour: {accents:?}"));
        }
        if a("pokemon") != "#ef4444|rgb(239, 68, 68)" {
            errors.push(format!("pokemon accent = {:?}, want the red default applied to the shutter", a("pokemon")));
        }
        assert!(errors.is_empty(), "{}", errors.join("\n"));
    });
}
