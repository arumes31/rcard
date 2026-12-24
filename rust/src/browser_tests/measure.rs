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

//! Port of cmd/ui_scan_test/measure_test.go.
use super::*;
use chromiumoxide::cdp::browser_protocol::input::{DispatchTouchEventParams, DispatchTouchEventType, TouchPoint};

/// A one-finger drag from (x, y0) to (x, y1) (dispatchTouchEvent start/move/end).
pub(super) async fn touch_drag(b: &B, x: f64, y0: f64, y1: f64) -> R {
    let point = |y: f64| TouchPoint::builder().x(x).y(y).build().expect("touch point");
    b.exec(DispatchTouchEventParams::new(DispatchTouchEventType::TouchStart, vec![point(y0)])).await?;
    b.exec(DispatchTouchEventParams::new(DispatchTouchEventType::TouchMove, vec![point(y1)])).await?;
    b.touch_end().await?;
    Ok(())
}


#[derive(serde::Deserialize, Debug)]
#[serde(rename_all = "PascalCase")]
struct Point {
    x: f64,
    y: f64,
}

#[derive(serde::Deserialize, Debug)]
#[serde(rename_all = "PascalCase")]
struct After {
    pan: f64,
    requests: i64,
    photo: bool,
}

#[test]
#[ignore = "needs Chromium"]
fn measure_touch_pan_preserves_unsaved_photo() {
    run_test(25, async {
        let Some(b) = scanner_page().await else { return };
        b.click(r#"[data-testid="open-measure"]"#).await.unwrap();
        b.run("(() => { const s=Alpine.$data(document.querySelector('.measure-shell')); Object.assign(s.current,{image:'/static/img/logo-128.webp',width:128,height:128}); s.setZoom(2); window.measureRefreshRequests=0; document.body.addEventListener('htmx:beforeRequest', e=>{if(e.detail.requestConfig.path==='/centering')window.measureRefreshRequests++}); })()").await.unwrap();
        b.poll("document.querySelector('.measure-stage').getClientRects().length > 0").await.unwrap();
        let p: Point = b.eval("(() => { const r=document.querySelector('.measure-viewport').getBoundingClientRect();return {X:r.left+10,Y:r.top+60}; })()").await.unwrap();
        touch_drag(&b, p.x, p.y, p.y + 120.0).await.unwrap();
        tokio::time::sleep(Duration::from_millis(500)).await;
        let after: After = b.eval("(() => {const s=Alpine.$data(document.querySelector('.measure-shell'));return {Pan:s.panY,Requests:window.measureRefreshRequests,Photo:!!s.current.image};})()").await.unwrap();
        assert!(after.requests == 0 && after.photo && after.pan >= 100.0, "touch pan lost the photo or refreshed the app: {after:?}");
    });
}

#[test]
#[ignore = "needs Chromium"]
fn measure_photo_guides_persistence_and_perspective() {
    run_test(60, async {
        let Some(b) = browser().await else { return };
        let server = serve_handler(scanner_progress()).await;
        let dir = TempDir::new("rcard-measure");
        let fixture = dir.0.join("card.png");
        let card = image::RgbaImage::from_fn(200, 280, |x, y| {
            let mut p = image::Rgba([20, 20, 20, 255]);
            if (20..180).contains(&x) && (20..260).contains(&y) {
                p = image::Rgba([240, 240, 240, 255]);
            }
            if (30..164).contains(&x) && (35..240).contains(&y) {
                p = image::Rgba([70, 70, 70, 255]);
            }
            p
        });
        card.save(&fixture).unwrap();
        let files = [fixture];
        let assert_js = async |expression: &str, message: &str| {
            let ok: bool = b.eval(&format!("(() => {{ const s = Alpine.$data(document.querySelector('.measure-shell')); return ({expression}); }})()")).await.unwrap();
            assert!(ok, "{message}");
        };
        const S: &str = "Alpine.$data(document.querySelector('.measure-shell'))";
        b.viewport(1280, 900).await.unwrap();
        b.navigate(&server.url).await.unwrap();
        b.click(r#"[data-testid="open-measure"]"#).await.unwrap();
        b.wait_visible(".measure-empty").await.unwrap();
        assert_js("!s.ready && getComputedStyle(document.querySelector('.measure-stage')).display === 'none'", "empty state exposes guides or a grade").await;
        b.set_upload_files(r#"[aria-label="Choose measurement photo"]"#, &files).await.unwrap();
        b.poll(&format!("{S}.current.image && !{S}.busy")).await.unwrap();
        b.click(r#"button[\@click="autoDetect()"]"#).await.unwrap();
        b.poll(&format!("!{S}.busy && {S}.notice.includes('suggestions')")).await.unwrap();
        assert_js("!s.ready && Math.abs(s.metrics.lr - 38.46) < 2", "border detection disagrees with known fixture geometry").await;
        b.click(r#"button[\@click="confirm()"]"#).await.unwrap();
        assert_js("s.ready && s.grades.find(g => g.company === 'PSA').display === '8'", "confirmed geometry did not update grades").await;
        b.click(r#"[data-guide="outer-left"]"#).await.unwrap();
        b.key("ArrowRight").await.unwrap();
        assert_js("s.current.guides.outer.left > 9.5", "keyboard adjustment did not move the selected guide").await;
        b.send_keys("#measure-name", "Browser test card").await.unwrap();
        b.send_keys("#measure-tags", "grade, test").await.unwrap();
        b.click(r#"button[\@click="save()"]"#).await.unwrap();
        b.poll(&format!("{S}.saved.length === 1 && !{S}.busy")).await.unwrap();
        assert_js("!s.dirty && s.saved[0].tags === 'grade, test'", "saved card is missing metadata").await;
        b.click(r#"button[\@click="setSide('back')"]"#).await.unwrap();
        assert_js("!s.ready && !s.current.image && s.sides.front.confirmed", "front and back state leaked").await;
        b.set_upload_files(r#"[aria-label="Choose measurement photo"]"#, &files).await.unwrap();
        b.poll(&format!("{S}.current.image && !{S}.busy")).await.unwrap();
        b.click(r#"button[\@click="confirm()"]"#).await.unwrap();
        b.click(r#"button[\@click="save()"]"#).await.unwrap();
        b.poll(&format!("!{S}.busy")).await.unwrap();
        b.reload().await.unwrap();
        b.click(r#"[data-testid="open-measure"]"#).await.unwrap();
        b.poll(&format!("{S}.saved.length === 1")).await.unwrap();
        b.click(r#"button[\@click="tab = 'saved'; refreshSaved()"]"#).await.unwrap();
        b.click(r#"button[\@click="openSaved(record)"]"#).await.unwrap();
        assert_js("s.sides.front.confirmed && s.sides.back.confirmed && s.title === 'Browser test card'", "saved images or guides were lost on reload").await;
        b.run("window.__measureDownloads = []; window.__measureCreateURL = URL.createObjectURL; window.__measureAnchorClick = HTMLAnchorElement.prototype.click; URL.createObjectURL = function(blob) { window.__measureDownloads.push(blob); return window.__measureCreateURL(blob); }; HTMLAnchorElement.prototype.click = function() {};").await.unwrap();
        b.click(r#"button[\@click="exportPNG()"]"#).await.unwrap();
        b.poll(&format!("!{S}.busy && window.__measureDownloads.length === 1")).await.unwrap();
        b.click(r#"button[\@click="exportJSON()"]"#).await.unwrap();
        // Not awaited, like chromedp.Evaluate without EvalAwaitPromise: the poll waits.
        b.run("void Promise.all([createImageBitmap(window.__measureDownloads[0]), window.__measureDownloads[1].text()]).then(([image, json]) => { const data = JSON.parse(json); window.__measureExportValid = image.width === 1000 && image.height === 1200 && data.records[0].title === 'Browser test card' && data.records[0].sides.back.confirmed; image.close(); });").await.unwrap();
        b.poll("window.__measureExportValid === true").await.unwrap();
        b.run(&format!("URL.createObjectURL = window.__measureCreateURL; HTMLAnchorElement.prototype.click = window.__measureAnchorClick; window.__measureBeforeCrop = {{...{S}.metrics}};")).await.unwrap();
        b.click("details.measure-block summary").await.unwrap();
        b.click(r#"button[\@click="cropToEdges()"]"#).await.unwrap();
        b.poll(&format!("!{S}.busy")).await.unwrap();
        assert_js("s.ready && s.current.width < 200 && Math.abs(s.metrics.lr - window.__measureBeforeCrop.lr) < 1e-8 && Math.abs(s.metrics.tb - window.__measureBeforeCrop.tb) < 1e-8", "crop changed the measured border ratios").await;
        b.click(r#"button[\@click="startPerspective()"]"#).await.unwrap();
        assert_js("s.perspective && !s.ready && [...document.querySelectorAll('.measure-guide')].every(e => getComputedStyle(e).display === 'none')", "perspective mode exposes stale grades or guides").await;
        b.click(r#"button[\@click="applyPerspective()"]"#).await.unwrap();
        b.poll(&format!("!{S}.busy && !{S}.perspective")).await.unwrap();
        assert_js("!s.error && !s.ready && s.current.guides.outer.left === 0 && s.current.guides.outer.right === 100", "perspective correction failed to reset measurement geometry").await;
        for (w, h) in [(320, 568), (390, 844), (844, 390), (1280, 900)] {
            b.viewport(w, h).await.unwrap();
            assert_js("document.documentElement.scrollWidth <= innerWidth + 1", "measure workspace overflows the viewport").await;
            assert_js("[...document.querySelectorAll('.measure-shell button:not(.measure-guide):not(.measure-corner), .measure-shell summary')].filter(e => e.getClientRects().length).every(e => {const r=e.getBoundingClientRect();return r.width >= 44 && r.height >= 44;})", "measure controls do not meet the 44px touch target").await;
        }
    });
}
