//! OpenFishTools Studio Standalone — Native Rust MCP Server (Loopback-Only)
//! Zero external HTTP crate dependencies: uses std::net::TcpListener + serde_json + Tauri events.
//! - Desktop: binds strictly to 127.0.0.1:3000 (fallback 3001..=3010) serving MCP 2025-03-26 Streamable HTTP
//! - Android/mobile: compiles cleanly as a no-op stub (enabled = false)
//! - Dynamically reads mcp/manifest.json and .agents/skills/*/SKILL.md from the active Studio cache

#[allow(unused_imports)]
use percent_encoding::percent_decode_str;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Manager, State};

#[cfg(desktop)]
use std::io::{BufRead, BufReader, Seek, SeekFrom, Write};
#[cfg(desktop)]
use std::net::{TcpListener, TcpStream};
#[cfg(desktop)]
use std::thread;
#[cfg(desktop)]
use std::time::Duration;
#[cfg(desktop)]
use tauri::Emitter;

#[allow(dead_code)]
const PROTOCOL_VERSION: &str = "2025-03-26";
#[allow(dead_code)]
const FALLBACK_MANIFEST_JSON: &str = include_str!("../mcp-manifest-fallback.json");
#[allow(dead_code)]
const MAX_IMPORT_BYTES: u64 = 150 * 1024 * 1024; // 150 MB
const MAX_EXPORT_BYTES: usize = 500 * 1024 * 1024; // 500 MB
#[cfg(desktop)]
const MAX_HTTP_BODY_BYTES: usize = 32 * 1024 * 1024; // 32 MB JSON-RPC payload ceiling
#[cfg(desktop)]
const DEFAULT_RPC_TIMEOUT_SECS: u64 = 90;
#[cfg(desktop)]
const LONG_RPC_TIMEOUT_SECS: u64 = 300;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpSessionMeta {
    pub session_id: String,
    pub page: String,
    #[serde(default)]
    pub project_id: String,
    #[serde(default)]
    pub project_name: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    pub focused: bool,
    #[serde(default)]
    pub connected_at: Option<u64>,
    #[serde(default)]
    pub last_focus_at: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpStatusInfo {
    pub enabled: bool,
    pub running: bool,
    pub endpoint_url: Option<String>,
    pub port: Option<u16>,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
struct McpBridgeReply {
    ok: bool,
    data: Option<Value>,
    error: Option<String>,
}

pub struct McpState {
    endpoint_url: Mutex<Option<String>>,
    port: Mutex<Option<u16>>,
    session: Mutex<Option<McpSessionMeta>>,
    pending: Mutex<HashMap<String, mpsc::Sender<McpBridgeReply>>>,
    #[allow(dead_code)]
    req_counter: Mutex<u64>,
}

impl McpState {
    pub fn new() -> Self {
        Self {
            endpoint_url: Mutex::new(None),
            port: Mutex::new(None),
            session: Mutex::new(None),
            pending: Mutex::new(HashMap::new()),
            req_counter: Mutex::new(0),
        }
    }

    fn now_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }

    #[cfg(desktop)]
    fn next_req_id(&self) -> String {
        let mut guard = self.req_counter.lock().unwrap_or_else(|e| e.into_inner());
        *guard += 1;
        format!("native_mcp_{}_{}", Self::now_ms(), *guard)
    }
}

impl Default for McpState {
    fn default() -> Self {
        Self::new()
    }
}

// =========================================================================
// TAURI COMMANDS (Available on Desktop & Mobile)
// =========================================================================

#[tauri::command]
pub fn mcp_get_status(state: State<'_, McpState>) -> McpStatusInfo {
    let url = state
        .endpoint_url
        .lock()
        .ok()
        .and_then(|g| g.clone());
    let port = state.port.lock().ok().and_then(|g| *g);
    McpStatusInfo {
        enabled: cfg!(desktop),
        running: url.is_some(),
        endpoint_url: url,
        port,
    }
}

#[tauri::command]
pub fn mcp_register_session(
    state: State<'_, McpState>,
    mut meta: McpSessionMeta,
) -> Result<(), String> {
    let now = McpState::now_ms();
    let mut guard = state
        .session
        .lock()
        .map_err(|_| "Failed to lock MCP session state".to_string())?;
    let prev_connected = guard
        .as_ref()
        .filter(|s| s.session_id == meta.session_id)
        .and_then(|s| s.connected_at);
    meta.connected_at = Some(prev_connected.unwrap_or(now));
    meta.last_focus_at = Some(now);
    *guard = Some(meta);
    Ok(())
}

#[tauri::command]
pub fn mcp_submit_result(
    state: State<'_, McpState>,
    req_id: String,
    ok: bool,
    data: Option<Value>,
    error: Option<String>,
) -> Result<(), String> {
    let tx = {
        let mut guard = state
            .pending
            .lock()
            .map_err(|_| "Failed to lock MCP pending map".to_string())?;
        guard.remove(&req_id)
    };
    if let Some(sender) = tx {
        let _ = sender.send(McpBridgeReply { ok, data, error });
    }
    Ok(())
}

#[tauri::command]
pub fn mcp_save_export(
    app: AppHandle,
    filename: String,
    output_path: Option<String>,
    bytes: Vec<u8>,
) -> Result<Value, String> {
    if bytes.len() > MAX_EXPORT_BYTES {
        return Err(format!(
            "Export exceeds {} MB safety limit",
            MAX_EXPORT_BYTES / (1024 * 1024)
        ));
    }

    let safe_name = sanitize_filename(&filename, "studio_export.png");
    let target_path = if let Some(raw_out) = output_path.filter(|s| !s.trim().is_empty()) {
        let p = PathBuf::from(raw_out.trim());
        if !is_allowed_export_ext(&p) {
            return Err(format!(
                "Disallowed export extension for \"{}\"",
                p.display()
            ));
        }
        p
    } else {
        let base_dir = app
            .path()
            .download_dir()
            .or_else(|_| app.path().app_data_dir())
            .map_err(|e| format!("Failed to resolve export directory: {}", e))?
            .join("OpenFishTools-Exports");
        let candidate = base_dir.join(&safe_name);
        if !is_allowed_export_ext(&candidate) {
            return Err(format!("Disallowed export extension for \"{}\"", safe_name));
        }
        candidate
    };

    if let Some(parent) = target_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create export folder: {}", e))?;
    }
    fs::write(&target_path, &bytes)
        .map_err(|e| format!("Failed writing export file: {}", e))?;

    let saved_name = target_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or(safe_name);

    Ok(json!({
        "ok": true,
        "savedPath": target_path.to_string_lossy(),
        "filename": saved_name,
        "sizeBytes": bytes.len()
    }))
}

// =========================================================================
// STARTUP HOOK
// =========================================================================

#[cfg(not(desktop))]
pub fn start_server(_app: AppHandle) {
    // MCP loopback HTTP server is desktop-only.
}

#[cfg(desktop)]
pub fn start_server(app: AppHandle) {
    let mut bound: Option<(TcpListener, u16)> = None;
    for port in 3000u16..=3010u16 {
        if let Ok(listener) = TcpListener::bind(("127.0.0.1", port)) {
            bound = Some((listener, port));
            break;
        }
    }

    let (listener, port) = match bound {
        Some(pair) => pair,
        None => {
            eprintln!("[NativeMCP] Could not bind loopback ports 3000..=3010");
            return;
        }
    };

    let endpoint = format!("http://127.0.0.1:{}/mcp", port);
    if let Some(state) = app.try_state::<McpState>() {
        if let Ok(mut g) = state.endpoint_url.lock() {
            *g = Some(endpoint.clone());
        }
        if let Ok(mut g) = state.port.lock() {
            *g = Some(port);
        }
    }

    eprintln!("[NativeMCP] Loopback MCP server listening at {}", endpoint);

    thread::spawn(move || {
        for incoming in listener.incoming() {
            match incoming {
                Ok(stream) => {
                    let app_clone = app.clone();
                    thread::spawn(move || {
                        handle_tcp_connection(stream, &app_clone);
                    });
                }
                Err(_) => {
                    thread::sleep(Duration::from_millis(25));
                }
            }
        }
    });
}

