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

//! Port of cmd/ui_scan_test/mobile_reaudit_test.go.
use super::*;
use chromiumoxide::cdp::browser_protocol::input::{DispatchTouchEventParams, DispatchTouchEventType, TouchPoint};
use serde::Deserialize;

const S2: Duration = Duration::from_secs(2);


async fn touch(b: &B, kind: DispatchTouchEventType, points: Vec<(f64, f64)>) -> R {
    if points.is_empty() {
        return b.touch_end().await;
    }
    let points = points.into_iter().map(|(x, y)| TouchPoint::builder().x(x).y(y).build().expect("touch point")).collect::<Vec<_>>();
    b.exec(DispatchTouchEventParams::builder().r#type(kind).touch_points(points).build()?).await.map(|_| ())
}

/// emulateNetworkOffline.
pub(super) async fn set_offline(b: &B, offline: bool) -> R {
    use chromiumoxide::cdp::browser_protocol::network::{EmulateNetworkConditionsByRuleParams, NetworkConditions};
    let all = NetworkConditions::builder().url_pattern("").latency(0.0).download_throughput(-1.0).upload_throughput(-1.0).build()?;
    b.exec(EmulateNetworkConditionsByRuleParams::new(offline, vec![all])).await.map(|_| ())
}

#[test]
#[ignore = "needs Chromium"]
fn mobile_crop_drag_preserves_selected_photo() {
    #[derive(Deserialize, Debug)]
    #[serde(rename_all = "PascalCase")]
    struct Point {
        x: f64,
        y: f64,
    }
    #[derive(Deserialize, Debug)]
    struct During {
        dragging: Option<String>,
        top: f64,
    }
    #[derive(Deserialize, Debug)]
    struct After {
        preview: Option<String>,
        top: f64,
        requests: i64,
        target: Option<String>,
    }
    run_test(25, async {
        let Some(b) = scanner_page().await else { return };
        let result: R<(During, After)> = async {
            b.run(r#"(() => { const state=Alpine.$data(document.querySelector('.scanner-shell')); state.previewURL='/static/img/logo-128.webp'; window.cropRefreshRequests=0; document.body.addEventListener('htmx:beforeRequest', e=>{if(e.detail.requestConfig.path==='/centering') window.cropRefreshRequests++}); document.body.addEventListener('touchstart',e=>window.cropTouchTarget=e.target.closest('[aria-label]')?.getAttribute('aria-label'),{once:true}); })()"#).await?;
            b.poll(r#"document.querySelector('[aria-label="Top crop guide"]').getClientRects().length>0"#).await?;
            let p: Point = b.eval(r#"(() => {const guide=document.querySelector('[aria-label="Top crop guide"]').getBoundingClientRect(); const x=guide.right-24; const y=[guide.top+guide.height/2,guide.bottom-2].find(y=>document.elementFromPoint(x,y)?.closest('[role="slider"]')?.getAttribute('aria-label')==='Top crop guide'); if(y===undefined) throw new Error('Top crop guide is covered'); return {X:x,Y:y}})()"#).await?;
            touch(&b, DispatchTouchEventType::TouchStart, vec![(p.x, p.y)]).await?;
            touch(&b, DispatchTouchEventType::TouchMove, vec![(p.x, p.y + 120.0)]).await?;
            let during: During = b.eval("({dragging:Alpine.$data(document.querySelector('.scanner-shell')).dragging,top:Alpine.$data(document.querySelector('.scanner-shell')).lines.top})").await?;
            touch(&b, DispatchTouchEventType::TouchEnd, Vec::new()).await?;
            // A local unintended refresh finishes well within this observation window.
            tokio::time::sleep(Duration::from_millis(500)).await;
            let after: After = b.eval("({preview:Alpine.$data(document.querySelector('.scanner-shell')).previewURL,top:Alpine.$data(document.querySelector('.scanner-shell')).lines.top,requests:window.cropRefreshRequests,target:window.cropTouchTarget})").await?;
            Ok((during, after))
        }
        .await;
        let (during, after) = result.unwrap_or_else(|e| panic!("{e}"));
        if after.target.as_deref() != Some("Top crop guide") || during.dragging.as_deref() != Some("top") || during.top <= 10.0 {
            panic!("fixture did not perform an actual crop adjustment: during={during:?} after={after:?}");
        }
        assert!(
            !(after.requests != 0 || after.preview.as_deref().unwrap_or("").is_empty() || after.top != during.top),
            "crop adjustment refreshed the scanner or lost the selected photo: during={during:?} after={after:?}"
        );
    });
}

#[test]
#[ignore = "needs Chromium"]
fn mobile_failed_scan_navigation_remains_recoverable() {
    #[derive(Deserialize, Debug)]
    #[serde(rename_all = "PascalCase")]
    struct State {
        header: bool,
        nav: bool,
        old_page: bool,
        alert: bool,
    }
    for failure in ["offline", "http-500"] {
        run_test(40, async {
            let Some(b) = hardening_page("/?filled=1").await else { return };
            if failure == "offline" {
                set_offline(&b, true).await.unwrap_or_else(|e| panic!("{failure}: {e}"));
            } else {
                b.run("document.cookie='ui-fixture-navigation-fail=1; path=/'").await.unwrap_or_else(|e| panic!("{failure}: {e}"));
            }
            let state: State = async {
                b.run("window.scanNavigationFailed=false; for(const event of ['htmx:sendError','htmx:responseError']) document.body.addEventListener(event,()=>window.scanNavigationFailed=true,{once:true})").await?;
                b.click(r#".app-bottom-nav [hx-get="/centering"]"#).await?;
                b.poll_for("window.scanNavigationFailed", Duration::from_secs(3)).await?;
                b.poll_for("[...document.querySelectorAll('[role=alert]')].some(e=>e.getClientRects().length&&e.textContent.trim())", S2).await?;
                b.eval("(() => {const visible=e=>e&&e.getClientRects().length>0&&getComputedStyle(e).visibility!=='hidden';return {Header:visible(document.querySelector('.app-header')),Nav:visible(document.querySelector('.app-bottom-nav')),OldPage:!!document.querySelector('#main-content .app-page')&&!document.querySelector('.scanner-shell'),Alert:[...document.querySelectorAll('[role=alert]')].some(e=>visible(e)&&e.textContent.trim())}})()").await
            }
            .await
            .unwrap_or_else(|e: String| panic!("{failure}: {e}"));
            assert!(state.header && state.nav && state.old_page && state.alert, "{failure}: failed Scan request removed navigation or omitted error feedback: {state:?}");
            let retry = if failure == "http-500" { r#"[data-testid="navigation-retry"]"# } else { r#".app-bottom-nav [hx-get="/centering"]"# };
            let r: R = async {
                set_offline(&b, false).await?;
                b.run("document.cookie='ui-fixture-navigation-fail=0; path=/'").await?;
                b.click(retry).await?;
                b.wait_visible(".scanner-controls").await?;
                b.poll_for("new URLSearchParams(location.search).get('view')==='scan'", S2).await
            }
            .await;
            r.unwrap_or_else(|e| panic!("{failure}: Scan did not recover after connection/service returned: {e}"));
        });
    }
}

#[test]
#[ignore = "needs Chromium"]
fn mobile_enlarged_landscape_preview_controls_stay_inside_pane() {
    #[derive(Deserialize, Debug)]
    #[serde(rename_all = "PascalCase")]
    struct Button {
        label: String,
        left: f64,
        right: f64,
        frame_left: f64,
        frame_right: f64,
        width: f64,
        height: f64,
        collisions: Vec<String>,
    }
    run_test(25, async {
        let Some(b) = scanner_page().await else { return };
        let buttons: Vec<Button> = async {
            b.viewport(568, 320).await?;
            b.run("document.documentElement.style.setProperty('font-size','32px','important'); Alpine.$data(document.querySelector('.scanner-shell')).previewURL='/static/img/logo-128.webp'").await?;
            b.poll("document.querySelector('.scanner-preview-actions button').getClientRects().length>0").await?;
            b.eval(r#"(() => {const frame=document.querySelector('.scanner-frame').getBoundingClientRect();const notes=[...document.querySelectorAll('.scanner-frame [data-testid="scanner-privacy-note"],.scanner-frame [x-text="metrics.lr"],.scanner-frame [x-text="metrics.tb"]')].filter(e=>e.getClientRects().length);return [...document.querySelectorAll('.scanner-frame button')].filter(e=>e.getClientRects().length&&e.getAttribute('role')!=='slider').map(e=>{const box=e.getBoundingClientRect();const collisions=notes.filter(e=>{const note=e.getBoundingClientRect();return Math.min(box.right,note.right)>Math.max(box.left,note.left)&&Math.min(box.bottom,note.bottom)>Math.max(box.top,note.top)}).map(e=>e.textContent.trim());return {Label:e.textContent.trim(),Left:box.left,Right:box.right,FrameLeft:frame.left,FrameRight:frame.right,Width:box.width,Height:box.height,Collisions:collisions}})})()"#).await
        }
        .await
        .unwrap_or_else(|e: String| panic!("{e}"));
        assert_eq!(buttons.len(), 2, "expected both photo-preview controls, got{buttons:?}");
        let mut errors = Vec::new();
        for button in &buttons {
            if button.left < button.frame_left - 1.0 || button.right > button.frame_right + 1.0 || button.width < 44.0 || button.height < 44.0 {
                errors.push(format!("preview control is clipped or lacks44px touch size at200% base text: {button:?}"));
            }
            if !button.collisions.is_empty() {
                errors.push(format!("preview button text overlaps informational overlays: {button:?}"));
            }
        }
        if let Ok(dir) = std::env::var("RCARD_MOBILE_SCREENSHOT_DIR")
            && !dir.is_empty()
        {
            let shot = b.screenshot().await.unwrap();
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(std::path::Path::new(&dir).join("scanner-landscape-text200.png"), shot).unwrap();
        }
        assert!(errors.is_empty(), "{}", errors.join("\n"));
    });
}

#[test]
#[ignore = "needs Chromium"]
fn mobile_editor_refreshes_metadata_between_opens() {
    #[derive(Deserialize, Debug)]
    #[serde(rename_all = "PascalCase")]
    struct State {
        name: bool,
        focus: bool,
        selection: bool,
    }
    run_test(40, async {
        let Some(b) = hardening_page("/?filled=1").await else { return };
        let r: R = async {
            b.run("window.editorRuntimeErrors=[]; window.addEventListener('error', e=>window.editorRuntimeErrors.push(e.message))").await?;
            b.run(r#"document.querySelector('#main-content button[aria-label^="Edit "]').click()"#).await?;
            b.poll_for("document.querySelector('#edit-modal').getClientRects().length>0", S2).await?;
            b.run("[...document.querySelectorAll('#edit-modal button')].find(e=>e.textContent.trim()==='Cancel').click()").await?;
            b.poll_for("!document.querySelector('#edit-modal').getClientRects().length", S2).await?;
            b.poll_for(r#"document.activeElement===document.querySelector('#main-content button[aria-label^="Edit "]')"#, S2).await?;
            // Simulate a binder created and a currency changed while the shell persists.
            b.run("document.cookie='ui-fixture-editor=updated; path=/'").await?;
            b.run(r#"document.querySelector('#main-content button[aria-label^="Edit "]').click()"#).await?;
            b.poll_for(r#"document.querySelector('#edit-binder option[value="new"]') && document.querySelector('label[for="edit-custom-price"]').textContent.includes('$')"#, S2).await
        }
        .await;
        if let Err(err) = r {
            let diagnostic: String = b.eval(r#"JSON.stringify({modal:Alpine.$data(document.body).showEditModal, active:document.activeElement?.outerHTML,options:[...document.querySelector('#edit-binder').options].map(o=>({value:o.value,label:o.text})),currency:document.querySelector('label[for="edit-custom-price"]').textContent})"#).await.unwrap_or_default();
            panic!("reopened editor did not fetch current binders and currency: {err}; {diagnostic}");
        }
        let r: R<State> = async {
            b.poll_for("document.activeElement===document.querySelector('#edit-custom-price')", S2).await?;
            b.eval("(() => {const dialog=document.querySelector('#edit-modal'); const label=document.getElementById(dialog.getAttribute('aria-labelledby')); return {Name:!!label?.textContent.trim(),Focus:dialog.contains(document.activeElement),Selection:document.querySelector('#edit-binder').value==='test'}})()").await
        }
        .await;
        let state = match r {
            Ok(s) => s,
            Err(err) => {
                let diagnostic: String = b.eval("JSON.stringify({modalVisible:!!document.querySelector('#edit-modal').getClientRects().length,inputVisible:!!document.querySelector('#edit-custom-price').getClientRects().length,show:Alpine.$data(document.body).showEditModal,errors:window.editorRuntimeErrors,active:document.activeElement?.outerHTML,selection:document.querySelector('#edit-binder').value,model:Alpine.$data(document.body).editBinderId,ready:Alpine.$data(document.body).editReady})").await.unwrap_or_default();
                panic!("editor did not restore its initial focus: {err}; {diagnostic}");
            }
        };
        assert!(state.name && state.focus && state.selection, "refreshed editor lost accessible name, focus, or current binder: {state:?}");
    });
}

#[test]
#[ignore = "needs Chromium"]
fn mobile_editor_metadata_failure_can_retry() {
    run_test(40, async {
        let Some(b) = hardening_page("/?filled=1").await else { return };
        let r: R = async {
            b.run("document.cookie='ui-fixture-editor=fail; path=/'").await?;
            b.run(r#"document.querySelector('#main-content button[aria-label^="Edit "]').click()"#).await?;
            b.poll_for(r#"[...document.querySelectorAll('#edit-modal [role=alert]')].some(e=>e.getClientRects().length&&e.textContent.trim()) && document.querySelector('[data-testid="edit-metadata-retry"]')?.getClientRects().length"#, S2).await
        }
        .await;
        r.unwrap_or_else(|e| panic!("metadata failure did not show an actionable error: {e}"));
        let disabled: bool = b.eval("[...document.querySelectorAll('#edit-modal button[type=submit]')].every(e=>e.disabled)").await.unwrap();
        let mut errors = Vec::new();
        if !disabled {
            errors.push("metadata-dependent edits remain enabled with unknown currency and binders");
        }
        let r: R = async {
            b.run("document.cookie='ui-fixture-editor=updated; path=/'").await?;
            b.click(r#"[data-testid="edit-metadata-retry"]"#).await?;
            b.poll_for(r#"document.querySelector('#edit-binder option[value="new"]') && document.querySelector('label[for="edit-custom-price"]').textContent.includes('$') && [...document.querySelectorAll('#edit-modal button[type=submit]')].every(e=>!e.disabled)"#, S2).await
        }
        .await;
        r.unwrap_or_else(|e| panic!("metadata retry did not restore editable current data: {e}"));
        assert!(errors.is_empty(), "{}", errors.join("\n"));
    });
}

#[test]
#[ignore = "needs Chromium"]
fn mobile_editor_save_refresh_cannot_replace_newer_navigation() {
    run_test(40, async {
        let Some(b) = hardening_page("/?filled=1").await else { return };
        let mut phase = "open editor";
        let r: R = async {
            b.run(r#"document.querySelector('#main-content button[aria-label^="Edit "]').click()"#).await?;
            b.poll_for(r#"document.querySelector('#edit-binder option[value="test"]') && !document.querySelector('#edit-form button[type=submit]').disabled"#, S2).await?;
            b.run("document.cookie='ui-fixture-delay-dashboard=1; path=/'; window.editorRefreshStarted=false; document.body.addEventListener('htmx:beforeRequest',e=>{if(e.detail.requestConfig.path==='/dashboard') window.editorRefreshStarted=true})").await?;
            phase = "click save";
            b.click("#edit-form button[type=submit]").await?;
            phase = "wait refresh request";
            b.poll_for("window.editorRefreshStarted", S2).await?;
            phase = "click navigation";
            b.run(r#"document.querySelector(".app-bottom-nav [hx-get=\"/wantlist\"]").click()"#).await?;
            phase = "wait Grails";
            b.poll_for("document.querySelector('#main-content .page-title')?.textContent.trim()==='Grails'", S2).await?;
            tokio::time::sleep(Duration::from_millis(700)).await;
            Ok(())
        }
        .await;
        r.unwrap_or_else(|e| panic!("{phase}: {e}"));
        let title = b.text("#main-content .page-title").await.unwrap();
        assert_eq!(title, "Grails", "delayed editor refresh replaced the user's newer navigation: {title:?}");
    });
}
