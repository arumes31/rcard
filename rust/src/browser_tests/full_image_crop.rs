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

//! Port of cmd/ui_scan_test/full_image_crop_test.go.
use super::*;
use chromiumoxide::cdp::browser_protocol::network::{EventResponseReceived, GetResponseBodyParams, RequestId};
use sha2::{Digest, Sha256};
use std::sync::Mutex;
use std::sync::atomic::{AtomicI32, Ordering};

/// The fixture photo; Chrome rejects upload paths with `..` segments.
fn logo() -> PathBuf {
    std::fs::canonicalize(repo("static/img/logo.png")).expect("logo.png")
}

const FILE_INPUT: &str = r#"#main-content .scanner-shell input[type="file"]"#;

/// includeFullImageWithGuides: moves every crop guide to the image edge by keyboard.
pub(super) async fn include_full_image_with_guides(b: &B) -> R {
    for (label, key, target) in [("Left crop guide", "ArrowLeft", 0), ("Right crop guide", "ArrowRight", 100), ("Top crop guide", "ArrowUp", 0), ("Bottom crop guide", "ArrowDown", 100)] {
        let sel = format!(r#"[role="slider"][aria-label="{label}"]"#);
        b.wait_ready(&sel).await.map_err(|e| format!("reading {label}: {e}"))?;
        let current: Option<String> = b.eval(&format!("document.querySelector({}).getAttribute('aria-valuenow')", js(&sel))).await.map_err(|e| format!("reading {label}: {e}"))?;
        let value: i64 = match current.as_deref().map(str::parse) {
            Some(Ok(v)) if (0..=100).contains(&v) => v,
            _ => return Err(format!("{label} has invalid slider position {:?}", current.unwrap_or_default())),
        };
        b.focus(&sel).await?;
        for _ in 0..(value - target).abs() {
            b.key(key).await?;
        }
        b.poll_for(&format!("document.querySelector({}).getAttribute('aria-valuenow')==={}", js(&sel), js(&target.to_string())), Duration::from_secs(2))
            .await
            .map_err(|e| format!("adjusting {label} through its keyboard control: {e}"))?;
    }
    Ok(())
}

#[test]
#[ignore = "needs Chromium"]
fn full_image_crop_uses_guide_controls() {
    run_test(25, async {
        let Some(b) = scanner_page().await else { return };
        b.set_upload_files(FILE_INPUT, &[logo()]).await.unwrap();
        b.poll("Boolean(Alpine.$data(document.querySelector('.scanner-shell')).previewURL)").await.unwrap();
        include_full_image_with_guides(&b).await.unwrap();
        b.poll("(() => {const state=Alpine.$data(document.querySelector('.scanner-shell'));return state.lines.left===0&&state.lines.top===0&&state.lines.right===100&&state.lines.bottom===100&&Boolean(state.previewURL)&&!state.scanning})()").await.unwrap();
    });
}

#[derive(serde::Deserialize, Debug, Default)]
struct ScanResult {
    #[serde(default)]
    error: String,
}

/// The scanFixture flow of the ui_scan tool (full image, pokemon/eng), up to the result.
async fn scan_fixture(b: &B, fixture: &std::path::Path) -> R<ScanResult> {
    b.wait_visible(r#"button[hx-get="/centering"]"#).await?;
    b.run(r#"localStorage.setItem('pokget_scan_lang', "eng")"#).await?;
    b.run(r#"localStorage.setItem('pokget_scan_game', "pokemon")"#).await?;
    b.poll_for("Boolean(window.htmx)", Duration::from_secs(10)).await?;
    b.run("window.htmx.ajax('GET', '/centering', {target: '#main-content', swap: 'innerHTML'})").await?;
    b.wait_ready(FILE_INPUT).await.map_err(|e| format!("waiting for the scanner upload input: {e}"))?;
    b.set_upload_files(FILE_INPUT, &[fixture.to_path_buf()]).await?;
    b.poll_for(
        r#"(() => {
				const root = document.querySelector('#main-content .scanner-shell');
				if (!root || !window.Alpine) return false;
				const state = Alpine.$data(root);
				const image = root.querySelector('.scanner-frame img');
				return Boolean(state.previewURL) && !state.scanning && image?.complete && image.naturalWidth > 0;
			})()"#,
        Duration::from_secs(15),
    )
    .await?;
    include_full_image_with_guides(b).await?;
    b.wait_visible(r#"[data-testid="scan-selected-crop"]"#).await?;
    b.poll_for(r#"(() => { const button = document.querySelector('[data-testid="scan-selected-crop"]'); return Boolean(button) && !button.disabled && button.closest('[inert]') === null; })()"#, Duration::from_secs(5)).await?;
    b.run(r#"document.querySelector('[data-testid="scan-selected-crop"]').click()"#).await?;
    b.poll_for(
        "(() => { const root = document.querySelector('#main-content .scanner-shell'); if (!root || !window.Alpine) return false; const state = Alpine.$data(root); return state.scanning || Boolean(state.scanError) || Boolean(state.detectedCard); })()",
        Duration::from_secs(5),
    )
    .await?;
    b.poll_for(
        r#"(() => {
                const root = document.querySelector('#main-content .scanner-shell');
                if (!root || !window.Alpine) return false;
                const state = Alpine.$data(root);
				if (state.scanError) return true;
				const panel = root.querySelector('[x-show="detectedCard"]');
				if (state.detectedCard === '' || !panel) return false;
				const bounds = panel.getBoundingClientRect();
				const style = getComputedStyle(panel);
				return style.display !== 'none' && style.visibility !== 'hidden' && bounds.width > 0 && bounds.height > 0;
            })()"#,
        Duration::from_secs(15),
    )
    .await?;
    b.eval("(() => { const root = document.querySelector('#main-content .scanner-shell'); return {error: String(Alpine.$data(root).scanError || '')}; })()").await
}

#[test]
#[ignore = "needs Chromium"]
fn scan_fixture_uses_existing_app_shell() {
    run_test(30, async {
        let Some(b) = browser().await else { return };
        let shell_requests = Arc::new(AtomicI32::new(0));
        let scan_requests = Arc::new(AtomicI32::new(0));
        let received = Arc::new(Mutex::new(String::new()));
        let (sh, sc, rc) = (shell_requests.clone(), scan_requests.clone(), received.clone());
        let server = serve_handler(handler(move |req: Request| {
            let (sh, sc, rc) = (sh.clone(), sc.clone(), rc.clone());
            async move {
                if req.uri().path() == "/" {
                    sh.fetch_add(1, Ordering::SeqCst);
                }
                if req.uri().path() == "/api/scan" {
                    sc.fetch_add(1, Ordering::SeqCst);
                    let ct = req.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
                    let boundary = match multer::parse_boundary(&ct) {
                        Ok(bd) => bd,
                        Err(e) => return crate::web::http_error(StatusCode::BAD_REQUEST, &e.to_string()),
                    };
                    let mut form = multer::Multipart::new(req.into_body().into_data_stream(), boundary);
                    while let Ok(Some(field)) = form.next_field().await {
                        if field.name() == Some("card_image") {
                            let upload = field.bytes().await.unwrap_or_default();
                            *rc.lock().unwrap() = hex::encode(Sha256::digest(&upload));
                            return crate::web::http_error(StatusCode::BAD_REQUEST, "Synthetic stop after upload");
                        }
                    }
                    return crate::web::http_error(StatusCode::BAD_REQUEST, "http: no such file");
                }
                shell_handle(req).await
            }
        }))
        .await;
        // newScanArtifactCapture: remember the /api/scan response ID.
        let response_id: Arc<Mutex<Option<RequestId>>> = Arc::default();
        let mut events = b.page.event_listener::<EventResponseReceived>().await.unwrap();
        let rid = response_id.clone();
        tokio::spawn(async move {
            while let Some(ev) = events.next().await {
                if url::Url::parse(&ev.response.url).is_ok_and(|u| u.path() == "/api/scan") {
                    *rid.lock().unwrap() = Some(ev.request_id.clone());
                }
            }
        });
        b.viewport(390, 844).await.unwrap();
        b.navigate(&format!("{}/", server.url)).await.unwrap();
        b.wait_visible("#main-content .app-page").await.unwrap();
        let result = scan_fixture(&b, &logo()).await.unwrap();
        assert!(!result.error.is_empty() && scan_requests.load(Ordering::SeqCst) == 1, "expected the synthetic stop after one uploaded request; requests={}, result={result:?}", scan_requests.load(Ordering::SeqCst));
        let mut failures = Vec::new();
        if shell_requests.load(Ordering::SeqCst) != 1 {
            failures.push(format!("scanner flow reloaded the established app shell: {} total shell requests, want1", shell_requests.load(Ordering::SeqCst)));
        }
        // capture.save: the exact submitted Blob and the actual response body.
        let data_url: String = b
            .eval("(() => {const blob=Alpine.$data(document.querySelector('.scanner-shell')).lastScanBlob;if(!blob)throw new Error('No submitted scan Blob');return new Promise((resolve,reject)=>{const reader=new FileReader();reader.onload=()=>resolve(reader.result);reader.onerror=()=>reject(reader.error);reader.readAsDataURL(blob)})})()")
            .await
            .unwrap();
        use base64::Engine;
        let upload = base64::engine::general_purpose::STANDARD.decode(data_url.split_once(',').expect("submitted Blob is not a data URL").1).unwrap();
        if hex::encode(Sha256::digest(&upload)) != *received.lock().unwrap() {
            failures.push("saved crop differs from the actual received upload".into());
        }
        let id = response_id.lock().unwrap().clone().expect("no actual /api/scan response was observed");
        let body = b.exec(GetResponseBodyParams::new(id)).await.unwrap().body;
        if body != "Synthetic stop after upload\n" {
            failures.push(format!("captured response body = {body:?}"));
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    });
}

#[test]
#[ignore = "needs Chromium"]
fn scanner_preview_renders_with_production_security_policy() {
    run_test(20, async {
        let Some(b) = browser().await else { return };
        let server = serve(router_of(shell()).layer(axum::middleware::from_fn(|req, next: axum::middleware::Next| async move {
            let mut res = next.run(req).await;
            crate::web::apply_security_headers(&mut res, false);
            res
        }))).await;
        let fixture = logo();
        b.viewport(390, 844).await.unwrap();
        let step1 = async {
            b.navigate(&format!("{}/?view=scan", server.url)).await?;
            b.wait_ready(FILE_INPUT).await?;
            b.set_upload_files(FILE_INPUT, std::slice::from_ref(&fixture)).await?;
            b.poll("Boolean(Alpine.$data(document.querySelector('.scanner-shell')).previewURL)").await?;
            b.poll_for("(() => {const image=document.querySelector('.scanner-frame img');return image.complete && image.naturalWidth>0 && image.getBoundingClientRect().height>0})()", Duration::from_secs(2)).await
        };
        step1.await.unwrap_or_else(|e| panic!("uploaded photo must decode and render under the production CSP: {e}"));
        let step2 = async {
            b.run("window.createImageBitmap=undefined; Alpine.$data(document.querySelector('.scanner-shell')).clearPreview()").await?;
            b.set_upload_files(FILE_INPUT, std::slice::from_ref(&fixture)).await?;
            b.poll_for("(() => {const state=Alpine.$data(document.querySelector('.scanner-shell'));const image=document.querySelector('.scanner-frame img');return state.previewURL.startsWith('data:image/jpeg;base64,')&&image.complete&&image.naturalWidth>0})()", Duration::from_secs(3)).await
        };
        step2.await.unwrap_or_else(|e| panic!("Image decoding fallback must also respect the unchanged production CSP: {e}"));
    });
}
