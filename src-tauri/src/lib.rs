mod native_ffmpeg;
mod native_io;
mod native_mcp;
mod native_storage;
mod studio_cache;

use percent_encoding::percent_decode_str;
use std::fs::{self, File};
use std::io::Write;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::Emitter;
use tauri::Manager;
use tauri_plugin_dialog::DialogExt;

#[derive(Clone, serde::Serialize)]
struct AppUpdateProgress {
    stage: String,
    percent: Option<f64>,
    downloaded_bytes: u64,
    total_bytes: Option<u64>,
}

struct LaunchFile(Mutex<Option<String>>);
struct LaunchDeepLink(Mutex<Option<String>>);

fn find_ofts(args: &[String]) -> Option<String> {
    args.iter()
        .skip(1)
        .find(|a| a.to_ascii_lowercase().ends_with(".ofts"))
        .cloned()
}

fn find_deeplink(args: &[String]) -> Option<String> {
    args.iter()
        .skip(1)
        .find(|a| {
            let lower = a.to_ascii_lowercase();
            lower.starts_with("ofts://")
                || lower.starts_with("fishtools://")
                || lower.starts_with("openfishtools://")
        })
        .cloned()
}

#[tauri::command]
fn take_launch_file(state: tauri::State<'_, LaunchFile>) -> Option<String> {
    state.0.lock().ok().and_then(|mut guard| guard.take())
}

#[tauri::command]
fn take_launch_deeplink(state: tauri::State<'_, LaunchDeepLink>) -> Option<String> {
    state.0.lock().ok().and_then(|mut guard| guard.take())
}

#[tauri::command]
fn app_info(app: tauri::AppHandle) -> serde_json::Value {
    serde_json::json!({
        "version": app.package_info().version.to_string(),
        "platform": std::env::consts::OS,
    })
}

#[tauri::command]
fn set_window_title(app: tauri::AppHandle, title: String) -> Result<(), String> {
    #[cfg(desktop)]
    {
        if let Some(win) = app.get_webview_window("main") {
            win.set_title(&title)
                .map_err(|e| format!("Failed setting window title: {}", e))?;
        }
    }
    #[cfg(not(desktop))]
    {
        let _ = (app, title);
    }
    Ok(())
}

#[tauri::command]
async fn prepare_studio(
    app: tauri::AppHandle,
    force: bool,
) -> Result<studio_cache::PrepareResult, String> {
    studio_cache::prepare_studio(app, force).await
}

#[tauri::command]
fn get_cache_info(app: tauri::AppHandle) -> studio_cache::CacheInfo {
    studio_cache::get_cache_info(&app)
}

#[tauri::command]
fn clear_studio_cache(app: tauri::AppHandle) -> Result<(), String> {
    studio_cache::clear_cache(&app)
}

#[tauri::command]
fn get_studio_entry_url() -> &'static str {
    studio_cache::studio_entry_url()
}

#[tauri::command]
fn open_updater_ui(app: tauri::AppHandle) -> Result<(), String> {
    let win = app
        .get_webview_window("main")
        .ok_or_else(|| "Main window not found".to_string())?;
    let url = studio_cache::updater_entry_url()
        .parse()
        .map_err(|e| format!("Invalid updater URL: {}", e))?;
    win.navigate(url)
        .map_err(|e| format!("Failed navigating to updater: {}", e))
}

fn validate_external_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains('\0')
        || trimmed.contains('\r')
        || trimmed.contains('\n')
    {
        return Err("Invalid URL".to_string());
    }
    let lower = trimmed.to_ascii_lowercase();
    if !(lower.starts_with("https://")
        || lower.starts_with("http://")
        || lower.starts_with("mailto:"))
    {
        return Err("Unsupported URL scheme".to_string());
    }
    Ok(trimmed.to_string())
}

#[cfg(windows)]
fn shell_open_windows(target: &str) -> Result<(), String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(
            hwnd: isize,
            lpOperation: *const u16,
            lpFile: *const u16,
            lpParameters: *const u16,
            lpDirectory: *const u16,
            nShowCmd: i32,
        ) -> isize;
    }

    let op: Vec<u16> = OsStr::new("open")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let file: Vec<u16> = OsStr::new(target)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let code = unsafe {
        ShellExecuteW(
            0,
            op.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1, // SW_SHOWNORMAL
        )
    };
    if code > 32 {
        Ok(())
    } else {
        Err(format!("ShellExecuteW failed with code {}", code))
    }
}

