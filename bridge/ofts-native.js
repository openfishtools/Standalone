(function () {
  'use strict';

  if (!window.__TAURI__) return;

  // Mark as native app for Studio's getStudioApiUrl() & isRunningInsideNativeApp()
  window.__OFT_NATIVE_APP__ = true;

  const { invoke, convertFileSrc } = window.__TAURI__.core;
  const { listen } = window.__TAURI__.event;

  const isAndroidUA = /Android/i.test(navigator.userAgent || '');
  const isMacUA = /Macintosh|Mac OS X/i.test(navigator.userAgent || '');
  let detectedPlatform = isAndroidUA ? 'android' : (isMacUA ? 'macos' : 'windows');
  invoke('app_info')
    .then(function (info) {
      if (info && info.platform) {
        detectedPlatform = info.platform;
      }
    })
    .catch(function () {});

  // 1. Disable Service Worker in native WebView
  if (navigator.serviceWorker) {
    navigator.serviceWorker.register = function () {
      return Promise.reject(new Error('SW disabled in native'));
    };
  }

  // 2. Block browser-only shortcuts without stopping propagation to editor shortcuts
  window.addEventListener('keydown', function (e) {
    const key = (e.key || '').toLowerCase();
    const ctrlOrMeta = e.ctrlKey || e.metaKey;
    if (ctrlOrMeta && e.shiftKey && key === 'u') {
      e.preventDefault();
      invoke('open_updater_ui').catch(function () {});
      return;
    }
    if (
      e.key === 'F5' ||
      e.key === 'F3' ||
      e.key === 'F7' ||
      (ctrlOrMeta && (key === 'r' || key === 'p' || key === 'u'))
    ) {
      e.preventDefault();
    }
  });

  // 3. Block default browser context menu outside editable text fields
  window.addEventListener('contextmenu', function (e) {
    const target = e.target;
    if (
      target &&
      typeof target.closest === 'function' &&
      target.closest('input, textarea, [contenteditable]')
    ) {
      return;
    }
    e.preventDefault();
  });

  // 4. Helpers for extensions, MIME, and path memory
  function getExtension(filename) {
    if (!filename || typeof filename !== 'string') return null;
    const idx = filename.lastIndexOf('.');
    if (idx <= 0 || idx === filename.length - 1) return null;
    return filename.slice(idx + 1).toLowerCase();
  }

  function guessMime(filename) {
    const ext = getExtension(filename) || '';
    const map = {
      mp4: 'video/mp4',
      webm: 'video/webm',
      mov: 'video/quicktime',
      mp3: 'audio/mpeg',
      wav: 'audio/wav',
      png: 'image/png',
      jpg: 'image/jpeg',
      jpeg: 'image/jpeg',
      webp: 'image/webp',
      gif: 'image/gif',
      svg: 'image/svg+xml',
      ogg: 'audio/ogg',
      m4a: 'audio/mp4',
      flac: 'audio/flac',
      glb: 'model/gltf-binary',
      apk: 'application/vnd.android.package-archive',
      dmg: 'application/x-apple-diskimage',
      zip: 'application/zip',
      json: 'application/json',
      ofts: 'application/octet-stream',
      fishpreset: 'application/json',
    };
    return map[ext] || 'application/octet-stream';
  }

  function toUint8Array(data) {
    if (data instanceof Uint8Array) return data;
    if (data instanceof ArrayBuffer) return new Uint8Array(data);
    if (ArrayBuffer.isView(data)) {
      return new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
    }
    return new Uint8Array(data || 0);
  }

  const INTERNAL_HOSTS = {
    'ofts.localhost': true,
    'tauri.localhost': true,
    'localhost': true,
    '127.0.0.1': true,
  };

  function isExternalUrl(rawUrl) {
    if (!rawUrl || typeof rawUrl !== 'string') return false;
    const trimmed = rawUrl.trim();
    if (!trimmed || trimmed.startsWith('#') || /^javascript:/i.test(trimmed)) return false;
    try {
      const parsed = new URL(trimmed, window.location.href);
      const proto = (parsed.protocol || '').toLowerCase();
      if (proto === 'mailto:') return true;
      if (proto === 'http:' || proto === 'https:') {
        const host = (parsed.hostname || '').toLowerCase();
        return !INTERNAL_HOSTS[host];
      }
    } catch (_) {}
    return false;
  }

  async function openExternalUrl(rawUrl) {
    if (!rawUrl || typeof rawUrl !== 'string') return false;
    let resolved = rawUrl.trim();
    try {
      resolved = new URL(resolved, window.location.href).href;
    } catch (_) {}
    if (
      detectedPlatform === 'android' &&
      window.AndroidNative &&
      typeof window.AndroidNative.openExternalUrl === 'function'
    ) {
      try {
        if (window.AndroidNative.openExternalUrl(resolved)) {
          return true;
        }
      } catch (_) {}
    }
    try {
      await invoke('open_external_url', { url: resolved });
      return true;
    } catch (err) {
      console.warn('[OFTSNative] open_external_url failed:', err);
      return false;
    }
  }

  const PROJECT_PATH_KEY = 'ofts_native_project_paths_v1';
  let currentProjectPath = null;

  function loadProjectPaths() {
    try {
      return JSON.parse(sessionStorage.getItem(PROJECT_PATH_KEY) || '{}');
    } catch (_) {
      return {};
    }
  }

  function saveProjectPathForId(projectId, filePath) {
    currentProjectPath = filePath || null;
    if (!projectId || !filePath) return;
    try {
      const map = loadProjectPaths();
      map[String(projectId)] = filePath;
      sessionStorage.setItem(PROJECT_PATH_KEY, JSON.stringify(map));
    } catch (_) {}
  }

  function getProjectPathForId(projectId) {
    if (projectId) {
      const map = loadProjectPaths();
      if (map[String(projectId)]) return map[String(projectId)];
    }
    return currentProjectPath;
  }

  function uint8ToBase64(u8) {
    const chunk = 0x8000;
    const parts = [];
    for (let i = 0; i < u8.length; i += chunk) {
      parts.push(String.fromCharCode.apply(null, u8.subarray(i, i + chunk)));
    }
    return btoa(parts.join(''));
  }

  function toIpcBinaryPayload(u8) {
    if (detectedPlatform === 'android') {
      return { b64: uint8ToBase64(u8) };
    }
    return u8;
  }

  // 5. Streaming File Writer (Windows: native Save dialog; Android: cache + MediaStore publish)
  async function createStreamObject(targetPath, displayName, mimeType) {
    const handle = await invoke('open_write_stream', { path: targetPath });
    let closed = false;
    return {
      path: targetPath,
      write: async function (chunk, offset) {
        if (closed) throw new Error('Stream already closed');
        const u8 = toUint8Array(chunk);
        const headers = { 'x-handle': String(handle) };
        if (typeof offset === 'number' && isFinite(offset) && offset >= 0) {
          headers['x-offset'] = String(Math.floor(offset));
        }
        await invoke('write_stream_chunk', toIpcBinaryPayload(u8), { headers: headers });
      },
      close: async function () {
        if (closed) return targetPath;
        closed = true;
        const finalPath = await invoke('close_write_stream', { handle: handle });
        if (
          detectedPlatform === 'android' &&
          window.AndroidNative &&
          typeof window.AndroidNative.publishToDownloads === 'function'
        ) {
          const mime = mimeType || guessMime(displayName);
          window.AndroidNative.publishToDownloads(finalPath, displayName || 'export.bin', mime);
        }
        return finalPath;
      },
      abort: async function () {
        if (closed) return;
        closed = true;
        try {
          await invoke('abort_write_stream', { handle: handle });
        } catch (_) {}
      },
    };
  }

  async function openWriteStream(suggestedName, ext, mimeType) {
    const safeName = suggestedName || 'export.bin';
    const fileExt = ext || getExtension(safeName);
    if (detectedPlatform === 'android') {
      const uniqueName = Date.now() + '_' + safeName.replace(/[^a-zA-Z0-9._-]/g, '_');
      return createStreamObject('cache:' + uniqueName, safeName, mimeType || guessMime(safeName));
    }
    const path = await invoke('pick_save_path', {
      suggestedName: safeName,
      ext: fileExt,
    });
    if (!path) return null; // User cancelled
    return createStreamObject(path, safeName, mimeType || guessMime(safeName));
  }

  async function openWriteStreamAtPath(exactPath, mimeType) {
    if (!exactPath) return null;
    const parts = exactPath.split(/[\\/]/);
    const displayName = parts[parts.length - 1] || 'project.ofts';
    return createStreamObject(exactPath, displayName, mimeType || guessMime(displayName));
  }

  const CHUNK_SIZE = 4 * 1024 * 1024; // 4 MB
  const STREAM_THRESHOLD = 16 * 1024 * 1024; // 16 MB

  async function saveBlobStreamed(blob, suggestedName, existingPath) {
    if (!blob) return null;
    const name = suggestedName || 'download';
    const mime = blob.type || guessMime(name);
    let stream = null;
    try {
      stream = existingPath
        ? await openWriteStreamAtPath(existingPath, mime)
        : await openWriteStream(name, getExtension(name), mime);
      if (!stream) return null; // User cancelled

      let offset = 0;
      while (offset < blob.size) {
        const slice = blob.slice(offset, offset + CHUNK_SIZE);
        const buf = await slice.arrayBuffer();
        await stream.write(new Uint8Array(buf));
        offset += slice.size;
      }
      return await stream.close();
    } catch (err) {
      if (stream) await stream.abort();
      alert('Save failed: ' + (err && err.message ? err.message : err));
      return null;
    }
  }

  async function saveBytes(suggestedName, bytesOrPromise) {
    try {
      const data = await bytesOrPromise;
      const buf = toUint8Array(data);
      if (detectedPlatform === 'android' || buf.byteLength >= STREAM_THRESHOLD) {
        return await saveBlobStreamed(
          new Blob([buf], { type: guessMime(suggestedName) }),
          suggestedName
        );
      }
      const ext = getExtension(suggestedName);
      const path = await invoke('pick_save_path', {
        suggestedName: suggestedName || 'download',
        ext: ext,
      });
      if (!path) return null;
      await invoke('write_file_bytes', toIpcBinaryPayload(buf), {
        headers: { 'x-path': encodeURIComponent(path) },
      });
      return path;
    } catch (err) {
      alert('Save failed: ' + (err && err.message ? err.message : err));
      return null;
    }
  }

  async function handleAnchorDownload(href, name) {
    try {
      const resp = await fetch(href);
      const blob = await resp.blob();
      if (blob.size >= STREAM_THRESHOLD || detectedPlatform === 'android') {
        await saveBlobStreamed(blob, name);
      } else {
        await saveBytes(name, blob.arrayBuffer());
      }
    } catch (err) {
      alert('Save failed: ' + (err && err.message ? err.message : err));
    }
  }

  const origWindowOpen = typeof window.open === 'function' ? window.open.bind(window) : null;
  window.open = function (url, target, features) {
    if (url && typeof url === 'string') {
      if (isExternalUrl(url)) {
        openExternalUrl(url);
        return { closed: false, close: function () {}, focus: function () {} };
      }
      try {
        const parsed = new URL(url, window.location.href);
        if (/\/CHANGELOG\.md$/i.test(parsed.pathname || '')) {
          openExternalUrl('https://github.com/openfishtools/Studio/blob/main/CHANGELOG.md');
          return { closed: false, close: function () {}, focus: function () {} };
        }
        if (target === '_blank' && INTERNAL_HOSTS[(parsed.hostname || '').toLowerCase()]) {
          window.location.href = parsed.href;
          return window;
        }
      } catch (_) {}
    }
    return origWindowOpen ? origWindowOpen(url, target, features) : null;
  };

  const origAnchorClick = HTMLAnchorElement.prototype.click;
  HTMLAnchorElement.prototype.click = function () {
    const dl = this.getAttribute('download') || this.download;
    const href = this.href || '';
    if (dl && (href.startsWith('blob:') || href.startsWith('data:'))) {
      const name = typeof dl === 'string' && dl.length > 0 ? dl : 'download';
      handleAnchorDownload(href, name);
      return;
    }
    if (!dl && href && isExternalUrl(href)) {
      openExternalUrl(href);
      return;
    }
    return origAnchorClick.apply(this, arguments);
  };

  document.addEventListener(
    'click',
    function (e) {
      const el = e.target && typeof e.target.closest === 'function' ? e.target : null;
      if (!el) return;

      const dlAnchor = el.closest('a[download]');
      if (dlAnchor) {
        const dlHref = dlAnchor.href || '';
        if (dlHref.startsWith('blob:') || dlHref.startsWith('data:')) {
          e.preventDefault();
          e.stopImmediatePropagation();
          const name = dlAnchor.getAttribute('download') || dlAnchor.download || 'download';
          handleAnchorDownload(dlHref, name);
          return;
        }
      }

      const link = el.closest('a[href]');
      if (!link) return;
      const rawAttr = link.getAttribute('href') || '';
      if (!rawAttr || rawAttr.startsWith('#') || /^javascript:/i.test(rawAttr)) return;

      const href = link.href || '';
      if (isExternalUrl(href)) {
        e.preventDefault();
        e.stopPropagation();
        openExternalUrl(href);
        return;
      }

      if (link.target === '_blank') {
        try {
          const parsed = new URL(href, window.location.href);
          if (/\/CHANGELOG\.md$/i.test(parsed.pathname || '')) {
            e.preventDefault();
            e.stopPropagation();
            openExternalUrl('https://github.com/openfishtools/Studio/blob/main/CHANGELOG.md');
            return;
          }
          if (INTERNAL_HOSTS[(parsed.hostname || '').toLowerCase()]) {
            e.preventDefault();
            e.stopPropagation();
            window.location.href = parsed.href;
          }
        } catch (_) {}
      }
    },
    true
  );

  // 6. GPU Hardware Diagnostics
  function getGpuInfo() {
    let vendor = 'Unknown';
    let renderer = 'Unknown';
    let isWebGL2 = false;
    let maxTextureSize = 0;

    try {
      const canvas = document.createElement('canvas');
      const gl =
        canvas.getContext('webgl2', { powerPreference: 'high-performance' }) ||
        canvas.getContext('webgl', { powerPreference: 'high-performance' });
      if (gl) {
        isWebGL2 =
          typeof WebGL2RenderingContext !== 'undefined' &&
          gl instanceof WebGL2RenderingContext;
        maxTextureSize = gl.getParameter(gl.MAX_TEXTURE_SIZE) || 0;
        const ext = gl.getExtension('WEBGL_debug_renderer_info');
        if (ext) {
          vendor = gl.getParameter(ext.UNMASKED_VENDOR_WEBGL) || vendor;
          renderer = gl.getParameter(ext.UNMASKED_RENDERER_WEBGL) || renderer;
        } else {
          vendor = gl.getParameter(gl.VENDOR) || vendor;
          renderer = gl.getParameter(gl.RENDERER) || renderer;
        }
        const lose = gl.getExtension('WEBGL_lose_context');
        if (lose) lose.loseContext();
      }
    } catch (_) {}

    const isSoftwareFallback =
      /swiftshader|basic render|llvmpipe|software/i.test(renderer);

    return {
      vendor: vendor,
      renderer: renderer,
      isWebGL2: isWebGL2,
      maxTextureSize: maxTextureSize,
      hasWebGPU: typeof navigator !== 'undefined' && !!navigator.gpu,
      hasVideoEncoder: typeof VideoEncoder !== 'undefined',
      hasVideoDecoder: typeof VideoDecoder !== 'undefined',
      isSoftwareFallback: isSoftwareFallback,
    };
  }

  // 7. Android Back Button contract & Keep-Screen-On
  window.__OFTS_HANDLE_BACK__ = function () {
    const ev = new CustomEvent('oftsback', { cancelable: true });
    const notCancelled = window.dispatchEvent(ev);
    if (!notCancelled) return;

    if (window.isExporting) {
      return;
    }

    if (
      window.ContextMenu &&
      window.ContextMenu.isOpen &&
      typeof window.ContextMenu.close === 'function'
    ) {
      window.ContextMenu.close();
      return;
    }

    if (
      window.Popover &&
      typeof window.Popover.isOpen === 'function' &&
      window.Popover.isOpen() &&
      typeof window.Popover.close === 'function'
    ) {
      window.Popover.close();
      return;
    }

    if (
      window.Drawer &&
      window.Drawer.activeDrawer &&
      typeof window.Drawer.close === 'function'
    ) {
      window.Drawer.close();
      return;
    }

    const expOverlay = document.getElementById('export-overlay');
    if (
      expOverlay &&
      expOverlay.classList.contains('is-active') &&
      typeof window.closeExportOverlay === 'function'
    ) {
      window.closeExportOverlay();
      return;
    }

    if (
      window.Modal &&
      (window.Modal.activeModal ||
        (typeof window.Modal.isOpen === 'function' && window.Modal.isOpen())) &&
      typeof window.Modal.close === 'function'
    ) {
      window.Modal.close(false);
      return;
    }

    const openBackdrop = document.querySelector('.modal-backdrop.is-active');
    if (openBackdrop) {
      openBackdrop.classList.remove('is-active');
      return;
    }

    const editorBackBtn = document.getElementById('editor-project-back-btn');
    if (editorBackBtn) {
      editorBackBtn.click();
      return;
    }

    const pathname = window.location.pathname || '';
    const isDashboard = pathname === '/' || /\/index\.html$/i.test(pathname);
    if (!isDashboard) {
      if (window.history.length > 1) {
        window.history.back();
      } else {
        window.location.href = 'index.html';
      }
      return;
    }

    if (
      window.AndroidNative &&
      typeof window.AndroidNative.exitApp === 'function'
    ) {
      window.AndroidNative.exitApp();
    }
  };

  function keepScreenOn(enabled) {
    if (
      window.AndroidNative &&
      typeof window.AndroidNative.keepScreenOn === 'function'
    ) {
      try {
        window.AndroidNative.keepScreenOn(!!enabled);
      } catch (_) {}
    }
  }

  // 8. Open .ofts file from native path
  function waitForFishDatabase(timeoutMs) {
    return new Promise(function (resolve, reject) {
      const start = Date.now();
      function check() {
        if (
          window.FishDatabase &&
          typeof window.FishDatabase.importOFTSPackage === 'function'
        ) {
          resolve(window.FishDatabase);
          return;
        }
        if (Date.now() - start >= timeoutMs) {
          reject(new Error('Timed out waiting for FishDatabase.importOFTSPackage'));
          return;
        }
        setTimeout(check, 100);
      }
      if (document.readyState === 'loading') {
        document.addEventListener('DOMContentLoaded', check, { once: true });
      } else {
        check();
      }
    });
  }

  async function openOftsPath(filePath) {
    if (!filePath) return;
    try {
      const db = await waitForFishDatabase(15000);
      const buf = await invoke('read_file_bytes', { path: filePath });
      const parts = filePath.split(/[\\/]/);
      const basename = parts[parts.length - 1] || 'project.ofts';
      const file = new File([buf], basename, { type: 'application/octet-stream' });
      const proj = await db.importOFTSPackage(file);
      if (proj && proj.id) {
        saveProjectPathForId(proj.id, filePath);
        const targetPage =
          typeof window.resolveTargetEditorPage === 'function'
            ? window.resolveTargetEditorPage()
            : 'desktop.html';
        window.location.href =
          targetPage + '?id=' + encodeURIComponent(proj.id) + '&template=1';
      }
    } catch (err) {
      console.error('[OFTSNative] Failed to open .ofts file:', err);
      alert('Failed to open .ofts file: ' + (err && err.message ? err.message : err));
    }
  }

  if (
    window.AndroidNative &&
    typeof window.AndroidNative.takePendingOftsFile === 'function'
  ) {
    try {
      const androidOfts = window.AndroidNative.takePendingOftsFile();
      if (androidOfts) openOftsPath(androidOfts);
    } catch (_) {}
  }

  invoke('take_launch_file')
    .then(function (p) {
      if (p) openOftsPath(p);
    })
    .catch(function () {});

  function handleDeepLink(uri, allowInPlace) {
    if (!uri || typeof uri !== 'string') return;
    window.__OFT_DEEPLINK__ = uri;
    try {
      sessionStorage.setItem('oft_pending_import_id', uri);
    } catch (_) {}
    if (typeof window.onNativeDeepLinkReceived === 'function') {
      try {
        window.onNativeDeepLinkReceived(uri);
        return;
      } catch (_) {}
    }
    const isIndex =
      window.location.pathname.endsWith('/index.html') ||
      window.location.pathname === '/';
    if (allowInPlace && isIndex) {
      // Running in <head> before main.js initializes: __OFT_DEEPLINK__ + sessionStorage are already set
      return;
    }
    if (window.location.search.indexOf('deeplink=') === -1) {
      window.location.href = 'index.html?deeplink=' + encodeURIComponent(uri);
    }
  }

  // Synchronously claim any cold-start Android deep-link right when Studio loads after updater
  if (
    window.AndroidNative &&
    typeof window.AndroidNative.takePendingDeepLink === 'function'
  ) {
    try {
      const androidUri = window.AndroidNative.takePendingDeepLink();
      if (androidUri) handleDeepLink(androidUri, true);
    } catch (_) {}
  }

  invoke('take_launch_deeplink')
    .then(function (uri) {
      if (uri) handleDeepLink(uri, false);
    })
    .catch(function () {});

  listen('ofts-open-file', function (event) {
    if (event && event.payload) {
      openOftsPath(event.payload);
    }
  });

  listen('ofts-open-deeplink', function (event) {
    if (event && event.payload) {
      handleDeepLink(event.payload);
    }
  });

  // 9. Native Disk Storage Adapter (bypasses WebView IndexedDB sandbox)
  const nativeStorage = {
    getConfig: function () {
      return invoke('get_storage_config');
    },
    pickFolder: function (initialDir) {
      return invoke('pick_storage_folder', { initialDir: initialDir || null });
    },
    setDir: function (path) {
      return invoke('set_storage_dir', { path: path });
    },
    getStats: async function () {
      const stats = await invoke('storage_get_stats');
      if (
        stats &&
        (!stats.disk_total_bytes || stats.disk_total_bytes === 0) &&
        window.AndroidNative &&
        typeof window.AndroidNative.getDiskSpaceJson === 'function'
      ) {
        try {
          const parsed = JSON.parse(
            window.AndroidNative.getDiskSpaceJson(stats.storage_dir || '')
          );
          if (parsed && parsed.total > 0) {
            stats.disk_free_bytes = parsed.free || 0;
            stats.disk_total_bytes = parsed.total || 0;
          }
        } catch (_) {}
      }
      return stats;
    },
    mediaUrl: function (id) {
      return '/local-media/' + encodeURIComponent(String(id));
    },
    getSettings: async function () {
      const raw = await invoke('storage_get_settings');
      return raw ? JSON.parse(raw) : null;
    },
    saveSettings: function (obj) {
      return invoke('storage_save_settings', { json: JSON.stringify(obj) });
    },
    clearSettings: function () {
      return invoke('storage_clear_settings');
    },
    listProjects: async function () {
      const arr = await invoke('storage_list_projects');
      return (arr || [])
        .map(function (s) {
          try {
            return JSON.parse(s);
          } catch (_) {
            return null;
          }
        })
        .filter(Boolean);
    },
    getProject: async function (id) {
      const raw = await invoke('storage_get_project', { id: String(id) });
      return raw ? JSON.parse(raw) : null;
    },
    saveProject: function (project) {
      return invoke('storage_save_project', {
        id: String(project.id),
        json: JSON.stringify(project),
      });
    },
    deleteProject: function (id) {
      return invoke('storage_delete_project', { id: String(id) });
    },
    clearProjects: async function () {
      try {
        await invoke('preview_cache_clear');
      } catch (_) {}
      return invoke('storage_clear_projects');
    },
    saveMedia: async function (item) {
      if (!item || !item.id) return item;
      const id = String(item.id);
      let binBytes = null;
      let isModelBin = false;
      if (item.type === '3d_model' && item.modelData && typeof item.modelData === 'object') {
        binBytes = packModelDataBin(item.modelData);
        isModelBin = Boolean(binBytes && binBytes.byteLength > 0);
      } else if (item.blob instanceof Blob && item.blob.size > 0) {
        binBytes = new Uint8Array(await item.blob.arrayBuffer());
      } else if (item.buffer instanceof ArrayBuffer) {
        binBytes = new Uint8Array(item.buffer);
      } else if (ArrayBuffer.isView(item.buffer)) {
        binBytes = new Uint8Array(item.buffer.buffer, item.buffer.byteOffset, item.buffer.byteLength);
      } else if (typeof item.dataUrl === 'string' && item.dataUrl.startsWith('data:')) {
        const resp = await fetch(item.dataUrl);
        binBytes = new Uint8Array(await resp.arrayBuffer());
      }
      if (binBytes && binBytes.byteLength > 0) {
        await invoke('storage_write_media_bin', toIpcBinaryPayload(binBytes), {
          headers: { 'x-id': id, 'x-kind': 'bin' },
        });
      }
      if (item.thumbBlob instanceof Blob && item.thumbBlob.size > 0) {
        const tb = new Uint8Array(await item.thumbBlob.arrayBuffer());
        await invoke('storage_write_media_bin', toIpcBinaryPayload(tb), {
          headers: { 'x-id': id, 'x-kind': 'thumb' },
        });
      }
      const meta = Object.assign({}, item);
      delete meta.blob;
      delete meta.buffer;
      delete meta.thumbBlob;
      delete meta.thumbBuffer;
      if (isModelBin) {
        delete meta.modelData;
        meta.size = binBytes.byteLength;
        meta._hasModelBin = true;
      } else if (binBytes && binBytes.byteLength > 0) {
        meta.size = binBytes.byteLength;
        meta.dataUrl = nativeStorage.mediaUrl(id);
        meta._storedOnDisk = true;
      }
      await invoke('storage_save_media_meta', { id: id, json: JSON.stringify(meta) });
      return item;
    },
    getMedia: async function (id, hydrateBlob) {
      const raw = await invoke('storage_get_media_meta', { id: String(id) });
      if (!raw) return null;
      const meta = JSON.parse(raw);
      if (meta._hasModelBin && hydrateBlob !== false) {
        try {
          const buf = await invoke('storage_read_media_bin', { id: String(meta.id), kind: 'bin' });
          const unpacked = unpackModelDataBin(buf);
          if (unpacked) meta.modelData = unpacked;
        } catch (_) {}
      } else if (meta._storedOnDisk) {
        meta.dataUrl = nativeStorage.mediaUrl(meta.id);
        if (hydrateBlob !== false) {
          try {
            const buf = await invoke('storage_read_media_bin', { id: String(meta.id), kind: 'bin' });
            meta.blob = new Blob([buf], { type: meta.mimeType || 'application/octet-stream' });
          } catch (_) {}
        }
      }
      return meta;
    },
    listMedia: async function (projectId, hydrateBlobs) {
      const arr = await invoke('storage_list_media_meta', {
        projectId: projectId ? String(projectId) : null,
      });
      const items = (arr || [])
        .map(function (s) {
          try {
            return JSON.parse(s);
          } catch (_) {
            return null;
          }
        })
        .filter(Boolean);
      for (let i = 0; i < items.length; i++) {
        const m = items[i];
        if (m._hasModelBin && hydrateBlobs) {
          try {
            const buf = await invoke('storage_read_media_bin', { id: String(m.id), kind: 'bin' });
            const unpacked = unpackModelDataBin(buf);
            if (unpacked) m.modelData = unpacked;
          } catch (_) {}
        } else if (m._storedOnDisk) {
          m.dataUrl = nativeStorage.mediaUrl(m.id);
          if (hydrateBlobs) {
            try {
              const buf = await invoke('storage_read_media_bin', { id: String(m.id), kind: 'bin' });
              m.blob = new Blob([buf], { type: m.mimeType || 'application/octet-stream' });
            } catch (_) {}
          }
        }
      }
      return items;
    },
    deleteMedia: function (id) {
      return invoke('storage_delete_media', { id: String(id) });
    },
    deleteProjectMedia: function (projectId) {
      return invoke('storage_delete_project_media', { projectId: String(projectId) });
    },
    clearAllMedia: function () {
      return invoke('storage_clear_all_media');
    },
  };

  function packModelDataBin(md) {
    try {
      const typedKeys = ['positions', 'normals', 'uvs', 'basePositions', 'baseNormals', 'skinIndices', 'skinWeights'];
      const headerObj = Object.assign({}, md);
      const chunks = [];
      const descriptors = [];
      let binLen = 0;
      for (let i = 0; i < typedKeys.length; i++) {
        const k = typedKeys[i];
        const v = md[k];
        if (v && ArrayBuffer.isView(v) && v.byteLength > 0) {
          const typeName = v.constructor && v.constructor.name ? v.constructor.name : 'Float32Array';
          const pad = (4 - (binLen % 4)) % 4;
          binLen += pad;
          descriptors.push({ key: k, type: typeName, offset: binLen, length: v.length, byteLength: v.byteLength });
          chunks.push({ pad: pad, view: new Uint8Array(v.buffer, v.byteOffset, v.byteLength) });
          binLen += v.byteLength;
          delete headerObj[k];
        }
      }
      headerObj._typedArrays = descriptors;
      const headerBytes = new TextEncoder().encode(JSON.stringify(headerObj));
      const headerPad = (4 - (headerBytes.byteLength % 4)) % 4;
      const dataStart = 8 + headerBytes.byteLength + headerPad;
      const out = new Uint8Array(dataStart + binLen);
      out[0] = 0x4f; out[1] = 0x46; out[2] = 0x33; out[3] = 0x44; // "OF3D"
      new DataView(out.buffer).setUint32(4, headerBytes.byteLength, true);
      out.set(headerBytes, 8);
      let cursor = dataStart;
      for (let i = 0; i < chunks.length; i++) {
        cursor += chunks[i].pad;
        out.set(chunks[i].view, cursor);
        cursor += chunks[i].view.byteLength;
      }
      return out;
    } catch (_) {
      return null;
    }
  }

  function unpackModelDataBin(rawBuf) {
    try {
      const u8 = toUint8Array(rawBuf);
      if (u8.byteLength < 8 || u8[0] !== 0x4f || u8[1] !== 0x46 || u8[2] !== 0x33 || u8[3] !== 0x44) return null;
      const headerLen = new DataView(u8.buffer, u8.byteOffset, u8.byteLength).getUint32(4, true);
      const headerPad = (4 - (headerLen % 4)) % 4;
      const dataStart = 8 + headerLen + headerPad;
      if (dataStart > u8.byteLength) return null;
      const headerObj = JSON.parse(new TextDecoder().decode(u8.subarray(8, 8 + headerLen)));
      const descs = Array.isArray(headerObj._typedArrays) ? headerObj._typedArrays : [];
      delete headerObj._typedArrays;
      const ctorMap = { Float32Array, Float64Array, Uint16Array, Uint32Array, Int16Array, Int32Array, Uint8Array };
      for (let i = 0; i < descs.length; i++) {
        const d = descs[i];
        const Ctor = ctorMap[d.type] || Float32Array;
        const slice = u8.slice(dataStart + d.offset, dataStart + d.offset + d.byteLength);
        headerObj[d.key] = new Ctor(slice.buffer, 0, d.length);
      }
      return headerObj;
    } catch (_) {
      return null;
    }
  }

  // 10. Native FFmpeg Bridge (Windows: native ffmpeg.exe; Android: ffmpeg-kit-min-gpl JNI)
  let ffmpegLogger = null;
  let ffmpegProgress = null;

  const nativeFFmpeg = {
    isNative: true,
    isLoaded: function () {
      return true;
    },
    setLogger: function (fn) {
      ffmpegLogger = typeof fn === 'function' ? fn : null;
    },
    setProgress: function (fn) {
      ffmpegProgress = typeof fn === 'function' ? fn : null;
    },
    FS: async function (op, name, data) {
      if (op === 'writeFile') {
        const u8 = toUint8Array(data);
        await invoke('ffmpeg_write_file', toIpcBinaryPayload(u8), {
          headers: { 'x-name': encodeURIComponent(String(name)) },
        });
        return;
      }
      if (op === 'readFile') {
        const buf = await invoke('ffmpeg_read_file', { name: String(name) });
        return new Uint8Array(buf);
      }
      if (op === 'unlink') {
        await invoke('ffmpeg_unlink', { name: String(name) });
        return;
      }
      throw new Error('Unsupported native FFmpeg FS op: ' + op);
    },
    run: async function () {
      const args = Array.prototype.slice.call(arguments).map(String);
      if (ffmpegProgress) {
        try { ffmpegProgress({ ratio: 0.25 }); } catch (_) {}
      }
      if (
        detectedPlatform === 'android' &&
        window.AndroidNative &&
        typeof window.AndroidNative.runFFmpeg === 'function'
      ) {
        const workDir = await invoke('ffmpeg_get_work_dir');
        const raw = await new Promise(function (resolve) {
          setTimeout(function () {
            resolve(window.AndroidNative.runFFmpeg(workDir, JSON.stringify(args)));
          }, 0);
        });
        const parsed = JSON.parse(raw || '{}');
        if (!parsed.ok) {
          throw new Error(parsed.error || 'Android native FFmpeg failed');
        }
      } else {
        const logOut = await invoke('ffmpeg_run_desktop', { args: args });
        if (ffmpegLogger && logOut) {
          try { ffmpegLogger({ message: logOut }); } catch (_) {}
        }
      }
      if (ffmpegProgress) {
        try { ffmpegProgress({ ratio: 1 }); } catch (_) {}
      }
    },
  };

  // 10b. Native Preview Disk Cache (stores compressed cold frames in app_cache_dir/preview-cache)
  const nativePreviewCache = {
    write: async function (key, bytesOrBlob) {
      let u8;
      if (bytesOrBlob instanceof Blob) {
        u8 = new Uint8Array(await bytesOrBlob.arrayBuffer());
      } else if (bytesOrBlob instanceof Uint8Array) {
        u8 = bytesOrBlob;
      } else if (bytesOrBlob instanceof ArrayBuffer) {
        u8 = new Uint8Array(bytesOrBlob);
      } else {
        return;
      }
      await invoke('preview_cache_write', toIpcBinaryPayload(u8), {
        headers: { 'x-key': String(key) },
      });
    },
    url: function (key) {
      return '/preview-cache/' + encodeURIComponent(String(key));
    },
    remove: function (key) {
      return invoke('preview_cache_delete', { key: String(key) }).catch(function () {});
    },
    clear: function () {
      return invoke('preview_cache_clear').catch(function () {});
    },
  };

  // 11. Expose window.OFTSNative v1 contract (zero DOM observers, zero monkey-patching)
  window.OFTSNative = {
    isNative: true,
    storage: nativeStorage,
    ffmpeg: nativeFFmpeg,
    previewCache: nativePreviewCache,
    get platform() {
      return detectedPlatform;
    },
    get currentProjectPath() {
      return currentProjectPath;
    },
    set currentProjectPath(p) {
      currentProjectPath = p || null;
    },
    getProjectPath: getProjectPathForId,
    setProjectPath: saveProjectPathForId,
    getInfo: function () {
      return invoke('app_info');
    },
    setWindowTitle: function (title) {
      if (detectedPlatform === 'android') return Promise.resolve();
      const full = title ? title + ' - FishTools Studio' : 'FishTools Studio';
      return invoke('set_window_title', { title: full }).catch(function () {});
    },
    openExternal: openExternalUrl,
    readFile: function (path) {
      return invoke('read_file_bytes', { path: path });
    },
    writeFile: function (path, data) {
      const buf = toUint8Array(data);
      return invoke('write_file_bytes', toIpcBinaryPayload(buf), {
        headers: { 'x-path': encodeURIComponent(path) },
      });
    },
    pickOpenFile: function (ext) {
      return invoke('pick_open_path', { ext: ext || null });
    },
    pickSavePath: function (suggestedName, ext) {
      return invoke('pick_save_path', {
        suggestedName: suggestedName || 'download',
        ext: ext || null,
      });
    },
    openWriteStream: openWriteStream,
    openWriteStreamAtPath: openWriteStreamAtPath,
    saveBlobStreamed: saveBlobStreamed,
    saveBytes: saveBytes,
    openOftsPath: openOftsPath,
    getGpuInfo: getGpuInfo,
    keepScreenOn: keepScreenOn,
    fileUrl: function (path) {
      return convertFileSrc(path);
    },
    getCacheInfo: function () {
      return invoke('get_cache_info');
    },
    syncCache: function (force) {
      return invoke('prepare_studio', { force: !!force });
    },
    clearCache: function () {
      return invoke('clear_studio_cache');
    },
    openUpdater: function () {
      return invoke('open_updater_ui');
    },
    checkAppUpdate: checkAppUpdate,
  };

  // 12. Standalone App Update Checker, Direct Installer Downloader & Settings Integration
  function compareSemver(a, b) {
    const pa = String(a || '')
      .replace(/^v/i, '')
      .split('-')[0]
      .split('.')
      .map(function (n) { return parseInt(n, 10) || 0; });
    const pb = String(b || '')
      .replace(/^v/i, '')
      .split('-')[0]
      .split('.')
      .map(function (n) { return parseInt(n, 10) || 0; });
    const len = Math.max(pa.length, pb.length, 3);
    for (let i = 0; i < len; i++) {
      const va = pa[i] || 0;
      const vb = pb[i] || 0;
      if (va !== vb) return va > vb ? 1 : -1;
    }
    return 0;
  }

  function formatSizeMb(bytes) {
    if (!bytes || !isFinite(bytes) || bytes <= 0) return '';
    return (bytes / (1024 * 1024)).toFixed(1) + ' MB';
  }

  function onDomReady(fn) {
    if (document.readyState === 'loading') {
      document.addEventListener('DOMContentLoaded', fn, { once: true });
    } else {
      fn();
    }
  }

  function showAppUpdateBanner(updateData) {
    if (!updateData || !updateData.latestVersion) return;
    onDomReady(function () {
      if (!document.body) return;
      const existing = document.getElementById('ofts-app-update-banner');
      if (existing) existing.remove();

      const latestVer = updateData.latestVersion;
      const downloadUrl = updateData.downloadUrl || updateData.releaseUrl || '';
      const releaseUrl = updateData.releaseUrl || downloadUrl;
      const assetName = updateData.assetName || '';
      const assetSize = updateData.assetSize || 0;
      const isWinExe =
        detectedPlatform === 'windows' &&
        Boolean(downloadUrl && /\.exe$/i.test(assetName || downloadUrl));
      const isMacDmg =
        detectedPlatform === 'macos' &&
        Boolean(downloadUrl && /\.dmg$/i.test(assetName || downloadUrl));
      const canDirectInstall = isWinExe || isMacDmg;

      const isNarrow = window.innerWidth <= 600;
      const bar = document.createElement('div');
      bar.id = 'ofts-app-update-banner';
      bar.setAttribute('role', 'status');
      bar.style.cssText =
        'position:fixed;z-index:2147483640;display:flex;flex-direction:column;gap:8px;' +
        (isNarrow
          ? 'left:12px;right:12px;bottom:calc(12px + env(safe-area-inset-bottom, 0px));'
          : 'right:16px;bottom:16px;min-width:290px;max-width:380px;') +
        'padding:11px 13px;border-radius:12px;' +
        'background:var(--bg-panel, #212a1a);color:var(--text-primary, #c7dc9c);' +
        'border:1px solid var(--border-panel, #313d27);font-size:12px;font-weight:500;' +
        'pointer-events:auto;box-sizing:border-box;';

      const topRow = document.createElement('div');
      topRow.style.cssText = 'display:flex;align-items:center;justify-content:space-between;gap:10px;';

      const textWrap = document.createElement('div');
      textWrap.style.cssText = 'display:flex;flex-direction:column;gap:2px;min-width:0;flex:1;';

      const label = document.createElement('span');
      label.style.cssText = 'font-weight:700;font-size:12.5px;line-height:1.3;color:var(--text-primary, #c7dc9c);';
      label.textContent = 'App Update ' + latestVer + ' available';

      const subRow = document.createElement('div');
      subRow.style.cssText = 'display:flex;align-items:center;gap:6px;flex-wrap:wrap;font-size:11px;color:var(--text-muted, #b4c49c);';

      const platLabel =
        detectedPlatform === 'android'
          ? 'Android APK'
          : detectedPlatform === 'macos'
          ? 'macOS Universal DMG'
          : 'Windows Installer';
      const sizeStr = formatSizeMb(assetSize);
      const metaSpan = document.createElement('span');
      metaSpan.textContent = sizeStr ? (platLabel + ' - ' + sizeStr) : platLabel;
      subRow.appendChild(metaSpan);

      if (releaseUrl) {
        const notesBtn = document.createElement('button');
        notesBtn.type = 'button';
        notesBtn.textContent = 'Release Notes';
        notesBtn.style.cssText =
          'padding:0;border:none;background:transparent;cursor:pointer;font-size:11px;' +
          'font-family:inherit;font-weight:600;text-decoration:underline;color:var(--color-primary, #c7dc9c);';
        notesBtn.addEventListener('click', function (e) {
          e.preventDefault();
          e.stopPropagation();
          openExternalUrl(releaseUrl);
        });
        subRow.appendChild(notesBtn);
      }

      textWrap.appendChild(label);
      textWrap.appendChild(subRow);

      const actionWrap = document.createElement('div');
      actionWrap.style.cssText = 'display:flex;align-items:center;gap:6px;flex-shrink:0;';

      const btn = document.createElement('button');
      btn.type = 'button';
      btn.textContent = 'Download';
      btn.style.cssText =
        'padding:6px 12px;border-radius:8px;border:none;cursor:pointer;font-size:12px;' +
        'font-family:inherit;font-weight:700;white-space:nowrap;' +
        'background:var(--color-primary, #c7dc9c);color:var(--bg-canvas, #151b10);';

      const closeBtn = document.createElement('button');
      closeBtn.type = 'button';
      closeBtn.textContent = '\u00d7';
      closeBtn.setAttribute('aria-label', 'Dismiss update');
      closeBtn.style.cssText =
        'padding:3px 7px;border-radius:6px;border:none;cursor:pointer;font-size:15px;line-height:1;' +
        'background:transparent;color:var(--text-muted, #b4c49c);';

      const progressWrap = document.createElement('div');
      progressWrap.style.cssText =
        'display:none;width:100%;height:4px;border-radius:999px;overflow:hidden;' +
        'background:var(--bg-dashboard, #1b2315);';
      const progressFill = document.createElement('div');
      progressFill.style.cssText =
        'height:100%;width:0%;border-radius:999px;transition:width 0.12s linear;' +
        'background:var(--color-primary, #c7dc9c);';
      progressWrap.appendChild(progressFill);

      let downloadedInstallerPath = null;
      let isBusy = false;
      let unlistenProgress = null;

      function cleanupListener() {
        if (typeof unlistenProgress === 'function') {
          try { unlistenProgress(); } catch (_) {}
          unlistenProgress = null;
        }
      }

      closeBtn.addEventListener('click', function (e) {
        e.preventDefault();
        e.stopPropagation();
        cleanupListener();
        try { sessionStorage.setItem('ofts_app_update_dismissed', latestVer); } catch (_) {}
        bar.remove();
      });

      btn.addEventListener('click', async function (e) {
        e.preventDefault();
        e.stopPropagation();
        if (isBusy) return;

        if (downloadedInstallerPath) {
          isBusy = true;
          btn.disabled = true;
          btn.textContent = isMacDmg ? 'Opening...' : 'Installing...';
          try {
            await invoke('launch_installer', { path: downloadedInstallerPath });
          } catch (_) {
            openExternalUrl(downloadUrl || releaseUrl);
          } finally {
            isBusy = false;
            btn.disabled = false;
            btn.textContent = isMacDmg ? 'Open DMG' : 'Install Now';
          }
          return;
        }

        if (!canDirectInstall) {
          isBusy = true;
          btn.textContent = 'Opening...';
          await openExternalUrl(downloadUrl || releaseUrl);
          setTimeout(function () {
            isBusy = false;
            btn.textContent = 'Download';
          }, 1200);
          return;
        }

        isBusy = true;
        btn.disabled = true;
        btn.style.opacity = '0.85';
        btn.textContent = 'Downloading 0%';
        progressWrap.style.display = 'block';
        progressFill.style.width = '2%';

        try {
          unlistenProgress = await listen('app-update-progress', function (ev) {
            const p = (ev && ev.payload) || {};
            if (typeof p.percent === 'number' && isFinite(p.percent)) {
              const clamped = Math.max(2, Math.min(100, p.percent));
              progressFill.style.width = clamped.toFixed(1) + '%';
              btn.textContent = 'Downloading ' + Math.round(clamped) + '%';
            } else if (p.downloaded_bytes) {
              btn.textContent = 'Downloading ' + formatSizeMb(p.downloaded_bytes);
            }
          });

          const savedPath = await invoke('download_app_update', {
            url: downloadUrl,
            fileName: assetName || null,
          });
          cleanupListener();
          downloadedInstallerPath = savedPath;
          progressFill.style.width = '100%';
          btn.textContent = isMacDmg ? 'Opening...' : 'Installing...';
          metaSpan.textContent = isMacDmg
            ? 'DMG mounted - drag app to Applications'
            : 'Installer ready - launching setup...';

          await invoke('launch_installer', { path: savedPath });
          isBusy = false;
          btn.disabled = false;
          btn.style.opacity = '1';
          btn.textContent = isMacDmg ? 'Open DMG' : 'Install Now';
        } catch (err) {
          cleanupListener();
          console.warn('[OFTSNative] Direct update download failed, falling back to browser:', err);
          isBusy = false;
          btn.disabled = false;
          btn.style.opacity = '1';
          progressWrap.style.display = 'none';
          btn.textContent = 'Download';
          await openExternalUrl(downloadUrl || releaseUrl);
        }
      });

      actionWrap.appendChild(btn);
      actionWrap.appendChild(closeBtn);
      topRow.appendChild(textWrap);
      topRow.appendChild(actionWrap);
      bar.appendChild(topRow);
      bar.appendChild(progressWrap);
      document.body.appendChild(bar);
    });
  }

  async function checkAppUpdate(force) {
    try {
      const info = await invoke('app_info').catch(function () { return null; });
      const currentVer = (info && info.version) ? String(info.version) : '';
      if (!currentVer) return null;
      const resp = await fetch('https://api.github.com/repos/openfishtools/Standalone/releases/latest', {
        headers: { Accept: 'application/vnd.github+json' },
        cache: 'no-store',
      });
      if (!resp || !resp.ok) return null;
      const rel = await resp.json();
      const latestTag = String((rel && (rel.tag_name || rel.name)) || '').trim();
      if (!latestTag || compareSemver(latestTag, currentVer) <= 0) {
        return { updateAvailable: false, currentVersion: currentVer, latestVersion: latestTag || currentVer };
      }
      const assets = Array.isArray(rel.assets) ? rel.assets : [];
      let asset = null;
      if (detectedPlatform === 'android') {
        asset =
          assets.find(function (a) { return a && /arm64.*\.apk$/i.test(a.name || ''); }) ||
          assets.find(function (a) { return a && /\.apk$/i.test(a.name || ''); });
      } else if (detectedPlatform === 'macos') {
        asset =
          assets.find(function (a) { return a && /universal.*\.dmg$/i.test(a.name || ''); }) ||
          assets.find(function (a) { return a && /\.dmg$/i.test(a.name || ''); });
      } else {
        asset =
          assets.find(function (a) { return a && /setup\.exe$/i.test(a.name || ''); }) ||
          assets.find(function (a) { return a && /\.msi$/i.test(a.name || ''); }) ||
          assets.find(function (a) { return a && /\.exe$/i.test(a.name || ''); });
      }
      const downloadUrl = (asset && asset.browser_download_url) || rel.html_url || '';
      const result = {
        updateAvailable: true,
        currentVersion: currentVer,
        latestVersion: latestTag,
        downloadUrl: downloadUrl,
        releaseUrl: rel.html_url || '',
        assetName: (asset && asset.name) || '',
        assetSize: (asset && asset.size) || 0,
      };
      const dismissed = (function () {
        try { return sessionStorage.getItem('ofts_app_update_dismissed'); } catch (_) { return null; }
      })();
      if (force || dismissed !== latestTag) {
        showAppUpdateBanner(result);
      }
      return result;
    } catch (_) {
      return null;
    }
  }

  // 13. Native UI Enhancements: Factory Reset Hook, Dashboard Settings Controls & Legal Page Back Button
  onDomReady(function () {
    // Ensure Factory Reset also wipes native settings.json and preview cache
    if (window.FishDatabase && typeof window.FishDatabase.factoryReset === 'function' && !window.FishDatabase._oftsResetWrapped) {
      const origReset = window.FishDatabase.factoryReset.bind(window.FishDatabase);
      window.FishDatabase.factoryReset = async function () {
        try { await invoke('storage_clear_settings'); } catch (_) {}
        try { await invoke('preview_cache_clear'); } catch (_) {}
        return origReset();
      };
      window.FishDatabase._oftsResetWrapped = true;
    }

    // Add "Back to Studio" button on standalone legal pages (privacy.html / terms.html)
    const pathname = window.location.pathname || '';
    if (/\/(privacy|terms)\.html$/i.test(pathname) && document.body && !document.getElementById('ofts-legal-back-btn')) {
      const backBtn = document.createElement('button');
      backBtn.id = 'ofts-legal-back-btn';
      backBtn.type = 'button';
      backBtn.textContent = '\u2190 Back to Studio';
      backBtn.style.cssText =
        'position:fixed;top:calc(14px + env(safe-area-inset-top, 0px));left:14px;z-index:99999;' +
        'padding:8px 14px;border-radius:10px;border:1px solid var(--border-panel, #313d27);' +
        'background:var(--bg-panel, #212a1a);color:var(--color-primary, #c7dc9c);' +
        'font-family:inherit;font-size:12px;font-weight:700;cursor:pointer;';
      backBtn.addEventListener('click', function () {
        if (window.history.length > 1) {
          window.history.back();
        } else {
          window.location.href = 'index.html';
        }
      });
      document.body.appendChild(backBtn);
    }

    // Inject Standalone App version + Check Update + Runtime & Cache actions inside Dashboard Settings modal
    // (skipped when Studio's built-in FishStandaloneDetector already manages the Standalone version block)
    const infoGroup = document.querySelector('#modal-settings .settings-group-info');
    const studioManagesStandaloneInfo = Boolean(document.getElementById('settings-standalone-version-row'));
    if (infoGroup && !studioManagesStandaloneInfo && !document.getElementById('ofts-native-settings-rows')) {
      const wrap = document.createElement('div');
      wrap.id = 'ofts-native-settings-rows';
      wrap.style.cssText = 'display:contents;';

      const appRow = document.createElement('div');
      appRow.className = 'settings-info-row';
      const appLbl = document.createElement('span');
      appLbl.className = 'settings-info-label';
      appLbl.textContent = 'Standalone App';
      const appVal = document.createElement('span');
      appVal.className = 'settings-info-val';
      appVal.textContent = '...';
      appRow.appendChild(appLbl);
      appRow.appendChild(appVal);

      invoke('app_info')
        .then(function (inf) {
          if (inf && inf.version) {
            const pName =
              inf.platform === 'android'
                ? 'Android'
                : inf.platform === 'macos'
                ? 'macOS'
                : 'Windows';
            appVal.textContent = 'v' + inf.version + ' (' + pName + ')';
          }
        })
        .catch(function () {});

      const ctrlRow = document.createElement('div');
      ctrlRow.className = 'settings-info-row';
      ctrlRow.style.cssText = 'padding-top:6px;gap:8px;justify-content:flex-end;flex-wrap:wrap;';

      const checkBtn = document.createElement('button');
      checkBtn.type = 'button';
      checkBtn.className = 'settings-action-btn';
      checkBtn.textContent = 'Check App Update';
      checkBtn.addEventListener('click', async function (e) {
        e.preventDefault();
        checkBtn.disabled = true;
        checkBtn.textContent = 'Checking...';
        const res = await checkAppUpdate(true);
        checkBtn.disabled = false;
        if (!res) {
          checkBtn.textContent = 'Offline / Retry';
        } else if (res.updateAvailable) {
          checkBtn.textContent = 'Update ' + res.latestVersion;
          if (window.Modal && typeof window.Modal.close === 'function') {
            window.Modal.close('modal-settings');
          }
        } else {
          checkBtn.textContent = 'Up to Date';
        }
        setTimeout(function () {
          checkBtn.textContent = 'Check App Update';
        }, 2500);
      });

      const cacheBtn = document.createElement('button');
      cacheBtn.type = 'button';
      cacheBtn.className = 'settings-action-btn';
      cacheBtn.textContent = 'Runtime & Cache';
      cacheBtn.addEventListener('click', function (e) {
        e.preventDefault();
        invoke('open_updater_ui').catch(function () {});
      });

      ctrlRow.appendChild(checkBtn);
      ctrlRow.appendChild(cacheBtn);
      wrap.appendChild(appRow);
      wrap.appendChild(ctrlRow);
      infoGroup.appendChild(wrap);
    }
  });

  // =========================================================================
  // Native Tauri MCP Transport (Desktop Loopback Server <-> Studio MCP Bridge)
  // =========================================================================
  function mountNativeMcpTransport() {
    if (!window.FishMCPBridge || typeof window.FishMCPBridge.registerTransport !== 'function') {
      return;
    }
    invoke('mcp_get_status')
      .then(function (status) {
        if (!status || !status.enabled || !status.running || !status.endpointUrl) return;
        const transport = {
          name: 'tauri-native',
          endpointUrl: status.endpointUrl,
          onCommand: null,
          onStateChange: null,
          _unlisten: null,
          connect: function (meta) {
            const self = this;
            invoke('mcp_register_session', { meta: meta }).catch(function () {});
            listen('mcp-request', function (ev) {
              if (self.onCommand && ev && ev.payload) {
                self.onCommand(ev.payload);
              }
            })
              .then(function (unlistenFn) {
                self._unlisten = unlistenFn;
                if (self.onStateChange) self.onStateChange('connected');
              })
              .catch(function () {
                if (self.onStateChange) self.onStateChange('disconnected');
              });
          },
          sendHello: function (meta) {
            invoke('mcp_register_session', { meta: meta }).catch(function () {});
          },
          sendResult: function (payload) {
            return invoke('mcp_submit_result', {
              reqId: payload.reqId,
              ok: Boolean(payload.ok),
              data: payload.data !== undefined ? payload.data : null,
              error: payload.error ? String(payload.error) : null,
            }).catch(function (err) {
              console.warn('[NativeMCP] Failed to submit RPC result:', err);
            });
          },
          saveExport: async function (blob, filename, outputPath) {
            const buf = await blob.arrayBuffer();
            const bytes = Array.from(new Uint8Array(buf));
            return await invoke('mcp_save_export', {
              filename: filename || 'studio_export.png',
              outputPath: outputPath || null,
              bytes: bytes,
            });
          },
          disconnect: function () {
            if (typeof this._unlisten === 'function') {
              try {
                this._unlisten();
              } catch (_) {}
              this._unlisten = null;
            }
            if (this.onStateChange) this.onStateChange('disconnected');
          },
        };
        window.FishMCPBridge.registerTransport(transport);
      })
      .catch(function () {});
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', mountNativeMcpTransport, { once: true });
  } else {
    mountNativeMcpTransport();
  }

  // Auto-check once on Dashboard startup (non-blocking, silent when offline)
  if (typeof window !== 'undefined' && /\/(index\.html)?$/i.test(window.location.pathname || '')) {
    setTimeout(function () { checkAppUpdate(false); }, 3000);
  }
})();