// =========================================================================
// SHARED HELPERS: BASE64, ALLOWLIST, MANIFEST & WORKSPACE SKILLS
// =========================================================================

#[allow(dead_code)]
const B64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

#[allow(dead_code)]
fn base64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(((input.len() + 2) / 3) * 4);
    let mut i = 0;
    while i + 3 <= input.len() {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8) | (input[i + 2] as u32);
        out.push(B64_TABLE[((n >> 18) & 63) as usize] as char);
        out.push(B64_TABLE[((n >> 12) & 63) as usize] as char);
        out.push(B64_TABLE[((n >> 6) & 63) as usize] as char);
        out.push(B64_TABLE[(n & 63) as usize] as char);
        i += 3;
    }
    let rem = input.len() - i;
    if rem == 1 {
        let n = (input[i] as u32) << 16;
        out.push(B64_TABLE[((n >> 18) & 63) as usize] as char);
        out.push(B64_TABLE[((n >> 12) & 63) as usize] as char);
        out.push('=');
        out.push('=');
    } else if rem == 2 {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8);
        out.push(B64_TABLE[((n >> 18) & 63) as usize] as char);
        out.push(B64_TABLE[((n >> 12) & 63) as usize] as char);
        out.push(B64_TABLE[((n >> 6) & 63) as usize] as char);
        out.push('=');
    }
    out
}

fn sanitize_filename(raw: &str, fallback: &str) -> String {
    let base = Path::new(raw)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        fallback.to_string()
    } else {
        cleaned
    }
}

fn is_allowed_export_ext(path: &Path) -> bool {
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy().to_ascii_lowercase()))
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        ".png" | ".jpg" | ".jpeg" | ".webp" | ".mp4" | ".webm" | ".mov" | ".mp3" | ".wav" | ".zip" | ".ofts"
    )
}

#[allow(dead_code)]
fn sanitize_media_id(raw: &str) -> Result<String, String> {
    let decoded = percent_decode_str(raw.trim()).decode_utf8_lossy().into_owned();
    let trimmed = decoded.trim();
    if trimmed.is_empty()
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
    {
        return Err("Invalid media ID".to_string());
    }
    Ok(trimmed.to_string())
}

#[allow(dead_code)]
fn parse_query_param(raw_target: &str, key: &str) -> Option<String> {
    let (_, query) = raw_target.split_once('?')?;
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.split_once('=') {
            Some((k, v)) => (k, v),
            None => (pair, ""),
        };
        if k == key {
            return Some(percent_decode_str(v).decode_utf8_lossy().into_owned());
        }
    }
    None
}

#[allow(dead_code)]
fn sniff_media_mime(bytes: &[u8]) -> &'static str {
    if bytes.len() >= 8 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" {
        "image/png"
    } else if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        "image/jpeg"
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else if bytes.len() >= 4 && &bytes[0..4] == b"GIF8" {
        "image/gif"
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        "audio/wav"
    } else if bytes.len() >= 3 && &bytes[0..3] == b"ID3" {
        "audio/mpeg"
    } else if bytes.len() >= 2 && bytes[0] == 0xFF && (bytes[1] & 0xE0) == 0xE0 {
        "audio/mpeg"
    } else if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        "video/mp4"
    } else if bytes.len() >= 4 && bytes[0..4] == [0x1A, 0x45, 0xDF, 0xA3] {
        "video/webm"
    } else if bytes.len() >= 4 && &bytes[0..4] == b"glTF" {
        "model/gltf-binary"
    } else {
        "application/octet-stream"
    }
}

#[allow(dead_code)]
fn resolve_local_media_in_dir(
    media_dir: &Path,
    raw_id: &str,
    want_thumb: bool,
) -> Result<(PathBuf, String, Option<String>), (u16, String)> {
    let clean = sanitize_media_id(raw_id).map_err(|e| (400u16, e))?;
    let thumb_path = media_dir.join(format!("{}.thumb.bin", clean));
    let bin_path = media_dir.join(format!("{}.bin", clean));
    let target_path = if want_thumb && thumb_path.is_file() {
        thumb_path
    } else if bin_path.is_file() {
        bin_path
    } else {
        return Err((404u16, format!("Media asset not found: \"{}\"", clean)));
    };

    let mut mime = String::new();
    let mut name: Option<String> = None;
    let meta_path = media_dir.join(format!("{}.meta.json", clean));
    if let Ok(raw_meta) = fs::read_to_string(&meta_path) {
        if let Ok(val) = serde_json::from_str::<Value>(&raw_meta) {
            if !want_thumb {
                if let Some(m) = val.get("mimeType").and_then(|v| v.as_str()) {
                    if !m.trim().is_empty() {
                        mime = m.trim().to_string();
                    }
                }
            }
            if let Some(n) = val.get("name").and_then(|v| v.as_str()) {
                if !n.trim().is_empty() {
                    name = Some(sanitize_filename(n, &clean));
                }
            }
        }
    }

    if mime.is_empty() {
        let mut head = [0u8; 16];
        if let Ok(mut f) = fs::File::open(&target_path) {
            let n = f.read(&mut head).unwrap_or(0);
            mime = sniff_media_mime(&head[..n]).to_string();
        } else {
            mime = "application/octet-stream".to_string();
        }
    }

    Ok((target_path, mime, name))
}

#[allow(dead_code)]
fn list_disk_media_in_dir(
    media_dir: &Path,
    project_id_filter: Option<&str>,
    http_base: Option<&str>,
) -> Vec<Value> {
    let Ok(entries) = fs::read_dir(media_dir) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let fname = entry.file_name().to_string_lossy().into_owned();
        if !fname.ends_with(".meta.json") {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let Some(id) = val.get("id").and_then(|v| v.as_str()).map(|s| s.to_string()) else {
            continue;
        };
        let pid = val.get("projectId").and_then(|v| v.as_str()).unwrap_or("");
        if let Some(want_pid) = project_id_filter {
            if !want_pid.is_empty() && pid != want_pid {
                continue;
            }
        }
        let bin_path = media_dir.join(format!("{}.bin", id));
        let thumb_path = media_dir.join(format!("{}.thumb.bin", id));
        let exists_on_disk = bin_path.is_file();
        let kind = val.get("type").and_then(|v| v.as_str()).unwrap_or("image");
        let http_url = http_base
            .filter(|_| exists_on_disk)
            .map(|b| format!("{}/local-media/{}", b.trim_end_matches('/'), id));
        let thumb_url = http_url.as_ref().and_then(|u| {
            if thumb_path.is_file() || kind == "video" || kind == "3d_model" {
                Some(format!("{}?thumb=1", u))
            } else if kind == "image" {
                Some(u.clone())
            } else {
                None
            }
        });
        items.push(json!({
            "id": id,
            "mediaId": id,
            "projectId": if pid.is_empty() { Value::Null } else { json!(pid) },
            "name": val.get("name").cloned().unwrap_or_else(|| json!(id)),
            "type": kind,
            "mimeType": val.get("mimeType").cloned().unwrap_or(Value::Null),
            "size": val.get("size").cloned().unwrap_or(Value::Null),
            "width": val.get("width").cloned().unwrap_or(Value::Null),
            "height": val.get("height").cloned().unwrap_or(Value::Null),
            "duration": if kind == "image" { Value::Null } else { val.get("duration").cloned().unwrap_or(Value::Null) },
            "fps": val.get("fps").cloned().unwrap_or(Value::Null),
            "createdAt": val.get("createdAt").cloned().unwrap_or(Value::Null),
            "storedOnDisk": exists_on_disk,
            "httpUrl": http_url,
            "thumbUrl": thumb_url,
            "filePath": if exists_on_disk { json!(bin_path.to_string_lossy()) } else { Value::Null }
        }));
    }
    items.sort_by(|a, b| {
        let ca = a.get("createdAt").and_then(|v| v.as_str()).unwrap_or("");
        let cb = b.get("createdAt").and_then(|v| v.as_str()).unwrap_or("");
        ca.cmp(cb).then_with(|| {
            let ia = a.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let ib = b.get("id").and_then(|v| v.as_str()).unwrap_or("");
            ia.cmp(ib)
        })
    });
    items
}

