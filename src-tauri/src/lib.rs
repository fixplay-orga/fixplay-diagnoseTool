mod commands;
mod logging;
mod settings;
mod state;

use state::AppState;
use tauri::{Emitter, Manager};

pub fn run() {
    logging::init();

    tauri::Builder::default()
        .manage(AppState::default())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            let cache_path    = app.path().app_data_dir()?.join("error_codes.json");
            // Tauri preserves the `resources/` subdir from tauri.conf.json
            // `bundle.resources`, so the bundled PS5 DB lives at
            // `<resource_dir>/resources/error_codes.json`.
            let resource_path = app.path().resource_dir().ok()
                                   .map(|r| r.join("resources").join("error_codes.json"));
            let state         = app.state::<AppState>();

            // Step 1: try user cache
            let cache_ok = match fixplay_uart::ErrorDb::from_cache(&cache_path) {
                Ok(db) => {
                    let count = db.len();
                    *state.error_db.lock().unwrap() = Some(db);
                    tracing::info!("error DB loaded from cache ({} codes)", count);
                    let _ = app.handle().emit("uart://db-status",
                        crate::commands::uart::DbStatusPayload {
                            loaded: true, count: Some(count), source: "cache".into(),
                        });
                    true
                }
                Err(e) => { tracing::warn!("error DB cache miss: {}", e); false }
            };

            // Step 2: try bundled resource (only if no user cache)
            if !cache_ok {
                if let Some(ref rpath) = resource_path {
                    if let Ok(db) = fixplay_uart::ErrorDb::from_cache(rpath) {
                        let count = db.len();
                        if count > 0 {
                            *state.error_db.lock().unwrap() = Some(db);
                            tracing::info!("error DB loaded from bundled resource ({} codes)", count);
                            let _ = std::fs::copy(rpath, &cache_path);
                            let _ = app.handle().emit("uart://db-status",
                                crate::commands::uart::DbStatusPayload {
                                    loaded: true, count: Some(count), source: "bundled".into(),
                                });
                        }
                    }
                }

                // Step 3: spawn background fetch
                let error_db   = std::sync::Arc::clone(&state.error_db);
                let app_handle = app.handle().clone();
                std::thread::spawn(move || {
                    match fixplay_uart::ErrorDb::fetch_and_cache(&cache_path) {
                        Ok(db) => {
                            let count = db.len();
                            *error_db.lock().unwrap() = Some(db);
                            tracing::info!("error DB fetched in background ({} codes)", count);
                            let _ = app_handle.emit("uart://db-status",
                                crate::commands::uart::DbStatusPayload {
                                    loaded: true, count: Some(count), source: "fetched".into(),
                                });
                        }
                        Err(e) => {
                            tracing::warn!("background DB fetch failed: {}", e);
                            let guard  = error_db.lock().unwrap();
                            let loaded = guard.is_some();
                            let count  = guard.as_ref().map(|db| db.len());
                            let _ = app_handle.emit("uart://db-status",
                                crate::commands::uart::DbStatusPayload {
                                    loaded, count, source: "failed".into(),
                                });
                        }
                    }
                });
            }

            // Xbox error-code DB (I2C path) — same 3-step lifecycle as the PS5
            // DB: user cache → bundled resource → background fetch.
            let xbox_cache_path    = app.path().app_data_dir()?.join("xbox_error_codes.json");
            let xbox_resource_path = crate::commands::i2c::xbox_db_resource_path(app.handle());
            let xbox_cache_ok = match fixplay_i2c::XboxErrorDb::from_cache(&xbox_cache_path) {
                Ok(db) => {
                    let count = db.len();
                    *state.xbox_error_db.lock().unwrap() = Some(db);
                    tracing::info!("Xbox error DB loaded from cache ({} codes)", count);
                    let _ = app.handle().emit("i2c://db-status",
                        crate::commands::i2c::I2cDbStatusPayload {
                            loaded: true, count: Some(count), source: "cache".into(),
                        });
                    true
                }
                Err(e) => { tracing::warn!("Xbox error DB cache miss: {}", e); false }
            };
            if !xbox_cache_ok {
                if let Some(ref rpath) = xbox_resource_path {
                    if let Ok(db) = fixplay_i2c::XboxErrorDb::from_cache(rpath) {
                        let count = db.len();
                        if count > 0 {
                            *state.xbox_error_db.lock().unwrap() = Some(db);
                            tracing::info!("Xbox error DB loaded from bundled resource ({} codes)", count);
                            let _ = std::fs::copy(rpath, &xbox_cache_path);
                            let _ = app.handle().emit("i2c://db-status",
                                crate::commands::i2c::I2cDbStatusPayload {
                                    loaded: true, count: Some(count), source: "bundled".into(),
                                });
                        }
                    }
                }
                let xbox_db   = std::sync::Arc::clone(&state.xbox_error_db);
                let app_handle = app.handle().clone();
                std::thread::spawn(move || {
                    match fixplay_i2c::XboxErrorDb::fetch_and_cache(&xbox_cache_path) {
                        Ok(db) => {
                            let count = db.len();
                            *xbox_db.lock().unwrap() = Some(db);
                            tracing::info!("Xbox error DB fetched in background ({} codes)", count);
                            let _ = app_handle.emit("i2c://db-status",
                                crate::commands::i2c::I2cDbStatusPayload {
                                    loaded: true, count: Some(count), source: "fetched".into(),
                                });
                        }
                        Err(e) => {
                            tracing::warn!("background Xbox DB fetch failed: {}", e);
                            let guard  = xbox_db.lock().unwrap();
                            let loaded = guard.is_some();
                            let count  = guard.as_ref().map(|db| db.len());
                            let _ = app_handle.emit("i2c://db-status",
                                crate::commands::i2c::I2cDbStatusPayload {
                                    loaded, count, source: "failed".into(),
                                });
                        }
                    }
                });
            }

            // Xbox POST error DB (PicoDurangoPOST path) — cache → bundled
            // snapshot → background fetch. Unlike the other DBs the fetch runs
            // on every start, so a stale cache is refreshed even when it loaded
            // successfully. A failed fetch keeps the loaded DB and never
            // touches the cache (the loader installs only hash-verified files
            // via atomic rename).
            let xbox_meta_cache_dir = app.path().app_data_dir()?.join("xbox-meta");
            let xbox_meta_resource  = crate::commands::xbox::xbox_meta_resource_dir(app.handle());

            // Step 1: user cache.
            let xbox_meta_from_cache = match fixplay_xbox_post::XboxPostDb::from_dir(&xbox_meta_cache_dir) {
                Ok(db) => {
                    let count   = db.len();
                    let updated = db.updated().map(str::to_string);
                    *state.xbox_db.lock().unwrap() = Some(db);
                    tracing::info!("Xbox POST DB loaded from cache ({} codes)", count);
                    let _ = app.handle().emit("xbox://db-status",
                        crate::commands::xbox::XboxDbStatusPayload {
                            loaded: true, count: Some(count), source: "cache".into(), updated,
                        });
                    true
                }
                Err(e) => { tracing::warn!("Xbox POST DB cache miss: {}", e); false }
            };

            // Step 2: bundled snapshot (only if the cache is unusable). Seed the
            // cache with its four files so the next start survives an offline
            // fetch.
            if !xbox_meta_from_cache {
                if let Some(ref resource_dir) = xbox_meta_resource {
                    match fixplay_xbox_post::XboxPostDb::from_dir(resource_dir) {
                        Ok(db) => {
                            let count   = db.len();
                            let updated = db.updated().map(str::to_string);
                            *state.xbox_db.lock().unwrap() = Some(db);
                            tracing::info!("Xbox POST DB loaded from bundled resource ({} codes)", count);
                            if let Err(e) = std::fs::create_dir_all(&xbox_meta_cache_dir) {
                                tracing::warn!("could not create Xbox POST cache dir: {}", e);
                            }
                            for name in ["meta.json", "postcodes.csv", "errormasks.csv", "oserrors.csv"] {
                                if let Err(e) = std::fs::copy(
                                    resource_dir.join(name),
                                    xbox_meta_cache_dir.join(name),
                                ) {
                                    tracing::warn!("could not seed Xbox POST cache file {}: {}", name, e);
                                }
                            }
                            let _ = app.handle().emit("xbox://db-status",
                                crate::commands::xbox::XboxDbStatusPayload {
                                    loaded: true, count: Some(count), source: "bundled".into(), updated,
                                });
                        }
                        Err(e) => tracing::warn!("bundled Xbox POST DB unreadable: {}", e),
                    }
                }
            }

            // Step 3: always refresh from upstream in the background.
            {
                let xbox_post_db = std::sync::Arc::clone(&state.xbox_db);
                let app_handle   = app.handle().clone();
                let cache_dir    = xbox_meta_cache_dir.clone();
                std::thread::spawn(move || {
                    match fixplay_xbox_post::XboxPostDb::fetch_and_cache(&cache_dir) {
                        Ok(db) => {
                            let count   = db.len();
                            let updated = db.updated().map(str::to_string);
                            *xbox_post_db.lock().unwrap() = Some(db);
                            tracing::info!("Xbox POST DB fetched in background ({} codes)", count);
                            let _ = app_handle.emit("xbox://db-status",
                                crate::commands::xbox::XboxDbStatusPayload {
                                    loaded: true, count: Some(count), source: "fetched".into(), updated,
                                });
                        }
                        Err(e) => {
                            tracing::warn!("background Xbox POST DB fetch failed: {}", e);
                            let guard   = xbox_post_db.lock().unwrap();
                            let loaded  = guard.is_some();
                            let count   = guard.as_ref().map(|db| db.len());
                            let updated = guard.as_ref().and_then(|db| db.updated().map(str::to_string));
                            let _ = app_handle.emit("xbox://db-status",
                                crate::commands::xbox::XboxDbStatusPayload {
                                    loaded, count, source: "failed".into(), updated,
                                });
                        }
                    }
                });
            }

            // ── flashrom binary self-check ──────────────────────────────────
            // The bundled Windows `flashrom.exe` is a 0-byte placeholder that CI
            // replaces at release-build time; in dev or a broken install the
            // binary may be missing/empty/not executable. Warn the UI up front
            // (via `flash://binary-status`) instead of letting the first flash
            // fail with an opaque subprocess error. The app still starts — a
            // later flash attempt surfaces `FlashError::NotFound`.
            {
                #[derive(serde::Serialize, Clone)]
                struct BinaryStatus {
                    ok:     bool,
                    reason: Option<String>,
                    path:   String,
                }
                let resource_dir = app.path().resource_dir().ok();
                let settings     = crate::settings::load_settings_or_default(app.handle());
                let binary_path  = resource_dir
                    .as_ref()
                    .map(|r| crate::settings::resolve_flashrom_path(&settings, r))
                    .unwrap_or_default();

                let (ok, reason) = check_flashrom_binary(&binary_path);
                if !ok {
                    tracing::error!(
                        "flashrom binary self-check failed: {:?} ({})",
                        binary_path,
                        reason.as_deref().unwrap_or("?")
                    );
                }
                let _ = app.handle().emit(
                    "flash://binary-status",
                    BinaryStatus {
                        ok,
                        reason,
                        path: binary_path.to_string_lossy().to_string(),
                    },
                );
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::app::get_update_channel,
            commands::app::app_version,
            commands::flash::open_path,
            commands::flash::save_text_file,
            commands::flash::flash_list_programmers,
            commands::flash::flash_get_binary_status,
            commands::flash::flash_read,
            commands::flash::flash_read_id,
            commands::flash::flash_write,
            commands::flash::archive_list_dumps,
            commands::flash::archive_delete_dump,
            commands::flash::flash_validate_file,
            commands::flash::flash_free_disk_space,
            commands::uart::uart_list_ports,
            commands::uart::uart_connect,
            commands::uart::uart_disconnect,
            commands::uart::uart_send_errlog,
            commands::uart::uart_send_version,
            commands::uart::uart_send_raw,
            commands::uart::uart_clear_errlog,
            commands::uart::uart_set_auto_poll,
            commands::uart::uart_set_auto_reconnect,
            commands::uart::uart_update_error_db,
            commands::uart::uart_get_db_info,
            commands::uart::uart_search_error_db,
            commands::uart::uart_poll,
            commands::uart::uart_loopback_test,
            commands::xbox::xbox_list_ports,
            commands::xbox::xbox_connect,
            commands::xbox::xbox_disconnect,
            commands::xbox::xbox_poll,
            commands::xbox::xbox_set_console_model,
            commands::xbox::xbox_send_firmware_option,
            commands::xbox::xbox_update_db,
            commands::xbox::xbox_get_db_info,
            commands::xbox::xbox_search_db,
            commands::i2c::i2c_list_ports,
            commands::i2c::i2c_connect,
            commands::i2c::i2c_disconnect,
            commands::i2c::i2c_scan,
            commands::i2c::i2c_read,
            commands::i2c::i2c_write,
            commands::i2c::i2c_read_eeprom,
            commands::i2c::i2c_errlog,
            commands::i2c::i2c_info,
            commands::i2c::i2c_poll,
            commands::i2c::i2c_update_xbox_db,
            commands::i2c::i2c_get_db_info,
            commands::i2c::i2c_search_xbox_db,
            commands::settings::settings_get,
            commands::settings::settings_save,
            commands::settings::app_data_dir_path,
            commands::hid::hid_list_devices,
            commands::hid::hid_connect,
            commands::hid::hid_disconnect,
            commands::hid::hid_send_feature_report,
            commands::hid::hid_receive_feature_report,
            commands::hid::hid_send_output_report,
            commands::hid::hid_poll,
            commands::hid::hid_diagnostics,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

/// Verify the flashrom binary is usable: present, non-empty, and (on Unix)
/// executable. Returns `(false, Some(reason))` when a check fails so the setup
/// block can emit a `flash://binary-status` warning to the UI.
pub fn check_flashrom_binary(path: &std::path::Path) -> (bool, Option<String>) {
    if path.as_os_str().is_empty() {
        return (false, Some("flashrom path is empty".into()));
    }
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(_) => return (false, Some("flashrom binary not found".into())),
    };
    if !meta.is_file() {
        return (false, Some("flashrom path is not a file".into()));
    }
    if meta.len() == 0 {
        return (false, Some("flashrom binary is empty (0 bytes)".into()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        const EXEC_BITS: u32 = 0o111;
        if meta.permissions().mode() & EXEC_BITS == 0 {
            return (false, Some("flashrom binary is not executable".into()));
        }
    }
    // A shipped dev-placeholder stub looks healthy (non-empty, executable) but
    // fails every flash operation at spawn with an opaque error.
    if fixplay_flashrom::is_placeholder_binary(path) {
        return (false, Some("flashrom binary is the dev placeholder stub".into()));
    }
    // Prove runnability by executing `--version`: a binary that exists but
    // cannot launch (missing DLLs on Windows, glibc/libusb mismatch from
    // cross-distro bundling) used to pass the file checks above and only
    // surfaced as an opaque error on the first flash operation.
    match std::process::Command::new(path).arg("--version").output() {
        Ok(_) => {}
        Err(e) => return (false, Some(format!("flashrom binary cannot be executed: {e}"))),
    }
    (true, None)
}

#[cfg(test)]
mod flashrom_check_tests {
    use super::*;

    #[cfg(unix)]
    fn write_executable(dir: &std::path::Path, name: &str, content: &[u8]) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let bin = dir.join(name);
        std::fs::write(&bin, content).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        bin
    }

    #[cfg(unix)]
    #[test]
    fn placeholder_stub_fails_the_check() {
        let dir = std::env::temp_dir().join("fp_check_placeholder");
        std::fs::create_dir_all(&dir).unwrap();
        let bin = write_executable(&dir, "flashrom", b"placeholder\n");
        let (ok, reason) = check_flashrom_binary(&bin);
        assert!(!ok);
        assert!(reason.unwrap_or_default().contains("placeholder"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(unix)]
    #[test]
    fn runnable_binary_passes() {
        let dir = std::env::temp_dir().join("fp_check_ok");
        std::fs::create_dir_all(&dir).unwrap();
        // A script that ignores arguments and exits 0 stands in for flashrom
        // accepting `--version`.
        let bin = write_executable(&dir, "flashrom", b"#!/bin/sh\nexit 0\n");
        let (ok, reason) = check_flashrom_binary(&bin);
        assert!(ok, "expected ok, got {reason:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(unix)]
    #[test]
    fn non_launchable_binary_fails_with_reason() {
        let dir = std::env::temp_dir().join("fp_check_unlaunchable");
        std::fs::create_dir_all(&dir).unwrap();
        // Executable bit set but no valid executable format — models a bundled
        // binary that cannot launch (missing DLL / wrong glibc).
        let bin = write_executable(&dir, "flashrom", b"this is not an executable\n");
        let (ok, reason) = check_flashrom_binary(&bin);
        assert!(!ok);
        assert!(reason.is_some());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn missing_binary_fails() {
        let (ok, reason) = check_flashrom_binary(std::path::Path::new("/fp_nonexistent/flashrom"));
        assert!(!ok);
        assert!(reason.is_some());
    }
}
