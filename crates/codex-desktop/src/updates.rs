//! Automatic updates for the desktop apps (macOS, Windows, Linux AppImage).
//!
//! On start-up, a release build checks the update feed (`plugins.updater.endpoints` in
//! tauri.conf.json, by default the newest GitHub release's `latest.json`). If a newer version
//! exists it asks once; on yes it downloads it, checks its signature against the public key
//! baked into this build, installs it and restarts. Settings → "Check for updates" runs the
//! same check on demand.
//!
//! Builds without an updater public key (`plugins.updater.pubkey`, injected by the release
//! workflow from the TAURI_UPDATER_PUBKEY variable) simply have no updater.

use tauri::{AppHandle, Runtime};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use tauri_plugin_updater::UpdaterExt;

fn configured<R: Runtime>(app: &AppHandle<R>) -> bool {
    app.config()
        .plugins
        .0
        .get("updater")
        .and_then(|u| u.get("pubkey"))
        .and_then(|p| p.as_str())
        .is_some_and(|p| !p.trim().is_empty())
}

pub fn init(app: &mut tauri::App) -> tauri::Result<()> {
    let handle = app.handle().clone();
    handle.plugin(tauri_plugin_dialog::init())?;
    if !configured(&handle) {
        return Ok(());
    }
    handle.plugin(tauri_plugin_updater::Builder::new().build())?;
    // Development builds don't nag; release builds check shortly after start-up.
    if !cfg!(debug_assertions) {
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            if let Err(e) = check(&handle).await {
                eprintln!("update check failed: {e}");
            }
        });
    }
    Ok(())
}

/// Look for an update and, if there is one, offer to install it. Returns a short message
/// for Settings ("latest version", "available", or why it couldn't check).
pub async fn check<R: Runtime>(app: &AppHandle<R>) -> Result<String, String> {
    let current = app.package_info().version.to_string();
    if !configured(app) {
        return Ok(format!("Automatic updates aren't set up for this build (Codex {current})."));
    }
    let update = app.updater().map_err(|e| e.to_string())?.check().await.map_err(|e| format!("Couldn't check for updates: {e}"))?;
    let Some(update) = update else {
        return Ok(format!("Codex {current} is the latest version."));
    };
    let notes = update.body.clone().filter(|b| !b.trim().is_empty()).map(|b| format!("\n\n{}", b.trim())).unwrap_or_default();
    let msg = format!("Codex {} is available. You have {}.{notes}\n\nInstall it now? Codex will restart.", update.version, update.current_version);
    let version = update.version.clone();
    let handle = app.clone();
    app.dialog()
        .message(msg)
        .title("Update available")
        .kind(MessageDialogKind::Info)
        .buttons(MessageDialogButtons::OkCancelCustom("Install and restart".into(), "Later".into()))
        .show(move |install| {
            if !install {
                return;
            }
            tauri::async_runtime::spawn(async move {
                match update.download_and_install(|_, _| {}, || {}).await {
                    Ok(()) => handle.restart(),
                    Err(e) => {
                        handle
                            .dialog()
                            .message(format!("The update couldn't be installed: {e}"))
                            .title("Update failed")
                            .kind(MessageDialogKind::Error)
                            .show(|_| {});
                    }
                }
            });
        });
    Ok(format!("Codex {version} is available."))
}
