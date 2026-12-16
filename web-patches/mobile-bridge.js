(function () {
  'use strict';

  const modifiers = {
    ctrl: false,
    alt: false,
    shift: false
  };

  let inMemoryToken = null;
  let activeWorkspace = (window.__CODEDROID_CONFIG__ && window.__CODEDROID_CONFIG__.workspace) || '';
  let pendingFilePickerResolve = null;
  const inspectorPending = new Map();

  (function captureInitialQueryParams() {
    try {
      const url = new URL(window.location.href);
      const token = url.searchParams.get('token');
      const folder = url.searchParams.get('folder');
      if (folder && folder.trim()) {
        activeWorkspace = folder.trim();
      }
      if (token && token.trim()) {
        inMemoryToken = token.trim();
        url.searchParams.delete('token');
        window.history.replaceState(null, document.title, url.pathname + url.search + url.hash);
      }
    } catch (_) {}
  })();

  function authHeaders(extra) {
    const headers = Object.assign({}, extra || {});
    if (inMemoryToken && !headers['X-CodeDroid-Token'] && !headers['Authorization']) {
      headers['X-CodeDroid-Token'] = inMemoryToken;
    }
    return headers;
  }

  function apiFetch(url, options) {
    const opts = Object.assign({ credentials: 'same-origin' }, options || {});
    opts.headers = authHeaders(opts.headers);
    return window.fetch(url, opts);
  }

  function buildWsUrl(path, query) {
    const proto = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
    const url = new URL(proto + '//' + window.location.host + path);
    if (query) {
      Object.keys(query).forEach((key) => {
        const val = query[key];
        if (val !== undefined && val !== null && val !== '') {
          url.searchParams.set(key, String(val));
        }
      });
    }
    if (inMemoryToken && !url.searchParams.has('token')) {
      url.searchParams.set('token', inMemoryToken);
    }
    return url.toString();
  }

  function setKeyboardOffset(px) {
    const clamped = Math.max(0, Math.round(Number(px) || 0));
    document.documentElement.style.setProperty('--cd-keyboard-offset', clamped + 'px');
  }

  function readActiveResourcePath() {
    const activeTab = document.querySelector(
      '.tabs-container .tab.active[data-resource-name], .tabs-container .tab.active .label-name'
    );
    if (activeTab) {
      const attr = activeTab.getAttribute('data-resource-name') || activeTab.getAttribute('title');
      if (attr && attr.trim()) return attr.trim();
      if (activeTab.textContent && activeTab.textContent.trim()) {
        return activeTab.textContent.trim();
      }
    }
    return 'active-editor';
  }

  function getActiveEditorSelection() {
    if (window.monaco && window.monaco.editor && typeof window.monaco.editor.getEditors === 'function') {
      const editors = window.monaco.editor.getEditors();
      for (let i = 0; i < editors.length; i++) {
        const editor = editors[i];
        const model = editor && typeof editor.getModel === 'function' ? editor.getModel() : null;
        const sel = editor && typeof editor.getSelection === 'function' ? editor.getSelection() : null;
        if (model && sel && typeof sel.isEmpty === 'function' && !sel.isEmpty()) {
          const content = model.getValueInRange(sel);
          if (content && content.trim()) {
            const uri = model.uri ? (model.uri.fsPath || model.uri.path || String(model.uri)) : readActiveResourcePath();
            return {
              path: uri,
              start_line: sel.startLineNumber,
              end_line: sel.endLineNumber,
              content
            };
          }
        }
      }
    }

    const active = document.activeElement;
    if (active && (active.tagName === 'TEXTAREA' || active.tagName === 'INPUT') && active.id !== 'cd-prompt') {
      const start = active.selectionStart;
      const end = active.selectionEnd;
      if (typeof start === 'number' && typeof end === 'number' && end > start) {
        const content = active.value.slice(start, end);
        if (content.trim()) {
          return { path: readActiveResourcePath(), start_line: null, end_line: null, content };
        }
      }
    }

    const domSelection = window.getSelection ? window.getSelection() : null;
    if (domSelection && !domSelection.isCollapsed) {
      const text = domSelection.toString();
      if (text && text.trim()) {
        return { path: readActiveResourcePath(), start_line: null, end_line: null, content: text };
      }
    }
    return null;
  }

  async function getLastTerminalOutput(maxBytes) {
    const listResp = await apiFetch('/api/pty/sessions', { method: 'GET' });
    if (!listResp.ok) {
      throw new Error('HTTP ' + listResp.status + ' saat membaca daftar terminal');
    }
    const sessions = await listResp.json();
    if (!Array.isArray(sessions) || sessions.length === 0) {
      return null;
    }
    const alive = sessions.filter((s) => s.alive);
    const chosen = (alive.length > 0 ? alive : sessions)[(alive.length > 0 ? alive : sessions).length - 1];
    const limit = Math.max(256, Math.min(Number(maxBytes) || 16384, 65536));
    const outResp = await apiFetch(
      '/api/pty/sessions/' + encodeURIComponent(chosen.session_id) + '/output?strip_ansi=true&max_bytes=' + limit,
      { method: 'GET' }
    );
    if (!outResp.ok) {
      throw new Error('HTTP ' + outResp.status + ' saat membaca output terminal');
    }
    return outResp.json();
  }

  function createVscodeRpcClient() {
    const cfg = window.__CODEDROID_CONFIG__ || {};
    const wsPath = cfg.wsVscodePath || '/ws/vscode';
    let socket = null;
    let nextId = 1;
    let closed = false;
    const pending = new Map();
    const watchListeners = new Set();

    function connect() {
      if (closed) return;
      if (socket && (socket.readyState === WebSocket.OPEN || socket.readyState === WebSocket.CONNECTING)) {
        return;
      }
      const ws = new WebSocket(buildWsUrl(wsPath));
      socket = ws;

      ws.onmessage = (evt) => {
        let msg;
        try {
          msg = JSON.parse(evt.data);
        } catch (_) {
          return;
        }
        if (msg.method === 'fs.didChangeFile' && msg.params) {
          watchListeners.forEach((fn) => {
            try { fn(msg.params); } catch (_) {}
          });
          return;
        }
        if (msg.id != null && pending.has(msg.id)) {
          const entry = pending.get(msg.id);
          pending.delete(msg.id);
          if (msg.error) {
            const err = new Error(msg.error.message || 'RPC error');
            err.code = (msg.error.data && msg.error.data.type) || msg.error.code;
            entry.reject(err);
          } else {
            entry.resolve(msg.result);
          }
        }
      };

      ws.onclose = () => {
        if (socket === ws) socket = null;
        pending.forEach((entry) => entry.reject(new Error('VS Code RPC socket closed')));
        pending.clear();
        if (!closed) {
          window.setTimeout(connect, 1500);
        }
      };
    }

    function call(method, params) {
      connect();
      return new Promise((resolve, reject) => {
        const id = nextId++;
        const payload = JSON.stringify({ jsonrpc: '2.0', id, method, params: params || {} });
        const sendNow = () => {
          pending.set(id, { resolve, reject });
          socket.send(payload);
        };
        if (socket && socket.readyState === WebSocket.OPEN) {
          sendNow();
        } else if (socket && socket.readyState === WebSocket.CONNECTING) {
          const onOpen = () => {
            socket.removeEventListener('open', onOpen);
            socket.removeEventListener('error', onErr);
            sendNow();
          };
          const onErr = () => {
            socket.removeEventListener('open', onOpen);
            socket.removeEventListener('error', onErr);
            reject(new Error('Failed to connect to /ws/vscode'));
          };
          socket.addEventListener('open', onOpen);
          socket.addEventListener('error', onErr);
        } else {
          reject(new Error('VS Code RPC socket unavailable'));
        }
      });
    }

    connect();
    return {
      call,
      onFileChange(listener) {
        watchListeners.add(listener);
        return () => watchListeners.delete(listener);
      },
      dispose() {
        closed = true;
        if (socket) socket.close();
      }
    };
  }

  window.__CODEDROID_BRIDGE__ = {
    getConfig() {
      return Object.assign({}, window.__CODEDROID_CONFIG__ || {}, { workspace: activeWorkspace });
    },
    getWorkspace() {
      return activeWorkspace;
    },
    setWorkspace(path) {
      if (typeof path === 'string' && path.trim()) {
        activeWorkspace = path.trim();
      }
    },
    setSessionToken(token) {
      inMemoryToken = typeof token === 'string' && token.trim() ? token.trim() : null;
    },
    getSessionToken() {
      return inMemoryToken;
    },
    authHeaders,
    apiFetch,
    buildWsUrl,
    createPtyUrl(sessionId, opts) {
      const cfg = window.__CODEDROID_CONFIG__ || {};
      const base = cfg.wsPtyBase || '/ws/pty';
      return buildWsUrl(base + '/' + encodeURIComponent(sessionId || 'main'), opts);
    },
    createVscodeRpcClient,
    setModifier(name, active) {
      if (Object.prototype.hasOwnProperty.call(modifiers, name)) {
        modifiers[name] = Boolean(active);
        window.dispatchEvent(new CustomEvent('codedroid:modifier', {
          detail: Object.assign({}, modifiers)
        }));
      }
    },
    sendKey(key, code, keyCode, extraMods) {
      const mods = extraMods || {};
      const target = document.activeElement || document.body;
      const init = {
        key,
        code: code || key,
        keyCode: keyCode || 0,
        which: keyCode || 0,
        ctrlKey: Boolean(modifiers.ctrl || mods.ctrl),
        altKey: Boolean(modifiers.alt || mods.alt),
        shiftKey: Boolean(modifiers.shift || mods.shift),
        bubbles: true,
        cancelable: true
      };
      target.dispatchEvent(new KeyboardEvent('keydown', init));
      target.dispatchEvent(new KeyboardEvent('keyup', init));
      this.clearStickyModifiers();
    },
    clearStickyModifiers() {
      modifiers.ctrl = false;
      modifiers.alt = false;
      modifiers.shift = false;
      if (window.AndroidHost && typeof window.AndroidHost.onModifiersCleared === 'function') {
        window.AndroidHost.onModifiersCleared();
      }
    },
    onKeyboardInsetChanged(heightPx) {
      setKeyboardOffset(heightPx);
      window.dispatchEvent(new Event('resize'));
    },
    launchAuthUrl(url) {
      if (window.AndroidHost && typeof window.AndroidHost.launchAuthUrl === 'function') {
        window.AndroidHost.launchAuthUrl(String(url || ''));
        return true;
      }
      return false;
    },
    onAuthUpdated(statusInput) {
      let detail = statusInput;
      if (typeof statusInput === 'string') {
        try { detail = JSON.parse(statusInput); } catch (_) { detail = null; }
      }
      window.dispatchEvent(new CustomEvent('codedroid:auth-updated', { detail }));
    },
    onAuthCancelled() {
      window.dispatchEvent(new CustomEvent('codedroid:auth-cancelled'));
    },
    onAuthLaunchError(message) {
      window.dispatchEvent(new CustomEvent('codedroid:auth-launch-error', {
        detail: { message: String(message || 'Gagal membuka browser untuk login Google.') }
      }));
    },
    onAuthCompleted() {
      if (window.AndroidHost && typeof window.AndroidHost.onAuthCompleted === 'function') {
        window.AndroidHost.onAuthCompleted();
      }
    },
    onLogout() {
      if (window.AndroidHost && typeof window.AndroidHost.onLogout === 'function') {
        window.AndroidHost.onLogout();
      }
    },
    pickExternalFiles(allowMultiple) {
      if (!(window.AndroidHost && typeof window.AndroidHost.openFilePicker === 'function')) {
        return Promise.resolve([]);
      }
      if (pendingFilePickerResolve) {
        pendingFilePickerResolve([]);
        pendingFilePickerResolve = null;
      }
      return new Promise((resolve) => {
        pendingFilePickerResolve = resolve;
        window.AndroidHost.openFilePicker(allowMultiple !== false);
      });
    },
    onFilesPicked(pathsInput) {
      let paths = [];
      if (Array.isArray(pathsInput)) {
        paths = pathsInput.filter((p) => typeof p === 'string' && p.trim().length > 0);
      } else if (typeof pathsInput === 'string') {
        try {
          const parsed = JSON.parse(pathsInput);
          if (Array.isArray(parsed)) {
            paths = parsed.filter((p) => typeof p === 'string' && p.trim().length > 0);
          }
        } catch (_) {}
      }
      const handledByPromise = Boolean(pendingFilePickerResolve);
      if (pendingFilePickerResolve) {
        const resolve = pendingFilePickerResolve;
        pendingFilePickerResolve = null;
        resolve(paths);
      }
      window.dispatchEvent(new CustomEvent('codedroid:files-picked', {
        detail: { paths, handledByPromise }
      }));
    },
    onFilePickerCancelled() {
      if (pendingFilePickerResolve) {
        const resolve = pendingFilePickerResolve;
        pendingFilePickerResolve = null;
        resolve([]);
      }
    },
    getActiveEditorSelection,
    getLastTerminalOutput,
    openAgentBoard() {
      window.dispatchEvent(new CustomEvent('codedroid:board-toggle', { detail: { open: true } }));
    },
    closeAgentBoard() {
      window.dispatchEvent(new CustomEvent('codedroid:board-toggle', { detail: { open: false } }));
    },
    toggleAgentBoard() {
      window.dispatchEvent(new CustomEvent('codedroid:board-toggle', { detail: {} }));
    },
    openRunnerBoard(opts) {
      window.dispatchEvent(new CustomEvent('codedroid:runner-toggle', { detail: Object.assign({ open: true }, opts || {}) }));
    },
    toggleRunnerBoard() {
      window.dispatchEvent(new CustomEvent('codedroid:runner-toggle', { detail: {} }));
    },
    openFileDiff(path, workspace) {
      window.dispatchEvent(new CustomEvent('codedroid:open-diff', {
        cancelable: true,
        detail: { path, workspace: workspace || activeWorkspace }
      }));
    },
    startInAppUpdate(apkUrl, version, expectedSizeBytes) {
      if (window.AndroidHost && typeof window.AndroidHost.startInAppUpdate === 'function') {
        window.AndroidHost.startInAppUpdate(String(apkUrl || ''), String(version || ''), Number(expectedSizeBytes || 0));
        return true;
      }
      if (window.AndroidHost && typeof window.AndroidHost.downloadAndInstallUpdate === 'function') {
        window.AndroidHost.downloadAndInstallUpdate(String(apkUrl || ''), String(version || ''));
        return true;
      }
      return false;
    },
    cancelUpdateDownload() {
      if (window.AndroidHost && typeof window.AndroidHost.cancelUpdateDownload === 'function') {
        window.AndroidHost.cancelUpdateDownload();
      }
    },
    installDownloadedUpdate() {
      if (window.AndroidHost && typeof window.AndroidHost.installDownloadedUpdate === 'function') {
        window.AndroidHost.installDownloadedUpdate();
      }
    },
    openUnknownSourcesSettings() {
      if (window.AndroidHost && typeof window.AndroidHost.openUnknownSourcesSettings === 'function') {
        window.AndroidHost.openUnknownSourcesSettings();
      }
    },
    onUpdateProgress(payload) {
      let detail = payload;
      if (typeof payload === 'string') {
        try {
          detail = JSON.parse(payload);
        } catch (_) {
          detail = { status: 'error', message: payload };
        }
      }
      window.dispatchEvent(new CustomEvent('codedroid:update-progress', { detail: detail || {} }));
    },
    listInstalledApps(includeSystem, forceRefresh) {
      if (!window.AndroidHost || typeof window.AndroidHost.listInstalledAppsAsync !== 'function') {
        return Promise.resolve({ ok: false, message: 'Inspector aplikasi hanya tersedia di Android.', apps: [] });
      }
      const reqId = 'apps-' + Date.now() + '-' + Math.random().toString(36).slice(2, 8);
      return new Promise((resolve) => {
        inspectorPending.set(reqId, resolve);
        window.setTimeout(() => {
          if (inspectorPending.has(reqId)) {
            inspectorPending.delete(reqId);
            resolve({ ok: false, message: 'Timeout memuat daftar aplikasi.', apps: [] });
          }
        }, 12000);
        try {
          window.AndroidHost.listInstalledAppsAsync(reqId, Boolean(includeSystem), Boolean(forceRefresh));
        } catch (err) {
          inspectorPending.delete(reqId);
          resolve({ ok: false, message: err.message || 'Gagal membaca daftar aplikasi.', apps: [] });
        }
      });
    },
    getAppDetails(packageName) {
      if (!window.AndroidHost || typeof window.AndroidHost.getAppDetailsAsync !== 'function') {
        return Promise.resolve({ ok: false, message: 'Inspector aplikasi hanya tersedia di Android.' });
      }
      const reqId = 'appd-' + Date.now() + '-' + Math.random().toString(36).slice(2, 8);
      return new Promise((resolve) => {
        inspectorPending.set(reqId, resolve);
        window.setTimeout(() => {
          if (inspectorPending.has(reqId)) {
            inspectorPending.delete(reqId);
            resolve({ ok: false, message: 'Timeout membaca detail aplikasi.' });
          }
        }, 10000);
        try {
          window.AndroidHost.getAppDetailsAsync(reqId, String(packageName || ''));
        } catch (err) {
          inspectorPending.delete(reqId);
          resolve({ ok: false, message: err.message || 'Gagal membaca detail aplikasi.' });
        }
      });
    },
    onInspectorResponse(reqId, payload) {
      const resolve = inspectorPending.get(reqId);
      if (!resolve) return;
      inspectorPending.delete(reqId);
      let parsed = payload;
      if (typeof payload === 'string') {
        try {
          parsed = JSON.parse(payload);
        } catch (_) {
          parsed = { ok: false, message: 'Invalid inspector JSON' };
        }
      }
      resolve(parsed || { ok: false, message: 'Empty inspector response' });
    },
    getDeviceOverview() {
      if (!window.AndroidHost || typeof window.AndroidHost.getDeviceOverview !== 'function') {
        return { ok: false, message: 'Device inspector hanya tersedia di Android.' };
      }
      try {
        return JSON.parse(window.AndroidHost.getDeviceOverview() || '{}');
      } catch (_) {
        return { ok: false, message: 'Gagal membaca info perangkat.' };
      }
    }
  };

  window.addEventListener('keydown', function (e) {
    if (!modifiers.ctrl && !modifiers.alt) return;
    if (e.key === 'Control' || e.key === 'Alt' || e.key === 'Shift') return;

    e.stopImmediatePropagation();
    e.preventDefault();

    const synthetic = new KeyboardEvent('keydown', {
      key: e.key,
      code: e.code,
      keyCode: e.keyCode,
      which: e.which,
      ctrlKey: modifiers.ctrl || e.ctrlKey,
      altKey: modifiers.alt || e.altKey,
      shiftKey: modifiers.shift || e.shiftKey,
      bubbles: true,
      cancelable: true
    });
    (e.target || document.activeElement || document.body).dispatchEvent(synthetic);
    window.__CODEDROID_BRIDGE__.clearStickyModifiers();
  }, true);

  let touchTimer = null;
  let startX = 0;
  let startY = 0;

  document.addEventListener('touchstart', function (e) {
    if (e.touches.length !== 1) {
      clearTimeout(touchTimer);
      return;
    }
    const touch = e.touches[0];
    startX = touch.clientX;
    startY = touch.clientY;

    touchTimer = setTimeout(() => {
      const target = document.elementFromPoint(startX, startY);
      if (target) {
        target.dispatchEvent(new MouseEvent('contextmenu', {
          bubbles: true,
          cancelable: true,
          view: window,
          clientX: startX,
          clientY: startY,
          button: 2
        }));
      }
    }, 500);
  }, { passive: true });

  document.addEventListener('touchmove', function (e) {
    if (!touchTimer || e.touches.length !== 1) return;
    const touch = e.touches[0];
    if (Math.hypot(touch.clientX - startX, touch.clientY - startY) > 10) {
      clearTimeout(touchTimer);
      touchTimer = null;
    }
  }, { passive: true });

  document.addEventListener('touchend', function () {
    clearTimeout(touchTimer);
    touchTimer = null;
  }, { passive: true });

  if (window.visualViewport) {
    const syncViewport = () => {
      const inset = Math.max(0, window.innerHeight - window.visualViewport.height - window.visualViewport.offsetTop);
      setKeyboardOffset(inset);
      window.dispatchEvent(new Event('resize'));
    };
    window.visualViewport.addEventListener('resize', syncViewport);
    window.visualViewport.addEventListener('scroll', syncViewport);
  }

  function base64ToUint8Array(base64) {
    const bin = window.atob(base64 || '');
    const out = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) {
      out[i] = bin.charCodeAt(i);
    }
    return out;
  }

  function uint8ArrayToBase64(bytes) {
    const view = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
    const chunkSize = 0x4000;
    const parts = [];
    for (let i = 0; i < view.length; i += chunkSize) {
      const sub = view.subarray(i, Math.min(i + chunkSize, view.length));
      parts.push(String.fromCharCode.apply(null, sub));
    }
    return window.btoa(parts.join(''));
  }

  function normalizeFsPath(uri) {
    const raw = (uri && typeof uri.path === 'string' ? uri.path : String(uri || '')).trim();
    return raw || activeWorkspace || '/';
  }

  window.__CODEDROID_REGISTER_FS__ = function registerRustFileSystem(
    fileService,
    URI,
    _Schemas,
    createFsError,
    FsErrorCode
  ) {
    const capListeners = new Set();
    const changeListeners = new Set();
    let rpcClient = null;

    function ensureRpc() {
      if (!rpcClient) {
        rpcClient = createVscodeRpcClient();
        rpcClient.onFileChange((batch) => {
          if (!batch || !Array.isArray(batch.changes) || changeListeners.size === 0) return;
          const mapped = batch.changes.map((ch) => ({
            resource: URI.from({ scheme: 'codedroid', path: ch.path }),
            // Rust watcher emits 1=Changed, 2=Created, 3=Deleted; internal IFileService uses 0/1/2.
            type: Math.max(0, Math.min(2, Number(ch.type || 1) - 1))
          }));
          changeListeners.forEach((fn) => {
            try { fn(mapped); } catch (_) {}
          });
        });
      }
      return rpcClient;
    }

    function mapFsError(code, message) {
      const targetCode = (FsErrorCode && FsErrorCode[code]) || (FsErrorCode && FsErrorCode.Unknown) || 'Unknown';
      if (typeof createFsError === 'function') {
        return createFsError(message || code || 'Filesystem error', targetCode);
      }
      const err = new Error(message || code || 'Filesystem error');
      err.code = targetCode;
      err.name = targetCode + ' (FileSystemError)';
      return err;
    }

    async function fsRpc(method, params) {
      const resp = await apiFetch('/api/fs/rpc', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ method, params })
      });
      const data = await resp.json().catch(() => ({}));
      if (!resp.ok || !data.ok) {
        throw mapFsError(data.code || 'Unavailable', data.message || ('HTTP ' + resp.status));
      }
      return data.result;
    }

    const provider = {
      // FileReadWrite (2) | FileFolderCopy (8) | PathCaseSensitive (1024)
      capabilities: 2 | 8 | 1024,
      onDidChangeCapabilities(listener) {
        capListeners.add(listener);
        return { dispose() { capListeners.delete(listener); } };
      },
      onDidChangeFile(listener) {
        changeListeners.add(listener);
        ensureRpc();
        return { dispose() { changeListeners.delete(listener); } };
      },
      watch(resource, opts) {
        let disposed = false;
        let watchId = null;
        ensureRpc()
          .call('fs.watch', {
            path: normalizeFsPath(resource),
            recursive: Boolean(opts && opts.recursive),
            excludes: (opts && Array.isArray(opts.excludes)) ? opts.excludes : []
          })
          .then((res) => {
            if (!res || !res.watchId) return;
            if (disposed) {
              ensureRpc().call('fs.unwatch', { watchId: res.watchId }).catch(() => {});
            } else {
              watchId = res.watchId;
            }
          })
          .catch(() => {});
        return {
          dispose() {
            disposed = true;
            if (watchId) {
              const id = watchId;
              watchId = null;
              ensureRpc().call('fs.unwatch', { watchId: id }).catch(() => {});
            }
          }
        };
      },
      async stat(resource) {
        return fsRpc('fs.stat', { path: normalizeFsPath(resource) });
      },
      async readdir(resource) {
        const entries = await fsRpc('fs.readDirectory', { path: normalizeFsPath(resource) });
        return Array.isArray(entries) ? entries.map((entry) => [entry.name, entry.type]) : [];
      },
      async readFile(resource) {
        const result = await fsRpc('fs.readFile', {
          path: normalizeFsPath(resource),
          encoding: 'base64'
        });
        return base64ToUint8Array(result && result.content);
      },
      async writeFile(resource, content, opts) {
        await fsRpc('fs.writeFile', {
          path: normalizeFsPath(resource),
          content: uint8ArrayToBase64(content),
          encoding: 'base64',
          create: Boolean(!opts || opts.create !== false),
          overwrite: Boolean(opts && opts.overwrite),
          atomic: true
        });
      },
      async delete(resource, opts) {
        await fsRpc('fs.delete', {
          path: normalizeFsPath(resource),
          recursive: Boolean(opts && opts.recursive)
        });
      },
      async rename(from, to, opts) {
        await fsRpc('fs.rename', {
          from: normalizeFsPath(from),
          to: normalizeFsPath(to),
          overwrite: Boolean(opts && opts.overwrite)
        });
      },
      async copy(from, to, opts) {
        await fsRpc('fs.copy', {
          from: normalizeFsPath(from),
          to: normalizeFsPath(to),
          overwrite: Boolean(opts && opts.overwrite)
        });
      },
      async mkdir(resource) {
        await fsRpc('fs.mkdir', {
          path: normalizeFsPath(resource),
          recursive: false
        });
      }
    };

    fileService.registerProvider('codedroid', provider);
  };

  window.__CODEDROID_ON_WORKBENCH_READY__ = function onWorkbenchReady(api) {
    window.__CODEDROID_WORKBENCH__ = api;
  };

  window.addEventListener('load', () => {
    const warmExtHost = () => {
      apiFetch('/api/exthost/start', { method: 'POST' }).catch(() => {});
    };
    if (typeof window.requestIdleCallback === 'function') {
      window.requestIdleCallback(warmExtHost, { timeout: 2500 });
    } else {
      window.setTimeout(warmExtHost, 1200);
    }
  }, { once: true });
})();