#[allow(dead_code)]
fn lookup_import_mime(ext: &str) -> Option<(&'static str, &'static str)> {
    match ext {
        ".png" => Some(("image/png", "image")),
        ".jpg" | ".jpeg" => Some(("image/jpeg", "image")),
        ".webp" => Some(("image/webp", "image")),
        ".gif" => Some(("image/gif", "image")),
        ".svg" => Some(("image/svg+xml", "image")),
        ".mp4" => Some(("video/mp4", "video")),
        ".webm" => Some(("video/webm", "video")),
        ".mov" => Some(("video/quicktime", "video")),
        ".mp3" => Some(("audio/mpeg", "audio")),
        ".wav" => Some(("audio/wav", "audio")),
        ".ogg" => Some(("audio/ogg", "audio")),
        ".m4a" => Some(("audio/mp4", "audio")),
        ".aac" => Some(("audio/aac", "audio")),
        ".flac" => Some(("audio/flac", "audio")),
        ".glb" => Some(("model/gltf-binary", "3d_model")),
        ".gltf" => Some(("model/gltf+json", "3d_model")),
        ".obj" => Some(("text/plain", "3d_model")),
        ".mtl" => Some(("text/plain", "3d_model")),
        ".fbx" => Some(("application/octet-stream", "3d_model")),
        ".zip" => Some(("application/zip", "3d_model")),
        ".ttf" => Some(("font/ttf", "font")),
        ".otf" => Some(("font/otf", "font")),
        ".woff" => Some(("font/woff", "font")),
        ".woff2" => Some(("font/woff2", "font")),
        _ => None,
    }
}

#[allow(dead_code)]
struct LoadedLocalFile {
    name: String,
    stem: String,
    mime: &'static str,
    kind: &'static str,
    size: u64,
    data_url: String,
}

#[allow(dead_code)]
fn read_allowed_local_file(
    raw_path: &str,
    only_kinds: &[&str],
) -> Result<LoadedLocalFile, String> {
    let p = PathBuf::from(raw_path.trim());
    if !p.is_file() {
        return Err(format!("Local file not found: \"{}\"", raw_path));
    }
    let ext = p
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy().to_ascii_lowercase()))
        .unwrap_or_default();
    let (mime, kind) = lookup_import_mime(&ext)
        .ok_or_else(|| format!("Disallowed file extension \"{}\" for MCP local import", ext))?;
    if !only_kinds.is_empty() && !only_kinds.contains(&kind) {
        return Err(format!(
            "File kind \"{}\" is not allowed for this tool (expected {:?})",
            kind, only_kinds
        ));
    }
    let meta = fs::metadata(&p).map_err(|e| format!("Failed reading file metadata: {}", e))?;
    if meta.len() > MAX_IMPORT_BYTES {
        return Err(format!(
            "File exceeds {} MB safety limit",
            MAX_IMPORT_BYTES / (1024 * 1024)
        ));
    }
    let bytes = fs::read(&p).map_err(|e| format!("Failed reading local file: {}", e))?;
    let b64 = base64_encode(&bytes);
    let data_url = format!("data:{};base64,{}", mime, b64);
    let name = p
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "imported_file".to_string());
    let stem = p
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| name.clone());

    Ok(LoadedLocalFile {
        name,
        stem,
        mime,
        kind,
        size: meta.len(),
        data_url,
    })
}

#[allow(dead_code)]
fn load_manifest_for_dir(studio_dir: Option<&Path>) -> Value {
    if let Some(dir) = studio_dir {
        let p = dir.join("mcp").join("manifest.json");
        if let Ok(raw) = fs::read_to_string(&p) {
            if let Ok(parsed) = serde_json::from_str::<Value>(&raw) {
                if parsed.get("tools").and_then(|v| v.as_array()).is_some() {
                    return parsed;
                }
            }
        }
    }
    serde_json::from_str::<Value>(FALLBACK_MANIFEST_JSON)
        .unwrap_or_else(|_| json!({ "tools": [], "resources": [], "prompts": [] }))
}

#[allow(dead_code)]
fn extract_skill_description(raw: &str) -> String {
    let head: String = raw.chars().take(900).collect();
    let lines: Vec<&str> = head.lines().collect();
    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("description:") {
            let r = rest.trim();
            if r == ">-" || r == ">" || r == "|-" || r == "|" {
                let mut acc = Vec::new();
                for next in lines.iter().skip(idx + 1) {
                    if next.starts_with(' ') || next.starts_with('\t') {
                        acc.push(next.trim());
                    } else {
                        break;
                    }
                }
                return acc.join(" ");
            }
            return r.trim_matches('"').trim_matches('\'').to_string();
        }
    }
    String::new()
}

#[allow(dead_code)]
fn list_studio_skills(studio_dir: Option<&Path>) -> Vec<Value> {
    let Some(dir) = studio_dir else {
        return Vec::new();
    };
    let roots = [
        dir.join("mcp").join("skills"),
        dir.join(".agents").join("skills"),
    ];
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for skills_root in roots {
        let Ok(entries) = fs::read_dir(&skills_root) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let skill_md = path.join("SKILL.md");
            if !skill_md.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if !seen.insert(name.clone()) {
                continue;
            }
            let desc = fs::read_to_string(&skill_md)
                .map(|s| extract_skill_description(&s))
                .unwrap_or_default();
            let mut refs = Vec::new();
            let refs_dir = path.join("references");
            if let Ok(ref_entries) = fs::read_dir(&refs_dir) {
                for re in ref_entries.flatten() {
                    let fname = re.file_name().to_string_lossy().into_owned();
                    if fname.ends_with(".md") {
                        refs.push(format!("references/{}", fname));
                    }
                }
            }
            refs.sort();
            out.push(json!({
                "name": name,
                "uri": format!("studio://skills/{}", name),
                "description": desc,
                "references": refs
            }));
        }
    }
    out.sort_by(|a, b| {
        let na = a.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let nb = b.get("name").and_then(|v| v.as_str()).unwrap_or("");
        na.cmp(nb)
    });
    out
}

