use tauri::{AppHandle, Manager};

/// Sync the aggregate unread count to the native OS window badge (macOS Dock / Windows Taskbar).
pub fn sync_unread_badge(app: &AppHandle, total_unread: i64) {
    if let Some(window) = app.get_webview_window("main") {
        let count = if total_unread > 0 {
            Some(total_unread)
        } else {
            None
        };
        let _ = window.set_badge_count(count);
    }
}