#[tauri::command]
fn open_external_url(url: String) -> Result<(), String> {
    let clean = validate_external_url(&url)?;
    #[cfg(windows)]
    {
        return shell_open_windows(&clean);
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(&clean)
            .spawn()
            .map_err(|e| format!("Failed opening URL: {}", e))?;
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    {
        std::process::Command::new("xdg-open")
            .arg(&clean)
            .spawn()
            .map_err(|e| format!("Failed opening URL: {}", e))?;
        return Ok(());
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        let _ = clean;
        Err("Use AndroidNative.openExternalUrl on Android".to_string())
    }
}

fn is_trusted_update_host(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    h == "github.com"
        || h.ends_with(".github.com")
        || h == "githubusercontent.com"
        || h.ends_with(".githubusercontent.com")
}

fn sanitize_update_filename(raw: &str) -> String {
    let clean: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = clean.trim().trim_matches('.').replace("..", "_");
    if trimmed.is_empty() {
        "FishTools-Studio-Update.exe".to_string()
    } else {
        trimmed
    }
}

#[tauri::command]
async fn download_app_update(
    app: tauri::AppHandle,
    url: String,
    file_name: Option<String>,
) -> Result<String, String> {
    let parsed = reqwest::Url::parse(url.trim())
        .map_err(|e| format!("Invalid update URL: {}", e))?;
    if parsed.scheme() != "https" {
        return Err("Update URL must use HTTPS".to_string());
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| "Update URL missing host".to_string())?;
    if !is_trusted_update_host(host) {
        return Err(format!("Untrusted update host: {}", host));
    }

    let raw_name = file_name
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            parsed
                .path_segments()
                .and_then(|segs| segs.last())
                .map(|s| percent_decode_str(s).decode_utf8_lossy().into_owned())
        })
        .unwrap_or_else(|| "FishTools-Studio-setup.exe".to_string());
    let safe_name = sanitize_update_filename(&raw_name);

    let updates_dir = app
        .path()
        .app_cache_dir()
        .map_err(|e| format!("Failed resolving app_cache_dir: {}", e))?
        .join("updates");
    fs::create_dir_all(&updates_dir)
        .map_err(|e| format!("Failed creating updates dir: {}", e))?;

    let dest_path = updates_dir.join(&safe_name);
    let part_path = updates_dir.join(format!("{}.part", safe_name));
    if part_path.exists() {
        let _ = fs::remove_file(&part_path);
    }

    let _ = app.emit(
        "app-update-progress",
        AppUpdateProgress {
            stage: "connecting".to_string(),
            percent: Some(0.0),
            downloaded_bytes: 0,
            total_bytes: None,
        },
    );

    let client = reqwest::Client::builder()
        .user_agent("OpenFishTools-Standalone")
        .connect_timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| format!("HTTP client error: {}", e))?;

    let mut resp = client
        .get(parsed)
        .send()
        .await
        .map_err(|e| format!("Failed starting update download: {}", e))?;

    if !resp.status().is_success() {
        return Err(format!("Download returned HTTP {}", resp.status()));
    }

    if let Some(final_host) = resp.url().host_str() {
        if !is_trusted_update_host(final_host) {
            return Err(format!("Untrusted redirect host: {}", final_host));
        }
    }

    let total_bytes = resp.content_length();
    let mut file =
        File::create(&part_path).map_err(|e| format!("Failed creating update file: {}", e))?;
    let mut downloaded: u64 = 0;
    let mut last_emit = Instant::now();

    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| {
            let _ = fs::remove_file(&part_path);
            format!("Interrupted update download: {}", e)
        })?
    {
        if let Err(e) = file.write_all(&chunk) {
            drop(file);
            let _ = fs::remove_file(&part_path);
            return Err(format!("Failed writing update chunk: {}", e));
        }
        downloaded += chunk.len() as u64;

        if last_emit.elapsed() >= Duration::from_millis(100) {
            let pct = match total_bytes {
                Some(total) if total > 0 => Some((downloaded as f64 / total as f64) * 100.0),
                _ => None,
            };
            let _ = app.emit(
                "app-update-progress",
                AppUpdateProgress {
                    stage: "downloading".to_string(),
                    percent: pct,
                    downloaded_bytes: downloaded,
                    total_bytes,
                },
            );
            last_emit = Instant::now();
        }
    }

    let _ = file.flush();
    drop(file);

    if downloaded == 0 {
        let _ = fs::remove_file(&part_path);
        return Err("Downloaded update file is empty".to_string());
    }

    if dest_path.exists() {
        let _ = fs::remove_file(&dest_path);
    }
    fs::rename(&part_path, &dest_path)
        .map_err(|e| format!("Failed finalizing update file: {}", e))?;

    let _ = app.emit(
        "app-update-progress",
        AppUpdateProgress {
            stage: "ready".to_string(),
            percent: Some(100.0),
            downloaded_bytes: downloaded,
            total_bytes: Some(downloaded),
        },
    );

    Ok(dest_path.to_string_lossy().into_owned())
}

