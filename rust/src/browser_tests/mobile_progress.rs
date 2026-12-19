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

//! Port of cmd/ui_scan_test/mobile_progress_test.go.
use super::*;

#[derive(serde::Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
struct ProgressLayout {
    viewport_width: f64,
    viewport_height: f64,
    left: f64,
    top: f64,
    width: f64,
    height: f64,
    position: String,
    #[allow(dead_code)]
    z_index: String,
    cancel_height: f64,
    card_left: f64,
    card_right: f64,
    card_top: f64,
    card_bottom: f64,
    elapsed: String,
    detail: String,
    focused_cancel: bool,
    inert_regions: i64,
    scroll_locked: bool,
}

#[derive(serde::Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
struct WorkspaceLayout {
    viewport_width: f64,
    viewport_height: f64,
    scroll_width: f64,
    modes_left: f64,
    modes_right: f64,
    modes_top: f64,
    frame_bottom: f64,
    #[allow(dead_code)]
    controls_top: f64,
    controls_bottom: f64,
    privacy_visible: bool,
}

#[test]
#[ignore = "needs Chromium"]
fn mobile_scanner_separates_camera_and_controls() {
    run_test(30, async {
        let Some(b) = browser().await else { return };
        let server = serve_handler(scanner_progress()).await;
        b.viewport(390, 844).await.unwrap();
        b.navigate(&server.url).await.unwrap();
        b.wait_visible(r#"[data-testid="scanner-controls"]"#).await.unwrap();
        let layout: WorkspaceLayout = b
            .eval(
                r#"(() => {
			const modes = document.querySelector('[data-testid="scanner-mode-scan"]').closest('.card-tools-modes').getBoundingClientRect();
			const frame = document.querySelector('[data-testid="scanner-frame"]').getBoundingClientRect();
			const controls = document.querySelector('[data-testid="scanner-controls"]').getBoundingClientRect();
			const privacy = document.querySelector('[data-testid="scanner-privacy-note"]');
			return {
				viewportWidth: innerWidth,
				viewportHeight: innerHeight,
				scrollWidth: document.documentElement.scrollWidth,
				modesLeft: modes.left,
				modesRight: modes.right,
				modesTop: modes.top,
				frameBottom: frame.bottom,
				controlsTop: controls.top,
				controlsBottom: controls.bottom,
				privacyVisible: getComputedStyle(privacy).display !== 'none'
			};
		})()"#,
            )
            .await
            .expect("inspect rendered scanner workspace");
        let mut errs = Vec::new();
        if layout.scroll_width > layout.viewport_width + 1.0 {
            errs.push(format!("scanner overflows horizontally: {layout:?}"));
        }
        if layout.modes_left < 0.0 || layout.modes_right > layout.viewport_width || layout.modes_top < 0.0 {
            errs.push(format!("scanner mode switch is outside viewport: {layout:?}"));
        }
        if difference(layout.frame_bottom, layout.viewport_height) > 1.0 {
            errs.push(format!("camera frame does not fill full-screen viewport: {layout:?}"));
        }
        if layout.controls_bottom > layout.viewport_height + 1.0 || !layout.privacy_visible {
            errs.push(format!("scanner controls or privacy note are misplaced: {layout:?}"));
        }
        assert!(errs.is_empty(), "{}", errs.join("\n"));
    });
}

#[test]
#[ignore = "needs Chromium"]
fn scanner_responsive_workspace() {
    run_test(70, async {
        let server = serve_handler(scanner_progress()).await;
        let mut errs = Vec::new();
        for (name, w, h) in [("small-phone", 320, 568), ("desktop", 1440, 1000)] {
            let Some(b) = browser().await else { return };
            b.viewport(w, h).await.unwrap();
            b.navigate(&server.url).await.unwrap();
            b.wait_visible(r#"[data-testid="scanner-controls"]"#).await.unwrap();
            let issues: Vec<String> = b
                .eval(
                    r#"(() => {
				const issues = [];
				const frame = document.querySelector('[data-testid="scanner-frame"]').getBoundingClientRect();
				const controls = document.querySelector('[data-testid="scanner-controls"]').getBoundingClientRect();
				if (document.documentElement.scrollWidth > innerWidth + 1) issues.push('horizontal overflow');
				for (const [name, box] of [['camera', frame], ['controls', controls]]) {
					if (box.left < -1 || box.right > innerWidth + 1 || box.top < -1 || box.bottom > innerHeight + 1) issues.push(name + ' outside viewport');
					if (box.height < 150) issues.push(name + ' has insufficient usable height');
				}
				if (innerWidth >= 768 && frame.right > controls.left + 1) issues.push('camera and controls overlap');
				return issues;
			})()"#,
                )
                .await
                .unwrap();
            if !issues.is_empty() {
                errs.push(format!("{name}: scanner layout: {issues:?}"));
            }
        }
        assert!(errs.is_empty(), "{}", errs.join("\n"));
    });
}