#[allow(dead_code)]
fn read_studio_skill(
    studio_dir: Option<&Path>,
    skill_name: &str,
    rel_path: &str,
) -> Result<String, String> {
    let dir = studio_dir.ok_or_else(|| "Studio cache directory is not ready yet.".to_string())?;
    let safe_name = skill_name.trim();
    if safe_name.is_empty()
        || !safe_name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(format!("Invalid skill name: \"{}\"", skill_name));
    }
    let rel = if rel_path.trim().is_empty() {
        "SKILL.md"
    } else {
        rel_path.trim()
    };
    if rel.contains("..") || rel.contains('\\') || rel.starts_with('/') || rel.contains('\0') {
        return Err("Path traversal outside skill directory is not allowed.".to_string());
    }

    let candidates = [
        dir.join("mcp").join("skills").join(safe_name),
        dir.join(".agents").join("skills").join(safe_name),
    ];
    for skill_dir in candidates {
        let Ok(canon_dir) = fs::canonicalize(&skill_dir) else {
            continue;
        };
        let target = skill_dir.join(rel);
        let Ok(canon_target) = fs::canonicalize(&target) else {
            continue;
        };
        if !canon_target.starts_with(&canon_dir) || !canon_target.is_file() {
            return Err("Path traversal outside skill directory is not allowed.".to_string());
        }
        return fs::read_to_string(&canon_target)
            .map_err(|e| format!("Failed reading skill file: {}", e));
    }
    Err(format!("Skill file not found: {}/{}", safe_name, rel))
}

#[allow(dead_code)]
fn build_prompt_messages(name: &str, args: &Value) -> Result<Value, String> {
    match name {
        "create_3d_title" => {
            let title = args
                .get("text")
                .and_then(|v| v.as_str())
                .unwrap_or("STUDIO 3D");
            let style = args
                .get("style")
                .and_then(|v| v.as_str())
                .unwrap_or("metallic gold");
            Ok(json!({
                "description": "Create an Advance 3D beveled title in OpenFishTools Studio",
                "messages": [{
                    "role": "user",
                    "content": {
                        "type": "text",
                        "text": format!(
                            "Create a {} 3D title \"{}\" in OpenFishTools Studio:\n1. Call get_project_state and ensure threeDEngine is \"advance\" (via update_project_settings if needed).\n2. Use batch_operations to create an ambient + point light and a 3D text layer with bevelDepth/bevelCopies and smooth entrance keyframes.\n3. Call update_3d_material to configure metallic/glossy PBR surfaces matching the requested style.\n4. Call capture_frame at the middle of the animation to visually inspect the result and refine if anything looks clipped or too dark.",
                            style, title
                        )
                    }
                }]
            }))
        }
        "create_3d_png_logo" => {
            let fp = args
                .get("filePath")
                .and_then(|v| v.as_str())
                .unwrap_or("<path-to-logo.png>");
            Ok(json!({
                "description": "Import PNG logo and convert into extruded 3D beveled object",
                "messages": [{
                    "role": "user",
                    "content": {
                        "type": "text",
                        "text": format!(
                            "Turn \"{}\" into a 3D extruded logo in OpenFishTools Studio:\n1. Ensure threeDEngine is \"advance\" and enableReflection is true via update_project_settings.\n2. Call import_media with filePath=\"{}\", addToTimeline=true, and layerOptions={{ is3D: true, image3DExtrude: true, image3DSideMode: \"stretch\" }}.\n3. Add smooth 3D rotationY keyframes via set_keyframes and refine bevel/PBR reflection via update_layer & update_3d_material.\n4. Call capture_frame at an angled timestamp (e.g. rotationY = 25deg) to verify clean extrusion edges.",
                            fp, fp
                        )
                    }
                }]
            }))
        }
        "beat_synced_edit" => {
            let intensity = args
                .get("intensity")
                .and_then(|v| v.as_str())
                .unwrap_or("medium");
            Ok(json!({
                "description": "Sync effects and animation to audio beat markers",
                "messages": [{
                    "role": "user",
                    "content": {
                        "type": "text",
                        "text": format!(
                            "Create a {} beat-synced edit on the active OpenFishTools Studio project:\n1. Read studio://skills/jedag-jedug-3d (or call read_studio_skill({{ skillName: \"jedag-jedug-3d\" }})) first for Studio JJ best practices.\n2. Inspect get_project_state (which includes timeline markers & namedMarkers) and manage_beatmarks({{ action: \"get\" }}) to read existing Intro/Main/Drop/Loop/Outro named markers and beatmarks, then confirm with the user.\n3. Use Studio Beat Extensions via run_extension_tool (OSCILLATE, PANNING_MIX_PR, SCALE_BEAT, FLASH, etc.).\n4. Call capture_frame at beat timestamps to visually verify framing and make sure tile/overscan prevents edge leaks.",
                            intensity
                        )
                    }
                }]
            }))
        }
        "create_jedag_jedug_3d" => {
            let theme = args
                .get("theme")
                .and_then(|v| v.as_str())
                .unwrap_or("Y2K pastel pink kawaii");
            Ok(json!({
                "description": "Create a 3D Jedag Jedug (JJ 3D) edit following Studio skill jedag-jedug-3d",
                "messages": [{
                    "role": "user",
                    "content": {
                        "type": "text",
                        "text": format!(
                            "Create a \"{}\" 3D Jedag Jedug (JJ 3D) edit in OpenFishTools Studio:\n1. Call read_studio_skill({{ skillName: \"jedag-jedug-3d\" }}) (and references/beat_extensions.md) FIRST and follow every stage strictly.\n2. Consult the user on Intro/Main/Loop/Outro beatmark timestamps, precompose preference, and beat-extension intensity before placing beatmarks.\n3. Build the deep 3D Room base with Hero Cutout + Duplicate Outline (matte-choker negative + texture-flux + deep-glow) + 3-zone front/back cute props.\n4. Animate Y-axis Swing + Pulse variation on the Master 3D Null, optionally precompose, attach Beat Extension tools, and verify via capture_frame across multiple angles.",
                            theme
                        )
                    }
                }]
            }))
        }
        _ => Err(format!("Unknown prompt: {}", name)),
    }
}

#[allow(dead_code)]
fn is_proxy_header_present(headers: &HashMap<String, String>) -> bool {
    const PROXY_KEYS: &[&str] = &[
        "x-forwarded-for",
        "forwarded",
        "cf-ray",
        "cf-connecting-ip",
        "x-real-ip",
        "true-client-ip",
    ];
    for key in PROXY_KEYS {
        if headers.contains_key(*key) {
            return true;
        }
    }
    if let Some(host) = headers.get("host") {
        let host_only = host.split(':').next().unwrap_or("").trim().to_ascii_lowercase();
        if !host_only.is_empty()
            && host_only != "localhost"
            && host_only != "127.0.0.1"
            && host_only != "[::1]"
        {
            return true;
        }
    }
    false
}

#[allow(dead_code)]
fn jsonrpc_ok(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

#[allow(dead_code)]
fn jsonrpc_err(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message.into() }
    })
}

// =========================================================================
// DESKTOP HTTP LOOPBACK SERVER & RPC DISPATCH
// =========================================================================