#[tauri::command]
fn launch_installer(app: tauri::AppHandle, path: String) -> Result<(), String> {
    let updates_dir = app
        .path()
        .app_cache_dir()
        .map_err(|e| format!("Failed resolving app_cache_dir: {}", e))?
        .join("updates");
    let canon_dir = fs::canonicalize(&updates_dir)
        .map_err(|e| format!("Updates directory not found: {}", e))?;
    let canon_file = fs::canonicalize(path.trim())
        .map_err(|e| format!("Installer file not found: {}", e))?;

    if !canon_file.starts_with(&canon_dir) || !canon_file.is_file() {
        return Err("Installer path outside trusted updates directory".to_string());
    }

    #[cfg(windows)]
    {
        let is_exe = canon_file
            .extension()
            .and_then(|x| x.to_str())
            .map(|x| x.eq_ignore_ascii_case("exe"))
            .unwrap_or(false);
        if !is_exe {
            return Err("Expected .exe installer on Windows".to_string());
        }
        let target_str = canon_file.to_string_lossy().into_owned();
        shell_open_windows(&target_str)?;
        let app_clone = app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(650));
            app_clone.exit(0);
        });
        return Ok(());
    }

    #[cfg(target_os = "macos")]
    {
        let is_dmg = canon_file
            .extension()
            .and_then(|x| x.to_str())
            .map(|x| x.eq_ignore_ascii_case("dmg"))
            .unwrap_or(false);
        if !is_dmg {
            return Err("Expected .dmg disk image on macOS".to_string());
        }
        std::process::Command::new("open")
            .arg(&canon_file)
            .spawn()
            .map_err(|e| format!("Failed opening DMG: {}", e))?;
        let _ = app;
        return Ok(());
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = (app, canon_file);
        Err("Direct installer launch is only supported on Windows and macOS".to_string())
    }
}

#[tauri::command]
async fn read_file_bytes(path: String) -> Result<tauri::ipc::Response, String> {
    let bytes = std::fs::read(&path).map_err(|e| format!("Failed to read {}: {}", path, e))?;
    Ok(tauri::ipc::Response::new(bytes))
}

#[tauri::command]
async fn write_file_bytes(request: tauri::ipc::Request<'_>) -> Result<(), String> {
    let raw_header = request
        .headers()
        .get("x-path")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| "Missing x-path header".to_string())?;

    let path = percent_decode_str(raw_header)
        .decode_utf8()
        .map_err(|e| format!("Invalid x-path encoding: {}", e))?
        .into_owned();

    let bytes = native_io::extract_request_bytes(request.body())?;

    tauri::async_runtime::spawn_blocking(move || {
        std::fs::write(&path, bytes).map_err(|e| format!("Failed to write {}: {}", path, e))
    })
    .await
    .map_err(|e| format!("Task join error: {}", e))?
}

#[tauri::command]
async fn pick_save_path(
    app: tauri::AppHandle,
    suggested_name: String,
    ext: Option<String>,
) -> Option<String> {
    let mut builder = app.dialog().file().set_file_name(&suggested_name);
    if let Some(ref e) = ext {
        let clean = e.trim_start_matches('.');
        if !clean.is_empty() {
            builder = builder.add_filter(clean.to_uppercase(), &[clean]);
        }
    }
    builder
        .blocking_save_file()
        .and_then(|p| p.into_path().ok())
        .map(|p| p.to_string_lossy().into_owned())
}

