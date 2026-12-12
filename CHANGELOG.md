# Changelog

## v1.0.0

- **Independent Versioning (`v1.0.0`)**: FishTools Studio Standalone kini memiliki siklus versi independen terpisah dari runtime web `openfishtools/Studio` (tidak lagi auto-overwrite mengikuti versi Studio).
- **MCP Media Pool & Loopback HTTP Endpoints (`native_mcp.rs`)**:
  - Menambahkan endpoint loopback `GET` / `HEAD /local-media/<mediaId>` (dengan dukungan `?thumb=1`, `Range` `206 Partial Content`, `Content-Type`, dan `X-Media-File-Path`) serta `GET /media`.
  - Menambahkan resource MCP `studio://project/media` (plus alias `studio://project/current/media` dan `studio://project/current/layers`).
  - Dukungan respons gambar multimodal inline untuk tool `get_media` serta sinkronisasi `mcp-manifest-fallback.json` (`list_media`, `get_media`, `studio://project/media`).

## v0.9.6

- Memperbarui fallback manifest MCP (`mcp-manifest-fallback.json`) dan prompt/unit test `native_mcp.rs` untuk dukungan `scope` (`all`/`timeline`/`layer`) serta named/colored markers pada `manage_beatmarks` dan `get_project_state`.
- Sinkronisasi versi dengan FishTools Studio v0.9.6.

## v0.9.4

- Menambahkan deteksi magic-bytes MIME (`JPEG`/`PNG`/`WebP`) untuk endpoint `/preview-cache/`.
- Menambahkan header `Content-Length` dan dukungan `HEAD` pada endpoint `/local-media/` untuk respons playback audio/video yang lebih cepat di WKWebView.
- Sinkronisasi versi dengan FishTools Studio v0.9.4.

## v0.9.3

- Menambahkan server MCP native loopback khusus desktop (Windows & macOS) beserta bridge Tauri untuk integrasi klien AI.
- Menambahkan sinkronisasi cache untuk `mcp/manifest.json` dan `mcp/skills/` dari repo Studio.
- Sinkronisasi versi dengan FishTools Studio v0.9.3.

## v0.9.2

- Sinkronisasi versi dengan FishTools Studio v0.9.2.

## v0.9.1

- Perbaikan tombol Download pada notifikasi update aplikasi (`bridge/ofts-native.js`, `src-tauri/src/lib.rs`, `MainActivity.kt`): menambahkan pengunduh installer langsung dengan indikator progres dan peluncur setup otomatis di Windows (`download_app_update` + `launch_installer`), serta pembuka tautan browser sistem di Android (`openExternalUrl` + `DownloadListener`).
- Intersepsi tautan eksternal (`target="_blank"` dan `window.open`) agar dibuka di browser default sistem tanpa menimpa sesi WebView Studio, ditambah tombol kembali pada halaman lokal `privacy.html` dan `terms.html`.
- Perbaikan navigasi tombol Back Android (`__OFTS_HANDLE_BACK__` dan `shell/loader.js`) agar menutup ContextMenu, Popover, Drawer, Export Overlay, dan Modal secara berurutan serta menyimpan project sebelum kembali dari Editor ke Dashboard.
- Penambahan informasi versi aplikasi, tombol `Check App Update`, dan akses `Runtime & Cache` langsung di dalam modal Settings Dashboard Studio.
- Peningkatan layar `Studio Settings` (`?manage=1`) dan loader startup: menampilkan detail progres sinkronisasi, opsi lewati ke cache offline saat jaringan lambat, serta tombol update aplikasi Standalone.
- Penulisan atomik untuk file project, metadata media, dan pengaturan lokal di `native_storage.rs`, pembersihan `settings.json` saat Factory Reset, serta dukungan pembukaan file `.ofts` dari intent `content://` di Android.
- Sinkronisasi `Cargo.lock` di `scripts/sync-version.js` dan perbaikan ekstraksi `CHANGELOG.md` lintas akhir baris (CRLF/LF) pada workflow rilis.
- Dukungan penuh build dan rilis **macOS Universal** (`aarch64` Apple Silicon & `x86_64` Intel `.dmg`): penambahan target bundle `dmg`/`app`, skema deep-link `Info.plist`, handler Finder/URL `RunEvent::Opened`, pembacaan kapasitas disk via `df`, auto-download static FFmpeg macOS (`arm64` & `x86_64`), pengunduh & pembuka `.dmg` otomatis di update checker, serta job `build-macos` di GitHub Actions.
- Otomatisasi sinkronisasi versi ke Studio pada script build/dev dan perbaikan checkout tag pada workflow rilis GitHub Actions.

## v0.8.8

- Sinkronisasi versi dengan FishTools Studio v0.8.8.

## v0.8.7

- Sinkronisasi versi dengan FishTools Studio v0.8.7.

## v0.8.6

- Sinkronisasi versi dengan FishTools Studio v0.8.6.

## v0.8.3

- Sinkronisasi versi dengan FishTools Studio v0.8.3.

## v0.8.1

- Sinkronisasi versi dengan FishTools Studio v0.8.1.

## v0.8.0

- Sinkronisasi versi dengan FishTools Studio v0.8.0 dan pembaruan `tauri.properties` Android di `scripts/sync-version.js`.

## v0.7.5

- Sinkronisasi versi dengan FishTools Studio v0.7.5.

## v0.7.4

- **Binary 3D Model Storage (`OF3D`) di `bridge/ofts-native.js`**: Memisahkan `modelData` 3D (`.zip`/`.fbx`/`.obj`) dari `.meta.json` ke file biner kompak `{id}.bin` (`packModelDataBin` / `unpackModelDataBin`) sehingga tidak lagi memicu blank hitam/hang WebView akibat `JSON.stringify`/`JSON.parse` jutaan angka geometri.
- **Standalone App Update Checker (`bridge/ofts-native.js`)**: Menambahkan `window.OFTSNative.checkAppUpdate()` & auto-check ringan ke GitHub Releases saat Dashboard dibuka, dengan banner flat bertema aplikasi dan tombol download otomatis sesuai platform (`setup.exe` untuk Windows / `.apk` untuk Android).

## v0.7.2

- Fix performa Windows WebView2 yang sempat fallback ke software rendering (menghapus flag `--enable-zero-copy`, `--force_high_performance_gpu`, dan `--ignore-gpu-blocklist` di `tauri.conf.json`).
- Sinkronisasi versi otomatis dengan `openfishtools/Studio` (`v0.7.2`).

## v0.7.1

- Rebuild Standalone app dengan **Tauri v2** (Windows x64 & Android arm64-v8a).
- Studio diambil langsung dari `openfishtools/Studio` (`main`) dan di-cache secara lokal (offline-ready + auto-update).
- Penyimpanan project & media langsung ke disk lokal (bukan IndexedDB WebView).
- 2-tier preview cache (Hot VRAM + Cold disk cache lokal) dengan auto-clear saat keluar project atau cache dimatikan.
- Dukungan native FFmpeg (Windows `ffmpeg.exe` & Android `ffmpeg-kit-min-gpl`) dan streaming export langsung ke disk.
- Fix deep-link preset saat cold start, fix binary IPC di Android, dan penandatanganan APK release dengan Release Keystore.