#[test]
#[ignore = "needs Chromium"]
fn mobile_scan_progress_occupies_viewport_and_cancels() {
    run_test(150, async {
        let server = serve_handler(scanner_progress()).await;
        let mut errs = Vec::new();
        for (name, w, h) in [("small phone", 320, 568), ("compact phone", 360, 800), ("modern phone", 390, 844), ("phone landscape", 844, 390)] {
            let Some(b) = browser().await else { return };
            let l = inspect_progress(&b, &server.url, w, h).await;
            let mut err = |m: String| errs.push(format!("{name}: {m}"));
            if l.position != "fixed" || l.left != 0.0 || l.top != 0.0 {
                err(format!("overlay position = {} at {:.1},{:.1}", l.position, l.left, l.top));
            }
            if difference(l.width, l.viewport_width) > 1.0 || difference(l.height, l.viewport_height) > 1.0 {
                err(format!("overlay {:.1}x{:.1} does not fill viewport {:.1}x{:.1}", l.width, l.height, l.viewport_width, l.viewport_height));
            }
            if l.cancel_height < 44.0 {
                err(format!("cancel target height = {:.1}, want at least 44", l.cancel_height));
            }
            if l.card_left < 0.0 || l.card_right > l.viewport_width || l.card_top < 0.0 || l.card_bottom > l.viewport_height {
                err(format!("progress card overflows viewport: {l:?}"));
            }
            if l.elapsed != "0:16 elapsed" {
                err(format!("elapsed label = {:?}", l.elapsed));
            }
            if l.detail.is_empty() || l.inert_regions < 2 || !l.scroll_locked {
                err(format!("progress safeguards = {l:?}"));
            }
            if !l.focused_cancel {
                err("cancel control did not receive focus when progress opened".into());
            }
        }
        assert!(errs.is_empty(), "{}", errs.join("\n"));
    });
}

/// inspectProgressAtViewport.
async fn inspect_progress(b: &B, url: &str, w: i64, h: i64) -> ProgressLayout {
    let fail = |e: String| -> ! { panic!("inspect rendered mobile progress: {e}") };
    b.viewport(w, h).await.unwrap_or_else(|e| fail(e));
    b.navigate(url).await.unwrap_or_else(|e| fail(e));
    b.poll_for("document.querySelector('#scanner-root .scanner-shell') && window.Alpine && Alpine.$data(document.querySelector('#scanner-root .scanner-shell')).setScanning", Duration::from_secs(10))
        .await
        .unwrap_or_else(|e| fail(e));
    b.run(
        r#"(() => {
			const state = Alpine.$data(document.querySelector('#scanner-root .scanner-shell'));
			state.setStatus('Uploading the crop and running detection…', 2);
			state.setScanning(true);
			// This fixture owns elapsed time; freeze the real interval before assigning it.
			clearInterval(state.scanTimer);
			state.scanTimer = null;
			state.scanElapsedSeconds = 16;
		})()"#,
    )
    .await
    .unwrap_or_else(|e| fail(e));
    b.wait_visible(r#"[data-testid="scan-progress-overlay"]"#).await.unwrap_or_else(|e| fail(e));
    b.poll_for(r#"document.activeElement === document.querySelector('[data-testid="scan-progress-cancel"]')"#, Duration::from_secs(3)).await.unwrap_or_else(|e| fail(e));
    let layout: ProgressLayout = b
        .eval(
            r#"(() => {
			const overlay = document.querySelector('[data-testid="scan-progress-overlay"]');
			const cancel = document.querySelector('[data-testid="scan-progress-cancel"]');
			const card = document.querySelector('.scan-progress-card');
			const bounds = overlay.getBoundingClientRect();
			const cancelBounds = cancel.getBoundingClientRect();
			const cardBounds = card.getBoundingClientRect();
			const style = getComputedStyle(overlay);
			return {
				viewportWidth: innerWidth,
				viewportHeight: innerHeight,
				left: bounds.left,
				top: bounds.top,
				width: bounds.width,
				height: bounds.height,
				position: style.position,
				zIndex: style.zIndex,
				cancelHeight: cancelBounds.height,
				cardLeft: cardBounds.left,
				cardRight: cardBounds.right,
				cardTop: cardBounds.top,
				cardBottom: cardBounds.bottom,
				elapsed: document.querySelector('[data-testid="scan-progress-elapsed"]').textContent.trim(),
				detail: document.querySelector('#scan-progress-detail').textContent.trim(),
				focusedCancel: document.activeElement === cancel,
				inertRegions: document.querySelectorAll('#scanner-root [inert]').length,
				scrollLocked: document.documentElement.classList.contains('scan-progress-open') &&
					getComputedStyle(document.documentElement).overflow === 'hidden'
			};
		})()"#,
        )
        .await
        .unwrap_or_else(|e| fail(e));
    b.click(r#"[data-testid="scan-progress-cancel"]"#).await.unwrap_or_else(|e| fail(e));
    b.poll_for(
        r#"(() => {
			const root = document.querySelector('#scanner-root .scanner-shell');
			return !Alpine.$data(root).scanning && !document.documentElement.classList.contains('scan-progress-open');
		})()"#,
        Duration::from_secs(5),
    )
    .await
    .unwrap_or_else(|e| fail(e));
    layout
}