#[tauri::command]
async fn pick_open_path(app: tauri::AppHandle, ext: Option<String>) -> Option<String> {
    let mut builder = app.dialog().file();
    if let Some(ref e) = ext {
        let clean = e.trim_start_matches('.');
        if !clean.is_empty() {
            builder = builder.add_filter(clean.to_uppercase(), &[clean]);
        }
    }
    builder
        .blocking_pick_file()
        .and_then(|p| p.into_path().ok())
        .map(|p| p.to_string_lossy().into_owned())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let args: Vec<String> = std::env::args().collect();
    let launch_file = LaunchFile(Mutex::new(find_ofts(&args)));
    let launch_deeplink = LaunchDeepLink(Mutex::new(find_deeplink(&args)));

    #[allow(unused_mut)]
    let mut builder = tauri::Builder::default();

    #[cfg(desktop)]
    {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            let mut on_splash = false;
            if let Some(win) = app.get_webview_window("main") {
                let _ = win.unminimize();
                let _ = win.set_focus();
                if let Ok(url) = win.url() {
                    if url.host_str() == Some("tauri.localhost") || url.scheme() == "tauri" {
                        on_splash = true;
                    }
                }
            }
            if let Some(p) = find_ofts(&argv) {
                if on_splash {
                    if let Some(state) = app.try_state::<LaunchFile>() {
                        if let Ok(mut guard) = state.0.lock() {
                            *guard = Some(p);
                        }
                    }
                } else {
                    let _ = app.emit("ofts-open-file", p);
                }
            }
            if let Some(uri) = find_deeplink(&argv) {
                if on_splash {
                    if let Some(state) = app.try_state::<LaunchDeepLink>() {
                        if let Ok(mut guard) = state.0.lock() {
                            *guard = Some(uri);
                        }
                    }
                } else {
                    let _ = app.emit("ofts-open-deeplink", uri);
                }
            }
        }));
    }

    let app = builder
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            native_storage::clear_preview_cache_on_startup(app.handle());
            native_mcp::start_server(app.handle().clone());
            Ok(())
        })
        .register_asynchronous_uri_scheme_protocol("ofts", |ctx, req, responder| {
            let app = ctx.app_handle().clone();
            tauri::async_runtime::spawn_blocking(move || {
                let resp = studio_cache::handle_ofts_request(&app, req);
                responder.respond(resp);
            });
        })
        .manage(launch_file)
        .manage(launch_deeplink)
        .manage(native_io::StreamHandles::default())
        .manage(native_mcp::McpState::new())
        .invoke_handler(tauri::generate_handler![
            take_launch_file,
            take_launch_deeplink,
            app_info,
            set_window_title,
            prepare_studio,
            get_cache_info,
            clear_studio_cache,
            get_studio_entry_url,
            open_updater_ui,
            open_external_url,
            download_app_update,
            launch_installer,
            read_file_bytes,
            write_file_bytes,
            pick_save_path,
            pick_open_path,
            native_io::open_write_stream,
            native_io::write_stream_chunk,
            native_io::close_write_stream,
            native_io::abort_write_stream,
            native_storage::get_storage_config,
            native_storage::pick_storage_folder,
            native_storage::set_storage_dir,
            native_storage::storage_get_stats,
            native_storage::storage_get_settings,
            native_storage::storage_save_settings,
            native_storage::storage_clear_settings,
            native_storage::storage_list_projects,
            native_storage::storage_get_project,
            native_storage::storage_save_project,
            native_storage::storage_delete_project,
            native_storage::storage_clear_projects,
            native_storage::storage_save_media_meta,
            native_storage::storage_write_media_bin,
            native_storage::storage_read_media_bin,
            native_storage::storage_list_media_meta,
            native_storage::storage_get_media_meta,
            native_storage::storage_delete_media,
            native_storage::storage_delete_project_media,
            native_storage::storage_clear_all_media,
            native_storage::preview_cache_write,
            native_storage::preview_cache_delete,
            native_storage::preview_cache_clear,
            native_ffmpeg::ffmpeg_get_work_dir,
            native_ffmpeg::ffmpeg_write_file,
            native_ffmpeg::ffmpeg_read_file,
            native_ffmpeg::ffmpeg_unlink,
            native_ffmpeg::ffmpeg_run_desktop,
            native_mcp::mcp_get_status,
            native_mcp::mcp_register_session,
            native_mcp::mcp_submit_result,
            native_mcp::mcp_save_export,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application");

    app.run(|app_handle, event| {
        #[cfg(target_os = "macos")]
        if let tauri::RunEvent::Opened { urls } = event {
            let mut on_splash = false;
            if let Some(win) = app_handle.get_webview_window("main") {
                let _ = win.unminimize();
                let _ = win.set_focus();
                if let Ok(u) = win.url() {
                    if u.host_str() == Some("tauri.localhost") || u.scheme() == "tauri" {
                        on_splash = true;
                    }
                }
            }
            for url in urls {
                let scheme = url.scheme().to_ascii_lowercase();
                if scheme == "file" {
                    if let Ok(path) = url.to_file_path() {
                        let p_str = path.to_string_lossy().into_owned();
                        if p_str.to_ascii_lowercase().ends_with(".ofts") {
                            if on_splash {
                                if let Some(state) = app_handle.try_state::<LaunchFile>() {
                                    if let Ok(mut guard) = state.0.lock() {
                                        *guard = Some(p_str);
                                    }
                                }
                            } else {
                                let _ = app_handle.emit("ofts-open-file", p_str);
                            }
                        }
                    }
                } else if scheme == "ofts"
                    || scheme == "fishtools"
                    || scheme == "openfishtools"
                {
                    let uri = url.to_string();
                    if on_splash {
                        if let Some(state) = app_handle.try_state::<LaunchDeepLink>() {
                            if let Ok(mut guard) = state.0.lock() {
                                *guard = Some(uri);
                            }
                        }
                    } else {
                        let _ = app_handle.emit("ofts-open-deeplink", uri);
                    }
                }
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (app_handle, event);
    });
}
