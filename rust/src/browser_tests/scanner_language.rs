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

//! Port of cmd/ui_scan_test/scanner_language_test.go.
use super::*;

#[test]
#[ignore = "needs Chromium"]
fn scanner_missing_language_keeps_selection_and_saved_crop() {
    run_test(25, async {
        let Some(b) = scanner_page().await else { return };
        b.run(
            r#"(() => {
			const state = Alpine.$data(document.querySelector('.scanner-shell'));
			state.game = 'pokemon'; state.lang = 'deu';
			window.scanRequests = 0;
			window.fetch = async () => {
				window.scanRequests++;
				return new Response('No cards are available for the selected TCG and language', {status: 422});
			};
			state.submitPreparedBlob(new Blob(['image'], {type: 'image/jpeg'}), 'crop.jpg');
		})()"#,
        )
        .await
        .unwrap();
        b.poll(
            r#"(() => {
			const state = Alpine.$data(document.querySelector('.scanner-shell'));
			const alert = document.querySelector('[x-text="scanError"]');
			const serverScan = document.querySelector('[data-testid="scanner-server-scan"]');
			return !state.scanning && state.lang === 'deu' && !!state.lastScanBlob &&
				window.scanRequests === 1 && alert.getBoundingClientRect().height > 0 &&
				alert.textContent.includes('sync this language') && !!serverScan &&
				serverScan.getBoundingClientRect().height > 0 && !serverScan.disabled;
		})()"#,
        )
        .await
        .unwrap();
    });
}
