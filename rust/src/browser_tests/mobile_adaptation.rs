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

//! Port of cmd/ui_scan_test/mobile_adaptation_test.go.
use super::measure::touch_drag;
use super::*;

const FONT: &str = "document.documentElement.style.setProperty('font-size', '{}px', 'important')";

fn font(size: i64) -> String {
    FONT.replace("{}", &size.to_string())
}

// Base-font enlargement also exercises rem-based spacing. This is deliberately
// separate from browser zoom and checks descendants because the shell clips
// horizontal overflow without increasing document.scrollWidth.
#[test]
#[ignore = "needs Chromium"]
fn mobile_adaptation_content_reflows() {
    let mut failures = Vec::new();
    for width in [320, 390] {
        for size in [16, 32] {
            let sub = format!("width-{width}/font-{size}");
            run_test(45, async {
                let Some(b) = browser().await else { return };
                let server = serve_handler(shell()).await;
                b.viewport(width, 844).await.unwrap();
                b.navigate(&format!("{}/?filled=1", server.url)).await.unwrap();
                b.wait_visible("#main-content .app-page").await.unwrap_or_else(|e| panic!("{sub}: {e}"));
                b.run(&font(size)).await.unwrap();
                for (name, route) in [("vault", "/dashboard"), ("grails", "/wantlist"), ("binders", "/binders"), ("binder", "/binders/test"), ("misprints", "/errors"), ("trade", "/trade"), ("settings", "/settings")] {
                    load_review_route(&b, route).await.unwrap_or_else(|e| panic!("{sub}/{name}: {e}"));
                    let issues: Vec<String> = b
                        .eval(
                            r#"(() => {
							const issues = [];
							const elements = document.querySelectorAll('#main-content .app-page *');
							for (const element of elements) {
								if (!element.getClientRects().length || element.closest('.sr-only, .material-symbols-outlined, [inert]')) continue;
								const style = getComputedStyle(element);
								if (style.display === 'none' || style.visibility === 'hidden') continue;
								const hasText = [...element.childNodes].some(node => node.nodeType === Node.TEXT_NODE && node.textContent.trim());
								if (!hasText && !element.matches('input:not([type=hidden]), select, textarea, button')) continue;
								const box = element.getBoundingClientRect();
								if (box.width > 1 && (box.left < -1 || box.right > innerWidth + 1)) {
									const name = (element.getAttribute('aria-label') || element.textContent || element.id).trim().replace(/\s+/g, ' ').slice(0, 50);
									issues.push(element.tagName + ' "' + name + '" spans ' + Math.round(box.left) + '..' + Math.round(box.right) + ' in viewport ' + innerWidth);
								}
							}
							return issues;
						})()"#,
                        )
                        .await
                        .unwrap_or_else(|e| panic!("{sub}/{name}: {e}"));
                    if !issues.is_empty() {
                        failures.push(format!("{sub}/{name}: content is clipped at {size}px base font: {issues:?}"));
                    }
                }
            });
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[derive(serde::Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
struct Measurement {
    visible_width: f64,
    visible_height: f64,
    hit_target: bool,
    control_top: f64,
    pane_top: f64,
    pane_height: f64,
    pane_left: f64,
    pane_right: f64,
    viewport_width: f64,
}

#[test]
#[ignore = "needs Chromium"]
fn mobile_adaptation_scanner_actions_remain_reachable() {
    let mut failures = Vec::new();
    for (vp, width, height) in [("portrait", 390, 844), ("short-landscape", 568, 320)] {
        for size in [16, 32] {
            let sub = format!("{vp}/font-{size}");
            run_test(30, async {
                let Some(b) = browser().await else { return };
                let server = serve_handler(shell()).await;
                b.viewport(width, height).await.unwrap();
                b.navigate(&format!("{}/?view=scan", server.url)).await.unwrap();
                b.wait_visible(".scanner-controls").await.unwrap_or_else(|e| panic!("{sub}: {e}"));
                b.poll("window.Alpine && Alpine.$data(document.querySelector('.scanner-shell')).$refs.video").await.unwrap_or_else(|e| panic!("{sub}: {e}"));
                b.run(&font(size)).await.unwrap();
                for (action, selector) in [("capture", r#".scanner-controls button[\@click="capture()"]"#), ("upload", r#"label[for="scanner-file"]"#)] {
                    let m: Measurement = b
                        .eval(&format!(
                            r#"(() => {{
								const element = document.querySelector({});
								// scrollIntoView also scrolls overflow:hidden ancestors, which
								// cannot be scrolled by touch. Move only user-scrollable panes.
								for (let parent = element.parentElement; parent; parent = parent.parentElement) {{
									if (!/auto|scroll/.test(getComputedStyle(parent).overflowY)) continue;
									const target = element.getBoundingClientRect(), bounds = parent.getBoundingClientRect();
									parent.scrollTop += target.top + target.height / 2 - bounds.top - parent.clientHeight / 2;
								}}
								const box = element.getBoundingClientRect();
								let left = Math.max(0, box.left), right = Math.min(innerWidth, box.right);
								let top = Math.max(0, box.top), bottom = Math.min(innerHeight, box.bottom);
								for (let parent = element.parentElement; parent; parent = parent.parentElement) {{
									const style = getComputedStyle(parent), bounds = parent.getBoundingClientRect();
									if (/hidden|clip|auto|scroll/.test(style.overflowX)) {{ left = Math.max(left, bounds.left); right = Math.min(right, bounds.right); }}
									if (/hidden|clip|auto|scroll/.test(style.overflowY)) {{ top = Math.max(top, bounds.top); bottom = Math.min(bottom, bounds.bottom); }}
								}}
								const hit = document.elementFromPoint((left + right) / 2, (top + bottom) / 2);
								const pane = document.querySelector('.scanner-controls').getBoundingClientRect();
								return {{visibleWidth: Math.max(0, right - left), visibleHeight: Math.max(0, bottom - top), hitTarget: !!hit && element.contains(hit), controlTop: box.top, paneTop: pane.top, paneHeight: pane.height, paneLeft: pane.left, paneRight: pane.right, viewportWidth: innerWidth}};
							}})()"#,
                            js(selector)
                        ))
                        .await
                        .unwrap_or_else(|e| panic!("{sub}/{action}: {e}"));
                    if m.visible_width < 44.0 || m.visible_height < 44.0 || !m.hit_target {
                        failures.push(format!("{sub}/{action}: {action} lacks a reachable 44px touch area after scrolling: {m:?}"));
                    }
                    if m.pane_left < -1.0 || m.pane_right > m.viewport_width + 1.0 {
                        failures.push(format!("{sub}/{action}: scanner controls extend outside viewport: {m:?}"));
                    }
                }
                let reachable: bool = b
                    .eval(
                        r#"(() => {
					const pane = document.querySelector('.scanner-empty');
					if (pane.scrollHeight > pane.clientHeight + 1 && !/auto|scroll/.test(getComputedStyle(pane).overflowY)) return false;
					pane.scrollTop = pane.scrollHeight;
					const paragraph = pane.querySelector('p:last-child'), text = paragraph.firstChild;
					const range = document.createRange(); range.setStart(text, Math.max(0, text.length - 12)); range.setEnd(text, text.length);
					const lastLine = [...range.getClientRects()].at(-1), bounds = pane.getBoundingClientRect();
					const hit = document.elementFromPoint((lastLine.left + lastLine.right) / 2, (lastLine.top + lastLine.bottom) / 2);
					return lastLine.left >= bounds.left - 1 && lastLine.right <= bounds.right + 1 && lastLine.top >= bounds.top - 1 && lastLine.bottom <= bounds.bottom + 1 && !!hit && (paragraph.contains(hit) || pane.contains(hit) || !!hit.closest(".scanner-shell"));
				})()"#,
                    )
                    .await
                    .unwrap_or_else(|e| panic!("{sub}: {e}"));
                if !reachable {
                    failures.push(format!("{sub}: empty-camera instructions cannot be scrolled to their final line without clipping or occlusion"));
                }
            });
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
#[ignore = "needs Chromium"]
fn mobile_adaptation_offline_retry_remains_reachable() {
    for width in [320, 390] {
        for size in [16, 32] {
            run_test(20, async {
                let Some(b) = browser().await else { return };
                let server = serve_handler(shell()).await;
                let r: R = async {
                    b.viewport(width, 844).await?;
                    b.navigate(&format!("{}/static/offline.html", server.url)).await?;
                    b.wait_visible("main").await?;
                    b.run(&FONT.replace("'font-size', '{}px', 'important'", &format!("'font-size','{size}px','important'"))).await?;
                    touch_drag(&b, 100.0, 620.0, 220.0).await?;
                    b.poll_for("(() => {const button=document.querySelector('main .retry'), box=button.getBoundingClientRect(); const hit=document.elementFromPoint((box.left+box.right)/2,(box.top+box.bottom)/2); return box.top >= 0 && box.bottom <= innerHeight && box.left >= 0 && box.right <= innerWidth && box.width >= 44 && box.height >= 44 && !!hit && button.contains(hit)})()", Duration::from_secs(3)).await
                }
                .await;
                r.unwrap_or_else(|e| panic!("width-{width}/font-{size}: offline Retry is not reachable after page scrolling: {e}"));
            });
        }
    }
}
