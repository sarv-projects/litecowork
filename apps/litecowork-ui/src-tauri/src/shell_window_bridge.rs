use std::sync::atomic::{AtomicBool, Ordering};
use tauri::Emitter;

const RENDERER_QUIT_WATCHDOG_SECS: u64 = 5;
static RENDERER_QUIT_IN_PROGRESS: AtomicBool = AtomicBool::new(false);
static RENDERER_QUIT_ACKED: AtomicBool = AtomicBool::new(false);

#[tauri::command]
pub(crate) fn acknowledge_renderer_quit(app: tauri::AppHandle) {
    RENDERER_QUIT_ACKED.store(true, Ordering::Release);
    app.exit(0);
}

#[tauri::command]
pub(crate) fn set_privacy_capture_protection(
    window: tauri::WebviewWindow,
    enabled: bool,
) -> Result<(), String> {
    window
        .set_content_protected(enabled)
        .map_err(|error| format!("Failed to update window capture protection: {error}"))
}

pub(crate) fn begin_watchdog_guarded_quit(app: &tauri::AppHandle) {
    if RENDERER_QUIT_IN_PROGRESS.swap(true, Ordering::AcqRel) {
        return;
    }
    let _ = app.emit("litecowork://quit-requested", ());
    let handle = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(RENDERER_QUIT_WATCHDOG_SECS));
        if !RENDERER_QUIT_ACKED.load(Ordering::Acquire) {
            eprintln!(
                "LiteCowork renderer did not acknowledge quit within {RENDERER_QUIT_WATCHDOG_SECS}s; forcing clean exit."
            );
            handle.exit(0);
        }
    });
}
