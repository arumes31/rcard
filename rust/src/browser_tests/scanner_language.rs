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