#[cfg(desktop)]
fn dispatch_to_webview(
    app: &AppHandle,
    command: &str,
    params: Value,
) -> Result<Value, String> {
    let state = app
        .try_state::<McpState>()
        .ok_or_else(|| "Native MCP state unavailable".to_string())?;

    {
        let sess_guard = state
            .session
            .lock()
            .map_err(|_| "Failed to lock MCP session".to_string())?;
        let Some(sess) = sess_guard.as_ref() else {
            return Err("OpenFishTools Studio window is not ready yet. Open a project in the editor first.".to_string());
        };
        if sess.paused {
            return Err("MCP bridge is currently paused by user in Studio.".to_string());
        }
    }

    let req_id = state.next_req_id();
    let (tx, rx) = mpsc::channel::<McpBridgeReply>();
    {
        let mut pending = state
            .pending
            .lock()
            .map_err(|_| "Failed to lock pending MCP requests".to_string())?;
        pending.insert(req_id.clone(), tx);
    }

    let payload = json!({
        "reqId": req_id,
        "command": command,
        "params": params
    });

    if let Err(e) = app.emit("mcp-request", payload) {
        if let Ok(mut pending) = state.pending.lock() {
            pending.remove(&req_id);
        }
        return Err(format!("Failed emitting MCP request to WebView: {}", e));
    }

    let timeout_secs = if command == "export_project" {
        LONG_RPC_TIMEOUT_SECS
    } else {
        DEFAULT_RPC_TIMEOUT_SECS
    };

    match rx.recv_timeout(Duration::from_secs(timeout_secs)) {
        Ok(reply) => {
            if reply.ok {
                Ok(reply.data.unwrap_or_else(|| json!({ "ok": true })))
            } else {
                Err(reply
                    .error
                    .unwrap_or_else(|| format!("Studio command \"{}\" failed", command)))
            }
        }
        Err(_) => {
            if let Ok(mut pending) = state.pending.lock() {
                pending.remove(&req_id);
            }
            Err(format!(
                "MCP command \"{}\" timed out after {}s",
                command, timeout_secs
            ))
        }
    }
}

#[cfg(desktop)]
fn execute_tool_call(app: &AppHandle, name: &str, raw_args: Value) -> Result<Value, String> {
    let mut args = match raw_args {
        Value::Object(map) => map,
        _ => serde_json::Map::new(),
    };
    let studio_dir = crate::studio_cache::active_studio_dir(app);

    if name == "list_sessions" {
        let sessions = list_sessions_json(app);
        return Ok(json!({
            "content": [{ "type": "text", "text": serde_json::to_string_pretty(&json!({ "sessions": sessions })).unwrap_or_default() }]
        }));
    }
    if name == "select_session" {
        let sessions = list_sessions_json(app);
        return Ok(json!({
            "content": [{ "type": "text", "text": serde_json::to_string_pretty(&json!({ "ok": true, "sessions": sessions })).unwrap_or_default() }]
        }));
    }
    if name == "read_studio_skill" {
        let skill_name = args.get("skillName").and_then(|v| v.as_str()).unwrap_or("");
        let ref_path = args
            .get("referencePath")
            .and_then(|v| v.as_str())
            .unwrap_or("SKILL.md");
        let text = if skill_name.trim().is_empty() {
            let skills = list_studio_skills(studio_dir.as_deref());
            serde_json::to_string_pretty(&json!({ "skills": skills })).unwrap_or_default()
        } else {
            read_studio_skill(studio_dir.as_deref(), skill_name, ref_path)?
        };
        return Ok(json!({
            "content": [{ "type": "text", "text": text }]
        }));
    }

    // Validate tool exists in manifest
    let manifest = load_manifest_for_dir(studio_dir.as_deref());
    let exists = manifest
        .get("tools")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .any(|t| t.get("name").and_then(|n| n.as_str()) == Some(name))
        })
        .unwrap_or(false);
    if !exists {
        return Err(format!("Unknown MCP tool: \"{}\"", name));
    }

    // Rust-side local file import pre-processing (allowlisted extensions <= 150MB)
    let has_data_url = args
        .get("dataUrl")
        .and_then(|v| v.as_str())
        .map(|s| !s.is_empty())
        .unwrap_or(false);
    if name == "import_media" && !has_data_url {
        if let Some(fp) = args.get("filePath").and_then(|v| v.as_str()).map(|s| s.to_string()) {
            let info = read_allowed_local_file(&fp, &["image", "video", "audio", "3d_model"])?;
            args.insert("dataUrl".to_string(), json!(info.data_url));
            if !args.contains_key("name") {
                args.insert("name".to_string(), json!(info.name));
            }
            args.insert("mimeType".to_string(), json!(info.mime));
            args.insert("mediaKind".to_string(), json!(info.kind));
            args.insert("size".to_string(), json!(info.size));
        }
    } else if name == "import_font" && !has_data_url {
        if let Some(fp) = args.get("filePath").and_then(|v| v.as_str()).map(|s| s.to_string()) {
            let info = read_allowed_local_file(&fp, &["font"])?;
            args.insert("dataUrl".to_string(), json!(info.data_url));
            args.insert("fileName".to_string(), json!(info.name));
            args.insert("mimeType".to_string(), json!(info.mime));
            if !args.contains_key("familyName") {
                args.insert("familyName".to_string(), json!(info.stem));
            }
        }
    }

    let data = dispatch_to_webview(app, name, Value::Object(args))?;

    if name == "capture_frame" || name == "get_media" {
        if let Some(b64) = data.get("base64").and_then(|v| v.as_str()).map(|s| s.to_string()) {
            let mime = data
                .get("previewMimeType")
                .or_else(|| data.get("mimeType"))
                .and_then(|v| v.as_str())
                .unwrap_or("image/png")
                .to_string();
            let mut meta = data.clone();
            if let Some(obj) = meta.as_object_mut() {
                obj.remove("base64");
            }
            return Ok(json!({
                "content": [
                    { "type": "image", "data": b64, "mimeType": mime },
                    { "type": "text", "text": serde_json::to_string_pretty(&meta).unwrap_or_default() }
                ]
            }));
        }
    }

    Ok(json!({
        "content": [{ "type": "text", "text": serde_json::to_string_pretty(&data).unwrap_or_default() }]
    }))
}

#[cfg(desktop)]
fn list_sessions_json(app: &AppHandle) -> Vec<Value> {
    let Some(state) = app.try_state::<McpState>() else {
        return Vec::new();
    };
    let Ok(guard) = state.session.lock() else {
        return Vec::new();
    };
    match guard.as_ref() {
        Some(s) => vec![json!({
            "sessionId": s.session_id,
            "page": s.page,
            "projectId": s.project_id,
            "projectName": s.project_name,
            "url": s.url,
            "paused": s.paused,
            "isActiveTarget": true,
            "isPinned": false,
            "transport": "tauri-native",
            "connectedAt": s.connected_at,
            "lastFocusAt": s.last_focus_at
        })],
        None => Vec::new(),
    }
}

#[cfg(desktop)]
fn read_resource(app: &AppHandle, uri: &str) -> Result<Value, String> {
    let studio_dir = crate::studio_cache::active_studio_dir(app);
    if uri == "studio://sessions" {
        let sessions = list_sessions_json(app);
        return Ok(json!({
            "contents": [{
                "uri": uri,
                "mimeType": "application/json",
                "text": serde_json::to_string_pretty(&json!({ "sessions": sessions })).unwrap_or_default()
            }]
        }));
    }
    if uri == "studio://skills" {
        let skills = list_studio_skills(studio_dir.as_deref());
        return Ok(json!({
            "contents": [{
                "uri": uri,
                "mimeType": "application/json",
                "text": serde_json::to_string_pretty(&json!({ "skills": skills })).unwrap_or_default()
            }]
        }));
    }
    if let Some(rest) = uri.strip_prefix("studio://skills/") {
        let trimmed = rest.trim_start_matches('/');
        let mut parts = trimmed.splitn(2, '/');
        let skill_name = parts.next().unwrap_or("");
        let rel_path = parts.next().unwrap_or("SKILL.md");
        let md = read_studio_skill(studio_dir.as_deref(), skill_name, rel_path)?;
        return Ok(json!({
            "contents": [{
                "uri": uri,
                "mimeType": "text/markdown",
                "text": md
            }]
        }));
    }

    let (cmd, params) = match uri {
        "studio://project/current" => ("get_project_state", json!({})),
        "studio://project/layers" | "studio://project/current/layers" => ("list_layers", json!({ "includeNested": true })),
        "studio://project/media" | "studio://project/current/media" => ("list_media", json!({})),
        "studio://registry/effects" => ("list_effects", json!({})),
        "studio://registry/extensions" => ("run_extension_tool", json!({ "listOnly": true })),
        "studio://registry/fonts" => ("list_fonts", json!({})),
        _ => return Err(format!("Unknown resource URI: \"{}\"", uri)),
    };

    let data = dispatch_to_webview(app, cmd, params)?;
    Ok(json!({
        "contents": [{
            "uri": uri,
            "mimeType": "application/json",
            "text": serde_json::to_string_pretty(&data).unwrap_or_default()
        }]
    }))
}

