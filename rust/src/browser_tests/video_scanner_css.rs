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

//! Port of cmd/ui_scan_test/video_scanner_css_test.go.
use super::*;

/// captureVideoCSS: a screenshot when RCARD_MOBILE_SCREENSHOT_DIR is set.
async fn capture_video_css(b: &B, name: &str) {
    let Some(dir) = std::env::var("RCARD_MOBILE_SCREENSHOT_DIR").ok().filter(|d| !d.is_empty()) else { return };
    std::fs::create_dir_all(&dir).unwrap();
    let shot = b.screenshot().await.unwrap();
    std::fs::write(std::path::Path::new(&dir).join(format!("{name}.png")), shot).unwrap();
}

#[test]
#[ignore = "needs Chromium"]
fn video_scanner_feedback_layout() {
    let mut errors = Vec::new();
    for (name, width, height, font) in [("phone", 360, 748, 16), ("large-text", 320, 568, 32), ("landscape", 844, 390, 16), ("desktop", 1440, 900, 16)] {
        run_test(25, async {
            // Set the viewport before navigation so dvh layout does not race a resize.
            let Some(b) = scanner_page_at(width, height).await else { return };
            let r: R = async {
                b.run(&format!(
                    r#"(() => {{
					document.documentElement.style.fontSize = '{font}px';
					const state = Alpine.$data(document.querySelector('.scanner-shell'));
					state.lastScanBlob = new Blob(['image']);
					state.handleScanError(new Error('The catalog has no cards for this game and language. Ask the administrator to sync this language, then retry your saved image.'));
				}})()"#
                ))
                .await?;
                // Alpine updates the text/class before the alert's focus callback.
                // Let that callback finish scrolling the alert before scrolling the retry.
                b.poll(r#"document.querySelector('[x-text="scanError"]').textContent.includes('catalog') && document.querySelector('.scanner-shell').classList.contains('scanner-has-error') && document.activeElement === document.querySelector('[x-ref="scanError"]')"#).await
            }
            .await;
            r.unwrap_or_else(|e| panic!("{name}: scanner error did not receive focus: {e}"));
            let issues: Vec<String> = async {
                let issues = b
                    .eval(
                        r#"(() => {
					const issues = [];
					const controls = document.querySelector('.scanner-controls');
					const bounds = controls.getBoundingClientRect();
					if (bounds.bottom > innerHeight + 1) issues.push('control pane extends below viewport: ' + JSON.stringify({bottom:bounds.bottom,viewport:innerHeight,documentTop:scrollY,tools:document.querySelector('.card-tools').getBoundingClientRect().toJSON()}));
					if (document.documentElement.scrollWidth > innerWidth + 1) issues.push('horizontal overflow');
					if (document.querySelectorAll('[x-text="toast.msg"]').length) issues.push('duplicate error toast covers navigation');
					if (getComputedStyle(controls).colorScheme !== 'dark') issues.push('native scanner controls use the light color scheme');
					return issues;
				})()"#,
                    )
                    .await?;
                b.scroll_into_view(r#"[data-testid="scanner-server-scan"]"#).await?;
                b.poll(r#"(() => {const pane=document.querySelector('.scanner-controls').getBoundingClientRect();const retry=document.querySelector('[data-testid="scanner-server-scan"]').getBoundingClientRect();return retry.top>=pane.top && retry.bottom<=innerHeight+1 && retry.height>=44})()"#).await?;
                Ok::<_, String>(issues)
            }
            .await
            .unwrap_or_else(|e| panic!("{name}: retry control did not become reachable: {e}"));
            capture_video_css(&b, &format!("{name}-feedback")).await;
            errors.extend(issues.into_iter().map(|i| format!("{name}: {i}")));
        });
    }
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

#[test]
#[ignore = "needs Chromium"]
fn video_scanner_spinner_remains_circular() {
    run_test(25, async {
        let Some(b) = scanner_page().await else { return };
        let issues: Vec<String> = async {
            b.run("(() => { const state = Alpine.$data(document.querySelector('.scanner-shell')); state.setStatus('Uploading the crop and running detection…', 2); state.setScanning(true); })()").await?;
            b.wait_visible(".scan-progress-overlay").await?;
            b.eval(
                r#"(() => {
			const ring = document.querySelector('.scan-progress-orbit');
			const animation = ring.getAnimations()[0];
			if (animation) { animation.pause(); animation.currentTime = animation.effect.getTiming().duration / 8; }
			const style = getComputedStyle(ring);
			const issues = [];
			if (style.borderTopLeftRadius !== '50%') issues.push('spinner is a rotating rounded square');
			if (getComputedStyle(document.querySelector('.scan-progress-mark')).flexShrink !== '0') issues.push('spinner can squash in a short dialog');
			return issues;
		})()"#,
            )
            .await
        }
        .await
        .unwrap_or_else(|e: String| panic!("{e}"));
        capture_video_css(&b, "phone-progress").await;
        assert!(issues.is_empty(), "{}", issues.join("\n"));
    });
}

#[test]
#[ignore = "needs Chromium"]
fn video_scanner_shows_prepared_crop_while_waiting() {
    run_test(25, async {
        let Some(b) = scanner_page().await else { return };
        let r: R = async {
            b.run(
                r#"(() => {
			const canvas = document.createElement('canvas'); canvas.width = 120; canvas.height = 180;
			const paint = canvas.getContext('2d');
			paint.fillStyle = '#eee2b5'; paint.fillRect(0, 0, 120, 180);
			paint.fillStyle = '#315c56'; paint.fillRect(8, 28, 104, 95);
			paint.fillStyle = '#222'; paint.font = '14px sans-serif'; paint.fillText('Test card', 10, 20);
			canvas.toBlob(blob => {
				window.fetch = (_url, options) => new Promise(resolve => options.signal.addEventListener('abort', () => resolve(new Response('{}'))));
				Alpine.$data(document.querySelector('.scanner-shell')).submitPreparedBlob(blob, 'crop.png');
			}, 'image/png');
		})()"#,
            )
            .await?;
            b.poll(r#"(() => {const image=document.querySelector('[data-testid="scan-progress-preview"]');return image && image.complete && image.naturalWidth === 120 && image.getBoundingClientRect().height > 0})()"#).await
        }
        .await;
        r.unwrap();
        capture_video_css(&b, "phone-card-progress").await;
        let r: R = async {
            b.click(r#"[data-testid="scan-progress-cancel"]"#).await?;
            b.poll("(() => {const state=Alpine.$data(document.querySelector('.scanner-shell'));return !state.scanning && !state.scanPreviewURL && !!state.lastScanBlob})()").await
        }
        .await;
        r.unwrap();
    });
}
