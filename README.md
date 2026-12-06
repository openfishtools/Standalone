# FishTools Studio (Standalone)

Aplikasi native standalone untuk **FishTools Studio** (Windows, macOS, & Android) berbasis **Tauri v2** + **Rust**.

## Fitur Utama

- **100% GitHub-fetched Studio (Release)**: Build release tidak menanamkan file web Studio di dalam binary/APK. Saat pertama kali dibuka, aplikasi mengunduh `openfishtools/Studio` (`main`) ke cache lokal dan menayangkannya lewat protokol lokal `ofts://` (offline-ready + auto-update).
- **Debug Build dengan Studio Lokal + Perf HUD**: Build debug otomatis menyertakan folder `../Studio` lokal serta overlay FPS/frame-time/VRAM-disk cache.
- **Native Local Disk Storage**: Project dan media disimpan langsung di penyimpanan disk lokal (bebas batas kuota IndexedDB WebView), plus 2-tier preview cache (Hot VRAM + Cold disk cache di `app_cache_dir/preview-cache/`).
- **Native Streaming Export & Native FFmpeg**: Streaming export langsung ke disk dan dukungan FFmpeg native (Windows `ffmpeg.exe`, macOS `ffmpeg` otomatis untuk Apple Silicon & Intel, serta Android `ffmpeg-kit-min-gpl` JNI).
- **Integrasi OS & Pembaruan Aplikasi**: Deep-link (`ofts://`, `fishtools://`, `openfishtools://`), asosiasi file `.ofts` (Windows, macOS, & Android), `Ctrl+S` / `Cmd+S` direct overwrite, pengelola runtime/cache/storage melalui menu Settings (`Runtime & Cache` atau `Ctrl+Shift+U` / `Cmd+Shift+U`), serta pengecekan update aplikasi dari GitHub Releases (unduh dan buka installer `.exe`/`.dmg` langsung di Windows & macOS, atau unduh APK melalui browser sistem di Android).

## Prasyarat Build

- **Node.js** >= 18
- **Rust** (`rustup` dengan target sesuai platform: `x86_64-pc-windows-msvc`, `aarch64-apple-darwin` / `x86_64-apple-darwin`, atau `aarch64-linux-android`)
- **Windows**: Visual Studio Build Tools 2022 (C++ / MSVC) & WebView2 Runtime
- **macOS**: Xcode Command Line Tools (`xcode-select --install`), macOS >= 11.0
- **Android**: JDK 17 (`JAVA_HOME`), Android SDK (`ANDROID_HOME`), NDK 27 (`NDK_HOME`)

## Perintah Build

```bash
npm install

# Windows
npm run build:win:debug
npm run build:win

# macOS (otomatis Universal DMG jika kedua target arm64 + x64 terpasang)
npm run build:mac:debug
npm run build:mac

# Android (APK)
npm run build:android:debug
npm run build:android
```

Semua hasil build otomatis ditempatkan di `src-tauri/build/{debug,release}/{win,mac,android}/`.

## Catatan Instalasi macOS

Build rilis macOS ditandatangani secara ad-hoc tanpa Apple Developer ID berbayar. Jika macOS Gatekeeper memblokir pembukaan pertama kali setelah mengunduh `.dmg` dari browser, klik kanan pada `FishTools Studio.app` lalu pilih **Open**, atau jalankan perintah berikut di Terminal setelah menyalin aplikasi ke folder `Applications`:

```bash
xattr -cr "/Applications/FishTools Studio.app"
```

## Android Release Signing

Jalankan script interaktif untuk membuat keystore lokal (di luar repo Git):

```powershell
.\scripts\create-keystore.ps1
```

Script ini membuat `fishtools-release.jks` dan `src-tauri/gen/android/keystore.properties` (keduanya di-gitignore). Untuk CI/GitHub Actions, `build.gradle.kts` juga membaca environment variables `KEYSTORE_PATH`, `KEYSTORE_PASSWORD`, `KEY_ALIAS`, dan `KEY_PASSWORD`.

## Code Signing Policy

Free code signing on Windows (when enabled for public releases) is provided by [SignPath.io](https://signpath.io/), certificate by [SignPath Foundation](https://signpath.org/). Release binaries are built reproducibly from this public repository without telemetry or third-party trackers.