#[cfg(desktop)]
fn handle_json_rpc_message(app: &AppHandle, msg: Value) -> Option<Value> {
    let Some(obj) = msg.as_object() else {
        return Some(jsonrpc_err(Value::Null, -32600, "Invalid JSON-RPC 2.0 Request"));
    };
    if obj.get("jsonrpc").and_then(|v| v.as_str()) != Some("2.0") {
        return Some(jsonrpc_err(
            obj.get("id").cloned().unwrap_or(Value::Null),
            -32600,
            "Invalid JSON-RPC 2.0 Request",
        ));
    }
    let Some(method) = obj.get("method").and_then(|v| v.as_str()) else {
        return Some(jsonrpc_err(
            obj.get("id").cloned().unwrap_or(Value::Null),
            -32600,
            "Missing method",
        ));
    };

    let id = obj.get("id").cloned();
    let is_notification = id.is_none() && method.starts_with("notifications/");
    let reply_id = id.unwrap_or(Value::Null);
    let params = obj.get("params").cloned().unwrap_or_else(|| json!({}));
    let studio_dir = crate::studio_cache::active_studio_dir(app);

    match method {
        "initialize" => {
            let requested = params
                .get("protocolVersion")
                .and_then(|v| v.as_str())
                .unwrap_or(PROTOCOL_VERSION);
            let version = app.package_info().version.to_string();
            Some(jsonrpc_ok(
                reply_id,
                json!({
                    "protocolVersion": requested,
                    "capabilities": {
                        "tools": { "listChanged": false },
                        "resources": { "subscribe": false, "listChanged": false },
                        "prompts": { "listChanged": false }
                    },
                    "serverInfo": {
                        "name": "openfishtools-studio",
                        "version": version
                    },
                    "instructions": "Control OpenFishTools Studio Standalone natively on desktop. Call list_sessions or get_project_state first (includes layers, timeline markers/namedMarkers, and mediaPool assets), use list_media / get_media (or studio://project/media and GET /local-media/<mediaId>) to inspect existing project media before asking for file paths, use batch_operations for multi-step scenes, read workflow skills via read_studio_skill or studio://skills (e.g. \"jedag-jedug-3d\" for JJ 3D edits), and use capture_frame to visually verify your edits."
                }),
            ))
        }
        "notifications/initialized" | "notifications/cancelled" => None,
        "ping" => Some(jsonrpc_ok(reply_id, json!({}))),
        "tools/list" => {
            let manifest = load_manifest_for_dir(studio_dir.as_deref());
            let tools = manifest.get("tools").cloned().unwrap_or_else(|| json!([]));
            Some(jsonrpc_ok(reply_id, json!({ "tools": tools })))
        }
        "tools/call" => {
            let Some(tool_name) = params.get("name").and_then(|v| v.as_str()) else {
                return Some(jsonrpc_err(reply_id, -32602, "tools/call requires params.name"));
            };
            let tool_args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            match execute_tool_call(app, tool_name, tool_args) {
                Ok(result) => Some(jsonrpc_ok(reply_id, result)),
                Err(err) => Some(jsonrpc_ok(
                    reply_id,
                    json!({
                        "isError": true,
                        "content": [{ "type": "text", "text": err }]
                    }),
                )),
            }
        }
        "resources/list" => {
            let manifest = load_manifest_for_dir(studio_dir.as_deref());
            let resources = manifest
                .get("resources")
                .cloned()
                .unwrap_or_else(|| json!([]));
            Some(jsonrpc_ok(reply_id, json!({ "resources": resources })))
        }
        "resources/read" => {
            let Some(uri) = params.get("uri").and_then(|v| v.as_str()) else {
                return Some(jsonrpc_err(
                    reply_id,
                    -32602,
                    "resources/read requires params.uri",
                ));
            };
            match read_resource(app, uri) {
                Ok(res) => Some(jsonrpc_ok(reply_id, res)),
                Err(err) => Some(jsonrpc_err(reply_id, -32603, err)),
            }
        }
        "prompts/list" => {
            let manifest = load_manifest_for_dir(studio_dir.as_deref());
            let prompts = manifest
                .get("prompts")
                .cloned()
                .unwrap_or_else(|| json!([]));
            Some(jsonrpc_ok(reply_id, json!({ "prompts": prompts })))
        }
        "prompts/get" => {
            let Some(p_name) = params.get("name").and_then(|v| v.as_str()) else {
                return Some(jsonrpc_err(reply_id, -32602, "prompts/get requires params.name"));
            };
            let p_args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            match build_prompt_messages(p_name, &p_args) {
                Ok(res) => Some(jsonrpc_ok(reply_id, res)),
                Err(err) => Some(jsonrpc_err(reply_id, -32602, err)),
            }
        }
        _ => {
            if is_notification {
                None
            } else {
                Some(jsonrpc_err(
                    reply_id,
                    -32601,
                    format!("Method not found: {}", method),
                ))
            }
        }
    }
}

#[cfg(desktop)]
fn write_http_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    content_type: &str,
    body: &[u8],
    extra_headers: &[(&str, &str)],
) {
    let mut header_buf = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, HEAD, POST, DELETE, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type, Accept, Mcp-Session-Id\r\nAccess-Control-Expose-Headers: Mcp-Session-Id\r\nConnection: close\r\n",
        status,
        reason,
        content_type,
        body.len()
    );
    for (k, v) in extra_headers {
        header_buf.push_str(&format!("{}: {}\r\n", k, v));
    }
    header_buf.push_str("\r\n");
    let _ = stream.write_all(header_buf.as_bytes());
    if !body.is_empty() {
        let _ = stream.write_all(body);
    }
    let _ = stream.flush();
}

