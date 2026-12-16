(function () {
  'use strict';

  if (window.__ANTIGRAVITY_MOBILE_MOUNTED__) return;
  window.__ANTIGRAVITY_MOBILE_MOUNTED__ = true;

  const MAX_DIFF_LINES = 1600;
  const AUTH_POLL_MS = 1500;
  const PORT_POLL_ACTIVE_MS = 4500;
  const PORT_POLL_IDLE_MS = 14000;
  const MAX_WS_RECONNECTS = 4;
  const THREADS_KEY = 'singularity_mobile_threads_v2';
  const MAX_THREADS = 30;
  const RUNNABLE_EXT_RE = /\.(html?|m?js|cjs|ts|py|go|sh)$/i;
  const LOCALHOST_URL_RE = /https?:\/\/(?:localhost|127\.0\.0\.1|0\.0\.0\.0|\[::1\]):(\d{4,5})(\/[^\s"'<>)\]]*)?/gi;

  // Singularity sculpted S emblem — 1:1 Antigravity dominant luminous blue with soft green/yellow/red top aurora crown
  const SINGULARITY_S_PATH =
    'M48.5,13.5 C41,6.5 21.5,7 15,15 C10,21.2 12,30.2 20.5,34 C26,36.5 33.5,37 38,39.4 ' +
    'C41.5,41.3 41.2,45.2 37.6,47.2 C33,49.8 24.8,48.6 21,44.4 C18.4,41.6 14.4,42.2 13.2,45.2 ' +
    'C12.2,47.8 13.2,49.8 15.5,50.5 C23,57.5 42.5,57 49,49 C54,42.8 52,33.8 43.5,30 ' +
    'C38,27.5 30.5,27 26,24.6 C22.5,22.7 22.8,18.8 26.4,16.8 C31,14.2 39.2,15.4 43,19.6 ' +
    'C45.6,22.4 49.6,21.8 50.8,18.8 C51.8,16.2 50.8,14.2 48.5,13.5 Z';

  function renderSingularityLogoSvg(uid) {
    const bId = 'sg-blue-' + uid;
    const gId = 'sg-green-' + uid;
    const yId = 'sg-yellow-' + uid;
    const rId = 'sg-red-' + uid;
    return (
      '<svg viewBox="0 0 64 64" fill="none" aria-hidden="true">' +
        '<defs>' +
          '<linearGradient id="' + bId + '" x1="14" y1="10" x2="50" y2="56" gradientUnits="userSpaceOnUse">' +
            '<stop offset="0%" stop-color="#4A8DF8"/>' +
            '<stop offset="45%" stop-color="#3B82F6"/>' +
            '<stop offset="75%" stop-color="#4285F4"/>' +
            '<stop offset="100%" stop-color="#5AA9FF"/>' +
          '</linearGradient>' +
          '<radialGradient id="' + gId + '" cx="17" cy="20" r="15" gradientUnits="userSpaceOnUse">' +
            '<stop offset="0%" stop-color="#34C759" stop-opacity="0.92"/>' +
            '<stop offset="48%" stop-color="#4ADE80" stop-opacity="0.45"/>' +
            '<stop offset="100%" stop-color="#3B82F6" stop-opacity="0"/>' +
          '</radialGradient>' +
          '<radialGradient id="' + yId + '" cx="30" cy="10" r="13" gradientUnits="userSpaceOnUse">' +
            '<stop offset="0%" stop-color="#FFD028" stop-opacity="0.96"/>' +
            '<stop offset="45%" stop-color="#FBBF24" stop-opacity="0.55"/>' +
            '<stop offset="100%" stop-color="#FBBF24" stop-opacity="0"/>' +
          '</radialGradient>' +
          '<radialGradient id="' + rId + '" cx="43" cy="13" r="15" gradientUnits="userSpaceOnUse">' +
            '<stop offset="0%" stop-color="#FF5A36" stop-opacity="0.95"/>' +
            '<stop offset="42%" stop-color="#EA4335" stop-opacity="0.58"/>' +
            '<stop offset="75%" stop-color="#8B5CF6" stop-opacity="0.22"/>' +
            '<stop offset="100%" stop-color="#4285F4" stop-opacity="0"/>' +
          '</radialGradient>' +
        '</defs>' +
        '<path d="' + SINGULARITY_S_PATH + '" fill="url(#' + bId + ')"/>' +
        '<path d="' + SINGULARITY_S_PATH + '" fill="url(#' + gId + ')"/>' +
        '<path d="' + SINGULARITY_S_PATH + '" fill="url(#' + yId + ')"/>' +
        '<path d="' + SINGULARITY_S_PATH + '" fill="url(#' + rId + ')"/>' +
      '</svg>'
    );
  }

  const SEND_SVG =
    '<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><path d="M12 19V5"/><path d="m5 12 7-7 7 7"/></svg>';

  const STOP_SVG =
    '<svg width="12" height="12" viewBox="0 0 24 24" fill="currentColor"><rect x="4" y="4" width="16" height="16" rx="3"/></svg>';

  const COPY_SVG =
    '<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="9" y="9" width="13" height="13" rx="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/></svg>';

  const RETRY_SVG =
    '<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M21 12a9 9 0 1 1-2.64-6.36"/><polyline points="21 3 21 9 15 9"/></svg>';

  const THUMB_UP_SVG =
    '<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M7 10v12"/><path d="M15 5.88 14 10h5.83a2 2 0 0 1 1.92 2.56l-2.33 8A2 2 0 0 1 17.5 22H4a2 2 0 0 1-2-2v-8a2 2 0 0 1 2-2h2.76a2 2 0 0 0 1.79-1.11L12 2a3.13 3.13 0 0 1 3 3.88Z"/></svg>';

  const THUMB_DOWN_SVG =
    '<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M17 14V2"/><path d="M9 18.12 10 14H4.17a2 2 0 0 1-1.92-2.56l2.33-8A2 2 0 0 1 6.5 2H20a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2h-2.76a2 2 0 0 0-1.79 1.11L12 22a3.13 3.13 0 0 1-3-3.88Z"/></svg>';

  const FOLDER_SVG =
    '<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/></svg>';

  const CHECK_CIRCLE_SVG =
    '<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><path d="m9 12 2 2 4-4"/></svg>';

  const CIRCLE_SVG =
    '<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7"><circle cx="12" cy="12" r="8.5"/></svg>';

  const GAUGE_SVG =
    '<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M12 14l4-4"/><path d="M3.34 19a10 10 0 1 1 17.32 0"/></svg>';

  const DOT_MATRIX_HTML = '<span class="agy-dot-matrix" aria-hidden="true"><i></i><i></i><i></i><i></i></span>';

  function renderMonochromeWelcomeLogoSvg(uid) {
    const gId = 'sg-mono-' + uid;
    return (
      '<svg viewBox="0 0 64 64" fill="none" aria-hidden="true">' +
        '<defs>' +
          '<linearGradient id="' + gId + '" x1="32" y1="8" x2="32" y2="56" gradientUnits="userSpaceOnUse">' +
            '<stop offset="0%" stop-color="#3c3c44"/>' +
            '<stop offset="55%" stop-color="#27272d"/>' +
            '<stop offset="100%" stop-color="#141418"/>' +
          '</linearGradient>' +
        '</defs>' +
        '<path d="' + SINGULARITY_S_PATH + '" fill="url(#' + gId + ')"/>' +
      '</svg>'
    );
  }

  function renderProviderIconSvg(modelId) {
    const lower = String(modelId || '').toLowerCase();
    if (lower.includes('claude') || lower.includes('sonnet') || lower.includes('opus') || lower.includes('haiku')) {
      return (
        '<svg width="14" height="14" viewBox="0 0 24 24" fill="none" aria-hidden="true">' +
          '<g stroke="#e07a5f" stroke-width="2" stroke-linecap="round">' +
            '<line x1="12" y1="3" x2="12" y2="21"/>' +
            '<line x1="3" y1="12" x2="21" y2="12"/>' +
            '<line x1="5.6" y1="5.6" x2="18.4" y2="18.4"/>' +
            '<line x1="18.4" y1="5.6" x2="5.6" y2="18.4"/>' +
          '</g>' +
        '</svg>'
      );
    }
    if (lower.includes('orchestrat')) {
      return '<span style="display:inline-block;width:14px;height:14px"></span>';
    }
    return (
      '<svg width="14" height="14" viewBox="0 0 24 24" fill="none" aria-hidden="true">' +
        '<defs>' +
          '<linearGradient id="gstar-' + lower.replace(/[^a-z0-9]/g, '') + '" x1="4" y1="4" x2="20" y2="20" gradientUnits="userSpaceOnUse">' +
            '<stop offset="0%" stop-color="#4285F4"/>' +
            '<stop offset="55%" stop-color="#60A5FA"/>' +
            '<stop offset="100%" stop-color="#F59E0B"/>' +
          '</linearGradient>' +
        '</defs>' +
        '<path d="M12 2.5C13.3 8.1 15.9 10.7 21.5 12C15.9 13.3 13.3 15.9 12 21.5C10.7 15.9 8.1 13.3 2.5 12C8.1 10.7 10.7 8.1 12 2.5Z" fill="url(#gstar-' + lower.replace(/[^a-z0-9]/g, '') + ')"/>' +
      '</svg>'
    );
  }

  const FALLBACK_MODELS = [
    { id: 'auto', label: 'Auto', provider: 'antigravity', description: 'Automatic best model for your Google plan', supported_efforts: [] },
    { id: 'gemini-4-neon', label: 'Gemini 4 Neon', provider: 'antigravity', description: 'Frontier deep reasoning & coding', supported_efforts: ['low', 'medium', 'high', 'xhigh'] },
    { id: 'gemini-4-carbon', label: 'Gemini 4 Carbon', provider: 'antigravity', description: 'Fast high-capability reasoning & edits', supported_efforts: ['low', 'medium', 'high'] },
    { id: 'gemini-4-hydrogen', label: 'Gemini 4 Hydrogen', provider: 'antigravity', description: 'Fast everyday coding model', supported_efforts: ['low', 'medium', 'high', 'xhigh'] },
    { id: 'gemini-pro-orchestrator', label: 'Orchestrator', provider: 'antigravity', description: 'Planner + Executor multi-step orchestration', supported_efforts: [] },
    { id: 'claude-opus-5-5', label: 'Claude Opus 5.5 (thinking)', provider: 'anthropic', description: 'Deep architecture & complex debugging', supported_efforts: ['low', 'medium', 'high'] },
    { id: 'claude-sonnet-5-5', label: 'Claude Sonnet 5.5 (thinking)', provider: 'anthropic', description: 'Balanced frontier software engineering', supported_efforts: ['low', 'medium', 'high'] },
    { id: 'gemini-3.1-pro', label: 'Gemini 3.1 Pro', provider: 'google', description: 'Deep reasoning & multi-file coding', supported_efforts: ['low', 'medium', 'high'] },
    { id: 'gemini-3.8-flash', label: 'Gemini 3.8 Flash', provider: 'google', description: 'High-speed coding model', supported_efforts: ['low', 'medium', 'high'] }
  ];

  const EFFORT_OPTIONS = [
    { id: 'low', label: 'Low' },
    { id: 'medium', label: 'Medium' },
    { id: 'high', label: 'High' },
    { id: 'xhigh', label: 'Extra High' }
  ];

  const SLASH_WORKFLOWS = [
    { cmd: '/usage', title: 'Models & Quota', desc: 'View live model quota limits and reset timers', action: 'usage' },
    { cmd: '/quota', title: 'View Quota', desc: 'Open 1:1 Models & Quota screen', action: 'usage' },
    { cmd: '/preview', title: 'Localhost Preview', desc: 'Open live localhost & HTML browser pane', action: 'preview' },
    { cmd: '/terminal', title: 'Git Bash Terminal', desc: 'Open interactive Git Bash terminal', action: 'terminal' },
    { cmd: '/plan', title: 'Plan implementation', desc: 'Break down the task into clear steps before editing', template: 'Buat rencana implementasi langkah demi langkah untuk: ' },
    { cmd: '/fix', title: 'Fix bug or error', desc: 'Diagnose root cause and apply a clean fix', template: 'Temukan akar masalah dan perbaiki error berikut: ' },
    { cmd: '/explain', title: 'Explain workspace', desc: 'Walk through architecture, data flow, and files', template: 'Jelaskan struktur dan alur proyek di workspace ini.' },
    { cmd: '/refactor', title: 'Refactor cleanly', desc: 'Improve modularity and code clarity', template: 'Refactor bagian ini agar lebih bersih dan modular: ' },
    { cmd: '/review', title: 'Review git diff', desc: 'Inspect changes for bugs and security issues', template: 'Review perubahan git terbaru dan cek potensi bug atau celah keamanan.' },
    { cmd: '/test', title: 'Write tests', desc: 'Add comprehensive unit or integration tests', template: 'Tambahkan pengujian lengkap untuk: ' }
  ];

  const STARTER_PROMPTS = [
    { title: 'Build & preview web app', desc: 'Buat web modern lalu jalankan di localhost preview', prompt: 'Buatkan web app modern yang responsif di workspace ini, lalu jalankan server lokal agar bisa langsung saya preview.' },
    { title: 'Explain this project', desc: 'Pahami struktur folder, arsitektur & stack', prompt: 'Jelaskan struktur folder, arsitektur utama, dan cara menjalankan proyek di workspace ini.' },
    { title: 'Debug & fix errors', desc: 'Temukan penyebab bug dan perbaiki otomatis', prompt: 'Periksa error atau potensi bug di proyek ini, lalu perbaiki dan verifikasi.' },
    { title: 'Review git changes', desc: 'Audit diff, performa & keamanan kode', prompt: 'Review perubahan git terbaru di proyek ini dan berikan perbaikan jika ada masalah.' }
  ];

  const state = {
    sidebarOpen: false,
    sidebarCollapsedDesktop: false,
    auxOpen: false,
    auxTab: 'preview',
    auth: {
      authenticated: false,
      email: null,
      display_name: null,
      avatar_url: null,
      subscription_tier: null,
      quota_status: { status: 'unauthenticated', summary: '' },
      last_error: null
    },
    syncedTierOnce: false,
    authLoading: false,
    loginPending: false,
    pendingAuthUrl: null,
    pendingAuthExpiresAt: 0,
    authPollTimer: null,
    authPollDeadline: 0,
    models: FALLBACK_MODELS.slice(),
    selectedModel: 'auto',
    selectedEffort: 'xhigh',
    selectedMode: 'planning',
    attachments: [],
    terminalOutput: null,
    threads: [],
    threadFilter: '',
    currentThreadId: null,
    currentConversationId: null,
    turns: [],
    pendingReviewFiles: [],
    usageData: null,
    usageLoading: false,
    usageUpdatedAt: null,
    usageInFlight: null,
    activeRunId: null,
    activeWs: null,
    activeLastSeq: 0,
    wsReconnectCount: 0,
    wsReconnectTimer: null,
    mention: { active: false, start: 0, end: 0, query: '', items: [], index: 0, timer: null, controller: null },
    slash: { active: false, query: '', items: [], index: 0 },
    activePopover: null,
    activeSubPopover: null, // null | 'effort' | 'usage'
    effortTargetModel: null,
    accountMenuOpen: false,
    snowHidden: window.localStorage.getItem('singularity_hide_snow') === '1',
    snowRafId: null,
    snowParticles: [],
    stepTimerId: null,
    termux: null,
    ubuntuStatus: null,
    diffMode: window.innerWidth <= 720 ? 'unified' : 'split',
    currentDiff: null,
    toastTimer: null,
    // Stream render throttle for buttery 60fps on mobile
    streamRafId: null,
    streamLastRenderMs: 0,
    streamPendingScroll: false,
    // App update state
    updateInfo: null,
    lastPortPollMs: 0,
    // Localhost & Preview state
    detectedPorts: [],
    hintedPorts: new Set(),
    previewMode: 'direct', // 'direct' | 'proxy'
    previewDesktop: false,
    previewConsoleOpen: false,
    previewLogs: [],
    previewTarget: null, // { kind: 'port'|'html', port?, path?, relPath?, url }
    // Files & Editor state
    filesSubTab: 'tree',
    filesCwd: '',
    editorFilePath: null,
    // Terminal state
    termSessionId: null,
    termWs: null,
    termText: '',
    termConnecting: false,
    termDetectedPort: null,
    keybarVisible: false,
    // Run & Debug state
    runTargets: [],
    runSelectedId: '',
    runActive: false,
    runDebugActive: false,
    runDebuggerKind: 'node',
    runSessionId: null,
    runWs: null,
    runPollTimer: null,
    runReceivedWs: false,
    runConsoleText: '',
    runLastLabel: ''
  };

  const els = {};

  function bridge() {
    return window.__CODEDROID_BRIDGE__ || null;
  }

  function apiFetch(url, options) {
    const b = bridge();
    if (b && typeof b.apiFetch === 'function') return b.apiFetch(url, options);
    return fetch(url, Object.assign({ credentials: 'same-origin' }, options || {}));
  }

  function buildWsUrl(path, query) {
    const b = bridge();
    if (b && typeof b.buildWsUrl === 'function') return b.buildWsUrl(path, query);
    const proto = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
    const url = new URL(proto + '//' + window.location.host + path);
    if (query) {
      Object.keys(query).forEach((k) => {
        if (query[k] !== undefined && query[k] !== null && query[k] !== '') {
          url.searchParams.set(k, String(query[k]));
        }
      });
    }
    return url.toString();
  }

  function getSessionToken() {
    const b = bridge();
    if (b && typeof b.getSessionToken === 'function' && b.getSessionToken()) return b.getSessionToken();
    const cfg = window.__CODEDROID_CONFIG__ || {};
    return cfg.token || new URLSearchParams(window.location.search).get('token') || '';
  }

  function getWorkspace() {
    const b = bridge();
    if (b && typeof b.getWorkspace === 'function' && b.getWorkspace()) return b.getWorkspace();
    const cfg = window.__CODEDROID_CONFIG__ || {};
    return cfg.workspace || '';
  }

  function setWorkspace(nextPath) {
    if (!nextPath || !String(nextPath).trim()) return;
    const clean = String(nextPath).trim();
    const b = bridge();
    if (b && typeof b.setWorkspace === 'function') b.setWorkspace(clean);
    if (window.__CODEDROID_CONFIG__) window.__CODEDROID_CONFIG__.workspace = clean;
    state.filesCwd = clean;
    updateWorkspaceLabels();
    loadFilesDir(clean);
    scanRunTargets();
    refreshQuickHtmlFiles();
  }

  function isWideViewport() {
    return window.innerWidth >= 920;
  }

  function escapeHtml(value) {
    return String(value == null ? '' : value)
      .replace(/&/g, '&amp;')
      .replace(/</g, '&lt;')
      .replace(/>/g, '&gt;')
      .replace(/"/g, '&quot;')
      .replace(/'/g, '&#39;');
  }

  function safeHttpUrl(raw) {
    try {
      const parsed = new URL(String(raw || '').trim());
      return parsed.protocol === 'https:' || parsed.protocol === 'http:' ? parsed.href : null;
    } catch (_) {
      return null;
    }
  }

  function resolveAvatarSrc(rawUrl) {
    const raw = String(rawUrl || '').trim();
    if (!raw) return null;
    if (raw.startsWith('/api/auth/avatar')) {
      const token = getSessionToken();
      if (!token || raw.includes('token=')) return raw;
      return raw + (raw.includes('?') ? '&' : '?') + 'token=' + encodeURIComponent(token);
    }
    if (raw.startsWith('https://')) return raw;
    return null;
  }

  function openExternalUrl(rawUrl) {
    const safe = safeHttpUrl(rawUrl);
    if (!safe) return false;
    const b = bridge();
    if (b && typeof b.launchAuthUrl === 'function' && b.launchAuthUrl(safe)) return true;
    try {
      const opened = window.open(safe, '_blank', 'noopener,noreferrer');
      return Boolean(opened);
    } catch (_) {
      return false;
    }
  }

  function basename(p) {
    const clean = String(p || '').replace(/[\\/]+$/, '');
    const parts = clean.split(/[\\/]/);
    return parts[parts.length - 1] || clean || 'workspace';
  }

  function parentDir(p) {
    const clean = String(p || '').replace(/[\\/]+$/, '');
    if (!clean || clean === '/') return '/';
    const idx = clean.lastIndexOf('/');
    return idx <= 0 ? '/' : clean.slice(0, idx);
  }

  function formatBytes(bytes) {
    const n = Number(bytes || 0);
    if (!Number.isFinite(n) || n <= 0) return '';
    if (n < 1024) return n + ' B';
    if (n < 1024 * 1024) return (n / 1024).toFixed(1) + ' KB';
    return (n / (1024 * 1024)).toFixed(1) + ' MB';
  }

  function stripAnsiLite(str) {
    return String(str || '')
      .replace(/\x1b\[[0-9;?]*[ -/]*[@-~]/g, '')
      .replace(/\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)/g, '');
  }

  function shellSingleQuote(str) {
    return "'" + String(str || '').replace(/'/g, "'\\''") + "'";
  }

  function cleanCliErrorText(raw) {
    const text = String(raw || '').trim();
    if (!text) return '';
    const lines = text.split(/\r?\n/);
    const kept = [];
    let strippedNoise = false;
    for (let i = 0; i < lines.length; i++) {
      let line = lines[i].trim();
      if (!line) continue;
      if (line.includes('logging before google.Init:') || line.includes('server_zerog.go:')) {
        strippedNoise = true;
        const errIdx = line.indexOf('Error:');
        if (errIdx >= 0) line = line.slice(errIdx);
        else continue;
      } else if (/^Initialized Android local timezone/i.test(line)) {
        strippedNoise = true;
        continue;
      } else if (/^[IW]\d{4}\s+\d{2}:\d{2}:\d{2}\.\d+.*\.go:\d+\]/.test(line) && !/Error:|FATAL|panic:/i.test(line)) {
        strippedNoise = true;
        continue;
      }
      line = line.replace(/^Internal auth error:\s*/i, '').replace(/^Error:\s*/i, '').trim();
      if (line) kept.push(line);
    }
    const joined = kept.join('\n').trim();
    if (!joined) return strippedNoise ? '' : text;
    return joined;
  }

  function formatResetTime(rawReset, compact) {
    const raw = String(rawReset || '').trim();
    if (!raw) return '';
    const isoMatch = raw.match(/\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(?::\d{2}(?:\.\d+)?)?(?:Z|[+-]\d{2}:?\d{2})/);
    if (isoMatch) {
      const target = new Date(isoMatch[0]);
      if (!Number.isNaN(target.getTime())) {
        const diffMs = target.getTime() - Date.now();
        const pad = (n) => String(n).padStart(2, '0');
        const months = ['Jan', 'Feb', 'Mar', 'Apr', 'Mei', 'Jun', 'Jul', 'Agu', 'Sep', 'Okt', 'Nov', 'Des'];
        const localTime = pad(target.getHours()) + ':' + pad(target.getMinutes());
        const localDate = target.getDate() + ' ' + months[target.getMonth()];
        if (diffMs <= 60000) {
          return compact ? ('sebentar lagi') : ('Reset sebentar lagi (' + localTime + ')');
        }
        const totalMins = Math.ceil(diffMs / 60000);
        const days = Math.floor(totalMins / 1440);
        const hours = Math.floor((totalMins % 1440) / 60);
        const mins = totalMins % 60;
        let rel = '';
        if (days > 0) rel = hours > 0 ? (days + 'd ' + hours + 'h') : (days + 'd');
        else if (hours > 0) rel = mins > 0 ? (hours + 'h ' + mins + 'm') : (hours + 'h');
        else rel = mins + 'm';
        if (compact) {
          return days > 0 ? (rel + ' · ' + localDate) : (rel + ' · ' + localTime);
        }
        return days > 0
          ? ('Resets in ' + rel + ' · ' + localDate + ', ' + localTime)
          : ('Resets in ' + rel + ' · ' + localTime);
      }
    }
    // Strip ugly mangled ISO fragments if any ever appear
    if (/^\d{1,2}T\s*\d{2}Z$/i.test(raw)) return '';
    return raw;
  }

  function extractVerifyUrlFromText(raw) {
    const m = String(raw || '').match(/https:\/\/[^\s"'<>)\]]+/);
    return m ? safeHttpUrl(m[0].replace(/[.,;]+$/, '')) : null;
  }

  function extractLocalhostMatches(text) {
    const hits = [];
    const seen = new Set();
    const str = String(text || '');
    LOCALHOST_URL_RE.lastIndex = 0;
    let m;
    while ((m = LOCALHOST_URL_RE.exec(str)) !== null) {
      const port = Number(m[1]);
      const cfg = window.__CODEDROID_CONFIG__ || {};
      if (!Number.isFinite(port) || port < 1024 || port > 65535 || port === Number(cfg.port)) continue;
      const subPath = m[2] || '/';
      const key = port + subPath;
      if (!seen.has(key)) {
        seen.add(key);
        hits.push({ port, path: subPath });
      }
    }
    return hits;
  }

  function notePortsFromText(text) {
    const hits = extractLocalhostMatches(text);
    let added = false;
    hits.forEach((h) => {
      if (!state.hintedPorts.has(h.port)) {
        state.hintedPorts.add(h.port);
        added = true;
      }
    });
    if (added) {
      scanLocalhostPorts();
    }
    return hits;
  }

  /* =========================================================================
   * Tier / Subscription Badge Resolution (Zero False "FREE" for Pro Users)
   * ========================================================================= */
  function parseTierBadge(rawTier) {
    const cleaned = String(rawTier || '').trim();
    if (!cleaned) return null;
    const lower = cleaned.toLowerCase();
    if (lower === 'free' || lower === 'free-tier' || lower === 'legacy-tier') {
      return { short: 'FREE', full: 'Free Plan', cls: 'is-free', paid: false };
    }
    if (lower === 'none' || lower === 'google account') return null;
    if (lower.includes('ultra') || lower.includes('ge-ultra')) {
      return { short: 'ULTRA', full: 'Google AI Ultra', cls: 'is-ultra', paid: true };
    }
    if (lower.includes('enterprise')) {
      return { short: 'ENTERPRISE', full: 'Enterprise', cls: 'is-ultra', paid: true };
    }
    if (lower.includes('team') || lower.includes('business')) {
      return { short: 'TEAM', full: 'Team Plan', cls: 'is-pro', paid: true };
    }
    if (lower.includes('pro') || lower.includes('standard') || lower.includes('g1-pro') || lower.includes('one ai')) {
      return { short: 'PRO', full: 'Google AI Pro', cls: 'is-pro', paid: true };
    }
    return { short: cleaned.toUpperCase(), full: cleaned, cls: 'is-pro', paid: true };
  }

  function hasProModelEntitlement(report) {
    if (Array.isArray(state.models) && state.models.some((m) => {
      const id = String((m && m.id) || '').toLowerCase();
      return id.includes('carbon') || id.includes('neon') || id.includes('orchestrator') || id.includes('opus');
    })) {
      return true;
    }
    if (report && Array.isArray(report.groups)) {
      return report.groups.some((g) => {
        const hay = (String(g.title || '') + ' ' + String(g.models_subtitle || '')).toLowerCase();
        return hay.includes('carbon') || hay.includes('neon') || hay.includes('orchestrator') || hay.includes('claude');
      });
    }
    return false;
  }

  function resolveEffectiveTier(report) {
    const explicit = parseTierBadge(report && report.plan) || parseTierBadge(state.auth && state.auth.subscription_tier);
    if (explicit && explicit.paid) return explicit;
    if (explicit && !explicit.paid) {
      // Only trust "Free" if user doesn't clearly have Pro-gated models active
      if (!hasProModelEntitlement(report)) return explicit;
      return { short: 'PRO', full: 'Google AI Pro', cls: 'is-pro', paid: true };
    }
    if (hasProModelEntitlement(report)) {
      return { short: 'PRO', full: 'Google AI Pro', cls: 'is-pro', paid: true };
    }
    return { short: 'ACTIVE', full: 'Active Plan', cls: 'is-pro', paid: true };
  }

  /* =========================================================================
   * Models & Effort Helpers
   * ========================================================================= */
  function cleanModelLabel(raw) {
    return String(raw || '').replace(/\s*\((Extra High|XHigh|Extra|High|Medium|Low|Max)\)\s*$/i, '').trim();
  }

  function getModelObject(modelId) {
    return state.models.find((m) => m.id === modelId) || null;
  }

  function getSupportedEfforts(modelId) {
    const obj = getModelObject(modelId);
    if (obj && Array.isArray(obj.supported_efforts)) return obj.supported_efforts;
    const lower = String(modelId || '').toLowerCase();
    if (!lower || lower === 'auto' || lower.includes('orchestrat')) return [];
    if (lower.startsWith('gemini-4-neon') || lower.startsWith('gemini-4-hydrogen')) {
      return ['low', 'medium', 'high', 'xhigh'];
    }
    return ['low', 'medium', 'high'];
  }

  function effectiveEffortForModel(modelId, requested) {
    const supported = getSupportedEfforts(modelId);
    if (supported.length === 0) return null;
    if (supported.includes(requested)) return requested;
    if ((requested === 'xhigh' || requested === 'max') && supported.includes('high')) return 'high';
    return supported[supported.length - 1];
  }

  function effortDisplayLabel(id) {
    const hit = EFFORT_OPTIONS.find((e) => e.id === id);
    return hit ? hit.label : 'High';
  }

  function modelDisplayLabel(modelId) {
    const hit = getModelObject(modelId);
    return cleanModelLabel(hit ? (hit.label || hit.id) : modelId) || modelId;
  }

  function greetingFirstName() {
    const a = state.auth || {};
    if (a.display_name && a.display_name.trim()) return a.display_name.trim().split(/\s+/)[0];
    if (a.email && a.email.includes('@')) {
      const local = a.email.split('@')[0].replace(/[._-]+/g, ' ').trim();
      if (local) {
        const first = local.split(/\s+/)[0];
        return first.charAt(0).toUpperCase() + first.slice(1);
      }
    }
    return null;
  }

  /* =========================================================================
   * Markdown & Diff Utilities
   * ========================================================================= */
  function renderInlineCodeToken(rawCode) {
    const unescaped = rawCode.replace(/&amp;/g, '&').replace(/&lt;/g, '<').replace(/&gt;/g, '>');
    const isDir = /^[A-Za-z0-9_.\-/]+\/$/.test(unescaped) && unescaped.length <= 42;
    const isFile = !isDir && /^[A-Za-z0-9_.\-/]+\.[A-Za-z0-9]{1,8}$/.test(unescaped) && unescaped.length <= 48;
    if (isDir) {
      return '<span class="agy-file-pill"><span class="agy-file-pill-ico is-dir">&#x1F4C1;</span>' + rawCode + '</span>';
    }
    if (isFile) {
      const ext = unescaped.split('.').pop().toLowerCase();
      let ico = '&lt;/&gt;';
      let cls = 'is-code';
      if (['sh', 'bash', 'zsh'].includes(ext)) { ico = '&gt;_'; cls = 'is-sh'; }
      else if (['sql', 'db', 'sqlite'].includes(ext)) { ico = '&#x25A4;'; cls = 'is-db'; }
      else if (['json', 'toml', 'yaml', 'yml', 'env'].includes(ext)) { ico = '&#x25B2;'; cls = 'is-json'; }
      return '<span class="agy-file-pill"><span class="agy-file-pill-ico ' + cls + '">' + ico + '</span>' + rawCode + '</span>';
    }
    return '<code>' + rawCode + '</code>';
  }

  function renderInlineMarkdown(text) {
    let out = escapeHtml(text);
    const codeTokens = [];
    out = out.replace(/`([^`\n]+)`/g, (_, code) => {
      const idx = codeTokens.length;
      codeTokens.push(renderInlineCodeToken(code));
      return '\u0000CODE' + idx + '\u0000';
    });
    out = out.replace(/\[([^\]]+)\]\(([^)\s]+)\)/g, (_, label, rawUrl) => {
      const safe = safeHttpUrl(rawUrl.replace(/&amp;/g, '&'));
      if (!safe) return label;
      return '<a href="' + escapeHtml(safe) + '" target="_blank" rel="noopener noreferrer">' + label + '</a>';
    });
    out = out.replace(/\*\*([^*]+)\*\*/g, '<strong>$1</strong>');
    out = out.replace(/(^|[^*])\*([^*\n]+)\*/g, '$1<em>$2</em>');
    out = out.replace(/\u0000CODE(\d+)\u0000/g, (_, idx) => codeTokens[Number(idx)] || '');
    return out;
  }

  function renderMarkdownBlocks(chunk) {
    const lines = chunk.split('\n');
    const html = [];
    let listType = null;
    let paragraph = [];

    function flushParagraph() {
      if (paragraph.length > 0) {
        html.push('<p>' + paragraph.map(renderInlineMarkdown).join('<br>') + '</p>');
        paragraph = [];
      }
    }
    function closeList() {
      if (listType) {
        html.push('</' + listType + '>');
        listType = null;
      }
    }

    for (let i = 0; i < lines.length; i++) {
      const line = lines[i];
      if (!line.trim()) {
        flushParagraph();
        closeList();
        continue;
      }
      const heading = line.match(/^(#{1,4})\s+(.+)$/);
      if (heading) {
        flushParagraph();
        closeList();
        const lvl = heading[1].length;
        html.push('<h' + lvl + '>' + renderInlineMarkdown(heading[2]) + '</h' + lvl + '>');
        continue;
      }
      const quote = line.match(/^>\s?(.*)$/);
      if (quote) {
        flushParagraph();
        closeList();
        html.push('<blockquote>' + renderInlineMarkdown(quote[1]) + '</blockquote>');
        continue;
      }
      const ul = line.match(/^\s*[-*+]\s+(.+)$/);
      if (ul) {
        flushParagraph();
        if (listType !== 'ul') {
          closeList();
          listType = 'ul';
          html.push('<ul>');
        }
        html.push('<li>' + renderInlineMarkdown(ul[1]) + '</li>');
        continue;
      }
      const ol = line.match(/^\s*\d+\.\s+(.+)$/);
      if (ol) {
        flushParagraph();
        if (listType !== 'ol') {
          closeList();
          listType = 'ol';
          html.push('<ol>');
        }
        html.push('<li>' + renderInlineMarkdown(ol[1]) + '</li>');
        continue;
      }
      closeList();
      paragraph.push(line);
    }
    flushParagraph();
    closeList();
    return html.join('');
  }

  function renderMarkdown(source) {
    const text = String(source || '').replace(/\r\n/g, '\n');
    if (!text.trim()) return '';
    const segments = [];
    const fenceRe = /```([a-zA-Z0-9_+-]*)\n([\s\S]*?)```/g;
    let lastIndex = 0;
    let m;
    while ((m = fenceRe.exec(text)) !== null) {
      if (m.index > lastIndex) segments.push({ type: 'text', value: text.slice(lastIndex, m.index) });
      segments.push({ type: 'code', lang: m[1] || 'text', value: m[2] });
      lastIndex = fenceRe.lastIndex;
    }
    if (lastIndex < text.length) {
      const tail = text.slice(lastIndex);
      const open = tail.match(/```([a-zA-Z0-9_+-]*)\n([\s\S]*)$/);
      if (open) {
        if (open.index > 0) segments.push({ type: 'text', value: tail.slice(0, open.index) });
        segments.push({ type: 'code', lang: open[1] || 'text', value: open[2] });
      } else {
        segments.push({ type: 'text', value: tail });
      }
    }
    return segments.map((seg) => {
      if (seg.type !== 'code') return renderMarkdownBlocks(seg.value);
      const runnableShell = /^(bash|sh|shell|zsh)$/i.test(seg.lang);
      return (
        '<div class="agy-code-block">' +
          '<div class="agy-code-head">' +
            '<span>' + escapeHtml(seg.lang) + '</span>' +
            '<div class="agy-code-actions">' +
              (runnableShell ? '<button type="button" class="agy-code-btn" data-run-code="1">Run</button>' : '') +
              '<button type="button" class="agy-code-btn" data-copy-code="1">Copy</button>' +
            '</div>' +
          '</div>' +
          '<pre><code>' + escapeHtml(seg.value) + '</code></pre>' +
        '</div>'
      );
    }).join('');
  }

  function computeLineDiff(originalText, modifiedText) {
    const a = originalText === '' ? [] : originalText.replace(/\r\n/g, '\n').split('\n');
    const b = modifiedText === '' ? [] : modifiedText.replace(/\r\n/g, '\n').split('\n');
    if (a.length + b.length > MAX_DIFF_LINES) {
      return { truncated: true, rows: [], oldCount: a.length, newCount: b.length };
    }
    const n = a.length;
    const m = b.length;
    const stride = m + 1;
    const dp = new Int32Array((n + 1) * stride);
    for (let i = n - 1; i >= 0; i--) {
      for (let j = m - 1; j >= 0; j--) {
        if (a[i] === b[j]) dp[i * stride + j] = dp[(i + 1) * stride + (j + 1)] + 1;
        else dp[i * stride + j] = Math.max(dp[(i + 1) * stride + j], dp[i * stride + (j + 1)]);
      }
    }
    const rows = [];
    let i = 0;
    let j = 0;
    while (i < n || j < m) {
      if (i < n && j < m && a[i] === b[j]) {
        rows.push({ kind: 'eq', oldLine: i + 1, newLine: j + 1, oldText: a[i], newText: b[j] });
        i++; j++;
      } else if (j < m && (i === n || dp[i * stride + (j + 1)] >= dp[(i + 1) * stride + j])) {
        rows.push({ kind: 'add', oldLine: null, newLine: j + 1, oldText: '', newText: b[j] });
        j++;
      } else {
        rows.push({ kind: 'del', oldLine: i + 1, newLine: null, oldText: a[i], newText: '' });
        i++;
      }
    }
    return { truncated: false, rows, oldCount: n, newCount: m };
  }

  function gitBadgeFor(status) {
    const s = String(status || 'modified').toLowerCase();
    if (s === 'added' || s === 'created') return { letter: 'A', cls: 'is-added' };
    if (s === 'deleted' || s === 'removed') return { letter: 'D', cls: 'is-deleted' };
    if (s === 'renamed') return { letter: 'R', cls: '' };
    return { letter: 'M', cls: '' };
  }

  /* =========================================================================
   * DOM Bindings & Toast
   * ========================================================================= */
  function bindElements() {
    const id = (k) => document.getElementById(k);
    els.scrim = id('agy-scrim');
    els.sidebar = id('agy-sidebar');
    els.brandMark = id('agy-brand-mark');
    els.sbClose = id('agy-sb-close');
    els.sbSearchToggle = id('agy-sb-search-toggle');
    els.sbSearchBox = id('agy-sb-search-box');
    els.sbNew = id('agy-sb-new');
    els.btnClone = id('agy-btn-clone');
    els.btnSwitchWs = id('agy-btn-switch-ws');
    els.btnStorage = id('agy-btn-storage');
    els.sbPortDot = id('agy-sb-port-dot');
    els.sbFilesCount = id('agy-sb-files-count');
    els.sbSearch = id('agy-sb-search');
    els.sbThreads = id('agy-sb-threads');
    els.sbUpdateBtn = id('agy-sb-update-btn');
    els.sbUpdateText = id('agy-sb-update-text');
    els.sbUpdateVer = id('agy-sb-update-ver');
    els.sbUpdateDot = id('agy-sb-update-dot');
    els.sbSettings = id('agy-sb-settings');

    els.btnSidebar = id('agy-btn-sidebar');
    els.btnThreadMenu = id('agy-btn-thread-menu');
    els.threadTitle = id('agy-thread-title');
    els.topbarWs = id('agy-topbar-ws');
    els.bcSep = id('agy-bc-sep');
    els.topUpdatePill = id('agy-top-update-pill');
    els.topUpdateText = id('agy-top-update-text');
    els.livePortPill = id('agy-live-port-pill');
    els.livePortText = id('agy-live-port-text');
    els.btnTerminalTop = id('agy-btn-terminal-top');
    els.btnAux = id('agy-btn-aux');
    els.auxBadge = id('agy-aux-badge');
    els.btnAccount = id('agy-btn-account');
    els.avatar = id('agy-avatar');
    els.avatarImg = id('agy-avatar-img');
    els.avatarLetter = id('agy-avatar-letter');
    els.statusDot = id('agy-status-dot');
    els.topPopover = id('agy-top-popover');

    els.toast = id('agy-toast');
    els.toastText = id('agy-toast-text');
    els.toastClose = id('agy-toast-close');

    els.lockScreen = id('agy-lock-screen');
    els.lockLogo = id('agy-lock-logo');
    els.lockError = id('agy-lock-error');
    els.btnLogin = id('agy-btn-login');
    els.btnLoginText = id('agy-btn-login-text');
    els.btnCheckAuth = id('agy-btn-check-auth');
    els.btnCopyAuth = id('agy-btn-copy-auth');

    els.canvas = id('agy-canvas');
    els.stream = id('agy-stream');
    els.bottomDock = id('agy-bottom-dock');
    els.snowCanvas = id('agy-snow-canvas');
    els.btnHideSnow = id('agy-btn-hide-snow');
    els.composerBox = id('agy-composer-box');
    els.reviewBar = id('agy-review-bar');
    els.popoverHost = id('agy-popover-host');
    els.popover = id('agy-popover');
    els.subpopover = id('agy-subpopover');
    els.chips = id('agy-chips');
    els.prompt = id('agy-prompt');
    els.btnAttach = id('agy-btn-attach');
    els.btnMode = id('agy-btn-mode');
    els.modeLabel = id('agy-mode-label');
    els.btnModel = id('agy-btn-model');
    els.modelIco = id('agy-model-ico');
    els.modelLabel = id('agy-model-label');
    els.effortLabel = id('agy-effort-label');
    els.btnSend = id('agy-btn-send');

    els.aux = id('agy-aux');
    els.auxClose = id('agy-aux-close');
    els.tabPortDot = id('agy-tab-port-dot');
    els.tabFilesCount = id('agy-tab-files-count');
    els.panePreview = id('agy-pane-preview');
    els.paneFiles = id('agy-pane-files');
    els.paneTerminal = id('agy-pane-terminal');
    els.paneRun = id('agy-pane-run');
    els.termuxMount = id('agy-termux-mount');

    els.prevPortsList = id('agy-prev-ports-list');
    els.prevScanBtn = id('agy-prev-scan-btn');
    els.prevUrlForm = id('agy-prev-url-form');
    els.prevReload = id('agy-prev-reload');
    els.prevUrlInput = id('agy-prev-url-input');
    els.prevModeDirect = id('agy-prev-mode-direct');
    els.prevModeProxy = id('agy-prev-mode-proxy');
    els.prevViewportBtn = id('agy-prev-viewport-btn');
    els.prevConsoleBtn = id('agy-prev-console-btn');
    els.prevErrCount = id('agy-prev-err-count');
    els.prevExternal = id('agy-prev-external');
    els.prevEmpty = id('agy-prev-empty');
    els.prevQuickFiles = id('agy-prev-quick-files');
    els.prevIframe = id('agy-prev-iframe');
    els.prevConsole = id('agy-prev-console');
    els.prevConsoleBody = id('agy-prev-console-body');
    els.prevFixBtn = id('agy-prev-fix-btn');
    els.prevConsoleClear = id('agy-prev-console-clear');

    els.filesTabTree = id('agy-files-tab-tree');
    els.filesTabChanges = id('agy-files-tab-changes');
    els.filesNewBtn = id('agy-files-new-btn');
    els.filesRefreshBtn = id('agy-files-refresh-btn');
    els.filesTreeView = id('agy-files-tree-view');
    els.filesEditorView = id('agy-files-editor-view');
    els.filesChangesView = id('agy-files-changes-view');
    els.filesUp = id('agy-files-up');
    els.filesCwd = id('agy-files-cwd');
    els.fileList = id('agy-file-list');
    els.changesList = id('agy-changes-list');
    els.editorBack = id('agy-editor-back');
    els.editorFilename = id('agy-editor-filename');
    els.editorAttach = id('agy-editor-attach');
    els.editorSave = id('agy-editor-save');
    els.editorTextarea = id('agy-editor-textarea');

    els.runTarget = id('agy-run-target');
    els.runRescan = id('agy-run-rescan');
    els.runCustomRow = id('agy-run-custom-row');
    els.runCustomCmd = id('agy-run-custom-cmd');
    els.runStart = id('agy-run-start');
    els.runDebug = id('agy-run-debug');
    els.runStop = id('agy-run-stop');
    els.runStatus = id('agy-run-status');
    els.runClear = id('agy-run-clear');
    els.runStepBar = id('agy-run-stepbar');
    els.runConsole = id('agy-run-console');
    els.runStdinForm = id('agy-run-stdin-form');
    els.runStdin = id('agy-run-stdin');
    els.runFixBar = id('agy-run-fix-bar');
    els.runFixBtn = id('agy-run-fix-btn');

    els.modalRoot = id('agy-modal-root');

    els.brandMark.innerHTML = renderSingularityLogoSvg('brand');
    els.lockLogo.innerHTML = renderSingularityLogoSvg('lock');
  }

  /* =========================================================================
   * 1:1 Antigravity PC Composer Snow Effect (30fps GPU-Light Canvas)
   * ========================================================================= */
  function setSnowHidden(hidden) {
    state.snowHidden = Boolean(hidden);
    try {
      if (state.snowHidden) window.localStorage.setItem('singularity_hide_snow', '1');
      else window.localStorage.removeItem('singularity_hide_snow');
    } catch (_) {}
    if (els.bottomDock) els.bottomDock.classList.toggle('no-snow', state.snowHidden);
    if (els.composerBox) els.composerBox.classList.toggle('has-snow', !state.snowHidden);
    if (state.snowHidden && state.snowRafId) {
      cancelAnimationFrame(state.snowRafId);
      state.snowRafId = null;
    } else if (!state.snowHidden) {
      startSnowLoop();
    }
  }

  function startSnowLoop() {
    if (state.snowHidden || state.snowRafId || !els.snowCanvas) return;
    const canvas = els.snowCanvas;
    const ctx = canvas.getContext('2d');
    if (!ctx) return;

    const ensureParticles = (w, h) => {
      const target = w < 520 ? 24 : 36;
      while (state.snowParticles.length < target) {
        state.snowParticles.push({
          x: Math.random() * w,
          y: Math.random() * h,
          r: 0.7 + Math.random() * 1.35,
          vy: 14 + Math.random() * 20,
          vx: (Math.random() - 0.5) * 10,
          phase: Math.random() * Math.PI * 2,
          alpha: 0.28 + Math.random() * 0.58
        });
      }
    };

    let lastTs = 0;
    const tick = (ts) => {
      state.snowRafId = null;
      if (state.snowHidden || document.visibilityState !== 'visible') return;
      if (lastTs && ts - lastTs < 33) {
        state.snowRafId = requestAnimationFrame(tick);
        return;
      }
      const dt = lastTs ? Math.min(0.08, (ts - lastTs) / 1000) : 0.033;
      lastTs = ts;

      const w = canvas.clientWidth || 360;
      const h = canvas.clientHeight || 210;
      const dpr = Math.min(1.5, window.devicePixelRatio || 1);
      if (canvas.width !== Math.floor(w * dpr) || canvas.height !== Math.floor(h * dpr)) {
        canvas.width = Math.floor(w * dpr);
        canvas.height = Math.floor(h * dpr);
      }
      ensureParticles(w, h);

      ctx.save();
      ctx.scale(dpr, dpr);
      ctx.clearRect(0, 0, w, h);

      const boxRect = els.composerBox ? els.composerBox.getBoundingClientRect() : null;
      const canvasRect = canvas.getBoundingClientRect();
      const landY = boxRect ? Math.max(40, boxRect.top - canvasRect.top + 8) : (h - 72);

      for (let i = 0; i < state.snowParticles.length; i++) {
        const p = state.snowParticles[i];
        p.phase += dt * 1.4;
        p.y += p.vy * dt;
        p.x += (p.vx + Math.sin(p.phase) * 7) * dt;
        if (p.y > landY + 18) {
          p.y = -4;
          p.x = Math.random() * w;
        }
        if (p.x < -6) p.x = w + 4;
        if (p.x > w + 6) p.x = -4;

        let fade = 1;
        if (p.y < 28) fade = Math.max(0, p.y / 28);
        else if (p.y > landY) fade = Math.max(0, 1 - (p.y - landY) / 18);

        ctx.globalAlpha = p.alpha * fade;
        ctx.fillStyle = '#ffffff';
        ctx.beginPath();
        ctx.arc(p.x, p.y, p.r, 0, Math.PI * 2);
        ctx.fill();
      }
      ctx.restore();
      state.snowRafId = requestAnimationFrame(tick);
    };

    state.snowRafId = requestAnimationFrame(tick);
  }

  function showToast(message, isError) {
    clearTimeout(state.toastTimer);
    els.toastText.textContent = String(message || '');
    els.toast.classList.toggle('is-error', Boolean(isError));
    els.toast.classList.remove('is-hidden');
    state.toastTimer = window.setTimeout(() => els.toast.classList.add('is-hidden'), isError ? 5200 : 3000);
  }

  function hideToast() {
    clearTimeout(state.toastTimer);
    els.toast.classList.add('is-hidden');
  }

  /* =========================================================================
   * Drawer & Surface Navigation
   * ========================================================================= */
  function syncScrim() {
    const show = !isWideViewport() && (state.sidebarOpen || state.auxOpen);
    els.scrim.classList.toggle('is-open', show);
  }

  function setSidebarOpen(next) {
    if (isWideViewport()) {
      state.sidebarCollapsedDesktop = !next;
      els.sidebar.classList.toggle('is-collapsed', state.sidebarCollapsedDesktop);
      return;
    }
    state.sidebarOpen = Boolean(next);
    if (state.sidebarOpen) {
      state.auxOpen = false;
      els.aux.classList.remove('is-open');
    }
    els.sidebar.classList.toggle('is-open', state.sidebarOpen);
    syncScrim();
  }

  function setAuxOpen(next, tab) {
    if (tab) switchAuxTab(tab);
    state.auxOpen = Boolean(next);
    if (state.auxOpen && !isWideViewport()) {
      state.sidebarOpen = false;
      els.sidebar.classList.remove('is-open');
    }
    els.aux.classList.toggle('is-open', state.auxOpen);
    syncScrim();
    if (state.auxOpen) {
      if (state.auxTab === 'preview') {
        scanLocalhostPorts();
        refreshQuickHtmlFiles();
      } else if (state.auxTab === 'files') {
        loadFilesDir(state.filesCwd || getWorkspace() || '/');
        renderChangesList();
      } else if (state.auxTab === 'terminal') {
        ensureInteractiveTerminal();
      } else if (state.auxTab === 'run') {
        scanRunTargets();
      }
    }
  }

  function switchAuxTab(tab) {
    const valid = ['preview', 'files', 'terminal', 'run'].includes(tab) ? tab : 'preview';
    state.auxTab = valid;
    document.querySelectorAll('[data-aux-tab]').forEach((btn) => {
      btn.classList.toggle('is-active', btn.getAttribute('data-aux-tab') === valid);
    });
    els.panePreview.classList.toggle('is-hidden', valid !== 'preview');
    els.paneFiles.classList.toggle('is-hidden', valid !== 'files');
    els.paneTerminal.classList.toggle('is-hidden', valid !== 'terminal');
    els.paneRun.classList.toggle('is-hidden', valid !== 'run');

    if (state.auxOpen) {
      if (valid === 'preview') {
        scanLocalhostPorts();
        refreshQuickHtmlFiles();
      } else if (valid === 'files') {
        loadFilesDir(state.filesCwd || getWorkspace() || '/');
        renderChangesList();
      } else if (valid === 'terminal') {
        ensureInteractiveTerminal();
      } else if (valid === 'run') {
        scanRunTargets();
      }
    }
  }

  function updateWorkspaceLabels() {
    const ws = getWorkspace() || '/workspace';
    const name = basename(ws);
    if (els.topbarWs) els.topbarWs.textContent = name;
    if (window.AndroidHost && typeof window.AndroidHost.hasAllFilesAccess === 'function') {
      try {
        const has = window.AndroidHost.hasAllFilesAccess();
        if (els.btnStorage) els.btnStorage.classList.toggle('is-hidden', Boolean(has));
      } catch (_) {}
    }
    renderSidebarThreads();
  }

  /* =========================================================================
   * Threads / Conversations Persistence
   * ========================================================================= */
  function loadSavedThreads() {
    try {
      const raw = localStorage.getItem(THREADS_KEY);
      const parsed = raw ? JSON.parse(raw) : [];
      state.threads = Array.isArray(parsed) ? parsed.slice(0, MAX_THREADS) : [];
    } catch (_) {
      state.threads = [];
    }
  }

  function persistCurrentThread() {
    if (state.turns.length === 0) return;
    const firstPrompt = state.turns[0].prompt || 'Conversation';
    const title = firstPrompt.replace(/\s+/g, ' ').trim().slice(0, 48) || 'Conversation';
    if (!state.currentThreadId) state.currentThreadId = 'thr-' + Date.now();
    const snapshot = {
      id: state.currentThreadId,
      conversationId: state.currentConversationId || null,
      workspace: getWorkspace() || '',
      title,
      updatedAt: Date.now(),
      turns: state.turns.map((t) => ({
        runId: t.runId,
        prompt: t.prompt,
        model: t.model,
        effort: t.effort,
        attachmentLabels: t.attachmentLabels,
        status: t.status === 'running' ? 'completed' : t.status,
        createdAt: t.createdAt || Date.now(),
        output: t.output,
        stderr: t.stderr,
        thinking: t.thinking,
        steps: Array.isArray(t.steps) ? t.steps : [],
        tools: (t.tools || []).map((tl) => Object.assign({}, tl, { done: true })),
        files: t.files,
        errors: t.errors,
        usage: t.usage || null,
        feedback: t.feedback || null,
        exitCode: t.exitCode,
        durationMs: t.durationMs
      }))
    };
    state.threads = [snapshot].concat(state.threads.filter((th) => th.id !== snapshot.id)).slice(0, MAX_THREADS);
    try {
      localStorage.setItem(THREADS_KEY, JSON.stringify(state.threads));
    } catch (_) {}
    updateThreadTitle();
    renderSidebarThreads();
  }

  function formatRelativeAge(ts) {
    if (!ts) return '';
    const secs = Math.max(0, Math.floor((Date.now() - Number(ts)) / 1000));
    if (secs < 60) return 'now';
    const mins = Math.floor(secs / 60);
    if (mins < 60) return mins + 'm';
    const hrs = Math.floor(mins / 60);
    if (hrs < 24) return hrs + 'h';
    return Math.floor(hrs / 24) + 'd';
  }

  function updateThreadTitle() {
    const hasTurns = state.turns.length > 0;
    if (hasTurns) {
      const first = (state.turns[0].prompt || '').replace(/\s+/g, ' ').trim();
      els.threadTitle.textContent = first ? first.slice(0, 40) + (first.length > 40 ? '…' : '') : 'Conversation';
    } else {
      els.threadTitle.textContent = '';
    }
    if (els.bcSep) els.bcSep.classList.toggle('is-hidden', !hasTurns);
    if (els.threadTitle) els.threadTitle.classList.toggle('is-hidden', !hasTurns);
  }

  function renderSidebarThreads() {
    const q = (state.threadFilter || '').trim().toLowerCase();
    const curWs = getWorkspace() || '/workspace';
    const curWsName = basename(curWs);

    // Combine saved threads + live unsaved running thread so active spinner shows in sidebar 1:1
    const all = state.threads.slice();
    if (state.turns.length > 0 && !all.some((t) => t.id === state.currentThreadId)) {
      const firstPrompt = (state.turns[0].prompt || 'Conversation').replace(/\s+/g, ' ').trim().slice(0, 48);
      all.unshift({
        id: state.currentThreadId || '__live__',
        workspace: curWs,
        title: firstPrompt || 'Conversation',
        updatedAt: Date.now(),
        turns: state.turns
      });
    }

    const filtered = all.filter((th) => !q || (th.title || '').toLowerCase().includes(q) || basename(th.workspace || curWs).toLowerCase().includes(q));
    const groups = new Map();
    groups.set(curWsName, { name: curWsName, path: curWs, items: [] });

    filtered.forEach((th) => {
      const p = th.workspace || curWs;
      const name = basename(p);
      if (!groups.has(name)) groups.set(name, { name, path: p, items: [] });
      groups.get(name).items.push(th);
    });

    const htmlParts = [];
    groups.forEach((grp) => {
      if (q && grp.items.length === 0) return;
      htmlParts.push(
        '<div class="agy-proj-group">' +
          '<button type="button" class="agy-proj-head" data-switch-proj="' + escapeHtml(grp.path) + '">' +
            FOLDER_SVG +
            '<span class="agy-proj-name">' + escapeHtml(grp.name) + '</span>' +
          '</button>' +
          grp.items.map((th) => {
            const isCurrent = th.id === state.currentThreadId || (th.id === '__live__' && state.turns.length > 0);
            const isRunning = isCurrent && Boolean(state.activeRunId);
            const rightBadge = isRunning
              ? DOT_MATRIX_HTML
              : '<span class="agy-thread-age">' + escapeHtml(formatRelativeAge(th.updatedAt)) + '</span>';
            return (
              '<div class="agy-thread-item' + (isCurrent ? ' is-active' : '') + '" data-open-thread="' + escapeHtml(th.id) + '" role="button" tabindex="0">' +
                '<span class="agy-thread-item-title">' + escapeHtml(th.title) + '</span>' +
                '<span class="agy-thread-meta-right">' +
                  rightBadge +
                  (th.id !== '__live__' ? '<button type="button" class="agy-thread-del" data-del-thread="' + escapeHtml(th.id) + '" title="Delete">&times;</button>' : '') +
                '</span>' +
              '</div>'
            );
          }).join('') +
        '</div>'
      );
    });
    els.sbThreads.innerHTML = htmlParts.join('');
  }

  function startNewConversation() {
    if (state.activeRunId) {
      showToast('Hentikan run aktif terlebih dahulu.', true);
      return;
    }
    persistCurrentThread();
    state.currentThreadId = null;
    state.currentConversationId = null;
    state.turns = [];
    state.pendingReviewFiles = [];
    state.attachments = [];
    state.terminalOutput = null;
    closeAccountMenu();
    closePopover();
    if (!isWideViewport()) setSidebarOpen(false);
    renderChips();
    renderReviewBar();
    updateThreadTitle();
    renderSidebarThreads();
    renderStream(false);
    if (state.auth.authenticated) els.prompt.focus();
  }

  function openSavedThread(threadId) {
    if (state.activeRunId) {
      showToast('Hentikan run aktif sebelum berpindah percakapan.', true);
      return;
    }
    const found = state.threads.find((t) => t.id === threadId);
    if (!found) return;
    persistCurrentThread();
    state.currentThreadId = found.id;
    state.currentConversationId = found.conversationId || null;
    state.turns = Array.isArray(found.turns) ? found.turns.slice() : [];
    state.pendingReviewFiles = [];
    if (!isWideViewport()) setSidebarOpen(false);
    renderReviewBar();
    updateThreadTitle();
    renderSidebarThreads();
    renderStream(true);
  }

  function deleteSavedThread(threadId) {
    state.threads = state.threads.filter((t) => t.id !== threadId);
    try {
      localStorage.setItem(THREADS_KEY, JSON.stringify(state.threads));
    } catch (_) {}
    if (state.currentThreadId === threadId) {
      state.currentThreadId = null;
      state.currentConversationId = null;
      state.turns = [];
      updateThreadTitle();
      renderStream(false);
    }
    renderSidebarThreads();
  }

  /* =========================================================================
   * Authentication & Real Google Profile Photo + Mini Quota Bar
   * ========================================================================= */
  function renderAvatarLgHtml(auth) {
    const authed = Boolean(auth && auth.authenticated);
    const identity = (auth && (auth.display_name || auth.email)) || '';
    const letter = authed && identity ? identity.trim().charAt(0).toUpperCase() : 'G';
    const src = authed ? resolveAvatarSrc(auth && auth.avatar_url) : null;
    if (src) {
      return (
        '<span class="agy-avatar-lg">' +
          '<img src="' + escapeHtml(src) + '" alt="" referrerpolicy="no-referrer" onerror="this.style.display=\'none\';this.nextElementSibling.style.display=\'\'">' +
          '<span style="display:none">' + escapeHtml(letter) + '</span>' +
        '</span>'
      );
    }
    return '<span class="agy-avatar-lg">' + escapeHtml(letter) + '</span>';
  }

  function updateSidebarMiniQuota() {
    // Usage is displayed 1:1 inside Model Popover -> View Usage card
    if (state.activePopover === 'models' && state.activeSubPopover === 'usage') {
      renderUsageSubPopover();
    }
  }

  function updateAuthUi() {
    const auth = state.auth || {};
    const authed = Boolean(auth.authenticated);
    const qState = String((auth.quota_status && auth.quota_status.status) || 'unknown').toLowerCase();

    els.lockScreen.classList.toggle('is-hidden', authed);
    els.canvas.classList.toggle('is-hidden', !authed);

    const identity = auth.display_name || auth.email || '';
    els.avatarLetter.textContent = authed && identity ? identity.trim().charAt(0).toUpperCase() : 'G';
    els.avatar.classList.toggle('is-guest', !authed);

    const avatarSrc = authed ? resolveAvatarSrc(auth.avatar_url) : null;
    if (avatarSrc) {
      if (els.avatarImg.getAttribute('data-src') !== avatarSrc) {
        els.avatarImg.setAttribute('data-src', avatarSrc);
        els.avatarImg.onload = () => {
          els.avatarImg.style.display = 'block';
          els.avatarLetter.style.display = 'none';
        };
        els.avatarImg.onerror = () => {
          els.avatarImg.style.display = 'none';
          els.avatarLetter.style.display = '';
        };
        els.avatarImg.src = avatarSrc;
      }
    } else {
      els.avatarImg.removeAttribute('data-src');
      els.avatarImg.removeAttribute('src');
      els.avatarImg.style.display = 'none';
      els.avatarLetter.style.display = '';
    }

    els.statusDot.className = 'agy-avatar-dot';
    if (authed) {
      if (qState === 'exceeded') els.statusDot.classList.add('is-exceeded');
      else if (qState === 'warning') els.statusDot.classList.add('is-warning');
      else els.statusDot.classList.add('is-active');
    }

    if (!authed && auth.last_error) {
      els.lockError.textContent = cleanCliErrorText(auth.last_error);
      els.lockError.classList.remove('is-hidden');
    } else {
      els.lockError.classList.add('is-hidden');
    }

    els.btnLogin.disabled = state.authLoading;
    els.btnLoginText.textContent = state.authLoading
      ? 'Opening Google Sign-In…'
      : (state.loginPending ? 'Reopen Google Sign-In' : 'Continue with Google');
    els.btnCheckAuth.classList.toggle('is-hidden', !state.loginPending);
    if (els.btnCopyAuth) {
      els.btnCopyAuth.classList.toggle('is-hidden', !(state.loginPending && state.pendingAuthUrl));
    }

    updateSidebarMiniQuota();
    updateSendButton();
    if (authed && !state.snowHidden) startSnowLoop();
    if (state.turns.length === 0) renderStream(false);
  }

  const CACHE_AUTH_KEY = 'singularity_cached_auth_v1';
  const CACHE_USAGE_KEY = 'singularity_cached_usage_v1';

  function persistLocalAuthCache(status) {
    try {
      if (status && status.authenticated) {
        window.localStorage.setItem(CACHE_AUTH_KEY, JSON.stringify(status));
      } else {
        window.localStorage.removeItem(CACHE_AUTH_KEY);
      }
    } catch (_) {}
  }

  function persistLocalUsageCache(usage) {
    try {
      if (usage && typeof usage === 'object') {
        window.localStorage.setItem(CACHE_USAGE_KEY, JSON.stringify({ data: usage, savedAt: Date.now() }));
      } else {
        window.localStorage.removeItem(CACHE_USAGE_KEY);
      }
    } catch (_) {}
  }

  function hydrateInitialSessionFromBootstrap() {
    const cfg = window.__CODEDROID_CONFIG__ || {};
    let bootAuth = cfg.initialAuth && typeof cfg.initialAuth === 'object' ? cfg.initialAuth : null;
    if (!bootAuth) {
      try {
        const saved = window.localStorage.getItem(CACHE_AUTH_KEY);
        if (saved) {
          const parsed = JSON.parse(saved);
          if (parsed && parsed.authenticated) bootAuth = parsed;
        }
      } catch (_) {}
    }
    if (bootAuth && bootAuth.authenticated) {
      state.auth = bootAuth;
      state.syncedTierOnce = true;
      persistLocalAuthCache(bootAuth);
    }

    let bootUsage = cfg.initialUsage && typeof cfg.initialUsage === 'object' ? cfg.initialUsage : null;
    let bootUsageAgeMs = 0;
    if (!bootUsage) {
      try {
        const savedU = window.localStorage.getItem(CACHE_USAGE_KEY);
        if (savedU) {
          const parsed = JSON.parse(savedU);
          if (parsed && parsed.data) {
            bootUsage = parsed.data;
            bootUsageAgeMs = Date.now() - Number(parsed.savedAt || 0);
          }
        }
      } catch (_) {}
    } else if (bootUsage.fetched_at_epoch) {
      bootUsageAgeMs = Math.max(0, Date.now() - Number(bootUsage.fetched_at_epoch) * 1000);
    }
    if (bootUsage) {
      state.usageData = bootUsage;
      state.usageUpdatedAt = bootUsage.fetched_at_epoch
        ? new Date(Number(bootUsage.fetched_at_epoch) * 1000)
        : new Date();
      persistLocalUsageCache(bootUsage);
    }
    return { authed: Boolean(state.auth && state.auth.authenticated), usageStale: !bootUsage || bootUsageAgeMs > 5 * 60 * 1000 };
  }

  function applyAuthStatus(status) {
    if (!status || typeof status !== 'object') return;
    const wasAuthed = Boolean(state.auth.authenticated);
    const wasPending = Boolean(state.loginPending);
    state.auth = status;
    persistLocalAuthCache(status);
    if (status.authenticated) {
      stopAuthPolling();
      state.loginPending = false;
      state.pendingAuthUrl = null;
      state.pendingAuthExpiresAt = 0;
      if (wasPending) {
        const b = bridge();
        if (b && typeof b.onAuthCompleted === 'function') b.onAuthCompleted();
        state.syncedTierOnce = true;
        loadModels(false);
        prefetchUsageQuietly().then(() => refreshAuthStatus(false));
        showToast('Tersinkron dengan akun Google Anda.', false);
      } else if (!wasAuthed && !state.syncedTierOnce) {
        state.syncedTierOnce = true;
        loadModels(false);
        if (!state.usageData) {
          prefetchUsageQuietly().then(() => refreshAuthStatus(false));
        }
      }
    }
    updateAuthUi();
    if (state.accountMenuOpen) renderAccountMenu();
  }

  async function refreshAuthStatus(queryCli) {
    try {
      const resp = await apiFetch('/api/auth/status' + (queryCli ? '?refresh_cli=true' : ''), { method: 'GET' });
      if (!resp.ok) return;
      applyAuthStatus(await resp.json());
    } catch (_) {}
  }

  async function fetchUsageOnce(forceRefresh) {
    if (!forceRefresh && state.usageInFlight) {
      return state.usageInFlight;
    }
    const req = (async () => {
      const resp = await apiFetch('/api/agent/usage' + (forceRefresh ? '?refresh=true' : ''), { method: 'GET' });
      const data = await resp.json().catch(() => ({}));
      return { ok: resp.ok, status: resp.status, data };
    })();
    state.usageInFlight = req;
    try {
      return await req;
    } finally {
      if (state.usageInFlight === req) state.usageInFlight = null;
    }
  }

  async function prefetchUsageQuietly() {
    try {
      const res = await fetchUsageOnce(false);
      if (!res.ok) return;
      const data = res.data;
      if (data && typeof data === 'object') {
        state.usageData = data;
        state.usageUpdatedAt = new Date();
        persistLocalUsageCache(data);
        updateAuthUi();
      }
    } catch (_) {}
  }

  async function forceSyncAccount() {
    closeAccountMenu();
    try {
      const ep = state.auth.authenticated ? '/api/auth/refresh' : '/api/auth/status?refresh_cli=true';
      const method = state.auth.authenticated ? 'POST' : 'GET';
      const resp = await apiFetch(ep, { method });
      const data = await resp.json().catch(() => null);
      if (resp.ok && data) {
        applyAuthStatus(data);
        await fetchUsageOnce(true).then((r) => {
          if (r.ok && r.data && typeof r.data === 'object') {
            state.usageData = r.data;
            state.usageUpdatedAt = new Date();
          }
        });
        await refreshAuthStatus(false);
        await loadModels(true);
        showToast('Akun, paket & kuota disinkronkan.', false);
      } else {
        await refreshAuthStatus(false);
        if (data && data.message) showToast(data.message, true);
      }
    } catch (err) {
      showToast('Gagal sinkron akun: ' + err.message, true);
    }
  }

  function startAuthPolling(ttlSecs) {
    stopAuthPolling();
    const dur = Math.min(Math.max(Number(ttlSecs || 300), 30), 600) * 1000;
    state.authPollDeadline = Date.now() + dur;
    state.authPollTimer = window.setInterval(() => {
      if (Date.now() > state.authPollDeadline || state.auth.authenticated) {
        stopAuthPolling();
        return;
      }
      refreshAuthStatus(false);
    }, AUTH_POLL_MS);
  }

  function stopAuthPolling() {
    if (state.authPollTimer) {
      clearInterval(state.authPollTimer);
      state.authPollTimer = null;
    }
  }

  async function startLogin(flow) {
    if (
      state.loginPending &&
      state.pendingAuthUrl &&
      Date.now() < state.pendingAuthExpiresAt &&
      (!flow || flow === 'auto')
    ) {
      if (!openExternalUrl(state.pendingAuthUrl)) {
        state.auth.last_error = 'Tidak dapat membuka browser untuk login Google. Gunakan tombol Salin Link Login lalu buka di Chrome.';
        updateAuthUi();
      }
      return;
    }

    state.authLoading = true;
    state.auth.last_error = null;
    updateAuthUi();
    const slowHintTimer = setTimeout(() => {
      if (state.authLoading && els.btnLoginText) {
        els.btnLoginText.textContent = 'Menyiapkan layanan login…';
      }
    }, 4000);
    const controller = typeof AbortController === 'function' ? new AbortController() : null;
    const fetchTimeoutTimer = controller ? setTimeout(() => controller.abort(), 42000) : null;
    try {
      const hasNative = Boolean(window.AndroidHost && typeof window.AndroidHost.launchAuthUrl === 'function');
      const fetchOpts = {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ redirect_mode: hasNative ? 'deep_link' : 'loopback', flow: flow || 'auto' })
      };
      if (controller) fetchOpts.signal = controller.signal;
      const resp = await apiFetch('/api/auth/login', fetchOpts);
      const data = await resp.json().catch(() => ({}));
      if (!resp.ok) {
        state.auth.last_error = data.message || 'Gagal memulai login Google.';
        updateAuthUi();
        return;
      }
      state.auth.last_error = null;
      if (!data.auth_url || data.flow === 'agy_native_already_authenticated') {
        state.loginPending = false;
        state.pendingAuthUrl = null;
        state.pendingAuthExpiresAt = 0;
        await refreshAuthStatus(true);
        await loadModels(true);
        await prefetchUsageQuietly();
        return;
      }
      state.loginPending = true;
      state.pendingAuthUrl = data.auth_url;
      state.pendingAuthExpiresAt = Date.now() + (Number(data.expires_in_secs || 300) * 1000);
      startAuthPolling(data.expires_in_secs);
      updateAuthUi();
      if (!openExternalUrl(data.auth_url)) {
        state.auth.last_error = 'Tidak dapat membuka browser untuk login Google. Gunakan tombol Salin Link Login lalu buka di Chrome.';
        updateAuthUi();
      }
    } catch (err) {
      if (err && err.name === 'AbortError') {
        state.auth.last_error = 'Waktu habis saat menyiapkan login Google. Silakan coba lagi.';
      } else {
        state.auth.last_error = 'Tidak dapat menghubungi layanan auth: ' + err.message;
      }
      updateAuthUi();
    } finally {
      clearTimeout(slowHintTimer);
      if (fetchTimeoutTimer) clearTimeout(fetchTimeoutTimer);
      state.authLoading = false;
      updateAuthUi();
    }
  }

  async function logout() {
    closeAccountMenu();
    closeActiveStream();
    stopAuthPolling();
    state.loginPending = false;
    state.pendingAuthUrl = null;
    state.pendingAuthExpiresAt = 0;
    state.syncedTierOnce = false;
    state.usageData = null;
    persistLocalAuthCache(null);
    persistLocalUsageCache(null);
    try {
      const resp = await apiFetch('/api/auth/logout', { method: 'POST' });
      const data = await resp.json().catch(() => null);
      if (data) applyAuthStatus(data);
      const b = bridge();
      if (b && typeof b.onLogout === 'function') b.onLogout();
      showToast('Berhasil keluar dari akun.', false);
    } catch (err) {
      showToast('Gagal keluar: ' + err.message, true);
    }
  }

  async function switchGoogleAccount() {
    closeModal();
    closeAccountMenu();
    await logout();
    await startLogin('auto');
  }

  function closeAccountMenu() {
    state.accountMenuOpen = false;
    els.topPopover.classList.add('is-hidden');
    els.topPopover.innerHTML = '';
  }

  function renderAccountMenu() {
    closePopover();
    state.accountMenuOpen = true;
    const auth = state.auth || {};
    const authed = Boolean(auth.authenticated);
    const tier = authed ? resolveEffectiveTier(state.usageData) : null;
    const badgeHtml = tier
      ? '<span class="agy-tier-text ' + tier.cls + '">' + escapeHtml(tier.short) + '</span>'
      : '';
    const name = authed ? (auth.display_name || auth.email || 'Google Account') : 'Not signed in';
    const sub = authed ? (auth.email || tier.full) : 'Masuk untuk menggunakan Singularity';

    els.topPopover.innerHTML =
      '<div class="agy-acc-card">' +
        renderAvatarLgHtml(auth) +
        '<div class="agy-acc-meta">' +
          '<div class="agy-acc-name-row">' +
            '<span class="agy-acc-name">' + escapeHtml(name) + '</span>' +
            badgeHtml +
          '</div>' +
          '<span class="agy-acc-email">' + escapeHtml(sub) + '</span>' +
        '</div>' +
      '</div>' +
      (authed
        ? '<button type="button" class="agy-pop-item" data-acc-act="usage"><span class="agy-pop-main"><span class="agy-pop-title">View Usage (Models &amp; Quota)</span><span class="agy-pop-sub">Kuota 5-jam, mingguan &amp; reset timer</span></span></button>'
        : '') +
      '<button type="button" class="agy-pop-item" data-acc-act="settings"><span class="agy-pop-main"><span class="agy-pop-title">Settings &amp; Runtimes</span><span class="agy-pop-sub">Git, Node, Python 3, Go &amp; preferences</span></span></button>' +
      '<button type="button" class="agy-pop-item" data-acc-act="sync"><span class="agy-pop-title">Sync Account &amp; Models</span></button>' +
      (authed
        ? '<button type="button" class="agy-pop-item" data-acc-act="logout"><span class="agy-pop-title" style="color:#f87171">Sign out</span></button>'
        : '<button type="button" class="agy-pop-item" data-acc-act="login"><span class="agy-pop-title">Continue with Google</span></button>');
    els.topPopover.classList.remove('is-hidden');
  }

  /* =========================================================================
   * 1:1 Plek Ketiplek Antigravity PC "Models & Quota" Modal
   * ========================================================================= */
  function renderErrorOrVerifyHtml(rawMessage, explicitVerifyUrl) {
    const cleaned = cleanCliErrorText(rawMessage);
    const verifyUrl = safeHttpUrl(explicitVerifyUrl) || extractVerifyUrlFromText(cleaned);
    const lower = cleaned.toLowerCase();
    const isEligibility = Boolean(
      lower.includes('eligibility check failed') ||
      lower.includes('not eligible') ||
      lower.includes('verify your account') ||
      (verifyUrl && verifyUrl.includes('accounts.google.com'))
    );
    if (!isEligibility && !verifyUrl) {
      return '<div class="agy-error-box">' + escapeHtml(cleaned) + '</div>';
    }
    const bodyText = verifyUrl ? cleaned.replace(verifyUrl, '').replace(/:\s*$/, '.').trim() : cleaned;
    return (
      '<div class="agy-verify-card">' +
        '<div class="agy-verify-title">Verifikasi Akun Google Diperlukan</div>' +
        '<p class="agy-verify-desc">' + escapeHtml(bodyText || 'Akun Google ini memerlukan verifikasi kelayakan Antigravity di browser.') + '</p>' +
        '<div class="agy-verify-actions">' +
          (verifyUrl ? '<button type="button" class="agy-mini-btn is-accent" data-open-verify="' + escapeHtml(verifyUrl) + '">Verifikasi di Browser</button>' : '') +
          '<button type="button" class="agy-mini-btn" data-switch-account="1">Ganti Akun Google</button>' +
        '</div>' +
      '</div>'
    );
  }

  async function openUsageModal(forceRefresh) {
    closeAccountMenu();
    closePopover();
    if (!isWideViewport()) setSidebarOpen(false);
    const freshEnough = !forceRefresh && state.usageData && state.usageUpdatedAt && (Date.now() - state.usageUpdatedAt.getTime() < 60000);
    state.usageLoading = !freshEnough;
    renderUsageModal(state.usageData, null, null);
    if (freshEnough) return;
    try {
      const res = await fetchUsageOnce(Boolean(forceRefresh));
      state.usageLoading = false;
      if (!res.ok) {
        renderUsageModal(state.usageData, (res.data && res.data.message) || ('Gagal mengambil kuota (HTTP ' + res.status + ')'), (res.data && res.data.verify_url) || null);
        refreshAuthStatus(false);
        return;
      }
      state.usageData = res.data;
      state.usageUpdatedAt = new Date();
      persistLocalUsageCache(res.data);
      renderUsageModal(res.data, null, null);
      updateAuthUi();
      refreshAuthStatus(false);
    } catch (err) {
      state.usageLoading = false;
      renderUsageModal(state.usageData, 'Gagal memuat Models & Quota: ' + err.message, null);
    }
  }

  function renderUsageRingSvg(pct) {
    const clamped = Math.max(0, Math.min(100, Number(pct) || 0));
    const r = 6.2;
    const c = 2 * Math.PI * r;
    const offset = c * (1 - clamped / 100);
    return (
      '<svg class="agy-ring-svg" viewBox="0 0 16 16" aria-hidden="true">' +
        '<circle class="agy-ring-track" cx="8" cy="8" r="' + r + '"/>' +
        '<circle class="agy-ring-fill" cx="8" cy="8" r="' + r + '" stroke-dasharray="' + c.toFixed(2) + '" stroke-dashoffset="' + offset.toFixed(2) + '"/>' +
      '</svg>'
    );
  }

  function formatCompactResetLine(rawReset) {
    const full = formatResetTime(rawReset, false);
    if (!full) return '';
    return full.split(' · ')[0];
  }

  function renderUsageGroupsRingHtml(report) {
    const groups = Array.isArray(report && report.groups) ? report.groups : [];
    if (groups.length === 0) {
      if (report && report.raw_text) {
        return '<div class="agy-usage-pop-group"><pre style="margin:0;font-family:var(--agy-mono);font-size:11.5px;white-space:pre-wrap;color:var(--agy-fg)">' + escapeHtml(report.raw_text) + '</pre></div>';
      }
      return '<div class="agy-note" style="padding:10px">Kuota aktif. Tekan Refresh untuk memuat rincian terbaru.</div>';
    }
    return groups.map((grp) => {
      const rows = (grp.limits || []).map((lim) => {
        const hasPct = typeof lim.remaining_percent === 'number' && Number.isFinite(lim.remaining_percent);
        const isDisabled = !hasPct && /disabled/i.test(String(lim.remaining_text || lim.status || ''));
        const pct = hasPct ? Math.max(0, Math.min(100, lim.remaining_percent)) : (isDisabled ? 0 : 100);
        const pctStr = isDisabled ? 'Disabled' : (Math.round(pct) + '% left');
        const label = String(lim.label || 'Limit')
          .replace(/\s*Limit Remaining/i, ' limit')
          .replace(/^5-?Hour/i, '5h');
        const resetLine = formatCompactResetLine(lim.reset_text);
        return (
          '<div class="agy-usage-pop-row">' +
            '<div class="agy-usage-pop-l">' +
              '<span class="agy-usage-pop-label">' + escapeHtml(label) + '</span>' +
              (resetLine ? '<span class="agy-usage-pop-reset">' + escapeHtml(resetLine) + '</span>' : '') +
            '</div>' +
            '<div class="agy-usage-pop-r">' +
              '<span>' + escapeHtml(pctStr) + '</span>' +
              renderUsageRingSvg(pct) +
            '</div>' +
          '</div>'
        );
      }).join('');
      return (
        '<div class="agy-usage-pop-group">' +
          '<div class="agy-usage-pop-gtitle">' + escapeHtml(grp.title || 'Models') + '</div>' +
          rows +
        '</div>'
      );
    }).join('');
  }

  function renderUsageModal(report, errorMsg, verifyUrl) {
    let bodyHtml = '';
    if (state.usageLoading && !report) {
      bodyHtml = '<div class="agy-note">Fetching live quotas…</div>';
    } else if (errorMsg) {
      bodyHtml = renderErrorOrVerifyHtml(errorMsg, verifyUrl);
    } else if (report) {
      const auth = state.auth || {};
      const displayName = auth.display_name || '';
      const email = report.account || auth.email || 'Google Account';
      const tier = resolveEffectiveTier(report);
      bodyHtml =
        '<div class="agy-usage-stack">' +
          '<div class="agy-usage-account">' +
            '<div class="agy-usage-acc-left">' +
              renderAvatarLgHtml(auth) +
              '<div class="agy-usage-acc-info">' +
                '<span class="agy-usage-acc-eyebrow">' + escapeHtml(displayName || 'Google Account') + '</span>' +
                '<span class="agy-usage-acc-email">' + escapeHtml(email) + '</span>' +
              '</div>' +
            '</div>' +
            '<span class="agy-tier-text ' + tier.cls + '">' + escapeHtml(tier.full) + '</span>' +
          '</div>' +
          '<div class="agy-usage-group" style="padding:4px 6px">' + renderUsageGroupsRingHtml(report) + '</div>' +
        '</div>';
    }

    const updatedSub = state.usageLoading
      ? 'Syncing live data…'
      : (state.usageUpdatedAt ? 'Updated ' + state.usageUpdatedAt.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' }) : 'Live subscription limits');

    els.modalRoot.innerHTML =
      '<div class="agy-modal" role="dialog" aria-label="Usage">' +
        '<div class="agy-modal-head">' +
          '<div class="agy-modal-title-wrap">' +
            '<span class="agy-modal-title">Usage</span>' +
            '<span class="agy-modal-sub">' + escapeHtml(updatedSub) + '</span>' +
          '</div>' +
          '<div class="agy-modal-actions">' +
            '<button type="button" class="agy-mini-btn" id="agy-usage-refresh"' + (state.usageLoading ? ' disabled' : '') + '>&#x21bb; Refresh</button>' +
            '<button type="button" class="agy-icon-btn" data-close-modal="1" aria-label="Close">&#x2715;</button>' +
          '</div>' +
        '</div>' +
        '<div class="agy-modal-body">' + bodyHtml + '</div>' +
      '</div>';
    els.modalRoot.classList.add('is-open');

    const refBtn = document.getElementById('agy-usage-refresh');
    if (refBtn) refBtn.onclick = () => openUsageModal(true);
  }

  function closeModal() {
    els.modalRoot.classList.remove('is-open');
    els.modalRoot.innerHTML = '';
    state.currentDiff = null;
  }

  /* =========================================================================
   * Models, Effort & Mode Preferences
   * ========================================================================= */
  async function loadModels(forceRefresh) {
    try {
      const resp = await apiFetch('/api/agent/models' + (forceRefresh ? '?refresh=true' : ''), { method: 'GET' });
      if (!resp.ok) return;
      const data = await resp.json();
      if (Array.isArray(data.models) && data.models.length > 0) state.models = data.models;
      if (data.selected_model) state.selectedModel = data.selected_model;
      if (data.selected_effort) state.selectedEffort = data.selected_effort;
      if (data.selected_mode) state.selectedMode = data.selected_mode;
      updateModelLabel();
      updateModeLabel();
      updateAuthUi();
      if (state.activePopover === 'models') renderModelPopover();
    } catch (_) {
      updateModelLabel();
      updateModeLabel();
    }
  }

  async function persistPreferences() {
    try {
      await apiFetch('/api/agent/preferences', {
        method: 'PUT',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          selected_model: state.selectedModel,
          selected_effort: state.selectedEffort,
          selected_mode: state.selectedMode
        })
      });
    } catch (_) {}
  }

  function updateModelLabel() {
    const label = modelDisplayLabel(state.selectedModel);
    const eff = effectiveEffortForModel(state.selectedModel, state.selectedEffort);
    if (els.modelIco) els.modelIco.innerHTML = renderProviderIconSvg(state.selectedModel);
    els.modelLabel.textContent = label;
    if (eff) {
      els.effortLabel.textContent = effortDisplayLabel(eff);
      els.effortLabel.style.display = '';
    } else {
      els.effortLabel.textContent = '';
      els.effortLabel.style.display = 'none';
    }
  }

  function updateModeLabel() {
    els.modeLabel.textContent = state.selectedMode === 'fast' ? 'Turbo' : 'Planning';
  }

  /* =========================================================================
   * 1:1 Antigravity PC Composer Popovers (Model + Thinking Effort + View Usage)
   * ========================================================================= */
  function closePopover() {
    state.activePopover = null;
    state.activeSubPopover = null;
    state.effortTargetModel = null;
    state.mention.active = false;
    state.slash.active = false;
    els.popoverHost.classList.add('is-hidden');
    els.popover.innerHTML = '';
    els.subpopover.classList.add('is-hidden');
    els.subpopover.innerHTML = '';
  }

  function showPrimaryPopover(html) {
    els.popover.innerHTML = html;
    els.popoverHost.classList.remove('is-hidden');
  }

  function hideSubPopover() {
    state.activeSubPopover = null;
    state.effortTargetModel = null;
    els.subpopover.classList.add('is-hidden');
    els.subpopover.innerHTML = '';
  }

  function renderAttachPopover() {
    closeAccountMenu();
    hideSubPopover();
    state.activePopover = 'attach';
    showPrimaryPopover(
      '<div class="agy-pop-head"><span>Add Context</span></div>' +
      '<button type="button" class="agy-pop-item" data-attach-act="workspace"><span class="agy-pop-main"><span class="agy-pop-title">Workspace Files &amp; Folders</span><span class="agy-pop-sub">Pilih file/folder dari proyek aktif</span></span><span class="agy-chip-badge">DIR</span></button>' +
      '<button type="button" class="agy-pop-item" data-attach-act="system"><span class="agy-pop-main"><span class="agy-pop-title">Upload Any File (*/*)</span><span class="agy-pop-sub">Gambar, PDF, kode, JSON, log, ZIP</span></span><span class="agy-chip-badge">FILE</span></button>' +
      '<button type="button" class="agy-pop-item" data-attach-act="storage"><span class="agy-pop-main"><span class="agy-pop-title">Internal Storage</span><span class="agy-pop-sub">/storage/emulated/0</span></span><span class="agy-chip-badge">SD</span></button>' +
      '<button type="button" class="agy-pop-item" data-attach-act="terminal"><span class="agy-pop-main"><span class="agy-pop-title">Last Terminal Output</span><span class="agy-pop-sub">Lampirkan log terminal Ubuntu terakhir</span></span><span class="agy-chip-badge">TERM</span></button>'
    );
  }

  function renderModePopover() {
    closeAccountMenu();
    hideSubPopover();
    state.activePopover = 'mode';
    showPrimaryPopover(
      '<div class="agy-pop-head"><span>Execution Mode</span></div>' +
      '<button type="button" class="agy-pop-item' + (state.selectedMode === 'planning' ? ' is-selected' : '') + '" data-mode-id="planning"><span class="agy-pop-main"><span class="agy-pop-title">Planning</span><span class="agy-pop-sub">Plans architecture and verifies multi-step edits</span></span>' + (state.selectedMode === 'planning' ? '<span>&#x2713;</span>' : '') + '</button>' +
      '<button type="button" class="agy-pop-item' + (state.selectedMode === 'fast' ? ' is-selected' : '') + '" data-mode-id="fast"><span class="agy-pop-main"><span class="agy-pop-title">Turbo</span><span class="agy-pop-sub">Execute direct edits immediately</span></span>' + (state.selectedMode === 'fast' ? '<span>&#x2713;</span>' : '') + '</button>'
    );
  }

  function renderEffortSubPopover(modelId) {
    const targetId = modelId || state.selectedModel;
    const supported = getSupportedEfforts(targetId);
    const visibleEff = EFFORT_OPTIONS.filter((o) => supported.includes(o.id));
    if (visibleEff.length === 0) {
      hideSubPopover();
      return;
    }
    state.activeSubPopover = 'effort';
    state.effortTargetModel = targetId;
    const activeEff = effectiveEffortForModel(targetId, state.selectedEffort);
    els.subpopover.innerHTML =
      '<div class="agy-pop-head"><span>Thinking effort</span></div>' +
      visibleEff.map((o) => {
        const isSel = targetId === state.selectedModel && activeEff === o.id;
        return (
          '<button type="button" class="agy-pop-item' + (isSel ? ' is-selected' : '') + '" data-effort-id="' + o.id + '" data-effort-model="' + escapeHtml(targetId) + '">' +
            '<span class="agy-pop-title">' + escapeHtml(o.label) + '</span>' +
            (isSel ? '<span style="color:#ffffff">&#x2713;</span>' : '') +
          '</button>'
        );
      }).join('');
    els.subpopover.classList.remove('is-hidden');
  }

  async function renderUsageSubPopover(forceRefresh) {
    state.activeSubPopover = 'usage';
    const paint = (loading, errMsg) => {
      let body = '';
      if (loading && !state.usageData) {
        body = '<div class="agy-note" style="padding:10px">Fetching live quotas…</div>';
      } else if (errMsg) {
        body = '<div style="padding:8px">' + renderErrorOrVerifyHtml(errMsg, null) + '</div>';
      } else {
        body = renderUsageGroupsRingHtml(state.usageData);
      }
      els.subpopover.innerHTML =
        '<div class="agy-pop-head">' +
          '<span>Usage</span>' +
          '<button type="button" class="agy-code-btn" data-refresh-usage-sub="1"' + (loading ? ' disabled' : '') + '>&#x21bb;</button>' +
        '</div>' +
        body;
      els.subpopover.classList.remove('is-hidden');
    };

    const freshEnough = !forceRefresh && state.usageData && state.usageUpdatedAt && (Date.now() - state.usageUpdatedAt.getTime() < 60000);
    paint(!freshEnough, null);
    if (freshEnough) return;

    try {
      const res = await fetchUsageOnce(Boolean(forceRefresh));
      if (state.activeSubPopover !== 'usage') return;
      if (!res.ok) {
        paint(false, (res.data && res.data.message) || ('Gagal mengambil kuota (HTTP ' + res.status + ')'));
        return;
      }
      state.usageData = res.data;
      state.usageUpdatedAt = new Date();
      persistLocalUsageCache(res.data);
      paint(false, null);
      if (state.activePopover === 'models') renderModelPopover(true);
    } catch (err) {
      if (state.activeSubPopover === 'usage') paint(false, err.message);
    }
  }

  function renderModelPopover(preserveSub) {
    closeAccountMenu();
    if (!preserveSub) hideSubPopover();
    state.activePopover = 'models';

    const tier = resolveEffectiveTier(state.usageData);
    const itemsHtml = state.models.map((m) => {
      const sel = m.id === state.selectedModel;
      const supported = getSupportedEfforts(m.id);
      const eff = effectiveEffortForModel(m.id, sel ? state.selectedEffort : (supported.includes('medium') ? 'medium' : supported[0]));
      const effText = eff ? effortDisplayLabel(eff) : '';
      const isNew = /neon|orchestrat/i.test(m.id);
      return (
        '<button type="button" class="agy-pop-item' + (sel ? ' is-selected' : '') + '" data-model-id="' + escapeHtml(m.id) + '">' +
          '<span class="agy-pop-left">' +
            renderProviderIconSvg(m.id) +
            '<span class="agy-pop-title">' + escapeHtml(cleanModelLabel(m.label || m.id)) + '</span>' +
            (effText ? '<span class="agy-pop-eff">' + escapeHtml(effText) + '</span>' : '') +
            (isNew ? '<span class="agy-pop-new">New</span>' : '') +
          '</span>' +
          '<span class="agy-pop-right">' +
            (supported.length > 0
              ? '<span data-open-effort="' + escapeHtml(m.id) + '" title="Thinking effort" style="padding:2px 4px">' + (sel ? '&#x2713;' : '&#x203a;') + '</span>'
              : (sel ? '<span style="color:#ffffff">&#x2713;</span>' : '')) +
          '</span>' +
        '</button>'
      );
    }).join('');

    const planSub = state.auth && state.auth.email ? state.auth.email : 'Synced via Google Account';
    showPrimaryPopover(
      '<div class="agy-pop-head"><span>Model</span><button type="button" class="agy-code-btn" data-refresh-models="1">Sync</button></div>' +
      itemsHtml +
      '<div class="agy-pop-divider"></div>' +
      '<button type="button" class="agy-pop-item" data-open-usage-sub="1">' +
        '<span class="agy-pop-left">' + GAUGE_SVG + '<span class="agy-pop-title">View Usage</span></span>' +
        '<span class="agy-pop-right">&#x203a;</span>' +
      '</button>' +
      '<div class="agy-pop-divider"></div>' +
      '<div class="agy-pop-plan-foot">' +
        '<div class="agy-pop-plan-meta">' +
          '<span class="agy-tier-text ' + tier.cls + '">' + escapeHtml(tier.full) + '</span>' +
          '<span class="agy-pop-plan-sub">' + escapeHtml(planSub) + '</span>' +
        '</div>' +
      '</div>'
    );
  }

  function renderMentionPopover() {
    closeAccountMenu();
    hideSubPopover();
    state.activePopover = 'mention';
    if (state.mention.items.length === 0) {
      showPrimaryPopover('<div class="agy-pop-head"><span>No files match @' + escapeHtml(state.mention.query) + '</span></div>');
      return;
    }
    showPrimaryPopover(
      '<div class="agy-pop-head"><span>Mention File or Folder</span></div>' +
      state.mention.items.map((item, idx) =>
        '<button type="button" class="agy-pop-item' + (idx === state.mention.index ? ' is-selected' : '') + '" data-mention-idx="' + idx + '">' +
          '<span class="agy-pop-main"><span class="agy-pop-title">' + escapeHtml(item.name) + '</span><span class="agy-pop-sub">' + escapeHtml(item.relative_path) + '</span></span>' +
          '<span class="agy-chip-badge">' + escapeHtml(item.badge || (item.is_dir ? 'DIR' : 'FILE')) + '</span>' +
        '</button>'
      ).join('')
    );
  }

  function renderSlashPopover() {
    closeAccountMenu();
    hideSubPopover();
    state.activePopover = 'slash';
    if (state.slash.items.length === 0) {
      closePopover();
      return;
    }
    showPrimaryPopover(
      '<div class="agy-pop-head"><span>Workflows &amp; Actions</span></div>' +
      state.slash.items.map((item, idx) =>
        '<button type="button" class="agy-pop-item' + (idx === state.slash.index ? ' is-selected' : '') + '" data-slash-idx="' + idx + '">' +
          '<span class="agy-pop-main"><span class="agy-pop-title">' + escapeHtml(item.cmd) + ' — ' + escapeHtml(item.title) + '</span><span class="agy-pop-sub">' + escapeHtml(item.desc) + '</span></span>' +
        '</button>'
      ).join('')
    );
  }

  function detectComposerTriggers() {
    const value = els.prompt.value;
    const caret = els.prompt.selectionStart || 0;
    const before = value.slice(0, caret);

    const slashMatch = before.match(/^\/([a-zA-Z0-9_-]{0,24})$/);
    if (slashMatch) {
      const q = slashMatch[1].toLowerCase();
      state.slash.active = true;
      state.slash.query = q;
      state.slash.items = SLASH_WORKFLOWS.filter((w) => w.cmd.slice(1).includes(q) || w.title.toLowerCase().includes(q));
      state.slash.index = 0;
      state.mention.active = false;
      renderSlashPopover();
      return;
    }
    if (state.activePopover === 'slash') closePopover();

    const m = before.match(/(^|[\s(])@([^\s@]{0,80})$/);
    if (!m) {
      if (state.activePopover === 'mention') closePopover();
      return;
    }
    state.mention.active = true;
    state.mention.query = m[2];
    state.mention.start = caret - m[2].length - 1;
    state.mention.end = caret;
    state.mention.index = 0;
    clearTimeout(state.mention.timer);
    state.mention.timer = window.setTimeout(() => fetchMentionCandidates(m[2]), 130);
  }

  async function fetchMentionCandidates(query) {
    if (state.mention.controller) state.mention.controller.abort();
    const ctrl = new AbortController();
    state.mention.controller = ctrl;
    try {
      const params = new URLSearchParams({ q: query, limit: '25' });
      const ws = getWorkspace();
      if (ws) params.set('workspace', ws);
      const resp = await apiFetch('/api/agent/files?' + params.toString(), { method: 'GET', signal: ctrl.signal });
      if (!resp.ok || !state.mention.active) return;
      const items = await resp.json();
      state.mention.items = Array.isArray(items) ? items : [];
      state.mention.index = 0;
      renderMentionPopover();
    } catch (_) {}
  }

  async function acceptMention(idx) {
    const item = state.mention.items[idx];
    if (!item) return;
    const v = els.prompt.value;
    els.prompt.value = v.slice(0, state.mention.start) + v.slice(state.mention.end);
    els.prompt.selectionStart = els.prompt.selectionEnd = state.mention.start;
    autoSizeTextarea();
    closePopover();
    await addAttachmentPaths([item.path]);
    els.prompt.focus();
  }

  function acceptSlash(idx) {
    const item = state.slash.items[idx];
    if (!item) return;
    closePopover();
    if (item.action === 'usage') {
      els.prompt.value = '';
      autoSizeTextarea();
      openUsageModal(true);
      return;
    }
    if (item.action === 'preview') {
      els.prompt.value = '';
      autoSizeTextarea();
      setAuxOpen(true, 'preview');
      return;
    }
    if (item.action === 'terminal') {
      els.prompt.value = '';
      autoSizeTextarea();
      setAuxOpen(true, 'terminal');
      return;
    }
    els.prompt.value = item.template || '';
    els.prompt.selectionStart = els.prompt.selectionEnd = els.prompt.value.length;
    autoSizeTextarea();
    els.prompt.focus();
  }

  /* =========================================================================
   * Universal Context Attachments
   * ========================================================================= */
  async function addAttachmentPaths(rawPaths) {
    if (!Array.isArray(rawPaths) || rawPaths.length === 0) return;
    try {
      const resp = await apiFetch('/api/agent/validate-files', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ workspace_dir: getWorkspace() || undefined, files: rawPaths })
      });
      const data = await resp.json().catch(() => ({}));
      if (!resp.ok) {
        showToast(data.message || 'Gagal memvalidasi file.', true);
        return;
      }
      const existing = new Set(state.attachments.map((a) => a.path));
      let added = 0;
      (data.attachments || []).forEach((att) => {
        if (!existing.has(att.path)) {
          existing.add(att.path);
          state.attachments.push(att);
          added++;
        }
      });
      renderChips();
      if (Array.isArray(data.rejected) && data.rejected.length > 0) {
        showToast('Ditolak (' + basename(data.rejected[0].path) + '): ' + data.rejected[0].reason, true);
      } else if (added > 0) {
        showToast(added + ' file dilampirkan.', false);
      }
    } catch (err) {
      showToast('Gagal memeriksa file: ' + err.message, true);
    }
  }

  async function triggerExternalFilePicker() {
    closePopover();
    const b = bridge();
    if (!b || typeof b.pickExternalFiles !== 'function' || !(window.AndroidHost && typeof window.AndroidHost.openFilePicker === 'function')) {
      openFolderBrowserModal(getWorkspace() || '/storage/emulated/0', 'attach');
      return;
    }
    try {
      const paths = await b.pickExternalFiles(true);
      if (Array.isArray(paths) && paths.length > 0) await addAttachmentPaths(paths);
    } catch (err) {
      showToast('Gagal membuka file picker: ' + err.message, true);
    }
  }

  async function attachLastTerminalOutput() {
    closePopover();
    const b = bridge();
    if (!b || typeof b.getLastTerminalOutput !== 'function') return;
    try {
      const data = await b.getLastTerminalOutput(16384);
      if (!data || !data.output || !data.output.trim()) {
        showToast('Output terminal masih kosong.', true);
        return;
      }
      state.terminalOutput = data;
      renderChips();
      showToast('Output terminal dilampirkan.', false);
    } catch (err) {
      showToast('Gagal mengambil output terminal: ' + err.message, true);
    }
  }

  function renderChips() {
    const parts = [];
    state.attachments.forEach((att, idx) => {
      const size = att.is_dir ? 'dir' : formatBytes(att.size_bytes);
      parts.push(
        '<span class="agy-chip" title="' + escapeHtml(att.path) + '">' +
          '<span class="agy-chip-badge">' + escapeHtml(att.badge || (att.is_dir ? 'DIR' : 'FILE')) + '</span>' +
          '<span class="agy-chip-name">' + escapeHtml(att.display_name) + '</span>' +
          (size ? '<span style="font-size:10.5px;color:var(--agy-fg-subtle)">' + escapeHtml(size) + '</span>' : '') +
          '<button type="button" class="agy-chip-x" data-rem-file="' + idx + '">&times;</button>' +
        '</span>'
      );
    });
    if (state.terminalOutput) {
      parts.push(
        '<span class="agy-chip">' +
          '<span class="agy-chip-badge">TERM</span>' +
          '<span class="agy-chip-name">' + escapeHtml(state.terminalOutput.session_id) + '</span>' +
          '<button type="button" class="agy-chip-x" data-rem-term="1">&times;</button>' +
        '</span>'
      );
    }
    els.chips.innerHTML = parts.join('');
  }

  /* =========================================================================
   * Prompt Submission & Live Agent WebSocket Stream
   * ========================================================================= */
  function autoSizeTextarea() {
    els.prompt.style.height = 'auto';
    els.prompt.style.height = Math.min(Math.max(els.prompt.scrollHeight, 38), 150) + 'px';
    updateSendButton();
  }

  function updateSendButton() {
    if (state.activeRunId) {
      els.btnSend.disabled = false;
      els.btnSend.innerHTML = STOP_SVG;
      els.btnSend.classList.add('is-stop');
    } else {
      els.btnSend.classList.remove('is-stop');
      els.btnSend.innerHTML = SEND_SVG;
      els.btnSend.disabled = !state.auth.authenticated || !els.prompt.value.trim();
    }
  }

  async function submitPrompt() {
    if (state.activeRunId) {
      await cancelActiveRun();
      return;
    }
    if (!state.auth.authenticated) {
      showToast('Sign in dengan akun Google terlebih dahulu.', true);
      return;
    }
    const promptText = els.prompt.value.trim();
    if (!promptText) return;

    if (/^\/(usage|quota)\s*$/i.test(promptText)) {
      els.prompt.value = '';
      autoSizeTextarea();
      openUsageModal(true);
      return;
    }
    if (/^\/preview\s*$/i.test(promptText)) {
      els.prompt.value = '';
      autoSizeTextarea();
      setAuxOpen(true, 'preview');
      return;
    }
    if (/^\/terminal\s*$/i.test(promptText)) {
      els.prompt.value = '';
      autoSizeTextarea();
      setAuxOpen(true, 'terminal');
      return;
    }

    const eff = effectiveEffortForModel(state.selectedModel, state.selectedEffort);
    const payload = {
      prompt: promptText,
      model: state.selectedModel,
      effort: eff || undefined,
      mode: state.selectedMode,
      conversation_id: state.currentConversationId || undefined,
      workspace_dir: getWorkspace() || undefined,
      files: state.attachments.map((a) => a.path),
      terminal_output: state.terminalOutput ? state.terminalOutput.output : undefined
    };

    const chipLabels = state.attachments.map((a) => '@' + a.display_name);
    if (state.terminalOutput) chipLabels.push('@terminal');

    const turn = {
      runId: null,
      prompt: promptText,
      model: state.selectedModel,
      effort: eff || null,
      attachmentLabels: chipLabels,
      status: 'running',
      createdAt: Date.now(),
      startedAt: Date.now(),
      output: '',
      stderr: '',
      thinking: '',
      steps: [],
      tools: [],
      files: [],
      errors: [],
      usage: null,
      feedback: null,
      exitCode: null,
      durationMs: null
    };
    const prevAttachments = state.attachments.slice();
    const prevTerminal = state.terminalOutput;
    state.turns.push(turn);
    updateThreadTitle();
    renderSidebarThreads();
    els.prompt.value = '';
    autoSizeTextarea();
    state.attachments = [];
    state.terminalOutput = null;
    renderChips();
    renderStream(true);

    els.btnSend.disabled = true;
    try {
      const resp = await apiFetch('/api/agent/run', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(payload)
      });
      const data = await resp.json().catch(() => ({}));
      if (resp.status === 401) {
        state.turns.pop();
        els.prompt.value = promptText;
        state.attachments = prevAttachments;
        state.terminalOutput = prevTerminal;
        renderChips();
        renderStream(false);
        showToast(data.message || 'Sesi akun berakhir. Silakan login ulang.', true);
        await refreshAuthStatus(false);
        return;
      }
      if (!resp.ok) {
        state.turns.pop();
        els.prompt.value = promptText;
        state.attachments = prevAttachments;
        state.terminalOutput = prevTerminal;
        renderChips();
        renderStream(false);
        showToast(data.message || 'Gagal menjalankan agent.', true);
        updateSendButton();
        return;
      }

      turn.runId = data.run_id;
      if (data.model) turn.model = data.model;
      state.activeRunId = data.run_id;
      state.activeLastSeq = 0;
      state.wsReconnectCount = 0;
      updateSendButton();
      connectRunStream(data.run_id, turn);
    } catch (err) {
      state.turns.pop();
      els.prompt.value = promptText;
      state.attachments = prevAttachments;
      state.terminalOutput = prevTerminal;
      renderChips();
      renderStream(false);
      showToast('Error memulai agent: ' + err.message, true);
      updateSendButton();
    }
  }

  function closeSocketOnly() {
    clearTimeout(state.wsReconnectTimer);
    state.wsReconnectTimer = null;
    if (state.activeWs) {
      try { state.activeWs.close(); } catch (_) {}
      state.activeWs = null;
    }
  }

  function closeActiveStream() {
    closeSocketOnly();
    state.activeRunId = null;
    updateSendButton();
  }

  async function cancelActiveRun() {
    const runId = state.activeRunId;
    if (!runId) return;
    if (state.activeWs && state.activeWs.readyState === WebSocket.OPEN) {
      try { state.activeWs.send(JSON.stringify({ type: 'cancel' })); } catch (_) {}
    }
    try {
      await apiFetch('/api/agent/runs/' + encodeURIComponent(runId) + '/cancel', { method: 'POST' });
    } catch (_) {}
  }

  function connectRunStream(runId, turn) {
    closeSocketOnly();
    const ws = new WebSocket(buildWsUrl('/ws/agent/' + encodeURIComponent(runId), { after_seq: state.activeLastSeq }));
    state.activeWs = ws;
    ws.onmessage = (evt) => {
      let msg;
      try { msg = JSON.parse(evt.data); } catch (_) { return; }
      if (typeof msg.seq === 'number' && msg.seq > state.activeLastSeq) state.activeLastSeq = msg.seq;
      applyRunEvent(turn, msg);
    };
    ws.onclose = () => {
      if (state.activeWs === ws) state.activeWs = null;
      if (turn.status === 'running' && state.activeRunId === runId) {
        if (state.wsReconnectCount < MAX_WS_RECONNECTS) {
          state.wsReconnectCount += 1;
          state.wsReconnectTimer = window.setTimeout(() => {
            if (turn.status === 'running' && state.activeRunId === runId) connectRunStream(runId, turn);
          }, state.wsReconnectCount * 750);
        } else {
          turn.errors.push('Koneksi streaming terputus.');
          syncRunTerminalState(runId, turn);
        }
      }
    };
  }

  async function syncRunTerminalState(runId, turn) {
    try {
      const resp = await apiFetch('/api/agent/runs/' + encodeURIComponent(runId), { method: 'GET' });
      if (resp.ok) {
        const s = await resp.json();
        turn.status = s.status || 'failed';
        turn.exitCode = s.exit_code;
      } else {
        turn.status = 'failed';
      }
    } catch (_) {
      turn.status = 'failed';
    }
    if (state.activeRunId === runId) state.activeRunId = null;
    persistCurrentThread();
    updateSendButton();
    renderStream(false);
  }

  function upsertModifiedFile(turn, file) {
    if (!file || !file.path) return;
    const hit = turn.files.find((f) => f.path === file.path);
    if (hit) {
      hit.status = file.status || hit.status;
      if (file.absolute_path) hit.absolute_path = file.absolute_path;
    } else {
      turn.files.push({ path: file.path, absolute_path: file.absolute_path || file.path, status: file.status || 'modified' });
    }
  }

  function mergePendingReviewFiles(files) {
    files.forEach((f) => {
      if (!f || !f.path) return;
      const hit = state.pendingReviewFiles.find((p) => p.path === f.path);
      if (hit) {
        hit.status = f.status || hit.status;
        if (f.absolute_path) hit.absolute_path = f.absolute_path;
      } else {
        state.pendingReviewFiles.push({ path: f.path, absolute_path: f.absolute_path || f.path, status: f.status || 'modified' });
      }
    });
    updateFilesCountBadges();
    renderChangesList();
  }

  function updateFilesCountBadges() {
    const n = state.pendingReviewFiles.length;
    els.sbFilesCount.textContent = String(n);
    els.sbFilesCount.classList.toggle('is-hidden', n === 0);
    els.tabFilesCount.textContent = String(n);
    els.tabFilesCount.classList.toggle('is-hidden', n === 0);
    syncAuxBadge();
  }

  function syncAuxBadge() {
    const show = state.detectedPorts.length > 0 || state.pendingReviewFiles.length > 0;
    els.auxBadge.classList.toggle('is-hidden', !show);
  }

  function applyRunEvent(turn, ev) {
    switch (ev.type) {
      case 'conversation':
        if (ev.conversation_id) state.currentConversationId = ev.conversation_id;
        return;
      case 'output':
        if (ev.stream === 'stderr') turn.stderr += ev.text || '';
        else {
          turn.output += ev.text || '';
          notePortsFromText(ev.text || '');
        }
        break;
      case 'thinking':
        turn.thinking += ev.text || '';
        break;
      case 'tool_call': {
        const tName = ev.name || 'tool';
        const inp = ev.input;
        // Capture structured task checklist updates (1:1 Antigravity PC task card)
        const rawSteps = inp && (Array.isArray(inp.steps) ? inp.steps : (Array.isArray(inp.todos) ? inp.todos : null));
        if (rawSteps && rawSteps.length > 0 && /step|todo|task/i.test(tName)) {
          turn.steps = rawSteps.map((s) => ({
            title: String((s && (s.title || s.content || s.text || s.task)) || '').trim(),
            status: String((s && s.status) || 'pending').toLowerCase()
          })).filter((s) => s.title);
          break;
        }
        turn.tools.push({ id: ev.id || null, name: tName, input: inp, output: null, done: false, isError: false, startedAt: Date.now() });
        break;
      }
      case 'tool_result': {
        let entry = ev.id ? turn.tools.find((t) => t.id === ev.id) : null;
        if (!entry) {
          for (let i = turn.tools.length - 1; i >= 0; i--) {
            if (!turn.tools[i].done) { entry = turn.tools[i]; break; }
          }
        }
        if (entry) {
          entry.done = true;
          entry.durationMs = entry.startedAt ? (Date.now() - entry.startedAt) : null;
          entry.isError = Boolean(ev.is_error);
          entry.output = ev.output;
        } else if (!/step|todo|task/i.test(String(ev.name || ''))) {
          turn.tools.push({ id: ev.id || null, name: ev.name || 'tool', input: null, output: ev.output, done: true, isError: Boolean(ev.is_error) });
        }
        notePortsFromText(typeof ev.output === 'string' ? ev.output : JSON.stringify(ev.output || ''));
        break;
      }
      case 'file_change':
        upsertModifiedFile(turn, { path: ev.path, absolute_path: ev.absolute_path || ev.path, status: ev.status || 'modified' });
        break;
      case 'modified_files':
        (ev.files || []).forEach((f) => upsertModifiedFile(turn, f));
        break;
      case 'usage':
        if (ev.data) turn.usage = ev.data;
        break;
      case 'error':
        if (ev.message) turn.errors.push(ev.message);
        break;
      case 'completed':
        turn.status = ev.status || 'completed';
        turn.exitCode = ev.exit_code;
        turn.durationMs = ev.duration_ms;
        turn.tools.forEach((t) => {
          if (!t.done) {
            t.done = true;
            if (turn.status === 'failed' || turn.status === 'cancelled') t.isError = true;
          }
        });
        if (turn.files.length > 0) mergePendingReviewFiles(turn.files);
        if (state.activeRunId === turn.runId) state.activeRunId = null;
        closeSocketOnly();
        persistCurrentThread();
        updateSendButton();
        renderReviewBar();
        scanLocalhostPorts();
        refreshQuickHtmlFiles();
        flushStreamRender(true);
        return;
      default:
        return;
    }
    const nearBottom = els.stream.scrollHeight - els.stream.scrollTop - els.stream.clientHeight < 100;
    scheduleStreamRender(nearBottom);
  }

  function flushStreamRender(scrollToBottom) {
    if (state.streamRafId) {
      cancelAnimationFrame(state.streamRafId);
      state.streamRafId = null;
    }
    state.streamLastRenderMs = performance.now();
    renderStream(scrollToBottom);
  }

  function scheduleStreamRender(scrollToBottom) {
    state.streamPendingScroll = state.streamPendingScroll || Boolean(scrollToBottom);
    if (state.streamRafId) return;
    const elapsed = performance.now() - state.streamLastRenderMs;
    const delay = elapsed >= 65 ? 0 : (65 - elapsed);
    const kick = () => {
      state.streamRafId = requestAnimationFrame(() => {
        state.streamRafId = null;
        const doScroll = state.streamPendingScroll;
        state.streamPendingScroll = false;
        state.streamLastRenderMs = performance.now();
        renderStream(doScroll);
      });
    };
    if (delay > 0) window.setTimeout(kick, delay);
    else kick();
  }

  function renderReviewBar() {
    const files = state.pendingReviewFiles;
    if (!files || files.length === 0) {
      els.reviewBar.classList.add('is-hidden');
      els.reviewBar.innerHTML = '';
      return;
    }
    const label = files.length === 1 ? '1 File With Changes' : files.length + ' Files With Changes';
    els.reviewBar.innerHTML =
      '<div class="agy-review-list">' +
        files.map((f) => {
          const g = gitBadgeFor(f.status);
          return (
            '<button type="button" class="agy-review-file" data-diff-path="' + escapeHtml(f.absolute_path || f.path) + '">' +
              '<span style="display:inline-flex;align-items:center;gap:7px;min-width:0"><span class="agy-git-tag ' + g.cls + '">' + g.letter + '</span><span style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap">' + escapeHtml(f.path) + '</span></span>' +
              '<span style="color:#8ab4f8;font-size:11px">Diff</span>' +
            '</button>'
          );
        }).join('') +
      '</div>' +
      '<div class="agy-review-foot">' +
        '<span>' + escapeHtml(label) + '</span>' +
        '<div class="agy-review-actions">' +
          '<button type="button" class="agy-mini-btn is-danger" data-rev-act="reject">Reject all</button>' +
          '<button type="button" class="agy-mini-btn is-accent" data-rev-act="accept">Accept all</button>' +
        '</div>' +
      '</div>';
    els.reviewBar.classList.remove('is-hidden');
  }

  async function revertPendingReviewFiles() {
    if (state.pendingReviewFiles.length === 0) return;
    try {
      const resp = await apiFetch('/api/agent/revert', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ workspace_dir: getWorkspace() || undefined, files: state.pendingReviewFiles })
      });
      const data = await resp.json().catch(() => ({}));
      if (!resp.ok) {
        showToast(data.message || 'Gagal revert file.', true);
        return;
      }
      state.pendingReviewFiles = [];
      updateFilesCountBadges();
      renderReviewBar();
      renderChangesList();
      showToast((data.reverted || 0) + ' file dikembalikan.', false);
    } catch (err) {
      showToast('Gagal revert: ' + err.message, true);
    }
  }

  function formatJsonPreview(val) {
    if (val == null) return '';
    if (typeof val === 'string') return val;
    try { return JSON.stringify(val, null, 2); } catch (_) { return String(val); }
  }

  function humanizeToolAction(tl) {
    const rawName = String((tl && tl.name) || 'tool');
    const lower = rawName.toLowerCase();
    const inp = (tl && tl.input && typeof tl.input === 'object') ? tl.input : {};
    const done = Boolean(tl && tl.done);
    if (lower.includes('run_command') || lower === 'bash' || lower === 'shell' || lower.includes('exec')) {
      const summary = inp.toolSummary || inp.description || (inp.CommandLine || inp.command || '').toString().split('\n')[0].slice(0, 44);
      return (done ? 'Ran ' : 'Running ') + (summary || 'command');
    }
    if (lower.includes('edit') || lower.includes('patch') || lower.includes('replace')) {
      const target = inp.Path || inp.path || inp.file_path || '';
      return (done ? 'Edited ' : 'Editing ') + (target ? basename(target) : 'file');
    }
    if (lower.includes('write') || lower.includes('create')) {
      const target = inp.Path || inp.path || inp.file_path || '';
      return (done ? 'Created ' : 'Creating ') + (target ? basename(target) : 'file');
    }
    if (lower.includes('read') || lower.includes('view')) {
      const target = inp.Path || inp.path || inp.file_path || '';
      return (done ? 'Read ' : 'Reading ') + (target ? basename(target) : 'file');
    }
    if (lower.includes('grep') || lower.includes('search') || lower.includes('find')) {
      const q = inp.query || inp.Query || inp.Pattern || '';
      return (done ? 'Searched ' : 'Searching ') + (q ? String(q).slice(0, 36) : 'workspace');
    }
    return (done ? '' : 'Running ') + rawName.replace(/_/g, ' ');
  }

  function formatTurnTimestamp(ts) {
    if (!ts) return 'just now';
    const secs = Math.max(0, Math.floor((Date.now() - Number(ts)) / 1000));
    if (secs < 45) return 'just now';
    const mins = Math.floor(secs / 60);
    if (mins < 60) return mins + 'm ago';
    const hrs = Math.floor(mins / 60);
    if (hrs < 24) return hrs + 'h ago';
    return Math.floor(hrs / 24) + 'd ago';
  }

  function renderTaskChecklistHtml(steps) {
    if (!Array.isArray(steps) || steps.length === 0) return '';
    return (
      '<div class="agy-task-card">' +
        steps.map((st) => {
          const s = String(st.status || 'pending').toLowerCase();
          const isDone = s === 'done' || s === 'completed';
          const isActive = s === 'in_progress' || s === 'running' || s === 'active';
          const cls = isDone ? 'is-done' : (isActive ? 'is-active' : 'is-pending');
          const ico = isDone ? CHECK_CIRCLE_SVG : (isActive ? DOT_MATRIX_HTML : CIRCLE_SVG);
          return (
            '<div class="agy-task-row ' + cls + '">' +
              '<span class="agy-task-ico">' + ico + '</span>' +
              '<span class="agy-task-text">' + escapeHtml(st.title) + '</span>' +
            '</div>'
          );
        }).join('') +
      '</div>'
    );
  }

  function renderStream(scrollToBottom) {
    if (state.turns.length === 0) {
      const first = greetingFirstName();
      const greeting = first
        ? ('Welcome back, ' + first + '. Where should we pick up?')
        : 'Welcome back. Where should we pick up?';
      els.stream.innerHTML =
        '<div class="agy-welcome">' +
          '<div class="agy-welcome-logo">' + renderMonochromeWelcomeLogoSvg('welcome') + '</div>' +
          '<h2>' + escapeHtml(greeting) + '</h2>' +
        '</div>';
      return;
    }

    els.stream.innerHTML = state.turns.map((turn, idx) => {
      const chipsHtml = turn.attachmentLabels && turn.attachmentLabels.length > 0
        ? '<div class="agy-turn-chips">' + turn.attachmentLabels.map((l) => '<span class="agy-mini-chip">' + escapeHtml(l) + '</span>').join('') + '</div>'
        : '';

      const tools = Array.isArray(turn.tools) ? turn.tools : [];
      const steps = Array.isArray(turn.steps) ? turn.steps : [];
      const isRunning = turn.status === 'running';

      // 1:1 Stage 1: Pure left-aligned `Thinking` metallic shimmer wave (Screenshot 4)
      const showPureThinking = isRunning && tools.length === 0 && steps.length === 0 && !turn.output;
      const thinkingWaveHtml = showPureThinking
        ? '<div class="agy-thinking-shimmer">Thinking</div>'
        : '';

      // Collapsible thought summary when thought text exists
      const thoughtHtml = turn.thinking && !showPureThinking
        ? '<details class="agy-step-details"><summary><span>Thought process</span><span class="agy-step-chev">&#x203a;</span></summary><pre class="agy-step-body">' + escapeHtml(turn.thinking) + '</pre></details>'
        : '';

      // 1:1 Stage 2: Live 2x2 4-dot Task Checklist Card (Screenshots 5 & 6)
      const taskCardHtml = renderTaskChecklistHtml(steps);

      // 1:1 Stage 3: Inline Borderless Activity Rows with live elapsed timer (Screenshots 5 & 6)
      const toolsHtml = tools.map((tl) => {
        const label = humanizeToolAction(tl);
        const body = [];
        if (tl.input != null) body.push('Input:\n' + formatJsonPreview(tl.input));
        if (tl.output != null) body.push('Output:\n' + formatJsonPreview(tl.output));
        const runningSecs = !tl.done && tl.startedAt ? Math.max(0, Math.floor((Date.now() - tl.startedAt) / 1000)) : null;
        const labelSpan = !tl.done
          ? '<span class="agy-thinking-shimmer">' + escapeHtml(label) + '</span>'
          : '<span>' + escapeHtml(label) + '</span>';
        const timerSpan = !tl.done && tl.startedAt
          ? '<span class="agy-step-timer" data-started-ms="' + tl.startedAt + '">' + runningSecs + 's</span>'
          : (tl.durationMs && tl.durationMs >= 1000 ? '<span class="agy-step-timer">' + Math.round(tl.durationMs / 1000) + 's</span>' : '');
        return (
          '<details class="agy-step-details">' +
            '<summary>' + labelSpan + timerSpan + '<span class="agy-step-chev">&#x203a;</span></summary>' +
            '<pre class="agy-step-body">' + escapeHtml(body.join('\n\n') || '(no output)') + '</pre>' +
          '</details>'
        );
      }).join('');

      const mdHtml = turn.output ? '<div class="agy-md">' + renderMarkdown(turn.output) + '</div>' : '';

      const localhostHits = extractLocalhostMatches(turn.output + '\n' + tools.map((t) => formatJsonPreview(t.output)).join('\n'));
      const localhostHtml = localhostHits.slice(0, 2).map((h) =>
        '<div class="agy-localhost-card">' +
          '<div class="agy-localhost-card-left"><span class="agy-live-dot"></span><span class="agy-localhost-url">http://localhost:' + h.port + escapeHtml(h.path) + '</span></div>' +
          '<button type="button" class="agy-mini-btn is-accent" data-open-port="' + h.port + '" data-open-path="' + escapeHtml(h.path) + '">Open Preview</button>' +
        '</div>'
      ).join('');

      const stderrTrim = cleanCliErrorText(turn.stderr || '');
      const stderrVerify = extractVerifyUrlFromText(stderrTrim);
      const showStderr = Boolean(stderrTrim) && (turn.status === 'failed' || turn.status === 'cancelled' || Boolean(stderrVerify) || (!turn.output && !isRunning));
      const stderrHtml = showStderr
        ? (stderrVerify || /eligibility check failed|not eligible/i.test(stderrTrim)
            ? renderErrorOrVerifyHtml(stderrTrim, stderrVerify)
            : '<pre class="agy-stderr">' + escapeHtml(stderrTrim) + '</pre>')
        : '';

      const errorsHtml = (turn.errors || []).map((e) => renderErrorOrVerifyHtml(e, null)).join('');

      const filesHtml = turn.files && turn.files.length > 0
        ? '<div class="agy-files-card"><span>' + turn.files.length + (turn.files.length === 1 ? ' file changed' : ' files changed') + '</span>' +
            '<div style="display:flex;gap:6px">' +
              (turn.files.some((f) => /\.html?$/i.test(f.path))
                ? '<button type="button" class="agy-mini-btn is-accent" data-preview-html="' + escapeHtml(turn.files.find((f) => /\.html?$/i.test(f.path)).path) + '">Preview HTML</button>'
                : '') +
              '<button type="button" class="agy-mini-btn" data-diff-path="' + escapeHtml(turn.files[0].absolute_path || turn.files[0].path) + '">Review</button>' +
            '</div>' +
          '</div>'
        : '';

      const footHtml = !isRunning
        ? '<div class="agy-turn-foot">' +
            (turn.output ? '<button type="button" class="agy-turn-act" data-copy-turn="' + idx + '" title="Copy">' + COPY_SVG + '</button>' : '') +
            '<button type="button" class="agy-turn-act" data-retry-turn="' + idx + '" title="Retry">' + RETRY_SVG + '</button>' +
            '<button type="button" class="agy-turn-act' + (turn.feedback === 'up' ? ' is-active' : '') + '" data-fb-turn="' + idx + '" data-fb-val="up" title="Helpful">' + THUMB_UP_SVG + '</button>' +
            '<button type="button" class="agy-turn-act' + (turn.feedback === 'down' ? ' is-active' : '') + '" data-fb-turn="' + idx + '" data-fb-val="down" title="Not helpful">' + THUMB_DOWN_SVG + '</button>' +
            '<span class="agy-turn-time">' + escapeHtml(formatTurnTimestamp(turn.createdAt)) + '</span>' +
          '</div>'
        : '';

      return (
        '<div class="agy-turn">' +
          '<div class="agy-user-bubble">' + escapeHtml(turn.prompt) + chipsHtml + '</div>' +
          '<div class="agy-assistant">' +
            thinkingWaveHtml +
            thoughtHtml +
            toolsHtml +
            taskCardHtml +
            mdHtml +
            localhostHtml +
            stderrHtml +
            errorsHtml +
            filesHtml +
            footHtml +
          '</div>' +
        '</div>'
      );
    }).join('');

    if (scrollToBottom) els.stream.scrollTop = els.stream.scrollHeight;
  }

  /* =========================================================================
   * Localhost Live Preview Browser + DevTools Console
   * ========================================================================= */
  async function scanLocalhostPorts() {
    try {
      const extras = Array.from(state.hintedPorts).join(',');
      const q = extras ? ('?extra=' + encodeURIComponent(extras)) : '';
      const resp = await apiFetch('/api/localhost/ports' + q, { method: 'GET' });
      if (!resp.ok) return;
      const data = await resp.json().catch(() => ({}));
      state.detectedPorts = Array.isArray(data.ports) ? data.ports : [];
      renderDetectedPorts();
    } catch (_) {}
  }

  function renderDetectedPorts() {
    const ports = state.detectedPorts;
    const has = ports.length > 0;
    els.sbPortDot.classList.toggle('is-hidden', !has);
    els.tabPortDot.classList.toggle('is-hidden', !has);
    els.livePortPill.classList.toggle('is-hidden', !has);
    if (has) {
      const first = ports[0].port;
      els.livePortText.textContent = ':' + first;
    }
    syncAuxBadge();

    if (!has) {
      els.prevPortsList.innerHTML = '<span style="font-size:11.5px;color:var(--agy-fg-subtle);white-space:nowrap">Tidak ada port localhost aktif</span>';
      return;
    }
    const activePort = state.previewTarget && state.previewTarget.kind === 'port' ? state.previewTarget.port : null;
    els.prevPortsList.innerHTML = ports.map((p) =>
      '<span class="agy-port-chip' + (activePort === p.port ? ' is-active' : '') + '">' +
        '<button type="button" class="agy-port-open" data-select-port="' + p.port + '">' +
          '<span class="agy-live-dot"></span>:' + p.port +
        '</button>' +
        '<button type="button" class="agy-port-stop" data-stop-port="' + p.port + '" title="Matikan server port ' + p.port + '" aria-label="Stop port ' + p.port + '">&#x2715;</button>' +
      '</span>'
    ).join('');
  }

  async function stopLocalhostPort(port) {
    const p = Number(port);
    if (!Number.isFinite(p) || p < 1024) return;
    try {
      const resp = await apiFetch('/api/localhost/ports/' + p + '/stop', { method: 'POST' });
      const data = await resp.json().catch(() => ({}));
      state.hintedPorts.delete(p);
      if (state.previewTarget && state.previewTarget.kind === 'port' && state.previewTarget.port === p) {
        state.previewTarget = null;
        els.prevIframe.src = 'about:blank';
        els.prevIframe.classList.add('is-hidden');
        els.prevEmpty.classList.remove('is-hidden');
      }
      await scanLocalhostPorts();
      showToast(data.stopped ? ('Server :' + p + ' dimatikan.') : (data.message || ('Port :' + p + ' sudah tidak aktif.')), false);
    } catch (err) {
      showToast('Gagal mematikan :' + p + ': ' + err.message, true);
    }
  }

  function openLocalhostPreview(port, subPath) {
    const p = Number(port);
    if (!Number.isFinite(p) || p < 1024 || p > 65535) {
      showToast('Port localhost harus antara 1024–65535.', true);
      return;
    }
    const cleanSub = (subPath || '/').startsWith('/') ? (subPath || '/') : ('/' + subPath);
    state.hintedPorts.add(p);
    state.previewTarget = { kind: 'port', port: p, path: cleanSub };
    setAuxOpen(true, 'preview');
    loadActivePreview();
  }

  function openHtmlPreview(relPath) {
    const clean = String(relPath || '').replace(/^\/+/, '');
    if (!clean) return;
    state.previewTarget = { kind: 'html', relPath: clean };
    setAuxOpen(true, 'preview');
    loadActivePreview();
  }

  function loadActivePreview() {
    const t = state.previewTarget;
    if (!t) return;
    state.previewLogs = [];
    renderPreviewConsole();

    let src = '';
    let display = '';
    if (t.kind === 'html') {
      const ws = getWorkspace();
      const tok = getSessionToken();
      const enc = t.relPath.split('/').map(encodeURIComponent).join('/');
      const params = new URLSearchParams({ debug: '1', _t: String(Date.now()) });
      if (ws) params.set('workspace', ws);
      if (tok) params.set('token', tok);
      src = '/api/preview/' + enc + '?' + params.toString();
      display = t.relPath;
    } else {
      const sub = t.path || '/';
      if (state.previewMode === 'proxy') {
        const tok = getSessionToken();
        const sep = sub.includes('?') ? '&' : '?';
        src = '/proxy/localhost/' + t.port + sub + (tok ? (sep + 'token=' + encodeURIComponent(tok) + '&_t=' + Date.now()) : (sep + '_t=' + Date.now()));
      } else {
        src = 'http://127.0.0.1:' + t.port + sub;
      }
      display = 'http://localhost:' + t.port + sub;
    }

    els.prevUrlInput.value = display;
    els.prevEmpty.classList.add('is-hidden');
    els.prevIframe.classList.remove('is-hidden');
    els.prevIframe.src = src;
    renderDetectedPorts();
    applyPreviewViewport();
  }

  function handlePreviewUrlSubmit(rawInput) {
    const val = String(rawInput || '').trim();
    if (!val) return;
    if (/^\d{4,5}$/.test(val)) {
      openLocalhostPreview(Number(val), '/');
      return;
    }
    const m = val.match(/^(?:https?:\/\/)?(?:localhost|127\.0\.0\.1):(\d{4,5})(\/.*)?$/i);
    if (m) {
      openLocalhostPreview(Number(m[1]), m[2] || '/');
      return;
    }
    if (/\.html?$/i.test(val)) {
      openHtmlPreview(val);
      return;
    }
    showToast('Masukkan port (mis. 5173), localhost:3000, atau file .html', true);
  }

  function applyPreviewViewport() {
    els.prevViewportBtn.textContent = state.previewDesktop ? 'Desktop' : 'Mobile';
    els.prevViewportBtn.classList.toggle('is-active', state.previewDesktop);
    els.prevIframe.classList.toggle('is-desktop', state.previewDesktop);
    if (state.previewDesktop) {
      const stageW = els.prevIframe.parentElement ? els.prevIframe.parentElement.clientWidth : 380;
      const scale = Math.min(1, Math.max(0.32, stageW / 1024));
      els.prevIframe.style.transform = 'scale(' + scale.toFixed(3) + ')';
      els.prevIframe.style.height = (100 / scale).toFixed(1) + '%';
    } else {
      els.prevIframe.style.transform = '';
      els.prevIframe.style.height = '100%';
    }
  }

  function renderPreviewConsole() {
    const errCount = state.previewLogs.filter((l) => l.level === 'error').length;
    els.prevErrCount.textContent = String(errCount);
    els.prevErrCount.classList.toggle('is-hidden', errCount === 0);
    els.prevFixBtn.classList.toggle('is-hidden', errCount === 0);

    if (state.previewLogs.length === 0) {
      els.prevConsoleBody.innerHTML = '<div class="agy-console-line" style="color:var(--agy-fg-subtle)">Console siap — aktifkan mode Proxy + Log atau buka file HTML untuk menangkap console.log &amp; JS error.</div>';
      return;
    }
    els.prevConsoleBody.innerHTML = state.previewLogs.map((l) =>
      '<div class="agy-console-line is-' + escapeHtml(l.level) + '">[' + escapeHtml(l.level.toUpperCase()) + '] ' + escapeHtml(l.text) + '</div>'
    ).join('');
    els.prevConsoleBody.scrollTop = els.prevConsoleBody.scrollHeight;
  }

  async function refreshQuickHtmlFiles() {
    const ws = getWorkspace();
    if (!ws) return;
    try {
      const resp = await apiFetch('/api/agent/files?' + new URLSearchParams({ q: '', workspace: ws, limit: '40' }).toString(), { method: 'GET' });
      if (!resp.ok) return;
      const items = await resp.json().catch(() => []);
      const htmlFiles = (Array.isArray(items) ? items : []).filter((f) => !f.is_dir && /\.html?$/i.test(f.relative_path || f.name || '')).slice(0, 6);
      if (htmlFiles.length === 0) {
        els.prevQuickFiles.innerHTML = '';
        return;
      }
      els.prevQuickFiles.innerHTML = htmlFiles.map((f) =>
        '<button type="button" class="agy-mini-btn" data-quick-html="' + escapeHtml(f.relative_path || f.name) + '">Preview ' + escapeHtml(f.relative_path || f.name) + '</button>'
      ).join('');
    } catch (_) {}
  }

  /* =========================================================================
   * Files Explorer, Inline Editor & Changes/Diffs
   * ========================================================================= */
  async function loadFilesDir(dir) {
    const target = dir || getWorkspace() || '/';
    state.filesCwd = target;
    els.filesCwd.textContent = target;
    els.fileList.innerHTML = '<div class="agy-note">Loading…</div>';
    try {
      const resp = await apiFetch('/api/fs/rpc', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ method: 'fs.readDirectory', params: { path: target } })
      });
      const data = await resp.json().catch(() => ({}));
      if (!resp.ok || !data.ok) {
        els.fileList.innerHTML = '<div class="agy-note">' + escapeHtml(data.message || 'Folder tidak dapat dibaca.') + '</div>';
        return;
      }
      const entries = (Array.isArray(data.result) ? data.result : []).sort((a, b) => {
        const da = (a.type & 2) !== 0 ? 0 : 1;
        const db = (b.type & 2) !== 0 ? 0 : 1;
        return da - db || String(a.name).localeCompare(String(b.name));
      });
      if (entries.length === 0) {
        els.fileList.innerHTML = '<div class="agy-note">Folder kosong.</div>';
        return;
      }
      const sep = target.endsWith('/') ? '' : '/';
      els.fileList.innerHTML = entries.map((e) => {
        const isDir = (e.type & 2) !== 0;
        const full = target + sep + e.name;
        const isHtml = !isDir && /\.html?$/i.test(e.name);
        return (
          '<div class="agy-file-row">' +
            '<button type="button" class="agy-file-open-btn" data-file-open="' + escapeHtml(full) + '" data-file-dir="' + (isDir ? '1' : '0') + '">' +
              '<span class="agy-chip-badge">' + (isDir ? 'DIR' : 'FILE') + '</span>' +
              '<span style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap;flex:1">' + escapeHtml(e.name) + '</span>' +
              (!isDir ? '<span style="font-size:11px;color:var(--agy-fg-subtle)">' + escapeHtml(formatBytes(e.size)) + '</span>' : '') +
            '</button>' +
            (isHtml ? '<button type="button" class="agy-mini-btn is-accent" data-file-preview="' + escapeHtml(full) + '">View</button>' : '') +
            '<button type="button" class="agy-mini-btn" data-file-attach="' + escapeHtml(full) + '" title="Attach to chat">+</button>' +
          '</div>'
        );
      }).join('');
    } catch (err) {
      els.fileList.innerHTML = '<div class="agy-note">' + escapeHtml(err.message) + '</div>';
    }
  }

  async function openFileInEditor(absPath) {
    try {
      const resp = await apiFetch('/api/fs/rpc', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ method: 'fs.readFile', params: { path: absPath, encoding: 'utf8' } })
      });
      const data = await resp.json().catch(() => ({}));
      if (!resp.ok || !data.ok) {
        showToast(data.message || 'Gagal membuka file.', true);
        return;
      }
      state.editorFilePath = absPath;
      els.editorFilename.textContent = basename(absPath);
      els.editorTextarea.value = (data.result && data.result.content) || '';
      els.filesTreeView.classList.add('is-hidden');
      els.filesChangesView.classList.add('is-hidden');
      els.filesEditorView.classList.remove('is-hidden');
    } catch (err) {
      showToast('Gagal membaca file: ' + err.message, true);
    }
  }

  async function saveEditorFile() {
    if (!state.editorFilePath) return;
    try {
      const resp = await apiFetch('/api/fs/rpc', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          method: 'fs.writeFile',
          params: { path: state.editorFilePath, content: els.editorTextarea.value, encoding: 'utf8', create: true, overwrite: true, atomic: true }
        })
      });
      if (resp.ok) showToast('File disimpan: ' + basename(state.editorFilePath), false);
      else showToast('Gagal menyimpan file.', true);
    } catch (err) {
      showToast('Error menyimpan: ' + err.message, true);
    }
  }

  function renderChangesList() {
    const files = state.pendingReviewFiles;
    if (files.length === 0) {
      els.changesList.innerHTML = '<div class="agy-note">Belum ada perubahan file dari sesi agent ini.</div>';
      return;
    }
    els.changesList.innerHTML = files.map((f) => {
      const g = gitBadgeFor(f.status);
      return (
        '<div class="agy-file-row">' +
          '<button type="button" class="agy-file-open-btn" data-diff-path="' + escapeHtml(f.absolute_path || f.path) + '">' +
            '<span class="agy-git-tag ' + g.cls + '">' + g.letter + '</span>' +
            '<span style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap;flex:1">' + escapeHtml(f.path) + '</span>' +
            '<span style="color:#8ab4f8;font-size:11.5px">Diff</span>' +
          '</button>' +
        '</div>'
      );
    }).join('');
  }

  function switchFilesSubTab(sub) {
    state.filesSubTab = sub;
    els.filesTabTree.classList.toggle('is-active', sub === 'tree');
    els.filesTabChanges.classList.toggle('is-active', sub === 'changes');
    els.filesEditorView.classList.add('is-hidden');
    els.filesTreeView.classList.toggle('is-hidden', sub !== 'tree');
    els.filesChangesView.classList.toggle('is-hidden', sub !== 'changes');
    if (sub === 'changes') renderChangesList();
  }

  async function openDiffModal(filePath) {
    els.modalRoot.innerHTML =
      '<div class="agy-modal"><div class="agy-modal-head"><span class="agy-modal-title">' + escapeHtml(filePath) + '</span>' +
      '<button type="button" class="agy-icon-btn" data-close-modal="1">&#x2715;</button></div><div class="agy-modal-body"><div class="agy-note">Loading diff…</div></div></div>';
    els.modalRoot.classList.add('is-open');
    try {
      const params = new URLSearchParams({ path: filePath });
      const ws = getWorkspace();
      if (ws) params.set('workspace', ws);
      const resp = await apiFetch('/api/fs/diff?' + params.toString(), { method: 'GET' });
      const data = await resp.json().catch(() => ({}));
      if (!resp.ok) {
        els.modalRoot.querySelector('.agy-modal-body').innerHTML = '<div class="agy-note">' + escapeHtml(data.message || 'Gagal memuat diff.') + '</div>';
        return;
      }
      state.currentDiff = data;
      renderDiffModal();
    } catch (err) {
      const b = els.modalRoot.querySelector('.agy-modal-body');
      if (b) b.innerHTML = '<div class="agy-note">' + escapeHtml(err.message) + '</div>';
    }
  }

  function renderDiffModal() {
    const data = state.currentDiff;
    if (!data) return;
    let bodyHtml;
    if (data.is_binary) {
      bodyHtml = '<div class="agy-note">File biner tidak dapat ditampilkan sebagai diff teks.</div>';
    } else {
      const diff = computeLineDiff(data.original || '', data.modified || '');
      if (diff.truncated) {
        bodyHtml = '<div class="agy-note">File terlalu besar untuk diff inline.</div>';
      } else if (diff.rows.length === 0) {
        bodyHtml = '<div class="agy-note">Tidak ada perubahan teks.</div>';
      } else if (state.diffMode === 'split') {
        bodyHtml = '<table class="agy-diff-table"><tbody>' + diff.rows.map((r) =>
          '<tr><td class="agy-diff-ln">' + (r.oldLine || '') + '</td><td class="' + (r.kind === 'del' ? 'agy-diff-del' : '') + '">' + escapeHtml(r.oldText) + '</td>' +
          '<td class="agy-diff-ln">' + (r.newLine || '') + '</td><td class="' + (r.kind === 'add' ? 'agy-diff-add' : '') + '">' + escapeHtml(r.newText) + '</td></tr>'
        ).join('') + '</tbody></table>';
      } else {
        bodyHtml = '<table class="agy-diff-table"><tbody>' + diff.rows.map((r) => {
          const cls = r.kind === 'add' ? 'agy-diff-add' : (r.kind === 'del' ? 'agy-diff-del' : '');
          const sign = r.kind === 'add' ? '+ ' : (r.kind === 'del' ? '- ' : '  ');
          return '<tr class="' + cls + '"><td class="agy-diff-ln">' + (r.oldLine || '') + '</td><td class="agy-diff-ln">' + (r.newLine || '') + '</td><td>' + sign + escapeHtml(r.kind === 'del' ? r.oldText : r.newText) + '</td></tr>';
        }).join('') + '</tbody></table>';
      }
    }
    els.modalRoot.innerHTML =
      '<div class="agy-modal">' +
        '<div class="agy-modal-head">' +
          '<span class="agy-modal-title">' + escapeHtml(data.relative_path || data.path) + (data.is_new ? ' (new)' : '') + '</span>' +
          '<div class="agy-modal-actions">' +
            '<button type="button" class="agy-mini-btn" id="agy-diff-mode-btn">' + (state.diffMode === 'split' ? 'Unified' : 'Split') + '</button>' +
            '<button type="button" class="agy-icon-btn" data-close-modal="1">&#x2715;</button>' +
          '</div>' +
        '</div>' +
        '<div class="agy-modal-body" style="padding:8px">' + bodyHtml + '</div>' +
      '</div>';
    const btn = document.getElementById('agy-diff-mode-btn');
    if (btn) btn.onclick = () => { state.diffMode = state.diffMode === 'split' ? 'unified' : 'split'; renderDiffModal(); };
  }

  /* =========================================================================
   * 1:1 Termux Mobile + Ubuntu 24.04 LTS Terminal Controller Bridge
   * ========================================================================= */
  function ensureTermuxMounted() {
    if (state.termux) return state.termux;
    if (!els.termuxMount || typeof window.SingularityTermux !== 'function') return null;
    state.termux = new window.SingularityTermux({
      mountEl: els.termuxMount,
      apiFetch,
      buildWsUrl,
      getWorkspace,
      onToast: showToast,
      onPortsDetected: (chunk) => {
        const hits = notePortsFromText(stripAnsiLite(chunk));
        if (hits.length > 0) {
          state.termDetectedPort = hits[0];
          state.termux.showDetectedPort(hits[0].port, 'Server terdeteksi di localhost:' + hits[0].port);
        }
      }
    });
    const openBtn = els.termuxMount.querySelector('#tmx-port-open');
    if (openBtn) {
      openBtn.addEventListener('click', () => {
        if (state.termDetectedPort) openLocalhostPreview(state.termDetectedPort.port, state.termDetectedPort.path);
      });
    }
    return state.termux;
  }

  async function ensureInteractiveTerminal(forceRestart) {
    const tmx = ensureTermuxMounted();
    if (!tmx) return;
    if (forceRestart) {
      await tmx.createSession('ubuntu');
    } else {
      await tmx.ensureReadyAndOpen();
    }
  }

  async function sendTerminalCommand(cmd) {
    const tmx = ensureTermuxMounted();
    if (!tmx) return;
    await tmx.sendCommand(cmd);
  }

  /* =========================================================================
   * Run & Debug Workbench (HTML / Node / TS / Python 3 / Go / Yaegi / Bash)
   * ========================================================================= */
  function renderRunStepBar(kind) {
    state.runDebuggerKind = kind || 'node';
    const cmds = kind === 'pdb'
      ? [{ c: 'c', l: 'Cont (c)' }, { c: 'n', l: 'Next (n)' }, { c: 's', l: 'Step (s)' }, { c: 'r', l: 'Return' }, { c: 'w', l: 'Where' }, { c: 'l', l: 'List' }]
      : [{ c: 'c', l: 'Cont (c)' }, { c: 'n', l: 'Next (n)' }, { c: 's', l: 'Step (s)' }, { c: 'o', l: 'Out (o)' }, { c: 'bt', l: 'Stack' }, { c: 'list(8)', l: 'List' }];
    els.runStepBar.innerHTML = cmds.map((x) => '<button type="button" class="agy-mini-btn" data-dbg-cmd="' + escapeHtml(x.c) + '">' + escapeHtml(x.l) + '</button>').join('');
  }

  function setRunStatus(text, kind) {
    els.runStatus.textContent = text;
    els.runStatus.className = 'agy-run-status' + (kind ? ' is-' + kind : '');
    els.runStop.disabled = !state.runActive;
    els.runStepBar.classList.toggle('is-hidden', !(state.runActive && state.runDebugActive));
  }

  async function readWsText(absPath) {
    try {
      const resp = await apiFetch('/api/fs/rpc', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ method: 'fs.readFile', params: { path: absPath, encoding: 'utf8' } })
      });
      const data = await resp.json().catch(() => null);
      if (resp.ok && data && data.ok && data.result && typeof data.result.content === 'string') return data.result.content;
    } catch (_) {}
    return null;
  }

  async function scanRunTargets() {
    const ws = (getWorkspace() || '').replace(/\/+$/, '');
    const list = [];
    const seen = new Set();
    const push = (t) => { if (!seen.has(t.id)) { seen.add(t.id); list.push(t); } };

    if (ws) {
      const pkgRaw = await readWsText(ws + '/package.json');
      if (pkgRaw) {
        try {
          const pkg = JSON.parse(pkgRaw);
          if (pkg && pkg.scripts) {
            Object.keys(pkg.scripts).forEach((name) => {
              push({ id: 'pkg:' + name, kind: 'command', command: String(pkg.scripts[name]), label: 'npm run ' + name + ' (' + String(pkg.scripts[name]).slice(0, 28) + ')' });
            });
          }
        } catch (_) {}
      }

      const goMod = await readWsText(ws + '/go.mod');
      if (goMod) push({ id: 'go:build', kind: 'command', command: 'go vet ./... && go build ./...', label: 'Go: go vet && go build ./...' });

      try {
        const resp = await apiFetch('/api/agent/files?' + new URLSearchParams({ q: '', workspace: ws, limit: '80' }).toString(), { method: 'GET' });
        const items = resp.ok ? await resp.json().catch(() => []) : [];
        (Array.isArray(items) ? items : [])
          .filter((f) => f && !f.is_dir && RUNNABLE_EXT_RE.test(f.relative_path || f.name || ''))
          .sort((a, b) => {
            const re = /^(index\.html?|main\.(py|go|js|ts)|app\.(py|js|ts)|server\.(js|ts|py|go))$/i;
            return (re.test(a.name || '') ? 0 : 1) - (re.test(b.name || '') ? 0 : 1) || (a.relative_path || '').localeCompare(b.relative_path || '');
          })
          .forEach((f) => {
            const rel = f.relative_path || f.name;
            const prefix = /\.html?$/i.test(rel) ? 'HTML: ' : (/\.py$/i.test(rel) ? 'Python: ' : (/\.go$/i.test(rel) ? 'Go: ' : (/\.ts$/i.test(rel) ? 'TS: ' : (/\.sh$/i.test(rel) ? 'Bash: ' : 'Node: '))));
            push({ id: 'file:' + rel, kind: /\.html?$/i.test(rel) ? 'html' : 'file', relPath: rel, label: prefix + rel });
          });
      } catch (_) {}
    }

    push({ id: 'custom', kind: 'custom', label: 'Custom command (npm / python3 / go / bash)…' });
    state.runTargets = list;
    if (!state.runSelectedId || !list.some((t) => t.id === state.runSelectedId)) state.runSelectedId = list[0].id;
    els.runTarget.innerHTML = list.map((t) => '<option value="' + escapeHtml(t.id) + '"' + (t.id === state.runSelectedId ? ' selected' : '') + '>' + escapeHtml(t.label) + '</option>').join('');
    els.runCustomRow.classList.toggle('is-hidden', state.runSelectedId !== 'custom');
  }

  function buildRunPlan(target, debugMode) {
    if (!target) return null;
    if (target.kind === 'custom') {
      const cmd = (els.runCustomCmd.value || '').trim();
      return cmd ? { type: 'pty', command: cmd } : null;
    }
    if (target.kind === 'command') return { type: 'pty', command: target.command };
    if (target.kind === 'html') return { type: 'html', relPath: target.relPath };
    const rel = target.relPath || '';
    const q = shellSingleQuote(rel);
    if (/\.py$/i.test(rel)) return { type: 'pty', command: (debugMode ? 'python3 -m pdb ' : 'python3 ') + q, interactiveDebug: Boolean(debugMode), dbgKind: 'pdb' };
    if (/\.go$/i.test(rel)) {
      const goCmd = 'if command -v yaegi >/dev/null 2>&1; then yaegi ' + q + '; else go run ' + q + '; fi';
      return { type: 'pty', command: debugMode ? ('go vet ' + q + ' && ' + goCmd) : goCmd };
    }
    if (/\.sh$/i.test(rel)) return { type: 'pty', command: (debugMode ? 'bash -x ' : 'bash ') + q };
    if (/\.ts$/i.test(rel)) return { type: 'pty', command: (debugMode ? 'node inspect --experimental-strip-types ' : 'node --experimental-strip-types --enable-source-maps ') + q, interactiveDebug: Boolean(debugMode), dbgKind: 'node' };
    return { type: 'pty', command: (debugMode ? 'node inspect ' : 'node --enable-source-maps ') + q, interactiveDebug: Boolean(debugMode), dbgKind: 'node' };
  }

  async function stopRunProcess() {
    clearInterval(state.runPollTimer);
    state.runPollTimer = null;
    if (state.runWs) {
      try {
        if (state.runWs.readyState === WebSocket.OPEN) state.runWs.send(JSON.stringify({ type: 'signal', signal: 'SIGINT' }));
        state.runWs.close();
      } catch (_) {}
      state.runWs = null;
    }
    if (state.runSessionId) {
      const sid = state.runSessionId;
      state.runSessionId = null;
      try { await apiFetch('/api/pty/sessions/' + encodeURIComponent(sid), { method: 'DELETE' }); } catch (_) {}
    }
    state.runActive = false;
    state.runDebugActive = false;
    setRunStatus('Stopped', '');
  }

  function finishRunSession(code) {
    clearInterval(state.runPollTimer);
    state.runPollTimer = null;
    if (!state.runActive) return;
    state.runActive = false;
    state.runDebugActive = false;
    const ok = code === 0 || code == null;
    state.runConsoleText += '\n--- Exited with code ' + (code == null ? '?' : code) + ' ---\n';
    els.runConsole.textContent = state.runConsoleText;
    els.runConsole.scrollTop = els.runConsole.scrollHeight;
    setRunStatus(ok ? 'Exited (0)' : ('Exit ' + code), ok ? '' : 'error');
    if (!ok) els.runFixBar.classList.remove('is-hidden');
  }

  async function syncRunSnapshot(sid, header) {
    try {
      const resp = await apiFetch('/api/pty/sessions/' + encodeURIComponent(sid) + '/output?strip_ansi=true&max_bytes=65536', { method: 'GET' });
      if (!resp.ok) return null;
      const data = await resp.json();
      if (data && typeof data.output === 'string') {
        const full = header + data.output;
        if (full.length > state.runConsoleText.length || !state.runReceivedWs) {
          state.runConsoleText = full;
          els.runConsole.textContent = full;
          els.runConsole.scrollTop = els.runConsole.scrollHeight;
        }
      }
      if (data && data.alive === false && state.runActive && state.runSessionId === sid) {
        finishRunSession(data.exit_code);
      }
      return data;
    } catch (_) {
      return null;
    }
  }

  async function startRunTarget(debugMode) {
    const target = state.runTargets.find((t) => t.id === state.runSelectedId);
    const plan = buildRunPlan(target, debugMode);
    if (!plan) {
      showToast('Pilih file atau masukkan command terlebih dahulu.', true);
      return;
    }
    els.runFixBar.classList.add('is-hidden');
    state.runLastLabel = target.label;

    if (plan.type === 'html') {
      openHtmlPreview(plan.relPath);
      return;
    }

    await stopRunProcess();
    if (plan.dbgKind) renderRunStepBar(plan.dbgKind);
    const header = '$ ' + plan.command + '\n';
    state.runConsoleText = header;
    els.runConsole.textContent = header;
    state.runReceivedWs = false;

    const sid = 'run-' + Date.now().toString(36) + Math.random().toString(36).slice(2, 5);
    try {
      const resp = await apiFetch('/api/pty/sessions', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ session_id: sid, cwd: getWorkspace() || undefined, cols: 84, rows: 26, command: plan.command })
      });
      const info = await resp.json().catch(() => ({}));
      if (!resp.ok) {
        state.runConsoleText += '\n[Error] ' + (info.message || ('HTTP ' + resp.status)) + '\n';
        els.runConsole.textContent = state.runConsoleText;
        setRunStatus('Failed', 'error');
        els.runFixBar.classList.remove('is-hidden');
        return;
      }
      const activeSid = info.session_id || sid;
      state.runSessionId = activeSid;
      state.runActive = true;
      state.runDebugActive = Boolean(plan.interactiveDebug);
      setRunStatus(plan.interactiveDebug ? 'Debugging' : 'Running', 'running');

      const ws = new WebSocket(buildWsUrl('/ws/pty/' + encodeURIComponent(activeSid), { replay: 'true' }));
      ws.binaryType = 'arraybuffer';
      state.runWs = ws;
      const decoder = new TextDecoder('utf-8', { fatal: false });

      ws.onmessage = (evt) => {
        if (evt.data instanceof ArrayBuffer) {
          state.runReceivedWs = true;
          const text = stripAnsiLite(decoder.decode(evt.data, { stream: true }));
          if (text) {
            state.runConsoleText += text;
            if (state.runConsoleText.length > 64000) state.runConsoleText = state.runConsoleText.slice(-48000);
            els.runConsole.textContent = state.runConsoleText;
            els.runConsole.scrollTop = els.runConsole.scrollHeight;
            const hits = notePortsFromText(text);
            if (hits.length > 0) {
              showToast('Localhost :' + hits[0].port + ' siap — membuka Live Preview…', false);
              window.setTimeout(() => openLocalhostPreview(hits[0].port, hits[0].path), 500);
            }
          }
          return;
        }
        try {
          const msg = JSON.parse(evt.data);
          if (msg.type === 'exit') finishRunSession(msg.exit_code);
        } catch (_) {}
      };

      ws.onclose = () => {
        if (state.runWs === ws) state.runWs = null;
        if (state.runSessionId === activeSid) {
          syncRunSnapshot(activeSid, header).then((snap) => {
            if (state.runSessionId === activeSid && state.runActive && (!snap || snap.alive === false)) {
              finishRunSession(snap ? snap.exit_code : 0);
            }
          });
        }
      };

      window.setTimeout(() => {
        if (state.runSessionId === activeSid && !state.runReceivedWs) syncRunSnapshot(activeSid, header);
      }, 480);
    } catch (err) {
      state.runConsoleText += '\n[Error] ' + err.message + '\n';
      els.runConsole.textContent = state.runConsoleText;
      setRunStatus('Error', 'error');
      els.runFixBar.classList.remove('is-hidden');
    }
  }

  /* =========================================================================
   * Workspace Browser, Git Clone & Settings/Runtimes Modals
   * ========================================================================= */
  async function openFolderBrowserModal(startDir, mode) {
    closePopover();
    const isWorkspacePick = mode === 'workspace';
    let curDir = startDir || getWorkspace() || '/';

    els.modalRoot.innerHTML =
      '<div class="agy-modal">' +
        '<div class="agy-modal-head">' +
          '<span class="agy-modal-title">' + (isWorkspacePick ? 'Open Project Folder' : 'Attach File or Folder') + '</span>' +
          '<button type="button" class="agy-icon-btn" data-close-modal="1">&#x2715;</button>' +
        '</div>' +
        '<div class="agy-path-bar" style="flex-wrap:wrap">' +
          '<button type="button" class="agy-mini-btn" id="agy-fb-up">.. Up</button>' +
          '<button type="button" class="agy-mini-btn" id="agy-fb-ws">Workspace</button>' +
          '<button type="button" class="agy-mini-btn" id="agy-fb-sd">/storage/emulated/0</button>' +
          '<button type="button" class="agy-mini-btn" id="agy-fb-mkdir">+ Folder</button>' +
          '<button type="button" class="agy-mini-btn is-accent" id="agy-fb-use">' + (isWorkspacePick ? 'Open This Folder' : '+ Attach Folder') + '</button>' +
        '</div>' +
        '<div class="agy-path-bar"><span class="agy-path-text" id="agy-fb-path">' + escapeHtml(curDir) + '</span></div>' +
        '<div class="agy-modal-body" style="padding:8px" id="agy-fb-list"><div class="agy-note">Loading…</div></div>' +
      '</div>';
    els.modalRoot.classList.add('is-open');

    const pathEl = document.getElementById('agy-fb-path');
    const listEl = document.getElementById('agy-fb-list');

    async function load(dir) {
      curDir = dir;
      pathEl.textContent = dir;
      listEl.innerHTML = '<div class="agy-note">Loading…</div>';
      try {
        const resp = await apiFetch('/api/fs/rpc', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ method: 'fs.readDirectory', params: { path: dir } })
        });
        const data = await resp.json().catch(() => ({}));
        if (!resp.ok || !data.ok) {
          listEl.innerHTML = '<div class="agy-note">' + escapeHtml(data.message || 'Folder tidak dapat dibaca.') + '</div>';
          return;
        }
        const entries = (Array.isArray(data.result) ? data.result : []).sort((a, b) => ((a.type & 2) ? 0 : 1) - ((b.type & 2) ? 0 : 1) || String(a.name).localeCompare(String(b.name)));
        const sep = dir.endsWith('/') ? '' : '/';
        listEl.innerHTML = entries.length === 0
          ? '<div class="agy-note">Folder kosong.</div>'
          : entries.map((e) => {
              const isDir = (e.type & 2) !== 0;
              const full = dir + sep + e.name;
              return (
                '<div class="agy-file-row">' +
                  '<button type="button" class="agy-file-open-btn" data-fb-open="' + escapeHtml(full) + '" data-fb-dir="' + (isDir ? '1' : '0') + '">' +
                    '<span class="agy-chip-badge">' + (isDir ? 'DIR' : 'FILE') + '</span>' +
                    '<span style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap;flex:1">' + escapeHtml(e.name) + '</span>' +
                  '</button>' +
                  (!isWorkspacePick ? '<button type="button" class="agy-mini-btn" data-fb-pick="' + escapeHtml(full) + '">Attach</button>' : '') +
                '</div>'
              );
            }).join('');
      } catch (err) {
        listEl.innerHTML = '<div class="agy-note">' + escapeHtml(err.message) + '</div>';
      }
    }

    document.getElementById('agy-fb-up').onclick = () => load(parentDir(curDir));
    document.getElementById('agy-fb-ws').onclick = () => load(getWorkspace() || '/');
    document.getElementById('agy-fb-sd').onclick = () => load('/storage/emulated/0');
    document.getElementById('agy-fb-mkdir').onclick = async () => {
      const name = window.prompt('Nama folder baru:');
      if (!name || !name.trim()) return;
      const sep = curDir.endsWith('/') ? '' : '/';
      await apiFetch('/api/fs/rpc', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ method: 'fs.mkdir', params: { path: curDir + sep + name.trim(), recursive: true } })
      });
      load(curDir);
    };
    document.getElementById('agy-fb-use').onclick = async () => {
      if (isWorkspacePick) {
        setWorkspace(curDir);
        closeModal();
        showToast('Workspace aktif: ' + basename(curDir), false);
      } else {
        await addAttachmentPaths([curDir]);
        closeModal();
      }
    };
    listEl.onclick = async (e) => {
      const pick = e.target.closest('[data-fb-pick]');
      if (pick) { await addAttachmentPaths([pick.getAttribute('data-fb-pick')]); return; }
      const open = e.target.closest('[data-fb-open]');
      if (!open) return;
      const p = open.getAttribute('data-fb-open');
      if (open.getAttribute('data-fb-dir') === '1') load(p);
      else if (!isWorkspacePick) { await addAttachmentPaths([p]); closeModal(); }
    };
    await load(curDir);
  }

  function openGitCloneModal() {
    if (!isWideViewport()) setSidebarOpen(false);
    els.modalRoot.innerHTML =
      '<div class="agy-modal" style="max-width:460px">' +
        '<div class="agy-modal-head">' +
          '<span class="agy-modal-title">Clone Git Repository</span>' +
          '<button type="button" class="agy-icon-btn" data-close-modal="1">&#x2715;</button>' +
        '</div>' +
        '<div class="agy-modal-body">' +
          '<form class="agy-form-stack" id="agy-clone-form">' +
            '<label class="agy-form-label">Repository HTTPS URL<input type="url" id="agy-clone-url" class="agy-input" placeholder="https://github.com/user/repo.git" required /></label>' +
            '<label class="agy-form-label">Folder Name (opsional)<input type="text" id="agy-clone-dir" class="agy-input" placeholder="otomatis dari nama repo" /></label>' +
            '<div id="agy-clone-status" class="agy-note is-hidden" style="padding:8px"></div>' +
            '<button type="submit" class="agy-mini-btn is-accent" id="agy-clone-submit" style="height:40px;font-size:13.5px">Clone &amp; Open Project</button>' +
          '</form>' +
        '</div>' +
      '</div>';
    els.modalRoot.classList.add('is-open');

    document.getElementById('agy-clone-form').onsubmit = async (e) => {
      e.preventDefault();
      const url = document.getElementById('agy-clone-url').value.trim();
      const dirName = document.getElementById('agy-clone-dir').value.trim();
      const statusEl = document.getElementById('agy-clone-status');
      const submitBtn = document.getElementById('agy-clone-submit');
      submitBtn.disabled = true;
      statusEl.textContent = 'Cloning repository via native Git HTTPS…';
      statusEl.classList.remove('is-hidden');
      try {
        const resp = await apiFetch('/api/git/clone', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ url, directory_name: dirName || undefined, parent_dir: getWorkspace() || undefined })
        });
        const data = await resp.json().catch(() => ({}));
        if (!resp.ok) {
          statusEl.textContent = data.message || 'Clone gagal.';
          submitBtn.disabled = false;
          return;
        }
        setWorkspace(data.path);
        closeModal();
        showToast('Cloned & dibuka: ' + data.name, false);
      } catch (err) {
        statusEl.textContent = err.message;
        submitBtn.disabled = false;
      }
    };
  }

  async function openSettingsModal() {
    closeAccountMenu();
    if (!isWideViewport()) setSidebarOpen(false);
    els.modalRoot.innerHTML =
      '<div class="agy-modal">' +
        '<div class="agy-modal-head"><span class="agy-modal-title">Settings &amp; On-Device Runtimes</span><button type="button" class="agy-icon-btn" data-close-modal="1">&#x2715;</button></div>' +
        '<div class="agy-modal-body"><div class="agy-note">Loading runtimes…</div></div>' +
      '</div>';
    els.modalRoot.classList.add('is-open');

    let rt = {};
    try {
      const resp = await apiFetch('/api/system/runtimes', { method: 'GET' });
      if (resp.ok) rt = (await resp.json()).runtimes || {};
    } catch (_) {}

    const items = [
      ['Ubuntu 24.04 LTS (PRoot)', rt.ubuntu],
      ['PRoot Container Engine', rt.proot],
      ['Antigravity CLI (agy)', rt.agy],
      ['Git + HTTPS', rt.git && rt.git_https],
      ['GNU Bash', rt.bash],
      ['Ripgrep (rg)', rt.rg]
    ];

    const appVer = getInstalledAppVersion();
    const upd = state.updateInfo;
    const updateLabel = upd && upd.update_available
      ? ('Download Update v' + upd.latest_version)
      : ('Check Updates (v' + appVer + ')');

    els.modalRoot.querySelector('.agy-modal-body').innerHTML =
      '<div class="agy-usage-stack">' +
        '<div class="agy-usage-group">' +
          '<span class="agy-usage-group-title">UBUNTU 24.04 &amp; ON-DEVICE RUNTIMES</span>' +
          '<div class="agy-runtime-grid">' +
            items.map(([label, ok]) =>
              '<div class="agy-runtime-card"><span>' + escapeHtml(label) + '</span><span class="' + (ok ? 'agy-runtime-ok' : 'agy-runtime-miss') + '">' + (ok ? 'READY' : 'OFF') + '</span></div>'
            ).join('') +
          '</div>' +
        '</div>' +
        '<div class="agy-usage-group">' +
          '<span class="agy-usage-group-title">APPEARANCE &amp; PREFERENCES</span>' +
          '<div style="display:flex;flex-wrap:wrap;gap:8px">' +
            '<button type="button" class="agy-mini-btn" id="agy-set-snow">' + (state.snowHidden ? 'Show Composer Snow' : 'Hide Composer Snow') + '</button>' +
            '<button type="button" class="agy-mini-btn" id="agy-set-ubuntu">Open Ubuntu 24.04 Terminal</button>' +
            '<button type="button" class="agy-mini-btn" id="agy-set-update">' + escapeHtml(updateLabel) + '</button>' +
            '<button type="button" class="agy-mini-btn" id="agy-set-storage">Grant All Files Access</button>' +
            '<button type="button" class="agy-mini-btn" id="agy-set-keybar">' + (state.keybarVisible ? 'Hide Hardware Keybar' : 'Show Hardware Keybar') + '</button>' +
            '<button type="button" class="agy-mini-btn" id="agy-set-usage">View Usage</button>' +
            '<button type="button" class="agy-mini-btn is-danger" id="agy-set-switch">Switch Google Account</button>' +
          '</div>' +
        '</div>' +
      '</div>';

    document.getElementById('agy-set-snow').onclick = () => {
      setSnowHidden(!state.snowHidden);
      closeModal();
    };
    document.getElementById('agy-set-ubuntu').onclick = () => {
      closeModal();
      setAuxOpen(true, 'terminal');
    };
    document.getElementById('agy-set-update').onclick = () => {
      if (state.updateInfo && state.updateInfo.update_available) {
        triggerAppUpdate();
      } else {
        checkForAppUpdates(true);
      }
    };
    document.getElementById('agy-set-storage').onclick = () => {
      if (window.AndroidHost && typeof window.AndroidHost.requestStorageAccess === 'function') window.AndroidHost.requestStorageAccess();
      else showToast('Izin storage hanya berlaku di Android.', false);
    };
    document.getElementById('agy-set-keybar').onclick = () => {
      toggleHardwareKeybar(!state.keybarVisible);
      closeModal();
    };
    document.getElementById('agy-set-usage').onclick = () => openUsageModal(true);
    document.getElementById('agy-set-switch').onclick = () => switchGoogleAccount();
  }

  function getInstalledAppVersion() {
    if (window.AndroidHost && typeof window.AndroidHost.getAppVersion === 'function') {
      try {
        const v = String(window.AndroidHost.getAppVersion() || '').trim();
        if (v) return v;
      } catch (_) {}
    }
    return (window.__CODEDROID_CONFIG__ && window.__CODEDROID_CONFIG__.version) || '1.0.0';
  }

  function getInstalledDeviceAbi() {
    if (window.AndroidHost && typeof window.AndroidHost.getDeviceAbi === 'function') {
      try {
        const a = String(window.AndroidHost.getDeviceAbi() || '').trim();
        if (a) return a;
      } catch (_) {}
    }
    return 'arm64-v8a';
  }

  async function checkForAppUpdates(showFeedback) {
    try {
      const params = new URLSearchParams({
        current_version: getInstalledAppVersion(),
        abi: getInstalledDeviceAbi()
      });
      const resp = await apiFetch('/api/app/check-update?' + params.toString(), { method: 'GET' });
      if (!resp.ok) return;
      const data = await resp.json().catch(() => null);
      if (!data || !data.ok) {
        if (showFeedback) showToast('Tidak dapat mengecek update saat ini.', true);
        return;
      }
      state.updateInfo = data;
      const hasUpd = Boolean(data.update_available);
      els.sbUpdateBtn.classList.toggle('is-hidden', !hasUpd);
      els.sbUpdateDot.classList.toggle('is-hidden', !hasUpd);
      if (els.topUpdatePill) els.topUpdatePill.classList.toggle('is-hidden', !hasUpd);
      if (hasUpd) {
        els.sbUpdateText.textContent = 'Update Singularity';
        els.sbUpdateVer.textContent = 'v' + (data.latest_version || data.tag_name || 'new');
        if (els.topUpdateText) els.topUpdateText.textContent = 'Update v' + (data.latest_version || data.tag_name || 'new');
        if (showFeedback) showToast('Update tersedia: v' + (data.latest_version || data.tag_name), false);
      } else if (showFeedback) {
        showToast('Singularity sudah versi terbaru (v' + data.current_version + ').', false);
      }
    } catch (_) {
      if (showFeedback) showToast('Gagal mengecek update.', true);
    }
  }

  function triggerAppUpdate() {
    const info = state.updateInfo;
    if (!info) {
      checkForAppUpdates(true);
      return;
    }
    const targetUrl = info.apk_url || info.release_url;
    if (!targetUrl) {
      showToast('Link APK update belum tersedia.', true);
      return;
    }
    if (window.AndroidHost && typeof window.AndroidHost.downloadAndInstallUpdate === 'function' && info.apk_url) {
      window.AndroidHost.downloadAndInstallUpdate(info.apk_url, info.latest_version || 'latest');
    } else {
      openExternalUrl(targetUrl);
    }
  }

  function toggleHardwareKeybar(next) {
    state.keybarVisible = Boolean(next);
    if (window.AndroidHost && typeof window.AndroidHost.setKeybarVisible === 'function') {
      try { window.AndroidHost.setKeybarVisible(state.keybarVisible); } catch (_) {}
    }
  }

  /* =========================================================================
   * Event Wiring & Initialization
   * ========================================================================= */
  function wireEvents() {
    els.btnSidebar.addEventListener('click', () => {
      if (isWideViewport()) setSidebarOpen(state.sidebarCollapsedDesktop);
      else setSidebarOpen(!state.sidebarOpen);
    });
    els.sbClose.addEventListener('click', () => setSidebarOpen(false));
    if (els.sbSearchToggle && els.sbSearchBox) {
      els.sbSearchToggle.addEventListener('click', () => {
        const opening = els.sbSearchBox.classList.contains('is-hidden');
        els.sbSearchBox.classList.toggle('is-hidden', !opening);
        if (opening) els.sbSearch.focus();
        else {
          els.sbSearch.value = '';
          state.threadFilter = '';
          renderSidebarThreads();
        }
      });
    }
    els.scrim.addEventListener('click', () => { setSidebarOpen(false); setAuxOpen(false); });
    els.sbNew.addEventListener('click', startNewConversation);
    els.btnThreadMenu.addEventListener('click', () => setSidebarOpen(true));
    els.btnClone.addEventListener('click', openGitCloneModal);
    els.btnSwitchWs.addEventListener('click', () => openFolderBrowserModal(getWorkspace() || '/storage/emulated/0', 'workspace'));
    els.btnStorage.addEventListener('click', () => {
      if (window.AndroidHost && typeof window.AndroidHost.requestStorageAccess === 'function') window.AndroidHost.requestStorageAccess();
    });

    document.querySelectorAll('[data-open-aux]').forEach((btn) => {
      btn.addEventListener('click', () => setAuxOpen(true, btn.getAttribute('data-open-aux')));
    });

    els.sbSearch.addEventListener('input', () => {
      state.threadFilter = els.sbSearch.value;
      renderSidebarThreads();
    });

    els.sbThreads.addEventListener('click', (e) => {
      const proj = e.target.closest('[data-switch-proj]');
      if (proj) {
        const p = proj.getAttribute('data-switch-proj');
        if (p && p !== getWorkspace()) setWorkspace(p);
        else openFolderBrowserModal(getWorkspace() || '/storage/emulated/0', 'workspace');
        return;
      }
      const del = e.target.closest('[data-del-thread]');
      if (del) { e.stopPropagation(); deleteSavedThread(del.getAttribute('data-del-thread')); return; }
      const item = e.target.closest('[data-open-thread]');
      if (item) {
        const tid = item.getAttribute('data-open-thread');
        if (tid && tid !== '__live__') openSavedThread(tid);
      }
    });

    els.sbUpdateBtn.addEventListener('click', triggerAppUpdate);
    if (els.topUpdatePill) els.topUpdatePill.addEventListener('click', triggerAppUpdate);
    els.sbSettings.addEventListener('click', openSettingsModal);

    els.livePortPill.addEventListener('click', () => {
      if (state.detectedPorts.length > 0) openLocalhostPreview(state.detectedPorts[0].port, '/');
      else setAuxOpen(true, 'preview');
    });
    if (els.btnTerminalTop) {
      els.btnTerminalTop.addEventListener('click', () => {
        if (state.auxOpen && state.auxTab === 'terminal') setAuxOpen(false);
        else setAuxOpen(true, 'terminal');
      });
    }
    if (els.btnHideSnow) {
      els.btnHideSnow.addEventListener('click', () => setSnowHidden(true));
    }

    els.btnAux.addEventListener('click', () => setAuxOpen(!state.auxOpen));
    els.auxClose.addEventListener('click', () => setAuxOpen(false));
    document.querySelectorAll('[data-aux-tab]').forEach((btn) => {
      btn.addEventListener('click', () => switchAuxTab(btn.getAttribute('data-aux-tab')));
    });

    els.btnAccount.addEventListener('click', () => {
      if (state.accountMenuOpen) closeAccountMenu();
      else renderAccountMenu();
    });

    els.topPopover.addEventListener('click', (e) => {
      const btn = e.target.closest('[data-acc-act]');
      if (!btn) return;
      const act = btn.getAttribute('data-acc-act');
      if (act === 'usage') openUsageModal(false);
      else if (act === 'settings') openSettingsModal();
      else if (act === 'sync') forceSyncAccount();
      else if (act === 'logout') logout();
      else if (act === 'login') { closeAccountMenu(); startLogin('auto'); }
    });

    els.toastClose.addEventListener('click', hideToast);
    els.btnLogin.addEventListener('click', () => startLogin('auto'));
    els.btnCheckAuth.addEventListener('click', () => refreshAuthStatus(true));
    if (els.btnCopyAuth) {
      els.btnCopyAuth.addEventListener('click', () => {
        if (!state.pendingAuthUrl) return;
        if (navigator.clipboard && typeof navigator.clipboard.writeText === 'function') {
          navigator.clipboard.writeText(state.pendingAuthUrl)
            .then(() => showToast('Link login disalin. Tempel dan buka di Chrome.', false))
            .catch(() => showToast('Gagal menyalin link login.', true));
        } else {
          showToast('Clipboard tidak tersedia di perangkat ini.', true);
        }
      });
    }
    els.btnAttach.addEventListener('click', () => state.activePopover === 'attach' ? closePopover() : renderAttachPopover());
    els.btnMode.addEventListener('click', () => state.activePopover === 'mode' ? closePopover() : renderModePopover());
    els.btnModel.addEventListener('click', () => state.activePopover === 'models' ? closePopover() : renderModelPopover(false));
    els.btnSend.addEventListener('click', submitPrompt);

    els.prompt.addEventListener('input', () => { autoSizeTextarea(); detectComposerTriggers(); });
    els.prompt.addEventListener('keydown', (e) => {
      if (state.activePopover === 'slash' && state.slash.items.length > 0) {
        if (e.key === 'ArrowDown') { e.preventDefault(); state.slash.index = (state.slash.index + 1) % state.slash.items.length; renderSlashPopover(); return; }
        if (e.key === 'ArrowUp') { e.preventDefault(); state.slash.index = (state.slash.index - 1 + state.slash.items.length) % state.slash.items.length; renderSlashPopover(); return; }
        if (e.key === 'Enter' || e.key === 'Tab') { e.preventDefault(); acceptSlash(state.slash.index); return; }
        if (e.key === 'Escape') { e.preventDefault(); closePopover(); return; }
      }
      if (state.activePopover === 'mention' && state.mention.items.length > 0) {
        if (e.key === 'ArrowDown') { e.preventDefault(); state.mention.index = (state.mention.index + 1) % state.mention.items.length; renderMentionPopover(); return; }
        if (e.key === 'ArrowUp') { e.preventDefault(); state.mention.index = (state.mention.index - 1 + state.mention.items.length) % state.mention.items.length; renderMentionPopover(); return; }
        if (e.key === 'Enter' || e.key === 'Tab') { e.preventDefault(); acceptMention(state.mention.index); return; }
        if (e.key === 'Escape') { e.preventDefault(); closePopover(); return; }
      }
      if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) { e.preventDefault(); submitPrompt(); }
    });

    els.chips.addEventListener('click', (e) => {
      const btn = e.target.closest('button');
      if (!btn) return;
      if (btn.hasAttribute('data-rem-file')) { state.attachments.splice(Number(btn.getAttribute('data-rem-file')), 1); renderChips(); }
      else if (btn.hasAttribute('data-rem-term')) { state.terminalOutput = null; renderChips(); }
    });

    els.popover.addEventListener('click', (e) => {
      if (e.target.closest('[data-refresh-models]')) { loadModels(true); refreshAuthStatus(true); return; }
      if (e.target.closest('[data-open-usage-sub]')) {
        if (state.activeSubPopover === 'usage') hideSubPopover();
        else renderUsageSubPopover(false);
        return;
      }
      const openEff = e.target.closest('[data-open-effort]');
      if (openEff) {
        e.stopPropagation();
        const mid = openEff.getAttribute('data-open-effort');
        if (state.activeSubPopover === 'effort' && state.effortTargetModel === mid) hideSubPopover();
        else renderEffortSubPopover(mid);
        return;
      }
      const mode = e.target.closest('[data-mode-id]');
      if (mode) { state.selectedMode = mode.getAttribute('data-mode-id') === 'fast' ? 'fast' : 'planning'; updateModeLabel(); closePopover(); persistPreferences(); return; }
      const mod = e.target.closest('[data-model-id]');
      if (mod) {
        const mid = mod.getAttribute('data-model-id');
        const supported = getSupportedEfforts(mid);
        state.selectedModel = mid;
        updateModelLabel();
        persistPreferences();
        if (supported.length > 0) {
          renderModelPopover(true);
          renderEffortSubPopover(mid);
        } else {
          closePopover();
        }
        return;
      }
      const men = e.target.closest('[data-mention-idx]');
      if (men) { acceptMention(Number(men.getAttribute('data-mention-idx'))); return; }
      const sl = e.target.closest('[data-slash-idx]');
      if (sl) { acceptSlash(Number(sl.getAttribute('data-slash-idx'))); return; }
      const att = e.target.closest('[data-attach-act]');
      if (att) {
        const a = att.getAttribute('data-attach-act');
        if (a === 'workspace') openFolderBrowserModal(getWorkspace() || '/', 'attach');
        else if (a === 'storage') openFolderBrowserModal('/storage/emulated/0', 'attach');
        else if (a === 'system') triggerExternalFilePicker();
        else if (a === 'terminal') attachLastTerminalOutput();
      }
    });

    els.subpopover.addEventListener('click', (e) => {
      if (e.target.closest('[data-refresh-usage-sub]')) {
        renderUsageSubPopover(true);
        return;
      }
      const eff = e.target.closest('[data-effort-id]');
      if (eff) {
        const targetModel = eff.getAttribute('data-effort-model');
        if (targetModel) state.selectedModel = targetModel;
        state.selectedEffort = eff.getAttribute('data-effort-id');
        updateModelLabel();
        persistPreferences();
        closePopover();
        return;
      }
      const ver = e.target.closest('[data-open-verify]');
      if (ver) { openExternalUrl(ver.getAttribute('data-open-verify')); return; }
      if (e.target.closest('[data-switch-account]')) switchGoogleAccount();
    });

    els.reviewBar.addEventListener('click', (e) => {
      const diff = e.target.closest('[data-diff-path]');
      if (diff) { openDiffModal(diff.getAttribute('data-diff-path')); return; }
      const act = e.target.closest('[data-rev-act]');
      if (!act) return;
      if (act.getAttribute('data-rev-act') === 'accept') {
        state.pendingReviewFiles = [];
        updateFilesCountBadges();
        renderReviewBar();
        renderChangesList();
        showToast('Perubahan diterima.', false);
      } else {
        revertPendingReviewFiles();
      }
    });

    els.stream.addEventListener('click', (e) => {
      const st = e.target.closest('[data-starter]');
      if (st) {
        const item = STARTER_PROMPTS[Number(st.getAttribute('data-starter'))];
        if (item) { els.prompt.value = item.prompt; autoSizeTextarea(); els.prompt.focus(); }
        return;
      }
      const openPort = e.target.closest('[data-open-port]');
      if (openPort) { openLocalhostPreview(Number(openPort.getAttribute('data-open-port')), openPort.getAttribute('data-open-path') || '/'); return; }
      const prevHtml = e.target.closest('[data-preview-html]');
      if (prevHtml) { openHtmlPreview(prevHtml.getAttribute('data-preview-html')); return; }
      const diff = e.target.closest('[data-diff-path]');
      if (diff) { openDiffModal(diff.getAttribute('data-diff-path')); return; }
      const copyTurn = e.target.closest('[data-copy-turn]');
      if (copyTurn) {
        const t = state.turns[Number(copyTurn.getAttribute('data-copy-turn'))];
        if (t && t.output && navigator.clipboard) navigator.clipboard.writeText(t.output).then(() => showToast('Jawaban disalin.', false)).catch(() => {});
        return;
      }
      const retryTurn = e.target.closest('[data-retry-turn]');
      if (retryTurn) {
        const t = state.turns[Number(retryTurn.getAttribute('data-retry-turn'))];
        if (t && t.prompt && !state.activeRunId) {
          els.prompt.value = t.prompt;
          autoSizeTextarea();
          submitPrompt();
        }
        return;
      }
      const fbTurn = e.target.closest('[data-fb-turn]');
      if (fbTurn) {
        const t = state.turns[Number(fbTurn.getAttribute('data-fb-turn'))];
        const val = fbTurn.getAttribute('data-fb-val');
        if (t) {
          t.feedback = t.feedback === val ? null : val;
          renderStream(false);
        }
        return;
      }
      const copyCode = e.target.closest('[data-copy-code]');
      if (copyCode) {
        const code = copyCode.closest('.agy-code-block').querySelector('pre code');
        if (code && navigator.clipboard) {
          navigator.clipboard.writeText(code.textContent || '').then(() => { copyCode.textContent = 'Copied'; window.setTimeout(() => { copyCode.textContent = 'Copy'; }, 1300); }).catch(() => {});
        }
        return;
      }
      const runCode = e.target.closest('[data-run-code]');
      if (runCode) {
        const code = runCode.closest('.agy-code-block').querySelector('pre code');
        if (code && code.textContent) {
          setAuxOpen(true, 'terminal');
          sendTerminalCommand(code.textContent.trim());
        }
        return;
      }
      const ver = e.target.closest('[data-open-verify]');
      if (ver) { openExternalUrl(ver.getAttribute('data-open-verify')); return; }
      if (e.target.closest('[data-switch-account]')) switchGoogleAccount();
    });

    // Preview controls
    els.prevScanBtn.addEventListener('click', () => scanLocalhostPorts());
    els.prevPortsList.addEventListener('click', (e) => {
      const stopBtn = e.target.closest('[data-stop-port]');
      if (stopBtn) {
        e.stopPropagation();
        stopLocalhostPort(Number(stopBtn.getAttribute('data-stop-port')));
        return;
      }
      const chip = e.target.closest('[data-select-port]');
      if (chip) openLocalhostPreview(Number(chip.getAttribute('data-select-port')), '/');
    });
    els.prevUrlForm.addEventListener('submit', (e) => {
      e.preventDefault();
      handlePreviewUrlSubmit(els.prevUrlInput.value);
    });
    els.prevReload.addEventListener('click', () => loadActivePreview());
    els.prevModeDirect.addEventListener('click', () => {
      state.previewMode = 'direct';
      els.prevModeDirect.classList.add('is-active');
      els.prevModeProxy.classList.remove('is-active');
      if (state.previewTarget && state.previewTarget.kind === 'port') loadActivePreview();
    });
    els.prevModeProxy.addEventListener('click', () => {
      state.previewMode = 'proxy';
      els.prevModeProxy.classList.add('is-active');
      els.prevModeDirect.classList.remove('is-active');
      if (state.previewTarget && state.previewTarget.kind === 'port') loadActivePreview();
    });
    els.prevViewportBtn.addEventListener('click', () => {
      state.previewDesktop = !state.previewDesktop;
      applyPreviewViewport();
    });
    els.prevConsoleBtn.addEventListener('click', () => {
      state.previewConsoleOpen = !state.previewConsoleOpen;
      els.prevConsoleBtn.classList.toggle('is-active', state.previewConsoleOpen);
      els.prevConsole.classList.toggle('is-hidden', !state.previewConsoleOpen);
      renderPreviewConsole();
    });
    els.prevConsoleClear.addEventListener('click', () => { state.previewLogs = []; renderPreviewConsole(); });
    els.prevFixBtn.addEventListener('click', () => {
      const errs = state.previewLogs.filter((l) => l.level === 'error').map((l) => l.text).join('\n');
      if (!isWideViewport()) setAuxOpen(false);
      els.prompt.value = 'Tolong perbaiki error JavaScript dari Live Preview ini:\n\n```\n' + errs + '\n```';
      autoSizeTextarea();
      els.prompt.focus();
    });
    els.prevExternal.addEventListener('click', () => {
      if (state.previewTarget && state.previewTarget.kind === 'port') {
        openExternalUrl('http://127.0.0.1:' + state.previewTarget.port + (state.previewTarget.path || '/'));
      } else {
        showToast('Buka port localhost terlebih dahulu untuk dibuka di Chrome.', false);
      }
    });
    els.prevQuickFiles.addEventListener('click', (e) => {
      const btn = e.target.closest('[data-quick-html]');
      if (btn) openHtmlPreview(btn.getAttribute('data-quick-html'));
    });

    // Files & Editor controls
    els.filesTabTree.addEventListener('click', () => switchFilesSubTab('tree'));
    els.filesTabChanges.addEventListener('click', () => switchFilesSubTab('changes'));
    els.filesUp.addEventListener('click', () => loadFilesDir(parentDir(state.filesCwd || getWorkspace() || '/')));
    els.filesRefreshBtn.addEventListener('click', () => loadFilesDir(state.filesCwd || getWorkspace() || '/'));
    els.filesNewBtn.addEventListener('click', async () => {
      const name = window.prompt('Nama file baru (mis. index.html atau main.py):');
      if (!name || !name.trim()) return;
      const base = state.filesCwd || getWorkspace() || '/';
      const full = base.replace(/\/+$/, '') + '/' + name.trim().replace(/^\/+/, '');
      await apiFetch('/api/fs/rpc', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ method: 'fs.writeFile', params: { path: full, content: '', encoding: 'utf8', create: true, overwrite: false, atomic: true } })
      });
      await loadFilesDir(base);
      openFileInEditor(full);
    });
    els.fileList.addEventListener('click', (e) => {
      const att = e.target.closest('[data-file-attach]');
      if (att) { addAttachmentPaths([att.getAttribute('data-file-attach')]); return; }
      const pv = e.target.closest('[data-file-preview]');
      if (pv) {
        const ws = (getWorkspace() || '').replace(/\/+$/, '') + '/';
        const full = pv.getAttribute('data-file-preview');
        openHtmlPreview(full.startsWith(ws) ? full.slice(ws.length) : basename(full));
        return;
      }
      const open = e.target.closest('[data-file-open]');
      if (!open) return;
      const p = open.getAttribute('data-file-open');
      if (open.getAttribute('data-file-dir') === '1') loadFilesDir(p);
      else openFileInEditor(p);
    });
    els.changesList.addEventListener('click', (e) => {
      const d = e.target.closest('[data-diff-path]');
      if (d) openDiffModal(d.getAttribute('data-diff-path'));
    });
    els.editorBack.addEventListener('click', () => switchFilesSubTab('tree'));
    els.editorSave.addEventListener('click', saveEditorFile);
    els.editorAttach.addEventListener('click', () => {
      if (state.editorFilePath) addAttachmentPaths([state.editorFilePath]);
    });

    // Termux Mobile Terminal is self-wired inside web-app/termux-terminal.js

    // Run & Debug controls
    els.runRescan.addEventListener('click', scanRunTargets);
    els.runTarget.addEventListener('change', () => {
      state.runSelectedId = els.runTarget.value;
      els.runCustomRow.classList.toggle('is-hidden', state.runSelectedId !== 'custom');
    });
    els.runStart.addEventListener('click', () => startRunTarget(false));
    els.runDebug.addEventListener('click', () => startRunTarget(true));
    els.runStop.addEventListener('click', stopRunProcess);
    els.runClear.addEventListener('click', () => { state.runConsoleText = ''; els.runConsole.textContent = ''; });
    els.runStepBar.addEventListener('click', (e) => {
      const btn = e.target.closest('[data-dbg-cmd]');
      if (btn && state.runWs && state.runWs.readyState === WebSocket.OPEN) {
        state.runWs.send(JSON.stringify({ type: 'input', data: btn.getAttribute('data-dbg-cmd') + '\n' }));
      }
    });
    els.runStdinForm.addEventListener('submit', (e) => {
      e.preventDefault();
      const val = els.runStdin.value;
      els.runStdin.value = '';
      if (state.runWs && state.runWs.readyState === WebSocket.OPEN) {
        state.runWs.send(JSON.stringify({ type: 'input', data: val + '\n' }));
      }
    });
    els.runFixBtn.addEventListener('click', () => {
      const snippet = state.runConsoleText.slice(-3000);
      if (!isWideViewport()) setAuxOpen(false);
      els.prompt.value = 'Tolong perbaiki error saat menjalankan ' + (state.runLastLabel || 'kode ini') + ':\n\n```\n' + snippet.trim() + '\n```';
      autoSizeTextarea();
      els.prompt.focus();
    });

    // Modals & Global listeners
    els.modalRoot.addEventListener('click', (e) => {
      const ver = e.target.closest('[data-open-verify]');
      if (ver) { openExternalUrl(ver.getAttribute('data-open-verify')); return; }
      if (e.target.closest('[data-switch-account]')) { switchGoogleAccount(); return; }
      if (e.target === els.modalRoot || e.target.closest('[data-close-modal]')) closeModal();
    });

    document.addEventListener('click', (e) => {
      if (state.activePopover && !els.popoverHost.contains(e.target) && !els.btnAttach.contains(e.target) && !els.btnModel.contains(e.target) && !els.btnMode.contains(e.target) && e.target !== els.prompt) {
        closePopover();
      }
      if (state.accountMenuOpen && !els.topPopover.contains(e.target) && !els.btnAccount.contains(e.target)) {
        closeAccountMenu();
      }
    });

    window.addEventListener('message', (e) => {
      if (!e.data || !e.data.__cdPreviewLog) return;
      const lvl = String(e.data.level || 'log');
      state.previewLogs.push({ level: lvl, text: String(e.data.text || '') });
      if (state.previewLogs.length > 200) state.previewLogs.shift();
      renderPreviewConsole();
      if (lvl === 'error' && !state.previewConsoleOpen) {
        state.previewConsoleOpen = true;
        els.prevConsoleBtn.classList.add('is-active');
        els.prevConsole.classList.remove('is-hidden');
      }
    });

    window.addEventListener('keydown', (e) => {
      if (e.key === 'Escape') {
        if (els.modalRoot.classList.contains('is-open')) closeModal();
        else if (state.accountMenuOpen) closeAccountMenu();
        else if (state.activePopover) closePopover();
        else if (!isWideViewport() && state.auxOpen) setAuxOpen(false);
        else if (!isWideViewport() && state.sidebarOpen) setSidebarOpen(false);
      }
    });

    window.addEventListener('resize', () => {
      syncScrim();
      if (state.previewDesktop) applyPreviewViewport();
    });

    window.addEventListener('focus', () => { refreshAuthStatus(false); scanLocalhostPorts(); });
    document.addEventListener('visibilitychange', () => {
      if (document.visibilityState === 'visible') {
        refreshAuthStatus(false);
        scanLocalhostPorts();
        if (state.auth.authenticated && !state.snowHidden) startSnowLoop();
      }
    });

    window.addEventListener('codedroid:auth-updated', (e) => {
      if (e.detail && typeof e.detail === 'object') applyAuthStatus(e.detail);
      else refreshAuthStatus(false);
    });

    window.addEventListener('codedroid:auth-cancelled', () => {
      stopAuthPolling();
      state.loginPending = false;
      state.pendingAuthUrl = null;
      state.pendingAuthExpiresAt = 0;
      state.authLoading = false;
      updateAuthUi();
    });

    window.addEventListener('codedroid:auth-launch-error', (e) => {
      const msg = (e.detail && e.detail.message) || 'Gagal membuka browser untuk login Google.';
      state.authLoading = false;
      state.auth.last_error = msg + ' Gunakan tombol Salin Link Login untuk membuka di browser secara manual.';
      updateAuthUi();
    });

    window.addEventListener('codedroid:files-picked', (e) => {
      if (e.detail && Array.isArray(e.detail.paths) && !e.detail.handledByPromise) {
        addAttachmentPaths(e.detail.paths);
      }
    });

    window.addEventListener('codedroid:runner-toggle', () => setAuxOpen(true, 'run'));
    window.addEventListener('codedroid:board-toggle', () => setAuxOpen(false));
  }

  function init() {
    bindElements();
    const boot = hydrateInitialSessionFromBootstrap();
    loadSavedThreads();
    wireEvents();
    updateWorkspaceLabels();
    updateModelLabel();
    updateModeLabel();
    updateThreadTitle();
    renderSidebarThreads();
    renderRunStepBar('node');
    renderPreviewConsole();
    updateAuthUi();
    setSnowHidden(state.snowHidden);
    renderStream(false);
    // Live 1s elapsed timer for active tool rows without re-rendering full stream DOM
    state.stepTimerId = window.setInterval(() => {
      if (!state.activeRunId || document.visibilityState !== 'visible') return;
      const now = Date.now();
      document.querySelectorAll('.agy-step-timer[data-started-ms]').forEach((el) => {
        const started = Number(el.getAttribute('data-started-ms') || 0);
        if (started > 0) el.textContent = Math.max(0, Math.floor((now - started) / 1000)) + 's';
      });
    }, 1000);
    if (!boot.authed) {
      refreshAuthStatus(false);
    } else {
      loadModels(false);
      if (boot.usageStale) {
        window.setTimeout(() => {
          prefetchUsageQuietly().then(() => refreshAuthStatus(false));
        }, 1800);
      }
    }
    scanLocalhostPorts();
    window.setTimeout(() => checkForAppUpdates(false), 2200);
    window.setInterval(() => {
      if (document.visibilityState !== 'visible') return;
      const now = Date.now();
      const interval = (state.auxOpen && state.auxTab === 'preview') ? PORT_POLL_ACTIVE_MS : PORT_POLL_IDLE_MS;
      if (now - state.lastPortPollMs >= interval) {
        state.lastPortPollMs = now;
        scanLocalhostPorts();
      }
    }, 2500);
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', init, { once: true });
  } else {
    init();
  }
})();
