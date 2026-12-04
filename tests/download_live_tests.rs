//! Live tests against Microsoft's software-download service (ignored by
//! default: they need the network, and Microsoft may refuse automated
//! clients).
//!
//! ```text
//! cargo test -p rufix --test download_live_tests -- --ignored --nocapture
//! ```
//!
//! `live_download_starts_then_cancels` only fetches the first few percent of
//! the ISO into a temporary directory and then cancels it.

use rufix::download::{self, Arch, DownloadRequest, Release};
use rufix::writer::WriteProgress;
use std::sync::atomic::{AtomicBool, Ordering};

#[test]
#[ignore]
fn live_language_lists() {
    let session = download::new_session_id().unwrap();
    for (release, arch) in [(Release::Win11, Arch::X64), (Release::Win11, Arch::Arm64), (Release::Win10, Arch::X64)] {
        let skus = download::list_skus(release, arch, &session).unwrap();
        assert!(skus.len() > 20, "{release:?} {arch:?}: {} languages", skus.len());
        download::find_sku(&skus, None).unwrap();
    }
}

#[test]
#[ignore]
fn live_download_starts_then_cancels() {
    let dir = std::env::temp_dir().join(format!("rufix-live-dl-{}", std::process::id()));
    let request = DownloadRequest {
        release: Release::Win11,
        arch: Arch::X64,
        language: None,
        out_dir: dir.clone(),
        url: std::env::var("RUFIX_TEST_ISO_URL").ok(),
    };
    let cancel = AtomicBool::new(false);
    let result = download::download_windows(&request, Some(&cancel), &mut |event| {
        if let WriteProgress::Progress { fraction, detail } = event {
            eprintln!("{detail}");
            if fraction > 0.01 {
                cancel.store(true, Ordering::Relaxed);
            }
        }
    });
    let message = format!("{:#}", result.unwrap_err());
    let _ = std::fs::remove_dir_all(&dir);
    // Either we got far enough to cancel, or Microsoft refused with the
    // actionable browser fallback message.
    assert!(
        message.contains("cancelled") || message.contains("in a web browser"),
        "{message}"
    );
}