#[cfg(desktop)]
fn handle_tcp_connection(mut stream: TcpStream, app: &AppHandle) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));

    let Ok(peer) = stream.peer_addr() else {
        return;
    };
    if !peer.ip().is_loopback() {
        let body = br#"{"error":"MCP is loopback-only"}"#;
        write_http_response(&mut stream, 403, "Forbidden", "application/json", body, &[]);
        return;
    }

    let Ok(cloned) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(cloned);

    let mut request_line = String::new();
    if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
        return;
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_ascii_uppercase();
    let raw_target = parts.next().unwrap_or("/");
    let path_only = raw_target.split('?').next().unwrap_or("/");

    let mut headers = HashMap::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    if is_proxy_header_present(&headers) {
        let body = br#"{"error":"Proxied requests are blocked for loopback MCP"}"#;
        write_http_response(&mut stream, 403, "Forbidden", "application/json", body, &[]);
        return;
    }

    if method == "OPTIONS" {
        write_http_response(&mut stream, 204, "No Content", "text/plain", b"", &[]);
        return;
    }

    if (path_only == "/mcp" || path_only == "/health") && method == "GET" {
        let sessions = list_sessions_json(app);
        let endpoint = app
            .try_state::<McpState>()
            .and_then(|s| s.endpoint_url.lock().ok().and_then(|g| g.clone()));
        let payload = json!({
            "ok": true,
            "app": "openfishtools-standalone",
            "protocolVersion": PROTOCOL_VERSION,
            "endpoint": endpoint,
            "connected": !sessions.is_empty(),
            "sessions": sessions
        });
        let body = serde_json::to_vec(&payload).unwrap_or_default();
        write_http_response(&mut stream, 200, "OK", "application/json; charset=utf-8", &body, &[]);
        return;
    }

    if path_only == "/media" && method == "GET" {
        let storage_dir = crate::native_storage::get_active_storage_dir(app);
        let media_dir = storage_dir.join("media");
        let project_filter = parse_query_param(raw_target, "projectId");
        let http_base = app
            .try_state::<McpState>()
            .and_then(|s| s.endpoint_url.lock().ok().and_then(|g| g.clone()))
            .map(|ep| ep.trim_end_matches("/mcp").to_string());
        let media = list_disk_media_in_dir(
            &media_dir,
            project_filter.as_deref(),
            http_base.as_deref(),
        );
        let payload = json!({
            "ok": true,
            "storageDir": storage_dir.to_string_lossy(),
            "projectId": project_filter,
            "count": media.len(),
            "media": media
        });
        let body = serde_json::to_vec(&payload).unwrap_or_default();
        write_http_response(&mut stream, 200, "OK", "application/json; charset=utf-8", &body, &[]);
        return;
    }

    if let Some(raw_media_id) = path_only.strip_prefix("/local-media/") {
        if method == "GET" || method == "HEAD" {
            let media_dir = crate::native_storage::get_active_storage_dir(app).join("media");
            let want_thumb = parse_query_param(raw_target, "thumb")
                .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                .unwrap_or(false);
            let (target_path, mime, orig_name) =
                match resolve_local_media_in_dir(&media_dir, raw_media_id, want_thumb) {
                    Ok(res) => res,
                    Err((status, msg)) => {
                        let reason = if status == 400 { "Bad Request" } else { "Not Found" };
                        let body = serde_json::to_vec(&json!({ "error": msg })).unwrap_or_default();
                        write_http_response(&mut stream, status, reason, "application/json", &body, &[]);
                        return;
                    }
                };
            let file_path_hdr = target_path.to_string_lossy().into_owned();
            let disp_hdr = orig_name.map(|n| format!("inline; filename=\"{}\"", n));

            if method == "HEAD" {
                let len_str = fs::metadata(&target_path)
                    .map(|m| m.len().to_string())
                    .unwrap_or_else(|_| "0".to_string());
                let mut hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nCache-Control: no-store\r\nAccess-Control-Allow-Origin: *\r\nX-Media-File-Path: {}\r\nConnection: close\r\n",
                    mime, len_str, file_path_hdr
                );
                if let Some(d) = disp_hdr.as_deref() {
                    hdr.push_str(&format!("Content-Disposition: {}\r\n", d));
                }
                hdr.push_str("\r\n");
                let _ = stream.write_all(hdr.as_bytes());
                let _ = stream.flush();
                return;
            }

            if let Some(range_hdr) = headers.get("range") {
                if let Some(spec) = range_hdr.strip_prefix("bytes=") {
                    if let Ok(mut f) = fs::File::open(&target_path) {
                        if let Ok(meta) = f.metadata() {
                            let total_len = meta.len();
                            if total_len > 0 {
                                let mut rparts = spec.split('-');
                                let s_str = rparts.next().unwrap_or("");
                                let e_str = rparts.next().unwrap_or("");
                                if let Ok(start) = s_str.parse::<u64>() {
                                    let max_chunk: u64 = 16 * 1024 * 1024;
                                    let end = if e_str.is_empty() {
                                        (start + max_chunk - 1).min(total_len - 1)
                                    } else {
                                        e_str.parse::<u64>().unwrap_or(total_len - 1).min(total_len - 1)
                                    };
                                    if start <= end && start < total_len {
                                        let chunk_len = (end - start + 1) as usize;
                                        let mut buf = vec![0u8; chunk_len];
                                        if f.seek(SeekFrom::Start(start)).is_ok()
                                            && f.read_exact(&mut buf).is_ok()
                                        {
                                            let cr = format!("bytes {}-{}/{}", start, end, total_len);
                                            let mut extra: Vec<(&str, &str)> = vec![
                                                ("Accept-Ranges", "bytes"),
                                                ("Content-Range", cr.as_str()),
                                                ("X-Media-File-Path", file_path_hdr.as_str()),
                                            ];
                                            if let Some(d) = disp_hdr.as_deref() {
                                                extra.push(("Content-Disposition", d));
                                            }
                                            write_http_response(
                                                &mut stream,
                                                206,
                                                "Partial Content",
                                                &mime,
                                                &buf,
                                                &extra,
                                            );
                                            return;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            match fs::read(&target_path) {
                Ok(bytes) => {
                    let mut extra: Vec<(&str, &str)> = vec![
                        ("Accept-Ranges", "bytes"),
                        ("X-Media-File-Path", file_path_hdr.as_str()),
                    ];
                    if let Some(d) = disp_hdr.as_deref() {
                        extra.push(("Content-Disposition", d));
                    }
                    write_http_response(&mut stream, 200, "OK", &mime, &bytes, &extra);
                }
                Err(e) => {
                    let body = serde_json::to_vec(&json!({ "error": format!("Failed reading media: {}", e) }))
                        .unwrap_or_default();
                    write_http_response(&mut stream, 500, "Internal Server Error", "application/json", &body, &[]);
                }
            }
            return;
        }
    }

    if path_only == "/mcp" && method == "DELETE" {
        write_http_response(&mut stream, 204, "No Content", "text/plain", b"", &[]);
        return;
    }

    if path_only != "/mcp" || method != "POST" {
        let body = br#"{"error":"Not Found"}"#;
        write_http_response(&mut stream, 404, "Not Found", "application/json", body, &[]);
        return;
    }

    let content_len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    if content_len > MAX_HTTP_BODY_BYTES {
        let body = br#"{"error":"Payload too large"}"#;
        write_http_response(
            &mut stream,
            413,
            "Payload Too Large",
            "application/json",
            body,
            &[],
        );
        return;
    }

    let mut body_bytes = vec![0u8; content_len];
    if content_len > 0 && reader.read_exact(&mut body_bytes).is_err() {
        let err = serde_json::to_vec(&jsonrpc_err(Value::Null, -32700, "Incomplete request body"))
            .unwrap_or_default();
        write_http_response(&mut stream, 400, "Bad Request", "application/json", &err, &[]);
        return;
    }

    let parsed: Value = match serde_json::from_slice(&body_bytes) {
        Ok(v) => v,
        Err(e) => {
            let err = serde_json::to_vec(&jsonrpc_err(
                Value::Null,
                -32700,
                format!("Parse error: {}", e),
            ))
            .unwrap_or_default();
            write_http_response(&mut stream, 400, "Bad Request", "application/json", &err, &[]);
            return;
        }
    };

    let session_hdr = headers
        .get("mcp-session-id")
        .cloned()
        .unwrap_or_else(|| format!("ofts_mcp_{}", McpState::now_ms()));

    let response_opt = if let Value::Array(batch) = parsed {
        let mut replies = Vec::new();
        for item in batch {
            if let Some(reply) = handle_json_rpc_message(app, item) {
                replies.push(reply);
            }
        }
        if replies.is_empty() {
            None
        } else {
            Some(Value::Array(replies))
        }
    } else {
        handle_json_rpc_message(app, parsed)
    };

    let extra = [("Mcp-Session-Id", session_hdr.as_str())];
    match response_opt {
        None => {
            write_http_response(&mut stream, 202, "Accepted", "text/plain", b"", &extra);
        }
        Some(val) => {
            let out = serde_json::to_vec(&val).unwrap_or_default();
            write_http_response(
                &mut stream,
                200,
                "OK",
                "application/json; charset=utf-8",
                &out,
                &extra,
            );
        }
    }
}

// =========================================================================
// UNIT TESTS (Verified automatically by GitHub Actions `cargo test`)
// =========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_base64_encode() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"OpenFishTools"), "T3BlbkZpc2hUb29scw==");
    }

    #[test]
    fn test_fallback_manifest_valid() {
        let m = load_manifest_for_dir(None);
        let tools = m.get("tools").and_then(|v| v.as_array()).unwrap();
        let resources = m.get("resources").and_then(|v| v.as_array()).unwrap();
        let prompts = m.get("prompts").and_then(|v| v.as_array()).unwrap();
        assert!(tools.len() >= 29);
        assert!(resources.len() >= 8);
        assert!(prompts.len() >= 4);
        let beatmarks_tool = tools
            .iter()
            .find(|t| t.get("name").and_then(|v| v.as_str()) == Some("manage_beatmarks"))
            .expect("manage_beatmarks tool missing");
        let bm_props = beatmarks_tool
            .pointer("/inputSchema/properties")
            .and_then(|v| v.as_object())
            .expect("manage_beatmarks inputSchema.properties missing");
        assert!(bm_props.contains_key("scope"), "manage_beatmarks must expose scope parameter");
        let one_of = beatmarks_tool
            .pointer("/inputSchema/properties/markers/items/oneOf")
            .and_then(|v| v.as_array())
            .expect("manage_beatmarks markers items must support number and object via oneOf");
        assert!(one_of.len() >= 2);
        assert!(tools
            .iter()
            .any(|t| t.get("name").and_then(|v| v.as_str()) == Some("read_studio_skill")));
        assert!(tools
            .iter()
            .any(|t| t.get("name").and_then(|v| v.as_str()) == Some("list_media")));
        assert!(tools
            .iter()
            .any(|t| t.get("name").and_then(|v| v.as_str()) == Some("get_media")));
        assert!(resources
            .iter()
            .any(|r| r.get("uri").and_then(|v| v.as_str()) == Some("studio://project/media")));
    }

    #[test]
    fn test_local_media_resolution_and_security() {
        let tmp = std::env::temp_dir().join(format!("ofts_media_mcp_test_{}", McpState::now_ms()));
        fs::create_dir_all(&tmp).unwrap();
        let png_bytes = b"\x89PNG\r\n\x1a\nfake_png_body";
        fs::write(tmp.join("med_123.bin"), png_bytes).unwrap();
        fs::write(
            tmp.join("med_123.meta.json"),
            r#"{"id":"med_123","projectId":"prj_a","name":"hero.png","type":"image","mimeType":"image/png","size":21,"width":1080,"height":1920,"thumbUrl":"blob:ofts://dead"}"#,
        )
        .unwrap();

        let (p, mime, name) = resolve_local_media_in_dir(&tmp, "med_123", false).unwrap();
        assert_eq!(p, tmp.join("med_123.bin"));
        assert_eq!(mime, "image/png");
        assert_eq!(name.as_deref(), Some("hero.png"));

        // Path traversal must be rejected with 400
        assert_eq!(
            resolve_local_media_in_dir(&tmp, "../etc/passwd", false).unwrap_err().0,
            400
        );
        assert_eq!(
            resolve_local_media_in_dir(&tmp, "med_missing", false).unwrap_err().0,
            404
        );

        assert_eq!(parse_query_param("/local-media/med_123?thumb=1&foo=bar", "thumb").as_deref(), Some("1"));
        assert_eq!(parse_query_param("/media?projectId=prj_a", "projectId").as_deref(), Some("prj_a"));

        let listed = list_disk_media_in_dir(&tmp, Some("prj_a"), Some("http://127.0.0.1:3000"));
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0]["id"], "med_123");
        assert_eq!(listed[0]["httpUrl"], "http://127.0.0.1:3000/local-media/med_123");
        assert_eq!(listed[0]["thumbUrl"], "http://127.0.0.1:3000/local-media/med_123");

        let empty = list_disk_media_in_dir(&tmp, Some("prj_other"), Some("http://127.0.0.1:3000"));
        assert!(empty.is_empty());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_allowlist_and_proxy_guard() {
        assert!(is_allowed_export_ext(Path::new("render.mp4")));
        assert!(is_allowed_export_ext(Path::new("frame.PNG")));
        assert!(!is_allowed_export_ext(Path::new("evil.sh")));
        assert!(!is_allowed_export_ext(Path::new("script.js")));

        assert_eq!(lookup_import_mime(".png"), Some(("image/png", "image")));
        assert_eq!(lookup_import_mime(".m4a"), Some(("audio/mp4", "audio")));
        assert_eq!(lookup_import_mime(".js"), None);
        assert_eq!(lookup_import_mime(".env"), None);

        let mut h = HashMap::new();
        h.insert("host".to_string(), "127.0.0.1:3000".to_string());
        assert!(!is_proxy_header_present(&h));

        h.insert("x-forwarded-for".to_string(), "8.8.8.8".to_string());
        assert!(is_proxy_header_present(&h));

        let mut h2 = HashMap::new();
        h2.insert("host".to_string(), "evil.example.com".to_string());
        assert!(is_proxy_header_present(&h2));
    }

    #[test]
    fn test_skill_path_traversal_blocked() {
        let tmp = std::env::temp_dir().join(format!("ofts_mcp_test_{}", McpState::now_ms()));
        let skill_dir = tmp.join("mcp").join("skills").join("jedag-jedug-3d");
        fs::create_dir_all(&skill_dir).unwrap();
        fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: jedag-jedug-3d\ndescription: >-\n  JJ 3D workflow\n---\n# JJ\n",
        )
        .unwrap();

        let listed = list_studio_skills(Some(&tmp));
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0]["name"], "jedag-jedug-3d");
        assert_eq!(listed[0]["description"], "JJ 3D workflow");

        let ok = read_studio_skill(Some(&tmp), "jedag-jedug-3d", "SKILL.md").unwrap();
        assert!(ok.contains("# JJ"));

        assert!(read_studio_skill(Some(&tmp), "jedag-jedug-3d", "../../../etc/passwd").is_err());
        assert!(read_studio_skill(Some(&tmp), "../evil", "SKILL.md").is_err());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_prompts_get() {
        let res = build_prompt_messages("create_jedag_jedug_3d", &json!({ "theme": "Y2K pink" }))
            .unwrap();
        let text = res["messages"][0]["content"]["text"].as_str().unwrap();
        assert!(text.contains("jedag-jedug-3d"));
        assert!(text.contains("Y2K pink"));
        assert!(build_prompt_messages("unknown_prompt", &json!({})).is_err());
    }
}
