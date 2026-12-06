(function () {
  'use strict';

  const statusEl = document.getElementById('status');
  const progressTrackEl = document.getElementById('progress-track');
  const storageBoxEl = document.getElementById('storage-box');
  const storagePathEl = document.getElementById('storage-path');
  const metaEl = document.getElementById('meta');
  const gpuEl = document.getElementById('gpu');
  const barEl = document.getElementById('bar');
  const actionsEl = document.getElementById('actions');

  const btnPickFolder = document.getElementById('btn-pick-folder');
  const btnConfirmStorage = document.getElementById('btn-confirm-storage');
  const btnSkip = document.getElementById('btn-skip');
  const btnRetry = document.getElementById('btn-retry');
  const btnOpen = document.getElementById('btn-open');
  const btnAppUpdate = document.getElementById('btn-app-update');
  const btnChangeStorage = document.getElementById('btn-change-storage');
  const btnUpdate = document.getElementById('btn-update');
  const btnClear = document.getElementById('btn-clear');

  if (!window.__TAURI__) {
    statusEl.textContent = 'Runtime error';
    barEl.classList.remove('indeterminate');
    return;
  }

  const { invoke } = window.__TAURI__.core;
  const { listen } = window.__TAURI__.event;

  let selectedStorageDir = '';
  let isManageView = false;
  let cacheIsReady = false;
  let pendingAppUpdate = null;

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

  async function openExternalUrl(url) {
    if (!url) return false;
    if (
      window.AndroidNative &&
      typeof window.AndroidNative.openExternalUrl === 'function'
    ) {
      try {
        if (window.AndroidNative.openExternalUrl(url)) return true;
      } catch (_) {}
    }
    try {
      await invoke('open_external_url', { url: url });
      return true;
    } catch (_) {
      return false;
    }
  }

  function hideExtras() {
    storageBoxEl.classList.add('hidden');
    metaEl.classList.add('hidden');
    gpuEl.classList.add('hidden');
    actionsEl.classList.add('hidden');
    [
      btnPickFolder,
      btnConfirmStorage,
      btnSkip,
      btnRetry,
      btnOpen,
      btnAppUpdate,
      btnChangeStorage,
      btnUpdate,
      btnClear,
    ].forEach(function (b) {
      if (b) b.classList.add('hidden');
    });
  }

  function showButton(btn) {
    actionsEl.classList.remove('hidden');
    btn.classList.remove('hidden');
  }

  function setProgress(percent) {
    progressTrackEl.classList.remove('hidden');
    if (percent === null || percent === undefined || isNaN(percent)) {
      barEl.classList.add('indeterminate');
      barEl.style.width = '';
    } else {
      barEl.classList.remove('indeterminate');
      barEl.style.width = Math.max(0, Math.min(100, percent)).toFixed(1) + '%';
    }
  }

  async function openCachedStudio() {
    const url = await invoke('get_studio_entry_url');
    window.location.href = url;
  }

  let unlisten = null;
  let skipRevealTimer = null;

  function clearSkipTimer() {
    if (skipRevealTimer) {
      clearTimeout(skipRevealTimer);
      skipRevealTimer = null;
    }
  }

  async function runSync(force) {
    isManageView = false;
    clearSkipTimer();
    hideExtras();
    setProgress(null);
    statusEl.textContent = 'Updating...';

    if (unlisten) {
      unlisten();
      unlisten = null;
    }

    unlisten = await listen('studio-sync-progress', function (event) {
      const p = event.payload || {};
      statusEl.textContent = p.stage === 'extracting' ? 'Extracting...' : 'Updating...';
      setProgress(p.percent);
      if (p.message || p.detail) {
        metaEl.classList.remove('hidden');
        metaEl.textContent = p.detail ? (p.message + ' (' + p.detail + ')') : p.message;
      }
      if (p.has_cache && !force && !skipRevealTimer && btnSkip.classList.contains('hidden')) {
        cacheIsReady = true;
        skipRevealTimer = setTimeout(function () {
          showButton(btnSkip);
        }, 2500);
      }
    });

    try {
      const res = await invoke('prepare_studio', { force: !!force });
      clearSkipTimer();
      setProgress(100);
      window.location.href = res.entry_url;
    } catch (err) {
      clearSkipTimer();
      barEl.classList.remove('indeterminate');
      barEl.style.width = '0%';
      statusEl.textContent = 'Update failed';
      metaEl.classList.remove('hidden');
      metaEl.textContent = String(err && err.message ? err.message : err);
      showButton(btnRetry);
      try {
        const info = await invoke('get_cache_info');
        if (info && info.ready) {
          cacheIsReady = true;
          showButton(btnSkip);
        }
      } catch (_) {}
    }
  }

  function showFirstLaunchStoragePicker(cfg) {
    hideExtras();
    progressTrackEl.classList.add('hidden');
    statusEl.textContent = 'Storage Location';
    selectedStorageDir = cfg.storage_dir || cfg.default_dir || '';
    storagePathEl.textContent = selectedStorageDir;
    storageBoxEl.classList.remove('hidden');
    showButton(btnPickFolder);
    showButton(btnConfirmStorage);
  }

  function probeGpu() {
    let renderer = 'Unknown';
    let isWebGL2 = false;
    try {
      const c = document.createElement('canvas');
      const gl =
        c.getContext('webgl2', { powerPreference: 'high-performance' }) ||
        c.getContext('webgl', { powerPreference: 'high-performance' });
      if (gl) {
        isWebGL2 = typeof WebGL2RenderingContext !== 'undefined' && gl instanceof WebGL2RenderingContext;
        const ext = gl.getExtension('WEBGL_debug_renderer_info');
        renderer = ext ? gl.getParameter(ext.UNMASKED_RENDERER_WEBGL) : gl.getParameter(gl.RENDERER);
        const lose = gl.getExtension('WEBGL_lose_context');
        if (lose) lose.loseContext();
      }
    } catch (_) {}
    const isSoftware = /swiftshader|basic render|llvmpipe|software/i.test(renderer || '');
    const webCodecs = typeof VideoEncoder !== 'undefined' && typeof VideoDecoder !== 'undefined';
    return { renderer: renderer || 'Unknown', isWebGL2, webCodecs, isSoftware };
  }

  async function checkStandaloneRelease(appVer, platform) {
    try {
      if (!appVer) return;
      const resp = await fetch('https://api.github.com/repos/openfishtools/Standalone/releases/latest', {
        headers: { Accept: 'application/vnd.github+json' },
        cache: 'no-store',
      });
      if (!resp || !resp.ok) return;
      const rel = await resp.json();
      const latestTag = String((rel && (rel.tag_name || rel.name)) || '').trim();
      if (!latestTag || compareSemver(latestTag, appVer) <= 0) return;

      const assets = Array.isArray(rel.assets) ? rel.assets : [];
      let asset = null;
      if (platform === 'android') {
        asset =
          assets.find(function (a) { return a && /arm64.*\.apk$/i.test(a.name || ''); }) ||
          assets.find(function (a) { return a && /\.apk$/i.test(a.name || ''); });
      } else if (platform === 'macos') {
        asset =
          assets.find(function (a) { return a && /universal.*\.dmg$/i.test(a.name || ''); }) ||
          assets.find(function (a) { return a && /\.dmg$/i.test(a.name || ''); });
      } else {
        asset =
          assets.find(function (a) { return a && /setup\.exe$/i.test(a.name || ''); }) ||
          assets.find(function (a) { return a && /\.msi$/i.test(a.name || ''); }) ||
          assets.find(function (a) { return a && /\.exe$/i.test(a.name || ''); });
      }
      pendingAppUpdate = {
        tag: latestTag,
        platform: platform,
        downloadUrl: (asset && asset.browser_download_url) || rel.html_url || '',
        releaseUrl: rel.html_url || '',
        assetName: (asset && asset.name) || '',
      };
      if (isManageView && btnAppUpdate) {
        btnAppUpdate.textContent = 'Update App (' + latestTag + ')';
        showButton(btnAppUpdate);
      }
    } catch (_) {}
  }

  async function showManageMode() {
    isManageView = true;
    hideExtras();
    setProgress(100);
    statusEl.textContent = 'Studio Settings';

    const g = probeGpu();
    gpuEl.classList.remove('hidden');
    if (g.isSoftware) {
      gpuEl.classList.add('warn');
      gpuEl.textContent =
        'GPU Software Fallback: ' + g.renderer +
        ' | WebGL2: ' + (g.isWebGL2 ? 'Ya' : 'Tidak') +
        ' | WebCodecs: ' + (g.webCodecs ? 'Ya' : 'Tidak');
    } else {
      gpuEl.classList.remove('warn');
      gpuEl.textContent =
        'GPU: ' + g.renderer +
        ' | WebGL2: ' + (g.isWebGL2 ? 'Ya' : 'Tidak') +
        ' | WebCodecs: ' + (g.webCodecs ? 'Ya' : 'Tidak');
    }

    try {
      const appInf = await invoke('app_info').catch(function () { return {}; });
      const appVer = appInf && appInf.version ? String(appInf.version) : '';
      const cfg = await invoke('get_storage_config');
      selectedStorageDir = cfg.storage_dir || cfg.default_dir || '';
      storagePathEl.textContent = selectedStorageDir;
      storageBoxEl.classList.remove('hidden');

      const info = await invoke('get_cache_info');
      cacheIsReady = Boolean(info && info.ready);
      const shortCommit = info.commit ? info.commit.slice(0, 8) : '-';
      metaEl.classList.remove('hidden');
      metaEl.textContent =
        'App v' + (appVer || '-') +
        ' • Studio v' + (info.version || '-') +
        ' (' + shortCommit + ')';
      if (info.ready) {
        showButton(btnOpen);
        showButton(btnClear);
      }
      if (cfg.platform !== 'android') {
        showButton(btnChangeStorage);
      }
      showButton(btnUpdate);
      checkStandaloneRelease(appVer, cfg.platform || appInf.platform || 'windows');
    } catch (err) {
      metaEl.classList.remove('hidden');
      metaEl.textContent = String(err);
      showButton(btnUpdate);
    }
  }

  btnPickFolder.addEventListener('click', async function () {
    const picked = await invoke('pick_storage_folder', { initialDir: selectedStorageDir || null });
    if (picked) {
      selectedStorageDir = picked;
      storagePathEl.textContent = selectedStorageDir;
    }
  });

  btnConfirmStorage.addEventListener('click', async function () {
    try {
      await invoke('set_storage_dir', { path: selectedStorageDir });
      runSync(false);
    } catch (err) {
      metaEl.classList.remove('hidden');
      metaEl.textContent = 'Gagal menyimpan folder: ' + err;
    }
  });

  btnChangeStorage.addEventListener('click', async function () {
    const picked = await invoke('pick_storage_folder', { initialDir: selectedStorageDir || null });
    if (picked) {
      try {
        await invoke('set_storage_dir', { path: picked });
        selectedStorageDir = picked;
        storagePathEl.textContent = picked;
      } catch (err) {
        metaEl.classList.remove('hidden');
        metaEl.textContent = 'Gagal mengganti folder: ' + err;
      }
    }
  });

  if (btnAppUpdate) {
    btnAppUpdate.addEventListener('click', async function () {
      if (!pendingAppUpdate) return;
      const targetUrl = pendingAppUpdate.downloadUrl || pendingAppUpdate.releaseUrl;
      const isWinExe =
        pendingAppUpdate.platform === 'windows' &&
        /\.exe$/i.test(pendingAppUpdate.assetName || targetUrl);
      const isMacDmg =
        pendingAppUpdate.platform === 'macos' &&
        /\.dmg$/i.test(pendingAppUpdate.assetName || targetUrl);

      if (!isWinExe && !isMacDmg) {
        await openExternalUrl(targetUrl);
        return;
      }

      btnAppUpdate.disabled = true;
      btnAppUpdate.textContent = 'Downloading 0%';
      setProgress(2);

      let unlistenApp = null;
      try {
        unlistenApp = await listen('app-update-progress', function (ev) {
          const p = (ev && ev.payload) || {};
          if (typeof p.percent === 'number' && isFinite(p.percent)) {
            setProgress(p.percent);
            btnAppUpdate.textContent = 'Downloading ' + Math.round(p.percent) + '%';
          }
        });
        const savedPath = await invoke('download_app_update', {
          url: targetUrl,
          fileName: pendingAppUpdate.assetName || null,
        });
        if (unlistenApp) unlistenApp();
        setProgress(100);
        btnAppUpdate.textContent = isMacDmg ? 'Opening DMG...' : 'Installing...';
        await invoke('launch_installer', { path: savedPath });
      } catch (_) {
        if (unlistenApp) {
          try { unlistenApp(); } catch (_) {}
        }
        await openExternalUrl(targetUrl);
      } finally {
        btnAppUpdate.disabled = false;
        btnAppUpdate.textContent = 'Update App (' + pendingAppUpdate.tag + ')';
      }
    });
  }

  window.__OFTS_HANDLE_BACK__ = function () {
    if (isManageView && cacheIsReady) {
      openCachedStudio();
      return;
    }
    if (window.AndroidNative && typeof window.AndroidNative.exitApp === 'function') {
      window.AndroidNative.exitApp();
    }
  };

  window.addEventListener('keydown', function (e) {
    if (e.key === 'Escape' && isManageView && cacheIsReady) {
      e.preventDefault();
      openCachedStudio();
    }
  });

  btnSkip.addEventListener('click', openCachedStudio);
  btnOpen.addEventListener('click', openCachedStudio);
  btnRetry.addEventListener('click', function () {
    runSync(false);
  });
  btnUpdate.addEventListener('click', function () {
    runSync(true);
  });
  btnClear.addEventListener('click', async function () {
    hideExtras();
    statusEl.textContent = 'Updating...';
    await invoke('clear_studio_cache');
    runSync(true);
  });

  async function boot() {
    const params = new URLSearchParams(window.location.search);
    if (params.get('manage') === '1') {
      showManageMode();
      return;
    }
    try {
      const cfg = await invoke('get_storage_config');
      if (!cfg.configured && cfg.platform !== 'android') {
        showFirstLaunchStoragePicker(cfg);
        return;
      }
    } catch (_) {}
    runSync(false);
  }

  boot();
})();
