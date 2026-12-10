(function () {
  'use strict';

  if (window.__CODEDROID_AGENT_BOARD_MOUNTED__) {
    return;
  }
  window.__CODEDROID_AGENT_BOARD_MOUNTED__ = true;

  const MAX_DIFF_LINES = 1600;
  const AUTH_POLL_INTERVAL_MS = 1500;
  const MAX_WS_RECONNECTS = 4;
  const THREADS_STORAGE_KEY = 'sukicode_agy_threads_v1';
  const MAX_SAVED_THREADS = 20;

  const FALLBACK_MODELS = [
    { id: 'auto', label: 'Auto', provider: 'antigravity', description: 'Automatic best model for your Google plan', supported_efforts: [] },
    { id: 'gemini-4-neon', label: 'Gemini 4 Neon', provider: 'antigravity', description: 'Frontier deep reasoning & coding', supported_efforts: ['low', 'medium', 'high', 'xhigh'] },
    { id: 'gemini-4-carbon', label: 'Gemini 4 Carbon', provider: 'antigravity', description: 'Fast high-capability reasoning & edits', supported_efforts: ['low', 'medium', 'high'] },
    { id: 'gemini-4-hydrogen', label: 'Gemini 4 Hydrogen', provider: 'antigravity', description: 'Fast everyday coding model', supported_efforts: ['low', 'medium', 'high', 'xhigh'] },
    { id: 'gemini-pro-orchestrator', label: 'Orchestrator', provider: 'antigravity', description: 'Planner + Executor multi-step orchestration', supported_efforts: [] },
    { id: 'claude-opus-5-5', label: 'Claude Opus 5.5 (thinking)', provider: 'anthropic', description: 'Deep architecture & complex debugging', supported_efforts: ['low', 'medium', 'high'] },
    { id: 'claude-sonnet-5-5', label: 'Claude Sonnet 5.5 (thinking)', provider: 'anthropic', description: 'Balanced frontier software engineering', supported_efforts: ['low', 'medium', 'high'] },
    { id: 'gemini-3.1-pro', label: 'Gemini 3.1 Pro', provider: 'google', description: 'Deep reasoning & multi-file coding', supported_efforts: ['low', 'medium', 'high'] },
    { id: 'gemini-3.8-flash', label: 'Gemini 3.8 Flash', provider: 'google', description: 'Latest high-speed Flash coding model', supported_efforts: ['low', 'medium', 'high'] }
  ];

  const EFFORT_OPTIONS = [
    { id: 'low', label: 'Low' },
    { id: 'medium', label: 'Medium' },
    { id: 'high', label: 'High' },
    { id: 'xhigh', label: 'Extra' }
  ];

  const SLASH_WORKFLOWS = [
    { cmd: '/usage', title: 'Models & Quota', desc: 'View live model quota limits and reset timers', action: 'usage' },
    { cmd: '/quota', title: 'View Quota', desc: 'Open Models & Quota panel', action: 'usage' },
    { cmd: '/plan', title: 'Plan implementation', desc: 'Break down the task into concrete steps before editing', template: 'Buat rencana implementasi langkah demi langkah untuk: ' },
    { cmd: '/fix', title: 'Fix bug or error', desc: 'Diagnose root cause and apply a clean fix', template: 'Temukan akar masalah dan perbaiki error berikut: ' },
    { cmd: '/explain', title: 'Explain code', desc: 'Walk through architecture, data flow, and edge cases', template: 'Jelaskan arsitektur dan alur kode di workspace ini: ' },
    { cmd: '/refactor', title: 'Refactor cleanly', desc: 'Improve structure and readability without changing behavior', template: 'Refactor bagian ini agar lebih bersih dan modular: ' },
    { cmd: '/review', title: 'Review changes', desc: 'Inspect git diff for bugs, regressions, and security issues', template: 'Review perubahan kode terakhir dan cek potensi bug atau celah keamanan.' },
    { cmd: '/test', title: 'Write tests', desc: 'Add unit or integration tests covering edge cases', template: 'Tambahkan pengujian lengkap untuk: ' }
  ];

  const STARTER_PROMPTS = [
    { title: 'Explain workspace', desc: 'Pahami struktur & alur proyek', prompt: 'Jelaskan struktur folder dan arsitektur utama workspace ini.' },
    { title: 'Fix errors', desc: 'Cari dan perbaiki bug aktif', prompt: 'Periksa error atau potensi bug di proyek ini lalu perbaiki.' },
    { title: 'Create feature', desc: 'Bangun fitur atau file baru', prompt: 'Bantu saya membangun fitur baru: ' },
    { title: 'Review changes', desc: 'Audit git diff & kualitas kode', prompt: 'Review perubahan git terbaru dan berikan rekomendasi perbaikan.' }
  ];

  const state = {
    open: false,
    auth: {
      authenticated: false,
      requires_reauth: false,
      email: null,
      display_name: null,
      subscription_tier: null,
      quota_status: { status: 'unauthenticated', summary: '' },
      last_error: null,
      capabilities: { pkce_configured: false, cli_handshake_available: false }
    },
    syncedTierOnce: false,
    authLoading: false,
    loginPending: false,
    authPollTimer: null,
    authPollDeadline: 0,
    models: FALLBACK_MODELS.slice(),
    modelsSource: 'agy',
    selectedModel: 'auto',
    selectedEffort: 'xhigh',
    selectedMode: 'planning',
    attachments: [],
    activeSelection: null,
    terminalOutput: null,
    threads: [],
    currentThreadId: null,
    currentConversationId: null,
    turns: [],
    pendingReviewFiles: [],
    usageData: null,
    usageLoading: false,
    activeRunId: null,
    activeWs: null,
    activeLastSeq: 0,
    wsReconnectCount: 0,
    wsReconnectTimer: null,
    mention: {
      active: false,
      start: 0,
      end: 0,
      query: '',
      items: [],
      index: 0,
      timer: null,
      controller: null
    },
    slash: {
      active: false,
      query: '',
      items: [],
      index: 0
    },
    activePopover: null,
    activeTopPopover: null,
    diffMode: window.innerWidth <= 720 ? 'unified' : 'split',
    currentDiff: null,
    toastTimer: null
  };

  function bridge() {
    return window.__CODEDROID_BRIDGE__ || null;
  }

  function apiFetch(url, options) {
    const b = bridge();
    if (b && typeof b.apiFetch === 'function') {
      return b.apiFetch(url, options);
    }
    return fetch(url, Object.assign({ credentials: 'same-origin' }, options || {}));
  }

  function buildWsUrl(path, query) {
    const b = bridge();
    if (b && typeof b.buildWsUrl === 'function') {
      return b.buildWsUrl(path, query);
    }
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

  function getWorkspace() {
    const b = bridge();
    if (b && typeof b.getWorkspace === 'function') {
      return b.getWorkspace();
    }
    const cfg = window.__CODEDROID_CONFIG__ || {};
    return cfg.workspace || '';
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
      const cfg = window.__CODEDROID_CONFIG__ || {};
      const token = cfg.token || new URLSearchParams(window.location.search).get('token') || '';
      if (!token || raw.includes('token=')) return raw;
      return raw + (raw.includes('?') ? '&' : '?') + 'token=' + encodeURIComponent(token);
    }
    if (raw.startsWith('https://')) return raw;
    return null;
  }

  function openExternalUrl(rawUrl) {
    const safe = safeHttpUrl(rawUrl);
    if (!safe) return;
    const b = bridge();
    const handledNatively = b && typeof b.launchAuthUrl === 'function'
      ? b.launchAuthUrl(safe)
      : false;
    if (!handledNatively) {
      window.open(safe, '_blank', 'noopener,noreferrer');
    }
  }

  function cleanCliErrorText(raw) {
    const text = String(raw || '').trim();
    if (!text) return '';
    const lines = text.split(/\r?\n/);
    const kept = [];
    for (let i = 0; i < lines.length; i++) {
      let line = lines[i].trim();
      if (!line) continue;
      if (line.includes('logging before google.Init:') || line.includes('server_zerog.go:')) {
        const errIdx = line.indexOf('Error:');
        if (errIdx >= 0) {
          line = line.slice(errIdx);
        } else if (line.includes('Initialized Android local timezone')) {
          continue;
        }
      }
      line = line.replace(/^Internal auth error:\s*/i, '').replace(/^Error:\s*/i, '').trim();
      if (line) kept.push(line);
    }
    return kept.join('\n').trim() || text;
  }

  function extractVerifyUrlFromText(raw) {
    const m = String(raw || '').match(/https:\/\/[^\s"'<>)\]]+/);
    return m ? safeHttpUrl(m[0].replace(/[.,;]+$/, '')) : null;
  }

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
      return '<div class="cd-error-note">' + escapeHtml(cleaned) + '</div>';
    }

    const bodyText = verifyUrl
      ? cleaned.replace(verifyUrl, '').replace(/:\s*$/, '.').trim()
      : cleaned;

    return (
      '<div class="cd-verify-card">' +
        '<div class="cd-verify-title">Verifikasi Akun Google Diperlukan</div>' +
        '<p class="cd-verify-desc">' +
          escapeHtml(bodyText || 'Akun Google ini memerlukan verifikasi kelayakan Antigravity di browser, atau gunakan akun Google personal lainnya.') +
        '</p>' +
        '<div class="cd-verify-actions">' +
          (verifyUrl
            ? '<button type="button" class="cd-verify-btn" data-open-verify-url="' + escapeHtml(verifyUrl) + '">Verifikasi di Browser</button>'
            : '') +
          '<button type="button" class="cd-verify-btn-secondary" data-switch-google-account="1">Ganti Akun Google</button>' +
        '</div>' +
      '</div>'
    );
  }

  function formatBytes(bytes) {
    const n = Number(bytes || 0);
    if (!Number.isFinite(n) || n <= 0) return '';
    if (n < 1024) return n + ' B';
    if (n < 1024 * 1024) return (n / 1024).toFixed(1) + ' KB';
    return (n / (1024 * 1024)).toFixed(1) + ' MB';
  }

  function basename(filePath) {
    const clean = String(filePath || '').replace(/[\\/]+$/, '');
    const parts = clean.split(/[\\/]/);
    return parts[parts.length - 1] || clean;
  }

  function parentDir(dirPath) {
    const clean = String(dirPath || '').replace(/[\\/]+$/, '');
    if (!clean || clean === '/') return '/';
    const idx = clean.lastIndexOf('/');
    if (idx <= 0) return '/';
    return clean.slice(0, idx);
  }

  function effortDisplayLabel(effortId) {
    const hit = EFFORT_OPTIONS.find((e) => e.id === effortId);
    return hit ? hit.label : 'High';
  }

  function cleanModelLabel(raw) {
    return String(raw || '')
      .replace(/\s*\((Extra High|XHigh|Extra|High|Medium|Low|Max)\)\s*$/i, '')
      .trim();
  }

  function getModelObject(modelId) {
    return state.models.find((m) => m.id === modelId) || null;
  }

  function getSupportedEfforts(modelId) {
    const obj = getModelObject(modelId);
    if (obj && Array.isArray(obj.supported_efforts)) {
      return obj.supported_efforts;
    }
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

  function modelDisplayLabel(modelId) {
    const hit = getModelObject(modelId);
    const label = hit ? (hit.label || hit.id) : modelId;
    return cleanModelLabel(label) || modelId;
  }

  function greetingFirstName() {
    const auth = state.auth || {};
    if (auth.display_name && auth.display_name.trim()) {
      return auth.display_name.trim().split(/\s+/)[0];
    }
    if (auth.email && auth.email.includes('@')) {
      const local = auth.email.split('@')[0].replace(/[._-]+/g, ' ').trim();
      if (local) {
        const first = local.split(/\s+/)[0];
        return first.charAt(0).toUpperCase() + first.slice(1);
      }
    }
    return null;
  }

  function renderInlineMarkdown(text) {
    let out = escapeHtml(text);
    const codeTokens = [];
    out = out.replace(/`([^`\n]+)`/g, (_, code) => {
      const idx = codeTokens.length;
      codeTokens.push('<code>' + code + '</code>');
      return '\u0000CODE' + idx + '\u0000';
    });
    out = out.replace(/\[([^\]]+)\]\(([^)\s]+)\)/g, (match, label, rawUrl) => {
      const safe = safeHttpUrl(rawUrl.replace(/&amp;/g, '&'));
      if (!safe) return label;
      return '<a href="' + escapeHtml(safe) + '" target="_blank" rel="noopener noreferrer">' + label + '</a>';
    });
    out = out.replace(/\*\*([^*]+)\*\*/g, '<strong>$1</strong>');
    out = out.replace(/(^|[^\*])\*([^*\n]+)\*/g, '$1<em>$2</em>');
    out = out.replace(/\u0000CODE(\d+)\u0000/g, (_, idx) => codeTokens[Number(idx)] || '');
    return out;
  }

  function renderMarkdown(source) {
    const text = String(source || '').replace(/\r\n/g, '\n');
    if (!text.trim()) return '';

    const segments = [];
    const fenceRe = /```([a-zA-Z0-9_+-]*)\n([\s\S]*?)```/g;
    let lastIndex = 0;
    let match;
    while ((match = fenceRe.exec(text)) !== null) {
      if (match.index > lastIndex) {
        segments.push({ type: 'text', value: text.slice(lastIndex, match.index) });
      }
      segments.push({ type: 'code', lang: match[1] || 'text', value: match[2] });
      lastIndex = fenceRe.lastIndex;
    }
    if (lastIndex < text.length) {
      const tail = text.slice(lastIndex);
      const openFence = tail.match(/```([a-zA-Z0-9_+-]*)\n([\s\S]*)$/);
      if (openFence) {
        const before = tail.slice(0, openFence.index);
        if (before) segments.push({ type: 'text', value: before });
        segments.push({ type: 'code', lang: openFence[1] || 'text', value: openFence[2] });
      } else {
        segments.push({ type: 'text', value: tail });
      }
    }

    return segments
      .map((seg) => {
        if (seg.type === 'code') {
          return (
            '<div class="cd-code-block">' +
            '<div class="cd-code-head"><span>' + escapeHtml(seg.lang) + '</span>' +
            '<button type="button" class="cd-code-copy">Copy</button></div>' +
            '<pre><code>' + escapeHtml(seg.value) + '</code></pre></div>'
          );
        }
        return renderMarkdownBlocks(seg.value);
      })
      .join('');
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
        const level = heading[1].length;
        html.push('<h' + level + '>' + renderInlineMarkdown(heading[2]) + '</h' + level + '>');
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
        if (a[i] === b[j]) {
          dp[i * stride + j] = dp[(i + 1) * stride + (j + 1)] + 1;
        } else {
          const down = dp[(i + 1) * stride + j];
          const right = dp[i * stride + (j + 1)];
          dp[i * stride + j] = down >= right ? down : right;
        }
      }
    }

    const rows = [];
    let i = 0;
    let j = 0;
    while (i < n || j < m) {
      if (i < n && j < m && a[i] === b[j]) {
        rows.push({ kind: 'eq', oldLine: i + 1, newLine: j + 1, oldText: a[i], newText: b[j] });
        i++;
        j++;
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

  const AGY_ARCH_SVG =
    '<svg viewBox="0 0 64 64" fill="currentColor" aria-hidden="true">' +
    '<path d="M32 10c-5.4 0-9.6 3.5-12.4 10.6L10.8 46c-1.4 3.6.7 6.8 4.4 6.8 2.4 0 4.5-1.3 6.2-3.3 3.2-3.8 6.8-5.7 10.6-5.7s7.4 1.9 10.6 5.7c1.7 2 3.8 3.3 6.2 3.3 3.7 0 5.8-3.2 4.4-6.8l-8.8-25.4C41.6 13.5 37.4 10 32 10z"/>' +
    '</svg>';

  const SPARK_SVG = AGY_ARCH_SVG;

  const GOOGLE_G_SVG =
    '<svg width="16" height="16" viewBox="0 0 24 24" aria-hidden="true">' +
    '<path fill="#4285F4" d="M23.49 12.27c0-.79-.07-1.55-.2-2.27H12v4.3h6.44a5.5 5.5 0 0 1-2.39 3.61v3h3.87c2.26-2.08 3.57-5.15 3.57-8.64z"/>' +
    '<path fill="#34A853" d="M12 24c3.24 0 5.95-1.07 7.93-2.91l-3.87-3c-1.07.72-2.44 1.15-4.06 1.15-3.12 0-5.77-2.11-6.71-4.95H1.29v3.1A12 12 0 0 0 12 24z"/>' +
    '<path fill="#FBBC05" d="M5.29 14.29A7.2 7.2 0 0 1 4.91 12c0-.79.14-1.56.38-2.29v-3.1H1.29A12 12 0 0 0 0 12c0 1.94.46 3.77 1.29 5.39l4-3.1z"/>' +
    '<path fill="#EA4335" d="M12 4.75c1.76 0 3.34.61 4.59 1.8l3.44-3.44C17.94 1.19 15.23 0 12 0A12 12 0 0 0 1.29 6.61l4 3.1c.94-2.84 3.59-4.96 6.71-4.96z"/>' +
    '</svg>';

  const NEW_CHAT_SVG =
    '<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true">' +
    '<path d="M12 5v14M5 12h14"/></svg>';

  const HISTORY_SVG =
    '<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">' +
    '<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M9 4v16"/></svg>';

  const USAGE_SVG =
    '<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">' +
    '<path d="M18 20V10"/><path d="M12 20V4"/><path d="M6 20v-6"/></svg>';

  const COPY_SVG =
    '<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">' +
    '<rect x="9" y="9" width="13" height="13" rx="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/></svg>';

  const FOLDER_SVG =
    '<svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">' +
    '<path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/></svg>';

  const SEND_SVG =
    '<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.3" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">' +
    '<path d="M5 12h14"/><path d="m13 5 7 7-7 7"/></svg>';

  const STOP_SVG =
    '<svg width="11" height="11" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">' +
    '<rect x="4" y="4" width="16" height="16" rx="3"/></svg>';

  const els = {};

  function loadSavedThreads() {
    try {
      const raw = localStorage.getItem(THREADS_STORAGE_KEY);
      const parsed = raw ? JSON.parse(raw) : [];
      if (Array.isArray(parsed)) {
        state.threads = parsed.slice(0, MAX_SAVED_THREADS);
      }
    } catch (_) {
      state.threads = [];
    }
  }

  function persistCurrentThread() {
    if (state.turns.length === 0) return;
    const firstPrompt = state.turns[0].prompt || 'Conversation';
    const title = firstPrompt.replace(/\s+/g, ' ').trim().slice(0, 46) || 'Conversation';
    if (!state.currentThreadId) {
      state.currentThreadId = 'thr-' + Date.now();
    }
    const snapshot = {
      id: state.currentThreadId,
      conversationId: state.currentConversationId || null,
      title,
      updatedAt: Date.now(),
      turns: state.turns.map((t) => ({
        runId: t.runId,
        prompt: t.prompt,
        model: t.model,
        effort: t.effort,
        attachmentLabels: t.attachmentLabels,
        status: t.status === 'running' ? 'completed' : t.status,
        output: t.output,
        stderr: t.stderr,
        thinking: t.thinking,
        tools: (t.tools || []).map((tl) => Object.assign({}, tl, { done: true })),
        files: t.files,
        errors: t.errors,
        usage: t.usage || null,
        exitCode: t.exitCode,
        durationMs: t.durationMs
      }))
    };
    const rest = state.threads.filter((th) => th.id !== snapshot.id);
    state.threads = [snapshot].concat(rest).slice(0, MAX_SAVED_THREADS);
    try {
      localStorage.setItem(THREADS_STORAGE_KEY, JSON.stringify(state.threads));
    } catch (_) {}
    updateThreadTitle();
  }

  function updateThreadTitle() {
    if (!els.threadTitle) return;
    if (state.turns.length > 0) {
      const first = (state.turns[0].prompt || '').replace(/\s+/g, ' ').trim();
      els.threadTitle.textContent = first ? first.slice(0, 34) + (first.length > 34 ? '…' : '') : 'Conversation';
    } else {
      els.threadTitle.textContent = 'New Conversation';
    }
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
    state.activeSelection = null;
    state.terminalOutput = null;
    closeTopPopover();
    renderChips();
    renderReviewBar();
    updateThreadTitle();
    renderStream(false);
    els.prompt.focus();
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
    closeTopPopover();
    renderReviewBar();
    updateThreadTitle();
    renderStream(true);
  }

  function buildDom() {
    const fab = document.createElement('button');
    fab.id = 'cd-agent-fab';
    fab.type = 'button';
    fab.setAttribute('aria-label', 'Toggle Antigravity Agent');
    fab.innerHTML =
      '<span class="cd-fab-spark">' + SPARK_SVG + '</span>' +
      '<span>Antigravity</span>' +
      '<span class="cd-fab-dot" id="cd-fab-dot"></span>';

    const backdrop = document.createElement('div');
    backdrop.id = 'cd-agent-backdrop';

    const board = document.createElement('aside');
    board.id = 'cd-agent-board';
    board.setAttribute('aria-label', 'Antigravity Agent');
    board.innerHTML =
      '<div class="cd-resize-handle" id="cd-resize-handle"></div>' +
      '<header class="cd-header">' +
        '<div class="cd-header-left">' +
          '<button type="button" class="cd-icon-btn" id="cd-btn-history" title="Conversations" aria-label="Conversations">' + HISTORY_SVG + '</button>' +
          '<button type="button" class="cd-thread-btn" id="cd-btn-thread" title="Conversation history">' +
            '<span class="cd-thread-title" id="cd-thread-title">New Conversation</span>' +
            '<span class="cd-chevron">&#x25be;</span>' +
          '</button>' +
        '</div>' +
        '<div class="cd-header-actions">' +
          '<button type="button" class="cd-icon-btn" id="cd-btn-usage" title="Models &amp; Quota (/usage)" aria-label="Models and Quota">' + USAGE_SVG + '</button>' +
          '<button type="button" class="cd-icon-btn" id="cd-btn-new" title="New Conversation" aria-label="New Conversation">' + NEW_CHAT_SVG + '</button>' +
          '<button type="button" class="cd-account-trigger" id="cd-btn-account" title="Account &amp; Usage">' +
            '<span class="cd-avatar is-guest" id="cd-avatar"><img class="cd-avatar-img" id="cd-avatar-img" alt="" referrerpolicy="no-referrer" style="display:none"><span id="cd-avatar-letter">G</span><span class="cd-avatar-dot" id="cd-status-dot"></span></span>' +
            '<span class="cd-tier-badge" id="cd-tier-badge" style="display:none"></span>' +
          '</button>' +
          '<button type="button" class="cd-icon-btn" id="cd-btn-close" title="Close" aria-label="Close">&#x2715;</button>' +
        '</div>' +
        '<div class="cd-top-popover is-hidden" id="cd-top-popover"></div>' +
      '</header>' +
      '<div class="cd-toast is-hidden" id="cd-toast">' +
        '<span id="cd-toast-text"></span>' +
        '<button type="button" class="cd-chip-remove" id="cd-toast-close" aria-label="Dismiss">&times;</button>' +
      '</div>' +
      '<section class="cd-lock-view" id="cd-lock-view">' +
        '<div class="cd-agy-emblem">' + AGY_ARCH_SVG + '</div>' +
        '<h3>Sign in to Antigravity</h3>' +
        '<p>Masuk dengan akun Google Anda — model, kuota, dan status langganan langsung tersinkron otomatis.</p>' +
        '<div class="cd-lock-error" id="cd-lock-error" style="display:none"></div>' +
        '<div class="cd-lock-actions">' +
          '<button type="button" class="cd-google-btn" id="cd-btn-login">' + GOOGLE_G_SVG + '<span id="cd-btn-login-text">Continue with Google</span></button>' +
          '<button type="button" class="cd-btn" id="cd-btn-check-auth" style="display:none">Cek Status Login</button>' +
        '</div>' +
      '</section>' +
      '<section class="cd-main-view is-hidden" id="cd-main-view">' +
        '<div class="cd-stream" id="cd-stream"></div>' +
        '<div class="cd-review-bar is-hidden" id="cd-review-bar"></div>' +
        '<div class="cd-composer-wrap" id="cd-composer-wrap">' +
          '<div class="cd-popover is-hidden" id="cd-popover" role="listbox"></div>' +
          '<div class="cd-composer-box">' +
            '<div class="cd-composer-ctx">' +
              '<button type="button" class="cd-ctx-ws" id="cd-ctx-ws" title="Browse workspace files">' + FOLDER_SVG + '<span id="cd-ctx-ws-name">Workspace</span></button>' +
            '</div>' +
            '<div class="cd-chips" id="cd-chips"></div>' +
            '<textarea class="cd-textarea" id="cd-prompt" rows="1" placeholder="Ask anything, @ to mention, / for actions"></textarea>' +
            '<div class="cd-composer-footer">' +
              '<div class="cd-composer-left">' +
                '<button type="button" class="cd-plus-btn" id="cd-btn-attach" title="Attach files, selection, or terminal" aria-label="Attach context">+</button>' +
                '<button type="button" class="cd-model-trigger" id="cd-btn-model" aria-haspopup="listbox">' +
                  '<span class="cd-model-label" id="cd-model-label">Auto</span>' +
                  '<span class="cd-effort-tag" id="cd-effort-label"></span>' +
                  '<span class="cd-chevron">&#x25b4;</span>' +
                '</button>' +
                '<button type="button" class="cd-inline-pill" id="cd-btn-mode" title="Execution mode">' +
                  '<span id="cd-mode-label">Planning</span><span class="cd-chevron">&#x25be;</span>' +
                '</button>' +
              '</div>' +
              '<button type="button" class="cd-send-btn" id="cd-btn-send" aria-label="Send">' + SEND_SVG + '</button>' +
            '</div>' +
          '</div>' +
        '</div>' +
      '</section>';

    const modalRoot = document.createElement('div');
    modalRoot.id = 'cd-modal-root';

    document.body.appendChild(fab);
    document.body.appendChild(backdrop);
    document.body.appendChild(board);
    document.body.appendChild(modalRoot);

    els.fab = fab;
    els.fabDot = document.getElementById('cd-fab-dot');
    els.backdrop = backdrop;
    els.board = board;
    els.resizeHandle = document.getElementById('cd-resize-handle');
    els.btnThread = document.getElementById('cd-btn-thread');
    els.threadTitle = document.getElementById('cd-thread-title');
    els.btnUsage = document.getElementById('cd-btn-usage');
    els.btnNew = document.getElementById('cd-btn-new');
    els.btnHistory = document.getElementById('cd-btn-history');
    els.btnAccount = document.getElementById('cd-btn-account');
    els.avatar = document.getElementById('cd-avatar');
    els.avatarImg = document.getElementById('cd-avatar-img');
    els.avatarLetter = document.getElementById('cd-avatar-letter');
    els.statusDot = document.getElementById('cd-status-dot');
    els.tierBadge = document.getElementById('cd-tier-badge');
    els.btnClose = document.getElementById('cd-btn-close');
    els.topPopover = document.getElementById('cd-top-popover');
    els.toast = document.getElementById('cd-toast');
    els.toastText = document.getElementById('cd-toast-text');
    els.toastClose = document.getElementById('cd-toast-close');
    els.lockView = document.getElementById('cd-lock-view');
    els.lockError = document.getElementById('cd-lock-error');
    els.btnLogin = document.getElementById('cd-btn-login');
    els.btnLoginText = document.getElementById('cd-btn-login-text');
    els.btnCheckAuth = document.getElementById('cd-btn-check-auth');
    els.mainView = document.getElementById('cd-main-view');
    els.stream = document.getElementById('cd-stream');
    els.reviewBar = document.getElementById('cd-review-bar');
    els.ctxWs = document.getElementById('cd-ctx-ws');
    els.ctxWsName = document.getElementById('cd-ctx-ws-name');
    els.popover = document.getElementById('cd-popover');
    els.chips = document.getElementById('cd-chips');
    els.btnAttach = document.getElementById('cd-btn-attach');
    els.btnMode = document.getElementById('cd-btn-mode');
    els.modeLabel = document.getElementById('cd-mode-label');
    els.prompt = document.getElementById('cd-prompt');
    els.btnModel = document.getElementById('cd-btn-model');
    els.modelLabel = document.getElementById('cd-model-label');
    els.effortLabel = document.getElementById('cd-effort-label');
    els.btnSend = document.getElementById('cd-btn-send');
    els.modalRoot = modalRoot;
    els.activityItem = null;
    els.activityDot = null;
  }

  function mountActivityBarButton() {
    if (els.activityItem && document.body.contains(els.activityItem)) return true;
    const container = document.querySelector(
      '.part.activitybar .composite-bar ul.actions-container, .part.activitybar ul.actions-container'
    );
    if (!container) return false;
    const li = document.createElement('li');
    li.className = 'action-item cd-activity-item';
    li.setAttribute('role', 'tab');
    li.setAttribute('tabindex', '0');
    li.setAttribute('title', 'Antigravity Agent (Ctrl+Shift+I)');
    li.setAttribute('aria-label', 'Antigravity Agent');
    li.innerHTML = SPARK_SVG + '<span class="cd-activity-dot"></span>';
    li.addEventListener('click', () => setOpen(!state.open));
    li.addEventListener('keydown', (e) => {
      if (e.key === 'Enter' || e.key === ' ') {
        e.preventDefault();
        setOpen(!state.open);
      }
    });
    container.appendChild(li);
    els.activityItem = li;
    els.activityDot = li.querySelector('.cd-activity-dot');
    updateAuthUi();
    return true;
  }

  function watchActivityBar() {
    if (mountActivityBarButton()) return;
    const observer = new MutationObserver(() => {
      if (mountActivityBarButton()) {
        observer.disconnect();
      }
    });
    observer.observe(document.body, { childList: true, subtree: true });
    window.setTimeout(() => observer.disconnect(), 30000);
  }

  function showToast(message, isError) {
    clearTimeout(state.toastTimer);
    els.toastText.textContent = String(message || '');
    els.toast.classList.toggle('is-error', Boolean(isError));
    els.toast.classList.remove('is-hidden');
    state.toastTimer = window.setTimeout(() => {
      els.toast.classList.add('is-hidden');
    }, isError ? 5500 : 3000);
  }

  function hideToast() {
    clearTimeout(state.toastTimer);
    els.toast.classList.add('is-hidden');
  }

  function setOpen(nextOpen) {
    state.open = Boolean(nextOpen);
    els.board.classList.toggle('is-open', state.open);
    els.backdrop.classList.toggle('is-open', state.open);
    els.fab.classList.toggle('is-hidden', state.open);
    if (els.activityItem) {
      els.activityItem.classList.toggle('is-open', state.open);
      els.activityItem.setAttribute('aria-selected', state.open ? 'true' : 'false');
    }
    if (state.open) {
      refreshAuthStatus(!state.syncedTierOnce);
      if (state.auth.authenticated) {
        loadModels(false);
        window.setTimeout(() => els.prompt.focus(), 180);
      }
    } else {
      closePopover();
      closeTopPopover();
    }
  }

  function formatPaidTierBadge(rawTier) {
    const cleaned = String(rawTier || '').trim();
    if (!cleaned) return null;
    const lower = cleaned.toLowerCase();
    if (
      lower === 'free' ||
      lower === 'free-tier' ||
      lower === 'legacy-tier' ||
      lower === 'none' ||
      lower === 'google account'
    ) {
      return null;
    }
    if (lower.includes('ultra') || lower.includes('ge-ultra')) return { label: 'ULTRA', cls: 'is-ultra' };
    if (lower.includes('enterprise')) return { label: 'ENTERPRISE', cls: 'is-ultra' };
    if (lower.includes('team') || lower.includes('business')) return { label: 'TEAM', cls: 'is-pro' };
    if (
      lower.includes('pro') ||
      lower.includes('standard') ||
      lower.includes('g1-pro') ||
      lower.includes('one ai') ||
      lower.includes('premium')
    ) {
      return { label: 'PRO', cls: 'is-pro' };
    }
    return { label: cleaned.toUpperCase(), cls: 'is-pro' };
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

  function resolveSubscriptionBadge(report, includeFallback) {
    const rawReportPlan = report && report.plan ? String(report.plan).trim() : '';
    const rawAuthTier = state.auth && state.auth.subscription_tier ? String(state.auth.subscription_tier).trim() : '';
    const explicitPaid = formatPaidTierBadge(rawReportPlan) || formatPaidTierBadge(rawAuthTier);
    if (explicitPaid) return explicitPaid;

    const combined = (rawReportPlan + ' ' + rawAuthTier).toLowerCase();
    if (combined.includes('free')) {
      return includeFallback ? { label: 'FREE', cls: '' } : null;
    }
    if (hasProModelEntitlement(report)) {
      return { label: 'PRO', cls: 'is-pro' };
    }
    return includeFallback ? { label: 'ACTIVE', cls: 'is-pro' } : null;
  }

  function updateAuthUi() {
    const auth = state.auth || {};
    const authed = Boolean(auth.authenticated);
    const quota = auth.quota_status || {};
    const qState = String(quota.status || 'unknown').toLowerCase();

    els.lockView.classList.toggle('is-hidden', authed);
    els.mainView.classList.toggle('is-hidden', !authed);
    els.btnUsage.style.display = authed ? '' : 'none';
    els.btnNew.style.display = authed ? '' : 'none';
    els.btnHistory.style.display = authed ? '' : 'none';
    if (els.ctxWsName) {
      els.ctxWsName.textContent = basename(getWorkspace()) || 'Workspace';
    }
    if (state.turns.length === 0) {
      renderStream(false);
    }

    const identity = auth.display_name || auth.email || '';
    const letter = authed && identity ? identity.trim().charAt(0).toUpperCase() : 'G';
    els.avatarLetter.textContent = letter;
    els.avatar.classList.toggle('is-guest', !authed);

    const avatarSrc = authed ? resolveAvatarSrc(auth.avatar_url) : null;
    if (els.avatarImg) {
      if (avatarSrc) {
        if (els.avatarImg.getAttribute('data-src') !== avatarSrc) {
          els.avatarImg.setAttribute('data-src', avatarSrc);
          els.avatarImg.onload = () => {
            els.avatarImg.style.display = 'block';
            els.avatarLetter.style.display = 'none';
            els.avatar.classList.add('has-photo');
          };
          els.avatarImg.onerror = () => {
            els.avatarImg.style.display = 'none';
            els.avatarLetter.style.display = '';
            els.avatar.classList.remove('has-photo');
          };
          els.avatarImg.src = avatarSrc;
        }
      } else {
        els.avatarImg.removeAttribute('data-src');
        els.avatarImg.removeAttribute('src');
        els.avatarImg.style.display = 'none';
        els.avatarLetter.style.display = '';
        els.avatar.classList.remove('has-photo');
      }
    }

    els.statusDot.className = 'cd-avatar-dot';
    if (authed) {
      if (qState === 'exceeded') els.statusDot.classList.add('is-exceeded');
      else if (qState === 'warning') els.statusDot.classList.add('is-warning');
      else els.statusDot.classList.add('is-active');
    }

    const paidBadge = authed ? resolveSubscriptionBadge(state.usageData, false) : null;
    els.tierBadge.className = 'cd-tier-badge';
    if (paidBadge) {
      els.tierBadge.textContent = paidBadge.label;
      els.tierBadge.classList.add(paidBadge.cls);
      els.tierBadge.style.display = '';
    } else {
      els.tierBadge.textContent = '';
      els.tierBadge.style.display = 'none';
    }

    els.btnAccount.title = authed
      ? (identity + (paidBadge ? ' · ' + paidBadge.label : ''))
      : 'Not signed in';

    const isRunning = Boolean(state.activeRunId);
    els.fabDot.className = 'cd-fab-dot' + (isRunning ? ' is-running' : (authed ? ' is-auth' : ''));
    if (els.activityDot) {
      els.activityDot.className = 'cd-activity-dot' + (authed ? ' is-auth' : '');
    }

    if (!authed && auth.last_error) {
      els.lockError.textContent = auth.last_error;
      els.lockError.style.display = '';
    } else {
      els.lockError.style.display = 'none';
    }

    els.btnLogin.disabled = state.authLoading;
    els.btnLoginText.textContent = state.authLoading
      ? 'Opening Google Sign-In…'
      : (state.loginPending ? 'Reopen Google Sign-In' : 'Continue with Google');
    els.btnCheckAuth.style.display = state.loginPending ? '' : 'none';

    updateSendButton();
  }

  function applyAuthStatus(status) {
    if (!status || typeof status !== 'object') return;
    const wasAuthed = Boolean(state.auth.authenticated);
    const wasPending = Boolean(state.loginPending);
    state.auth = status;
    if (status.authenticated) {
      stopAuthPolling();
      state.loginPending = false;
      if (wasPending) {
        const b = bridge();
        if (b && typeof b.onAuthCompleted === 'function') {
          b.onAuthCompleted();
        }
      }
      if (!wasAuthed) {
        state.syncedTierOnce = true;
        refreshAuthStatus(true);
        loadModels(true);
        showToast('Tersinkron langsung dengan akun Google.', false);
      } else if (!state.syncedTierOnce) {
        state.syncedTierOnce = true;
        refreshAuthStatus(true);
      }
    }
    updateAuthUi();
    if (state.activeTopPopover === 'account') {
      renderAccountPopover();
    }
  }

  async function refreshAuthStatus(queryCli) {
    try {
      const suffix = queryCli ? '?refresh_cli=true' : '';
      const resp = await apiFetch('/api/auth/status' + suffix, { method: 'GET' });
      if (!resp.ok) return;
      const data = await resp.json();
      applyAuthStatus(data);
    } catch (_) {}
  }

  async function forceRefreshAuth() {
    closeTopPopover();
    try {
      const endpoint = state.auth.authenticated ? '/api/auth/refresh' : '/api/auth/status?refresh_cli=true';
      const method = state.auth.authenticated ? 'POST' : 'GET';
      const resp = await apiFetch(endpoint, { method });
      const data = await resp.json().catch(() => null);
      if (resp.ok && data) {
        applyAuthStatus(data);
        await refreshAuthStatus(true);
        await loadModels(true);
        showToast('Akun & model disinkronkan.', false);
      } else {
        await refreshAuthStatus(true);
        if (data && data.message) showToast(data.message, true);
      }
    } catch (err) {
      showToast('Gagal menyinkronkan akun: ' + err.message, true);
    }
  }

  function startAuthPolling(ttlSecs) {
    stopAuthPolling();
    const duration = Math.min(Math.max(Number(ttlSecs || 300), 30), 600) * 1000;
    state.authPollDeadline = Date.now() + duration;
    state.authPollTimer = window.setInterval(() => {
      if (Date.now() > state.authPollDeadline || state.auth.authenticated) {
        stopAuthPolling();
        return;
      }
      refreshAuthStatus(false);
    }, AUTH_POLL_INTERVAL_MS);
  }

  function stopAuthPolling() {
    if (state.authPollTimer) {
      clearInterval(state.authPollTimer);
      state.authPollTimer = null;
    }
  }

  async function startLogin(flow) {
    state.authLoading = true;
    updateAuthUi();
    try {
      const hasNativeTabs = Boolean(
        window.AndroidHost && typeof window.AndroidHost.launchAuthUrl === 'function'
      );
      const resp = await apiFetch('/api/auth/login', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          redirect_mode: hasNativeTabs ? 'deep_link' : 'loopback',
          flow: flow || 'auto'
        })
      });
      const data = await resp.json().catch(() => ({}));
      if (!resp.ok) {
        state.auth.last_error = data.message || 'Gagal memulai login Google.';
        updateAuthUi();
        return;
      }

      state.auth.last_error = null;
      if (!data.auth_url || data.flow === 'agy_native_already_authenticated') {
        state.loginPending = false;
        await refreshAuthStatus(true);
        await loadModels(true);
        updateAuthUi();
        return;
      }

      state.loginPending = true;
      startAuthPolling(data.expires_in_secs);
      updateAuthUi();

      const b = bridge();
      const handledNatively = b && typeof b.launchAuthUrl === 'function'
        ? b.launchAuthUrl(data.auth_url)
        : false;
      if (!handledNatively) {
        const popup = window.open(data.auth_url, '_blank', 'noopener,noreferrer');
        if (!popup) {
          showToast('Izinkan popup browser untuk menyelesaikan login Google.', true);
        }
      }
    } catch (err) {
      state.auth.last_error = 'Tidak dapat menghubungi layanan auth: ' + err.message;
      updateAuthUi();
    } finally {
      state.authLoading = false;
      updateAuthUi();
    }
  }

  async function logout() {
    closeTopPopover();
    closeActiveStream();
    stopAuthPolling();
    state.loginPending = false;
    state.syncedTierOnce = false;
    try {
      const resp = await apiFetch('/api/auth/logout', { method: 'POST' });
      const data = await resp.json().catch(() => null);
      if (data) applyAuthStatus(data);
      const b = bridge();
      if (b && typeof b.onLogout === 'function') {
        b.onLogout();
      }
      showToast('Berhasil keluar dari akun.', false);
    } catch (err) {
      showToast('Gagal logout: ' + err.message, true);
    }
  }

  async function loadModels(forceRefresh) {
    try {
      const suffix = forceRefresh ? '?refresh=true' : '';
      const resp = await apiFetch('/api/agent/models' + suffix, { method: 'GET' });
      if (!resp.ok) return;
      const data = await resp.json();
      if (Array.isArray(data.models) && data.models.length > 0) {
        state.models = data.models;
      }
      if (data.selected_model) state.selectedModel = data.selected_model;
      if (data.selected_effort) state.selectedEffort = data.selected_effort;
      if (data.selected_mode) state.selectedMode = data.selected_mode;
      state.modelsSource = data.source || 'agy';
      updateModelLabel();
      updateModeLabel();
      if (state.activePopover === 'models') {
        renderModelPopover();
      }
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

  async function selectModel(modelId) {
    state.selectedModel = modelId;
    updateModelLabel();
    closePopover();
    await persistPreferences();
  }

  async function selectEffort(effortId) {
    state.selectedEffort = effortId;
    updateModelLabel();
    if (state.activePopover === 'models') {
      renderModelPopover();
    }
    await persistPreferences();
  }

  async function selectMode(modeId) {
    state.selectedMode = modeId === 'fast' ? 'fast' : 'planning';
    updateModeLabel();
    closePopover();
    await persistPreferences();
  }

  function updateModelLabel() {
    const label = modelDisplayLabel(state.selectedModel);
    const eff = effectiveEffortForModel(state.selectedModel, state.selectedEffort);
    els.modelLabel.textContent = label;
    if (eff) {
      els.effortLabel.textContent = effortDisplayLabel(eff);
      els.effortLabel.style.display = '';
      els.btnModel.title = label + ' · ' + effortDisplayLabel(eff);
    } else {
      els.effortLabel.textContent = '';
      els.effortLabel.style.display = 'none';
      els.btnModel.title = label;
    }
  }

  function updateModeLabel() {
    els.modeLabel.textContent = state.selectedMode === 'fast' ? 'Fast' : 'Planning';
  }

  function closeTopPopover() {
    state.activeTopPopover = null;
    els.topPopover.classList.add('is-hidden');
    els.topPopover.classList.remove('is-left');
    els.topPopover.innerHTML = '';
  }

  async function switchGoogleAccount() {
    closeModal();
    closeTopPopover();
    await logout();
    await startLogin('auto');
  }

  function renderAvatarLgHtml(auth) {
    const authed = Boolean(auth && auth.authenticated);
    const identity = (auth && (auth.display_name || auth.email)) || '';
    const letter = authed && identity ? identity.trim().charAt(0).toUpperCase() : 'G';
    const src = authed ? resolveAvatarSrc(auth && auth.avatar_url) : null;
    if (src) {
      return (
        '<span class="cd-avatar-lg">' +
          '<img src="' + escapeHtml(src) + '" alt="" referrerpolicy="no-referrer" onerror="this.style.display=\'none\';this.nextElementSibling.style.display=\'\'">' +
          '<span style="display:none">' + escapeHtml(letter) + '</span>' +
        '</span>'
      );
    }
    return '<span class="cd-avatar-lg">' + escapeHtml(letter) + '</span>';
  }

  function renderAccountPopover() {
    closePopover();
    state.activeTopPopover = 'account';
    els.topPopover.classList.remove('is-left');
    const auth = state.auth || {};
    const authed = Boolean(auth.authenticated);
    const paidBadge = authed ? resolveSubscriptionBadge(state.usageData, false) : null;
    const badgeHtml = paidBadge
      ? '<span class="cd-tier-badge ' + paidBadge.cls + '">' + escapeHtml(paidBadge.label) + '</span>'
      : '';
    const primaryLabel = authed
      ? (auth.display_name || auth.email || 'Google Account')
      : 'Not signed in';
    const subText = authed
      ? (auth.email && auth.display_name
          ? auth.email
          : (auth.quota_status && auth.quota_status.summary ? auth.quota_status.summary : 'Google Account synced'))
      : 'Belum login';

    els.topPopover.innerHTML =
      '<div class="cd-acc-card">' +
        renderAvatarLgHtml(auth) +
        '<div class="cd-acc-info">' +
          '<div class="cd-acc-row">' +
            '<span class="cd-acc-email">' + escapeHtml(primaryLabel) + '</span>' +
            badgeHtml +
          '</div>' +
          '<span class="cd-acc-sub">' + escapeHtml(subText) + '</span>' +
        '</div>' +
      '</div>' +
      (authed
        ? '<button type="button" class="cd-pop-item" data-top-action="usage"><span class="cd-pop-main"><span class="cd-pop-title">View Usage (Models &amp; Quota)</span><span class="cd-pop-sub">Cek kuota mingguan, 5-jam &amp; reset timer</span></span></button>'
        : '') +
      '<button type="button" class="cd-pop-item" data-top-action="sync">' +
        '<span class="cd-pop-title">Sync Account &amp; Models</span>' +
      '</button>' +
      (authed
        ? '<button type="button" class="cd-pop-item" data-top-action="logout"><span class="cd-pop-title" style="color:var(--cd-err)">Sign out</span></button>'
        : '<button type="button" class="cd-pop-item" data-top-action="login"><span class="cd-pop-title">Continue with Google</span></button>');
    els.topPopover.classList.remove('is-hidden');
  }

  function renderHistoryPopover() {
    closePopover();
    state.activeTopPopover = 'history';
    els.topPopover.classList.add('is-left');
    const itemsHtml = state.threads.length === 0
      ? '<div class="cd-diff-note" style="padding:12px">Belum ada riwayat percakapan.</div>'
      : state.threads.map((th) => {
          const isCur = th.id === state.currentThreadId;
          const count = Array.isArray(th.turns) ? th.turns.length : 0;
          return (
            '<button type="button" class="cd-pop-item' + (isCur ? ' is-selected' : '') + '" data-thread-id="' + escapeHtml(th.id) + '">' +
              '<span class="cd-pop-main">' +
                '<span class="cd-pop-title">' + escapeHtml(th.title) + '</span>' +
                '<span class="cd-pop-sub">' + count + ' message' + (count === 1 ? '' : 's') + '</span>' +
              '</span>' +
              (isCur ? '<span class="cd-pop-check">&#x2713;</span>' : '') +
            '</button>'
          );
        }).join('');
    els.topPopover.innerHTML =
      '<div class="cd-pop-header"><span>Conversations</span>' +
        '<button type="button" class="cd-code-copy" data-top-action="new">+ New</button>' +
      '</div>' +
      itemsHtml;
    els.topPopover.classList.remove('is-hidden');
  }

  async function addAttachmentPaths(rawPaths) {
    if (!Array.isArray(rawPaths) || rawPaths.length === 0) return;
    try {
      const resp = await apiFetch('/api/agent/validate-files', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          workspace_dir: getWorkspace() || undefined,
          files: rawPaths
        })
      });
      const data = await resp.json().catch(() => ({}));
      if (!resp.ok) {
        showToast(data.message || 'Gagal memvalidasi lampiran.', true);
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
        const first = data.rejected[0];
        showToast('Lampiran ditolak (' + basename(first.path) + '): ' + first.reason, true);
      } else if (added > 0) {
        showToast(added + ' file dilampirkan.', false);
      }
    } catch (err) {
      showToast('Gagal memeriksa file: ' + err.message, true);
    }
  }

  function attachActiveSelection() {
    closePopover();
    const b = bridge();
    const sel = b && typeof b.getActiveEditorSelection === 'function'
      ? b.getActiveEditorSelection()
      : null;
    if (!sel || !sel.content || !sel.content.trim()) {
      showToast('Tidak ada teks terpilih di editor aktif.', true);
      return;
    }
    state.activeSelection = sel;
    renderChips();
    showToast('Seleksi editor dilampirkan.', false);
  }

  async function attachLastTerminalOutput() {
    closePopover();
    const b = bridge();
    if (!b || typeof b.getLastTerminalOutput !== 'function') {
      showToast('Bridge terminal belum tersedia.', true);
      return;
    }
    try {
      const data = await b.getLastTerminalOutput(16384);
      if (!data || !data.output || !data.output.trim()) {
        showToast('Output terminal terakhir masih kosong.', true);
        return;
      }
      state.terminalOutput = data;
      renderChips();
      showToast('Output terminal dilampirkan.', false);
    } catch (err) {
      showToast('Gagal mengambil output terminal: ' + err.message, true);
    }
  }

  async function triggerExternalFilePicker() {
    closePopover();
    const b = bridge();
    if (!b || typeof b.pickExternalFiles !== 'function' ||
        !(window.AndroidHost && typeof window.AndroidHost.openFilePicker === 'function')) {
      openFileBrowser(getWorkspace() || '/storage/emulated/0');
      return;
    }
    try {
      const paths = await b.pickExternalFiles(true);
      if (Array.isArray(paths) && paths.length > 0) {
        await addAttachmentPaths(paths);
      }
    } catch (err) {
      showToast('Gagal membuka picker file: ' + err.message, true);
    }
  }

  function renderChips() {
    const parts = [];
    state.attachments.forEach((att, idx) => {
      const size = att.is_dir ? 'folder' : formatBytes(att.size_bytes);
      parts.push(
        '<span class="cd-chip" title="' + escapeHtml(att.path) + '">' +
          '<span class="cd-chip-badge">' + escapeHtml(att.badge || (att.is_dir ? 'DIR' : 'FILE')) + '</span>' +
          '<span class="cd-chip-name">' + escapeHtml(att.display_name) + '</span>' +
          (size ? '<span class="cd-chip-size">' + escapeHtml(size) + '</span>' : '') +
          '<button type="button" class="cd-chip-remove" data-remove-file="' + idx + '" aria-label="Remove">&times;</button>' +
        '</span>'
      );
    });

    if (state.activeSelection) {
      const sel = state.activeSelection;
      const range = sel.start_line
        ? 'L' + sel.start_line + (sel.end_line && sel.end_line !== sel.start_line ? '-L' + sel.end_line : '')
        : 'selection';
      parts.push(
        '<span class="cd-chip" title="' + escapeHtml(sel.path) + '">' +
          '<span class="cd-chip-badge">SEL</span>' +
          '<span class="cd-chip-name">' + escapeHtml(basename(sel.path) + ' (' + range + ')') + '</span>' +
          '<button type="button" class="cd-chip-remove" data-remove-sel="1" aria-label="Remove">&times;</button>' +
        '</span>'
      );
    }

    if (state.terminalOutput) {
      parts.push(
        '<span class="cd-chip" title="Terminal output">' +
          '<span class="cd-chip-badge">TERM</span>' +
          '<span class="cd-chip-name">' + escapeHtml(state.terminalOutput.session_id) + '</span>' +
          '<button type="button" class="cd-chip-remove" data-remove-term="1" aria-label="Remove">&times;</button>' +
        '</span>'
      );
    }

    els.chips.innerHTML = parts.join('');
  }

  function closePopover() {
    state.activePopover = null;
    state.mention.active = false;
    state.slash.active = false;
    els.popover.classList.add('is-hidden');
    els.popover.innerHTML = '';
  }

  function renderAttachPopover() {
    closeTopPopover();
    state.activePopover = 'attach';
    els.popover.innerHTML =
      '<div class="cd-pop-header"><span>Add Context</span></div>' +
      '<button type="button" class="cd-pop-item" data-attach-action="workspace">' +
        '<span class="cd-pop-main"><span class="cd-pop-title">Workspace Files &amp; Folders</span><span class="cd-pop-sub">Pilih file/folder dari proyek aktif</span></span>' +
        '<span class="cd-chip-badge">DIR</span>' +
      '</button>' +
      '<button type="button" class="cd-pop-item" data-attach-action="system">' +
        '<span class="cd-pop-main"><span class="cd-pop-title">Upload Any File (*/*)</span><span class="cd-pop-sub">Gambar, PDF, kode, JSON, log, ZIP</span></span>' +
        '<span class="cd-chip-badge">FILE</span>' +
      '</button>' +
      '<button type="button" class="cd-pop-item" data-attach-action="storage">' +
        '<span class="cd-pop-main"><span class="cd-pop-title">Internal Storage</span><span class="cd-pop-sub">/storage/emulated/0</span></span>' +
        '<span class="cd-chip-badge">SD</span>' +
      '</button>' +
      '<button type="button" class="cd-pop-item" data-attach-action="selection">' +
        '<span class="cd-pop-main"><span class="cd-pop-title">Active Editor Selection</span><span class="cd-pop-sub">Lampirkan blok kode terpilih</span></span>' +
        '<span class="cd-chip-badge">SEL</span>' +
      '</button>' +
      '<button type="button" class="cd-pop-item" data-attach-action="terminal">' +
        '<span class="cd-pop-main"><span class="cd-pop-title">Last Terminal Output</span><span class="cd-pop-sub">Lampirkan log terminal terakhir</span></span>' +
        '<span class="cd-chip-badge">TERM</span>' +
      '</button>';
    els.popover.classList.remove('is-hidden');
  }

  function renderModePopover() {
    closeTopPopover();
    state.activePopover = 'mode';
    els.popover.innerHTML =
      '<div class="cd-pop-header"><span>Agent Mode</span></div>' +
      '<button type="button" class="cd-pop-item' + (state.selectedMode === 'planning' ? ' is-selected' : '') + '" data-mode-id="planning">' +
        '<span class="cd-pop-main"><span class="cd-pop-title">Planning</span><span class="cd-pop-sub">Agent plans before executing complex tasks</span></span>' +
        (state.selectedMode === 'planning' ? '<span class="cd-pop-check">&#x2713;</span>' : '') +
      '</button>' +
      '<button type="button" class="cd-pop-item' + (state.selectedMode === 'fast' ? ' is-selected' : '') + '" data-mode-id="fast">' +
        '<span class="cd-pop-main"><span class="cd-pop-title">Fast</span><span class="cd-pop-sub">Execute direct edits immediately</span></span>' +
        (state.selectedMode === 'fast' ? '<span class="cd-pop-check">&#x2713;</span>' : '') +
      '</button>';
    els.popover.classList.remove('is-hidden');
  }

  function providerBadgeLabel(provider) {
    const p = String(provider || '').toLowerCase();
    if (p === 'antigravity') return { text: 'AGY', cls: 'is-agy' };
    if (p === 'anthropic') return { text: 'CLAUDE', cls: 'is-claude' };
    if (p === 'google') return { text: 'GEMINI', cls: 'is-google' };
    return p ? { text: p.toUpperCase(), cls: '' } : null;
  }

  function renderModelPopover() {
    closeTopPopover();
    state.activePopover = 'models';

    const supportedEfforts = getSupportedEfforts(state.selectedModel);
    const activeEffort = effectiveEffortForModel(state.selectedModel, state.selectedEffort);
    const visibleEfforts = EFFORT_OPTIONS.filter((opt) => supportedEfforts.includes(opt.id));

    const effortBar = visibleEfforts.length > 0
      ? '<div class="cd-pop-header"><span>Thinking Level</span>' +
          '<button type="button" class="cd-code-copy" data-refresh-models="1">Sync</button>' +
        '</div>' +
        '<div class="cd-effort-bar" style="grid-template-columns:repeat(' + visibleEfforts.length + ',1fr)">' +
          visibleEfforts.map((opt) =>
            '<button type="button" class="cd-effort-opt' + (activeEffort === opt.id ? ' is-selected' : '') + '" data-effort-id="' + opt.id + '">' +
              escapeHtml(opt.label) +
            '</button>'
          ).join('') +
        '</div>'
      : '<div class="cd-pop-header"><span>Models</span>' +
          '<button type="button" class="cd-code-copy" data-refresh-models="1">Sync</button>' +
        '</div>';

    const agyModels = state.models.filter((m) => m.provider === 'antigravity' || m.provider === 'anthropic');
    const googleModels = state.models.filter((m) => m.provider !== 'antigravity' && m.provider !== 'anthropic');

    function renderGroup(title, list) {
      if (list.length === 0) return '';
      return (
        '<div class="cd-pop-group">' + escapeHtml(title) + '</div>' +
        list.map((m) => {
          const selected = m.id === state.selectedModel;
          const badge = providerBadgeLabel(m.provider);
          const cleanTitle = cleanModelLabel(m.label || m.id) || m.id;
          return (
            '<button type="button" class="cd-pop-item' + (selected ? ' is-selected' : '') + '" data-model-id="' + escapeHtml(m.id) + '">' +
              '<span class="cd-pop-main">' +
                '<span class="cd-pop-title">' + escapeHtml(cleanTitle) + '</span>' +
                '<span class="cd-pop-sub">' + escapeHtml(m.description || m.id) + '</span>' +
              '</span>' +
              (selected
                ? '<span class="cd-pop-check">&#x2713;</span>'
                : (badge ? '<span class="cd-chip-badge ' + badge.cls + '">' + escapeHtml(badge.text) + '</span>' : '')) +
            '</button>'
          );
        }).join('')
      );
    }

    els.popover.innerHTML =
      effortBar +
      renderGroup('Antigravity Models', agyModels) +
      renderGroup('Gemini Models', googleModels);
    els.popover.classList.remove('is-hidden');
  }

  function renderMentionPopover() {
    closeTopPopover();
    state.activePopover = 'mention';
    if (state.mention.items.length === 0) {
      els.popover.innerHTML = '<div class="cd-pop-header"><span>No files match @' + escapeHtml(state.mention.query) + '</span></div>';
      els.popover.classList.remove('is-hidden');
      return;
    }
    els.popover.innerHTML =
      '<div class="cd-pop-header"><span>Mention File or Folder</span></div>' +
      state.mention.items.map((item, idx) => {
        const cls = idx === state.mention.index ? 'cd-pop-item is-selected' : 'cd-pop-item';
        return (
          '<button type="button" class="' + cls + '" data-mention-idx="' + idx + '">' +
            '<span class="cd-pop-main">' +
              '<span class="cd-pop-title">' + escapeHtml(item.name) + '</span>' +
              '<span class="cd-pop-sub">' + escapeHtml(item.relative_path) + '</span>' +
            '</span>' +
            '<span class="cd-chip-badge">' + escapeHtml(item.badge || (item.is_dir ? 'DIR' : 'FILE')) + '</span>' +
          '</button>'
        );
      }).join('');
    els.popover.classList.remove('is-hidden');
  }

  function renderSlashPopover() {
    closeTopPopover();
    state.activePopover = 'slash';
    if (state.slash.items.length === 0) {
      closePopover();
      return;
    }
    els.popover.innerHTML =
      '<div class="cd-pop-header"><span>Workflows</span></div>' +
      state.slash.items.map((item, idx) => {
        const cls = idx === state.slash.index ? 'cd-pop-item is-selected' : 'cd-pop-item';
        return (
          '<button type="button" class="' + cls + '" data-slash-idx="' + idx + '">' +
            '<span class="cd-pop-main">' +
              '<span class="cd-pop-title">' + escapeHtml(item.cmd) + ' — ' + escapeHtml(item.title) + '</span>' +
              '<span class="cd-pop-sub">' + escapeHtml(item.desc) + '</span>' +
            '</span>' +
          '</button>'
        );
      }).join('');
    els.popover.classList.remove('is-hidden');
  }

  function detectComposerTriggers() {
    const value = els.prompt.value;
    const caret = els.prompt.selectionStart || 0;
    const before = value.slice(0, caret);

    const slashMatch = before.match(/^\/([a-zA-Z0-9_-]{0,24})$/);
    if (slashMatch) {
      const q = slashMatch[1].toLowerCase();
      const filtered = SLASH_WORKFLOWS.filter(
        (w) => w.cmd.slice(1).includes(q) || w.title.toLowerCase().includes(q)
      );
      state.slash.active = true;
      state.slash.query = q;
      state.slash.items = filtered;
      state.slash.index = 0;
      state.mention.active = false;
      renderSlashPopover();
      return;
    }
    if (state.activePopover === 'slash') {
      closePopover();
    }

    const match = before.match(/(^|[\s(])@([^\s@]{0,80})$/);
    if (!match) {
      if (state.activePopover === 'mention') closePopover();
      return;
    }
    const query = match[2];
    state.mention.active = true;
    state.mention.query = query;
    state.mention.start = caret - query.length - 1;
    state.mention.end = caret;
    state.mention.index = 0;

    clearTimeout(state.mention.timer);
    state.mention.timer = window.setTimeout(() => fetchMentionCandidates(query), 130);
  }

  async function fetchMentionCandidates(query) {
    if (state.mention.controller) {
      state.mention.controller.abort();
    }
    const controller = new AbortController();
    state.mention.controller = controller;
    try {
      const params = new URLSearchParams({ q: query, limit: '25' });
      const ws = getWorkspace();
      if (ws) params.set('workspace', ws);
      const resp = await apiFetch('/api/agent/files?' + params.toString(), {
        method: 'GET',
        signal: controller.signal
      });
      if (!resp.ok || !state.mention.active) return;
      const items = await resp.json();
      state.mention.items = Array.isArray(items) ? items : [];
      state.mention.index = 0;
      renderMentionPopover();
    } catch (_) {}
  }

  async function acceptMention(index) {
    const item = state.mention.items[index];
    if (!item) return;
    const value = els.prompt.value;
    const prefix = value.slice(0, state.mention.start);
    const suffix = value.slice(state.mention.end);
    els.prompt.value = prefix + suffix;
    els.prompt.selectionStart = els.prompt.selectionEnd = prefix.length;
    autoSizeTextarea();
    closePopover();
    await addAttachmentPaths([item.path]);
    els.prompt.focus();
  }

  function acceptSlash(index) {
    const item = state.slash.items[index];
    if (!item) return;
    closePopover();
    if (item.action === 'usage') {
      els.prompt.value = '';
      autoSizeTextarea();
      openUsageModal(true);
      return;
    }
    els.prompt.value = item.template || '';
    els.prompt.selectionStart = els.prompt.selectionEnd = els.prompt.value.length;
    autoSizeTextarea();
    els.prompt.focus();
  }

  function autoSizeTextarea() {
    els.prompt.style.height = 'auto';
    els.prompt.style.height = Math.min(Math.max(els.prompt.scrollHeight, 36), 132) + 'px';
    updateSendButton();
  }

  function updateSendButton() {
    if (state.activeRunId) {
      els.btnSend.disabled = false;
      els.btnSend.innerHTML = STOP_SVG;
      els.btnSend.title = 'Stop';
      els.btnSend.setAttribute('aria-label', 'Stop');
      els.btnSend.classList.add('is-stop');
    } else {
      els.btnSend.classList.remove('is-stop');
      els.btnSend.innerHTML = SEND_SVG;
      els.btnSend.title = 'Send (Ctrl+Enter)';
      els.btnSend.setAttribute('aria-label', 'Send');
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
      updateAuthUi();
      return;
    }
    const promptText = els.prompt.value.trim();
    if (!promptText) return;

    if (/^\/(usage|quota)\s*$/i.test(promptText)) {
      els.prompt.value = '';
      autoSizeTextarea();
      closePopover();
      openUsageModal(true);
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
      active_selection: state.activeSelection || undefined,
      terminal_output: state.terminalOutput ? state.terminalOutput.output : undefined
    };

    const chipLabels = state.attachments.map((a) => '@' + a.display_name);
    if (state.activeSelection) chipLabels.push('@' + basename(state.activeSelection.path) + ' (sel)');
    if (state.terminalOutput) chipLabels.push('@terminal');

    els.btnSend.disabled = true;
    try {
      const resp = await apiFetch('/api/agent/run', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(payload)
      });
      const data = await resp.json().catch(() => ({}));
      if (resp.status === 401) {
        showToast(data.message || 'Sesi akun berakhir. Silakan login ulang.', true);
        await refreshAuthStatus(false);
        return;
      }
      if (!resp.ok) {
        showToast(data.message || 'Gagal menjalankan agent.', true);
        updateSendButton();
        return;
      }

      const turn = {
        runId: data.run_id,
        prompt: promptText,
        model: data.model || state.selectedModel,
        effort: eff || null,
        attachmentLabels: chipLabels,
        status: 'running',
        output: '',
        stderr: '',
        thinking: '',
        tools: [],
        files: [],
        errors: [],
        usage: null,
        exitCode: null,
        durationMs: null
      };
      state.turns.push(turn);
      updateThreadTitle();
      els.prompt.value = '';
      autoSizeTextarea();
      state.attachments = [];
      state.activeSelection = null;
      state.terminalOutput = null;
      renderChips();
      renderStream(true);

      state.activeRunId = data.run_id;
      state.activeLastSeq = 0;
      state.wsReconnectCount = 0;
      updateAuthUi();
      connectRunStream(data.run_id, turn);
    } catch (err) {
      showToast('Error memulai agent: ' + err.message, true);
      updateSendButton();
    }
  }

  function connectRunStream(runId, turn) {
    closeSocketOnly();
    const wsUrl = buildWsUrl('/ws/agent/' + encodeURIComponent(runId), {
      after_seq: state.activeLastSeq
    });
    const ws = new WebSocket(wsUrl);
    state.activeWs = ws;

    ws.onmessage = (evt) => {
      let msg;
      try {
        msg = JSON.parse(evt.data);
      } catch (_) {
        return;
      }
      if (typeof msg.seq === 'number' && msg.seq > state.activeLastSeq) {
        state.activeLastSeq = msg.seq;
      }
      applyRunEvent(turn, msg);
    };

    ws.onclose = () => {
      if (state.activeWs === ws) {
        state.activeWs = null;
      }
      if (turn.status === 'running' && state.activeRunId === runId) {
        if (state.wsReconnectCount < MAX_WS_RECONNECTS) {
          state.wsReconnectCount += 1;
          const delay = state.wsReconnectCount * 750;
          state.wsReconnectTimer = window.setTimeout(() => {
            if (turn.status === 'running' && state.activeRunId === runId) {
              connectRunStream(runId, turn);
            }
          }, delay);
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
        const summary = await resp.json();
        turn.status = summary.status || 'failed';
        turn.exitCode = summary.exit_code;
      } else {
        turn.status = 'failed';
      }
    } catch (_) {
      turn.status = 'failed';
    }
    if (state.activeRunId === runId) {
      state.activeRunId = null;
    }
    persistCurrentThread();
    updateAuthUi();
    renderStream(false);
  }

  function applyRunEvent(turn, ev) {
    switch (ev.type) {
      case 'conversation':
        if (ev.conversation_id) {
          state.currentConversationId = ev.conversation_id;
        }
        return;
      case 'output':
        if (ev.stream === 'stderr') {
          turn.stderr += ev.text || '';
        } else {
          turn.output += ev.text || '';
        }
        break;
      case 'thinking':
        turn.thinking += ev.text || '';
        break;
      case 'tool_call':
        turn.tools.push({
          id: ev.id || null,
          name: ev.name || 'tool',
          input: ev.input,
          output: null,
          done: false,
          isError: false
        });
        break;
      case 'tool_result': {
        let entry = null;
        if (ev.id) {
          entry = turn.tools.find((t) => t.id === ev.id);
        }
        if (!entry) {
          for (let i = turn.tools.length - 1; i >= 0; i--) {
            if (!turn.tools[i].done) {
              entry = turn.tools[i];
              break;
            }
          }
        }
        if (entry) {
          entry.done = true;
          entry.isError = Boolean(ev.is_error);
          entry.output = ev.output;
        } else {
          turn.tools.push({
            id: ev.id || null,
            name: ev.name || 'tool',
            input: null,
            output: ev.output,
            done: true,
            isError: Boolean(ev.is_error)
          });
        }
        break;
      }
      case 'file_change':
        upsertModifiedFile(turn, {
          path: ev.path,
          absolute_path: ev.absolute_path || ev.path,
          status: ev.status || 'modified'
        });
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
        // Never leave any tool row spinner stuck after the turn completes.
        turn.tools.forEach((t) => {
          if (!t.done) {
            t.done = true;
            if (turn.status === 'failed' || turn.status === 'cancelled') {
              t.isError = true;
            }
          }
        });
        if (turn.files.length > 0) {
          mergePendingReviewFiles(turn.files);
        }
        if (state.activeRunId === turn.runId) {
          state.activeRunId = null;
        }
        closeSocketOnly();
        persistCurrentThread();
        updateAuthUi();
        renderReviewBar();
        break;
      default:
        return;
    }
    const nearBottom =
      els.stream.scrollHeight - els.stream.scrollTop - els.stream.clientHeight < 96;
    renderStream(nearBottom);
  }

  function mergePendingReviewFiles(files) {
    files.forEach((f) => {
      if (!f || !f.path) return;
      const hit = state.pendingReviewFiles.find((p) => p.path === f.path);
      if (hit) {
        hit.status = f.status || hit.status;
        if (f.absolute_path) hit.absolute_path = f.absolute_path;
      } else {
        state.pendingReviewFiles.push({
          path: f.path,
          absolute_path: f.absolute_path || f.path,
          status: f.status || 'modified'
        });
      }
    });
  }

  function renderReviewBar() {
    if (!els.reviewBar) return;
    const files = state.pendingReviewFiles;
    if (!files || files.length === 0) {
      els.reviewBar.classList.add('is-hidden');
      els.reviewBar.innerHTML = '';
      return;
    }
    const label = files.length === 1 ? '1 File With Changes' : files.length + ' Files With Changes';
    els.reviewBar.innerHTML =
      '<div class="cd-review-bar-list">' +
        files.map((f) => {
          const g = gitBadgeFor(f.status);
          return (
            '<button type="button" class="cd-file-card" data-diff-path="' + escapeHtml(f.absolute_path || f.path) + '">' +
              '<span class="cd-file-card-left">' +
                '<span class="cd-git-tag ' + g.cls + '">' + g.letter + '</span>' +
                '<span class="cd-file-path" title="' + escapeHtml(f.path) + '">' + escapeHtml(f.path) + '</span>' +
              '</span>' +
              '<span class="cd-diff-label">Diff</span>' +
            '</button>'
          );
        }).join('') +
      '</div>' +
      '<div class="cd-review-bar-foot">' +
        '<span>' + escapeHtml(label) + '</span>' +
        '<div class="cd-review-bar-actions">' +
          '<button type="button" class="cd-reject-btn" data-review-action="reject">Reject all</button>' +
          '<button type="button" class="cd-accept-btn" data-review-action="accept">Accept all</button>' +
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
        body: JSON.stringify({
          workspace_dir: getWorkspace() || undefined,
          files: state.pendingReviewFiles
        })
      });
      const data = await resp.json().catch(() => ({}));
      if (!resp.ok) {
        showToast(data.message || 'Gagal mengembalikan perubahan file.', true);
        return;
      }
      state.pendingReviewFiles = [];
      renderReviewBar();
      showToast((data.reverted || 0) + ' file dikembalikan.', false);
    } catch (err) {
      showToast('Gagal revert: ' + err.message, true);
    }
  }

  function upsertModifiedFile(turn, file) {
    if (!file || !file.path) return;
    const existing = turn.files.find((f) => f.path === file.path);
    if (existing) {
      existing.status = file.status || existing.status;
      if (file.absolute_path) existing.absolute_path = file.absolute_path;
    } else {
      turn.files.push({
        path: file.path,
        absolute_path: file.absolute_path || file.path,
        status: file.status || 'modified'
      });
    }
  }

  function closeSocketOnly() {
    clearTimeout(state.wsReconnectTimer);
    state.wsReconnectTimer = null;
    if (state.activeWs) {
      try {
        state.activeWs.close();
      } catch (_) {}
      state.activeWs = null;
    }
  }

  function closeActiveStream() {
    closeSocketOnly();
    state.activeRunId = null;
    updateAuthUi();
  }

  async function cancelActiveRun() {
    const runId = state.activeRunId;
    if (!runId) return;
    if (state.activeWs && state.activeWs.readyState === WebSocket.OPEN) {
      try {
        state.activeWs.send(JSON.stringify({ type: 'cancel' }));
      } catch (_) {}
    }
    try {
      await apiFetch('/api/agent/runs/' + encodeURIComponent(runId) + '/cancel', {
        method: 'POST'
      });
    } catch (_) {}
  }

  function formatJsonPreview(value) {
    if (value == null) return '';
    if (typeof value === 'string') return value;
    try {
      return JSON.stringify(value, null, 2);
    } catch (_) {
      return String(value);
    }
  }

  function gitBadgeFor(status) {
    const s = String(status || 'modified').toLowerCase();
    if (s === 'added' || s === 'created') return { letter: 'A', cls: 'is-added' };
    if (s === 'deleted' || s === 'removed') return { letter: 'D', cls: 'is-deleted' };
    if (s === 'renamed') return { letter: 'R', cls: '' };
    return { letter: 'M', cls: '' };
  }

  function renderStream(scrollToBottom) {
    if (state.turns.length === 0) {
      const firstName = greetingFirstName();
      const greeting = firstName ? ('Hi ' + firstName + '.') : 'Hi there.';
      els.stream.innerHTML =
        '<div class="cd-empty-state">' +
          '<div class="cd-empty-arch">' + AGY_ARCH_SVG + '</div>' +
          '<h4>' + escapeHtml(greeting) + '</h4>' +
        '</div>';
      return;
    }

    const html = state.turns.map((turn, turnIdx) => {
      const chipsHtml = turn.attachmentLabels.length > 0
        ? '<div class="cd-turn-meta">' +
            turn.attachmentLabels.map((l) => '<span class="cd-mini-chip">' + escapeHtml(l) + '</span>').join('') +
          '</div>'
        : '';

      const toolsHtml = turn.tools.map((tool) => {
        const badge = tool.done
          ? (tool.isError ? '<span class="cd-tool-err">&#x2715;</span>' : '<span class="cd-tool-ok">&#x2713;</span>')
          : '<span class="cd-spinner"></span>';
        const bodyParts = [];
        if (tool.input != null) bodyParts.push('Input:\n' + formatJsonPreview(tool.input));
        if (tool.output != null) bodyParts.push('Output:\n' + formatJsonPreview(tool.output));
        return (
          '<details class="cd-tool-row"><summary><span class="cd-tool-name">' + escapeHtml(tool.name) + '</span>' + badge + '</summary>' +
          '<pre>' + escapeHtml(bodyParts.join('\n\n') || '(no payload)') + '</pre></details>'
        );
      }).join('');

      const thinkingHtml = turn.thinking
        ? '<details class="cd-thought"><summary><span>Thought process</span><span class="cd-chevron">&#x25be;</span></summary><pre>' + escapeHtml(turn.thinking) + '</pre></details>'
        : '';

      const hasTrajectory = Boolean(turn.thinking || turn.tools.length > 0 || turn.status === 'running');
      const activeTool = turn.tools.find((t) => !t.done);
      let workedSummary = '';
      if (turn.status === 'running') {
        workedSummary = '<span class="cd-spinner"></span><span>' +
          escapeHtml(activeTool ? ('Running ' + activeTool.name + '…') : 'Working…') + '</span>';
      } else {
        const dur = turn.durationMs != null ? (turn.durationMs / 1000).toFixed(1) + 's' : 'done';
        const stepCount = turn.tools.length > 0 ? (' · ' + turn.tools.length + (turn.tools.length === 1 ? ' step' : ' steps')) : '';
        workedSummary = '<span>Worked for ' + escapeHtml(dur + stepCount) + '</span><span class="cd-worked-chevron">&#x203a;</span>';
      }

      const workedHtml = hasTrajectory
        ? '<details class="cd-worked"' + (turn.status === 'running' ? ' open' : '') + '>' +
            '<summary>' + workedSummary + '</summary>' +
            (thinkingHtml || toolsHtml ? '<div class="cd-worked-body">' + thinkingHtml + toolsHtml + '</div>' : '') +
          '</details>'
        : '';

      const mdHtml = turn.output
        ? '<div class="cd-md">' + renderMarkdown(turn.output) + '</div>'
        : '';

      const stderrTrim = cleanCliErrorText(turn.stderr || '');
      const stderrVerifyUrl = extractVerifyUrlFromText(stderrTrim);
      const stderrHtml = stderrTrim && (turn.status !== 'completed' || !turn.output)
        ? (stderrVerifyUrl || /eligibility check failed|not eligible/i.test(stderrTrim)
            ? renderErrorOrVerifyHtml(stderrTrim, stderrVerifyUrl)
            : '<pre class="cd-stderr">' + escapeHtml(stderrTrim) + '</pre>')
        : '';

      const errorsHtml = turn.errors
        .map((err) => renderErrorOrVerifyHtml(err, null))
        .join('');

      const filesHtml = turn.files.length > 0
        ? '<div class="cd-files-summary-card">' +
            '<span class="cd-files-summary-left">' +
              '<span>' + turn.files.length + (turn.files.length === 1 ? ' file changed' : ' files changed') + '</span>' +
            '</span>' +
            '<button type="button" class="cd-review-btn" data-diff-path="' + escapeHtml(turn.files[0].absolute_path || turn.files[0].path) + '">Review</button>' +
          '</div>'
        : '';

      const totalTokens = turn.usage && (turn.usage.total_tokens || turn.usage.output_tokens);
      const tokenLabel = totalTokens ? (Number(totalTokens).toLocaleString() + ' tok · ') : '';
      const footerHtml = turn.status !== 'running'
        ? '<div class="cd-assistant-footer">' +
            '<span>' + escapeHtml(tokenLabel + modelDisplayLabel(turn.model)) + '</span>' +
            (turn.output
              ? '<button type="button" class="cd-footer-action" data-copy-turn="' + turnIdx + '" title="Copy response" aria-label="Copy response">' + COPY_SVG + '</button>'
              : '') +
          '</div>'
        : '';

      return (
        '<div class="cd-turn">' +
          '<div class="cd-user-bubble">' + escapeHtml(turn.prompt) + chipsHtml + '</div>' +
          '<div class="cd-assistant-block">' +
            workedHtml +
            mdHtml +
            stderrHtml +
            errorsHtml +
            filesHtml +
            footerHtml +
          '</div>' +
        '</div>'
      );
    }).join('');

    els.stream.innerHTML = html;
    if (scrollToBottom) {
      els.stream.scrollTop = els.stream.scrollHeight;
    }
  }

  async function openUsageModal(forceRefresh) {
    closePopover();
    closeTopPopover();
    state.usageLoading = true;
    renderUsageModal(null, null, null);

    try {
      const suffix = forceRefresh ? '?refresh=true' : '';
      const resp = await apiFetch('/api/agent/usage' + suffix, { method: 'GET' });
      const data = await resp.json().catch(() => ({}));
      state.usageLoading = false;
      if (!resp.ok) {
        renderUsageModal(
          null,
          data.message || ('Gagal mengambil kuota (HTTP ' + resp.status + ')'),
          data.verify_url || null
        );
        refreshAuthStatus(false);
        return;
      }
      state.usageData = data;
      renderUsageModal(data, null, null);
      refreshAuthStatus(false);
    } catch (err) {
      state.usageLoading = false;
      renderUsageModal(null, 'Gagal memuat Models & Quota: ' + err.message, null);
    }
  }

  function renderUsageModal(report, errorMsg, verifyUrl) {
    let bodyHtml = '';
    if (state.usageLoading && !report) {
      bodyHtml = '<div class="cd-diff-note"><span class="cd-spinner" style="margin-right:8px"></span>Fetching live Antigravity quotas…</div>';
    } else if (errorMsg) {
      bodyHtml = '<div class="cd-usage-wrap">' + renderErrorOrVerifyHtml(errorMsg, verifyUrl) + '</div>';
    } else if (report) {
      const accountLabel = report.account || (state.auth && state.auth.email) || 'Google Account';
      const resolvedBadge = resolveSubscriptionBadge(report, true);
      const badgeHtml = resolvedBadge && resolvedBadge.cls
        ? '<span class="cd-tier-badge ' + resolvedBadge.cls + '">' + escapeHtml(resolvedBadge.label) + '</span>'
        : '<span class="cd-chip-badge">' + escapeHtml(resolvedBadge ? resolvedBadge.label : 'ACTIVE') + '</span>';
      const creditsHtml = report.credits
        ? '<span class="cd-usage-credits">Credits: ' + escapeHtml(report.credits) + '</span>'
        : '';

      const groups = Array.isArray(report.groups) ? report.groups : [];
      const groupsHtml = groups.length > 0
        ? groups.map((grp) => {
            const subHtml = grp.models_subtitle
              ? '<span class="cd-usage-group-sub">Models within this group: ' + escapeHtml(grp.models_subtitle) + '</span>'
              : '';
            const limitsHtml = (grp.limits || []).map((lim) => {
              const hasPct = typeof lim.remaining_percent === 'number' && Number.isFinite(lim.remaining_percent);
              const pct = hasPct ? Math.max(0, Math.min(100, lim.remaining_percent)) : 100;
              const levelCls = hasPct ? (pct <= 10 ? ' is-low' : (pct < 30 ? ' is-warn' : '')) : '';
              const pctLabel = lim.remaining_text || (hasPct ? pct.toFixed(2) + '%' : '');
              return (
                '<div class="cd-usage-limit">' +
                  '<div class="cd-usage-limit-top">' +
                    '<span>' + escapeHtml(lim.label || 'Remaining Quota') + '</span>' +
                    '<span class="cd-usage-pct">' + escapeHtml(pctLabel) + '</span>' +
                  '</div>' +
                  '<div class="cd-usage-bar-track"><div class="cd-usage-bar-fill' + levelCls + '" style="width:' + pct + '%"></div></div>' +
                  '<div class="cd-usage-limit-meta' + levelCls + '">' +
                    '<span>' + escapeHtml(lim.status || 'Quota available') + '</span>' +
                    (lim.reset_text ? '<span class="cd-usage-reset">' + escapeHtml(lim.reset_text) + '</span>' : '') +
                  '</div>' +
                '</div>'
              );
            }).join('');
            return (
              '<div class="cd-usage-group">' +
                '<div class="cd-usage-group-head">' +
                  '<span class="cd-usage-group-title">' + escapeHtml(grp.title || 'MODEL QUOTA') + '</span>' +
                  subHtml +
                '</div>' +
                limitsHtml +
              '</div>'
            );
          }).join('')
        : (report.raw_text
            ? '<div class="cd-usage-group"><pre style="margin:0;font-family:var(--cd-mono);font-size:11.5px;white-space:pre-wrap;color:var(--cd-fg)">' + escapeHtml(report.raw_text) + '</pre></div>'
            : '<div class="cd-diff-note">Kuota aktif, belum ada data rincian model yang dikembalikan.</div>');

      const rawDetailsHtml = groups.length > 0 && report.raw_text
        ? '<details class="cd-usage-raw"><summary>Raw CLI output (agy usage)</summary><pre>' + escapeHtml(report.raw_text) + '</pre></details>'
        : '';

      bodyHtml =
        '<div class="cd-usage-wrap">' +
          '<div class="cd-usage-account">' +
            '<div class="cd-usage-acc-main">' +
              renderAvatarLgHtml(state.auth) +
              '<div class="cd-usage-acc-left">' +
                '<span class="cd-usage-acc-label">Account</span>' +
                '<span class="cd-usage-acc-email">' + escapeHtml(accountLabel) + '</span>' +
                creditsHtml +
              '</div>' +
            '</div>' +
            badgeHtml +
          '</div>' +
          groupsHtml +
          rawDetailsHtml +
        '</div>';
    }

    els.modalRoot.innerHTML =
      '<div class="cd-modal" role="dialog" aria-label="Models and Quota">' +
        '<div class="cd-modal-head">' +
          '<span class="cd-modal-title">Models &amp; Quota</span>' +
          '<div class="cd-header-actions">' +
            '<button type="button" class="cd-pill-btn" id="cd-usage-refresh">Refresh</button>' +
            '<button type="button" class="cd-icon-btn" data-close-modal="1" aria-label="Close">&#x2715;</button>' +
          '</div>' +
        '</div>' +
        '<div class="cd-modal-body">' + bodyHtml + '</div>' +
      '</div>';
    els.modalRoot.classList.add('is-open');

    const refBtn = document.getElementById('cd-usage-refresh');
    if (refBtn) {
      refBtn.onclick = () => openUsageModal(true);
    }
  }

  function closeModal() {
    els.modalRoot.classList.remove('is-open');
    els.modalRoot.innerHTML = '';
    state.currentDiff = null;
  }

  async function openFileBrowser(startDir) {
    closePopover();
    const targetDir = startDir || getWorkspace() || '/';
    els.modalRoot.innerHTML =
      '<div class="cd-modal" role="dialog" aria-label="Browse files">' +
        '<div class="cd-modal-head">' +
          '<span class="cd-modal-title">Attach File or Folder</span>' +
          '<button type="button" class="cd-icon-btn" data-close-modal="1" aria-label="Close">&#x2715;</button>' +
        '</div>' +
        '<div class="cd-browser-bar">' +
          '<button type="button" class="cd-pill-btn" id="cd-fb-up">.. Up</button>' +
          '<button type="button" class="cd-pill-btn" id="cd-fb-ws">Workspace</button>' +
          '<button type="button" class="cd-pill-btn" id="cd-fb-sd">/storage/emulated/0</button>' +
          '<button type="button" class="cd-pill-btn" id="cd-fb-attach-dir">+ Attach Folder</button>' +
          '<span class="cd-browser-path" id="cd-fb-path">' + escapeHtml(targetDir) + '</span>' +
        '</div>' +
        '<div class="cd-modal-body" id="cd-fb-list"><div class="cd-diff-note">Loading…</div></div>' +
      '</div>';
    els.modalRoot.classList.add('is-open');

    let currentDir = targetDir;
    const pathEl = document.getElementById('cd-fb-path');
    const listEl = document.getElementById('cd-fb-list');

    async function loadDir(dir) {
      currentDir = dir;
      pathEl.textContent = dir;
      pathEl.title = dir;
      listEl.innerHTML = '<div class="cd-diff-note">Loading…</div>';
      try {
        const resp = await apiFetch('/api/fs/rpc', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ method: 'fs.readDirectory', params: { path: dir } })
        });
        const data = await resp.json().catch(() => ({}));
        if (!resp.ok || !data.ok) {
          listEl.innerHTML = '<div class="cd-diff-note">' + escapeHtml(data.message || 'Direktori tidak dapat dibaca.') + '</div>';
          return;
        }
        const entries = Array.isArray(data.result) ? data.result : [];
        if (entries.length === 0) {
          listEl.innerHTML = '<div class="cd-diff-note">Folder kosong.</div>';
          return;
        }
        const sep = dir.endsWith('/') ? '' : '/';
        listEl.innerHTML = entries.map((entry) => {
          const isDir = (entry.type & 2) !== 0;
          const fullPath = dir + sep + entry.name;
          return (
            '<div class="cd-browser-row">' +
              '<button type="button" class="cd-browser-open" data-fb-open="' + escapeHtml(fullPath) + '" data-fb-dir="' + (isDir ? '1' : '0') + '">' +
                '<span class="cd-chip-badge">' + (isDir ? 'DIR' : 'FILE') + '</span>' +
                '<span class="cd-browser-name">' + escapeHtml(entry.name) + '</span>' +
                (!isDir ? '<span class="cd-chip-size">' + escapeHtml(formatBytes(entry.size)) + '</span>' : '') +
              '</button>' +
              '<button type="button" class="cd-pill-btn" data-fb-pick="' + escapeHtml(fullPath) + '">Attach</button>' +
            '</div>'
          );
        }).join('');
      } catch (err) {
        listEl.innerHTML = '<div class="cd-diff-note">' + escapeHtml(err.message) + '</div>';
      }
    }

    document.getElementById('cd-fb-up').onclick = () => loadDir(parentDir(currentDir));
    document.getElementById('cd-fb-ws').onclick = () => loadDir(getWorkspace() || '/');
    document.getElementById('cd-fb-sd').onclick = () => loadDir('/storage/emulated/0');
    document.getElementById('cd-fb-attach-dir').onclick = async () => {
      await addAttachmentPaths([currentDir]);
      closeModal();
    };
    listEl.onclick = async (e) => {
      const pickBtn = e.target.closest('[data-fb-pick]');
      if (pickBtn) {
        await addAttachmentPaths([pickBtn.getAttribute('data-fb-pick')]);
        return;
      }
      const openBtn = e.target.closest('[data-fb-open]');
      if (!openBtn) return;
      const p = openBtn.getAttribute('data-fb-open');
      if (openBtn.getAttribute('data-fb-dir') === '1') {
        loadDir(p);
      } else {
        await addAttachmentPaths([p]);
        closeModal();
      }
    };

    await loadDir(targetDir);
  }

  async function openDiffViewer(filePath) {
    const ws = getWorkspace();
    const event = new CustomEvent('codedroid:open-diff', {
      cancelable: true,
      detail: { path: filePath, workspace: ws }
    });
    if (!window.dispatchEvent(event)) {
      return;
    }

    els.modalRoot.innerHTML =
      '<div class="cd-modal" role="dialog" aria-label="File diff">' +
        '<div class="cd-modal-head">' +
          '<span class="cd-modal-title">' + escapeHtml(filePath) + '</span>' +
          '<button type="button" class="cd-icon-btn" data-close-modal="1" aria-label="Close">&#x2715;</button>' +
        '</div>' +
        '<div class="cd-modal-body"><div class="cd-diff-note">Loading diff…</div></div>' +
      '</div>';
    els.modalRoot.classList.add('is-open');

    try {
      const params = new URLSearchParams({ path: filePath });
      if (ws) params.set('workspace', ws);
      const resp = await apiFetch('/api/fs/diff?' + params.toString(), { method: 'GET' });
      const data = await resp.json().catch(() => ({}));
      if (!resp.ok) {
        els.modalRoot.querySelector('.cd-modal-body').innerHTML =
          '<div class="cd-diff-note">' + escapeHtml(data.message || 'Gagal memuat diff.') + '</div>';
        return;
      }
      state.currentDiff = data;
      renderDiffModal();
    } catch (err) {
      const body = els.modalRoot.querySelector('.cd-modal-body');
      if (body) body.innerHTML = '<div class="cd-diff-note">' + escapeHtml(err.message) + '</div>';
    }
  }

  function renderDiffModal() {
    const data = state.currentDiff;
    if (!data) return;
    let bodyHtml;
    if (data.is_binary) {
      bodyHtml = '<div class="cd-diff-note">File biner tidak dapat ditampilkan sebagai diff teks.</div>';
    } else {
      const diff = computeLineDiff(data.original || '', data.modified || '');
      if (diff.truncated) {
        bodyHtml =
          '<div class="cd-diff-note">File terlalu besar untuk diff inline (' +
          diff.oldCount + ' / ' + diff.newCount + ' baris).</div>';
      } else if (diff.rows.length === 0) {
        bodyHtml = '<div class="cd-diff-note">Tidak ada perubahan teks.</div>';
      } else if (state.diffMode === 'split') {
        bodyHtml =
          '<table class="cd-diff-table"><tbody>' +
          diff.rows.map((r) => {
            const leftCls = r.kind === 'del' ? 'cd-diff-del' : (r.kind === 'add' ? 'cd-diff-empty' : '');
            const rightCls = r.kind === 'add' ? 'cd-diff-add' : (r.kind === 'del' ? 'cd-diff-empty' : '');
            return (
              '<tr>' +
                '<td class="cd-diff-ln">' + (r.oldLine || '') + '</td>' +
                '<td class="' + leftCls + '">' + escapeHtml(r.oldText) + '</td>' +
                '<td class="cd-diff-ln">' + (r.newLine || '') + '</td>' +
                '<td class="' + rightCls + '">' + escapeHtml(r.newText) + '</td>' +
              '</tr>'
            );
          }).join('') +
          '</tbody></table>';
      } else {
        bodyHtml =
          '<table class="cd-diff-table"><tbody>' +
          diff.rows.map((r) => {
            const cls = r.kind === 'add' ? 'cd-diff-add' : (r.kind === 'del' ? 'cd-diff-del' : '');
            const sign = r.kind === 'add' ? '+ ' : (r.kind === 'del' ? '- ' : '  ');
            const text = r.kind === 'del' ? r.oldText : r.newText;
            return (
              '<tr class="' + cls + '">' +
                '<td class="cd-diff-ln">' + (r.oldLine || '') + '</td>' +
                '<td class="cd-diff-ln">' + (r.newLine || '') + '</td>' +
                '<td>' + sign + escapeHtml(text) + '</td>' +
              '</tr>'
            );
          }).join('') +
          '</tbody></table>';
      }
    }

    const nextModeLabel = state.diffMode === 'split' ? 'Unified' : 'Side-by-Side';
    els.modalRoot.innerHTML =
      '<div class="cd-modal" role="dialog" aria-label="File diff">' +
        '<div class="cd-modal-head">' +
          '<span class="cd-modal-title">' + escapeHtml(data.relative_path || data.path) + (data.is_new ? ' (new)' : '') + '</span>' +
          '<div class="cd-header-actions">' +
            '<button type="button" class="cd-pill-btn" id="cd-diff-toggle">' + nextModeLabel + '</button>' +
            '<button type="button" class="cd-icon-btn" data-close-modal="1" aria-label="Close">&#x2715;</button>' +
          '</div>' +
        '</div>' +
        '<div class="cd-modal-body">' + bodyHtml + '</div>' +
      '</div>';

    const toggle = document.getElementById('cd-diff-toggle');
    if (toggle) {
      toggle.onclick = () => {
        state.diffMode = state.diffMode === 'split' ? 'unified' : 'split';
        renderDiffModal();
      };
    }
  }

  function wireResizeHandle() {
    let dragging = false;
    els.resizeHandle.addEventListener('pointerdown', (e) => {
      dragging = true;
      els.resizeHandle.setPointerCapture(e.pointerId);
      els.board.style.transition = 'none';
    });
    els.resizeHandle.addEventListener('pointermove', (e) => {
      if (!dragging) return;
      const width = Math.min(Math.max(window.innerWidth - e.clientX, 320), window.innerWidth - 48);
      document.documentElement.style.setProperty('--cd-board-width', width + 'px');
    });
    const endDrag = () => {
      if (!dragging) return;
      dragging = false;
      els.board.style.transition = '';
    };
    els.resizeHandle.addEventListener('pointerup', endDrag);
    els.resizeHandle.addEventListener('pointercancel', endDrag);
  }

  function wireEvents() {
    els.fab.addEventListener('click', () => setOpen(true));
    els.backdrop.addEventListener('click', () => setOpen(false));
    els.btnClose.addEventListener('click', () => setOpen(false));
    els.toastClose.addEventListener('click', hideToast);
    els.btnNew.addEventListener('click', startNewConversation);
    els.btnUsage.addEventListener('click', () => openUsageModal(false));
    els.ctxWs.addEventListener('click', () => openFileBrowser(getWorkspace() || '/'));

    els.reviewBar.addEventListener('click', (e) => {
      const diffBtn = e.target.closest('[data-diff-path]');
      if (diffBtn) {
        openDiffViewer(diffBtn.getAttribute('data-diff-path'));
        return;
      }
      const actBtn = e.target.closest('[data-review-action]');
      if (!actBtn) return;
      const act = actBtn.getAttribute('data-review-action');
      if (act === 'accept') {
        state.pendingReviewFiles = [];
        renderReviewBar();
        showToast('Perubahan diterima.', false);
      } else if (act === 'reject') {
        revertPendingReviewFiles();
      }
    });

    const toggleHistory = () => {
      if (state.activeTopPopover === 'history') closeTopPopover();
      else renderHistoryPopover();
    };
    els.btnThread.addEventListener('click', toggleHistory);
    els.btnHistory.addEventListener('click', toggleHistory);

    els.btnAccount.addEventListener('click', () => {
      if (state.activeTopPopover === 'account') closeTopPopover();
      else renderAccountPopover();
    });

    els.topPopover.addEventListener('click', (e) => {
      const thrBtn = e.target.closest('[data-thread-id]');
      if (thrBtn) {
        openSavedThread(thrBtn.getAttribute('data-thread-id'));
        return;
      }
      const actBtn = e.target.closest('[data-top-action]');
      if (!actBtn) return;
      const action = actBtn.getAttribute('data-top-action');
      if (action === 'usage') openUsageModal(false);
      else if (action === 'sync') forceRefreshAuth();
      else if (action === 'logout') logout();
      else if (action === 'login') { closeTopPopover(); startLogin('auto'); }
      else if (action === 'new') startNewConversation();
    });

    els.btnLogin.addEventListener('click', () => startLogin('auto'));
    els.btnCheckAuth.addEventListener('click', () => refreshAuthStatus(true));

    els.btnAttach.addEventListener('click', () => {
      if (state.activePopover === 'attach') closePopover();
      else renderAttachPopover();
    });
    els.btnMode.addEventListener('click', () => {
      if (state.activePopover === 'mode') closePopover();
      else renderModePopover();
    });
    els.btnModel.addEventListener('click', () => {
      if (state.activePopover === 'models') closePopover();
      else renderModelPopover();
    });
    els.btnSend.addEventListener('click', submitPrompt);

    els.prompt.addEventListener('input', () => {
      autoSizeTextarea();
      detectComposerTriggers();
    });

    els.prompt.addEventListener('keydown', (e) => {
      if (state.activePopover === 'slash' && state.slash.items.length > 0) {
        if (e.key === 'ArrowDown') {
          e.preventDefault();
          state.slash.index = (state.slash.index + 1) % state.slash.items.length;
          renderSlashPopover();
          return;
        }
        if (e.key === 'ArrowUp') {
          e.preventDefault();
          state.slash.index = (state.slash.index - 1 + state.slash.items.length) % state.slash.items.length;
          renderSlashPopover();
          return;
        }
        if (e.key === 'Enter' || e.key === 'Tab') {
          e.preventDefault();
          acceptSlash(state.slash.index);
          return;
        }
        if (e.key === 'Escape') {
          e.preventDefault();
          closePopover();
          return;
        }
      }
      if (state.activePopover === 'mention' && state.mention.items.length > 0) {
        if (e.key === 'ArrowDown') {
          e.preventDefault();
          state.mention.index = (state.mention.index + 1) % state.mention.items.length;
          renderMentionPopover();
          return;
        }
        if (e.key === 'ArrowUp') {
          e.preventDefault();
          state.mention.index = (state.mention.index - 1 + state.mention.items.length) % state.mention.items.length;
          renderMentionPopover();
          return;
        }
        if (e.key === 'Enter' || e.key === 'Tab') {
          e.preventDefault();
          acceptMention(state.mention.index);
          return;
        }
        if (e.key === 'Escape') {
          e.preventDefault();
          closePopover();
          return;
        }
      }
      if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) {
        e.preventDefault();
        submitPrompt();
      }
    });

    els.chips.addEventListener('click', (e) => {
      const btn = e.target.closest('button');
      if (!btn) return;
      if (btn.hasAttribute('data-remove-file')) {
        const idx = Number(btn.getAttribute('data-remove-file'));
        state.attachments.splice(idx, 1);
        renderChips();
      } else if (btn.hasAttribute('data-remove-sel')) {
        state.activeSelection = null;
        renderChips();
      } else if (btn.hasAttribute('data-remove-term')) {
        state.terminalOutput = null;
        renderChips();
      }
    });

    els.popover.addEventListener('click', (e) => {
      const refreshBtn = e.target.closest('[data-refresh-models]');
      if (refreshBtn) {
        loadModels(true);
        refreshAuthStatus(true);
        return;
      }
      const effortBtn = e.target.closest('[data-effort-id]');
      if (effortBtn) {
        selectEffort(effortBtn.getAttribute('data-effort-id'));
        return;
      }
      const modeBtn = e.target.closest('[data-mode-id]');
      if (modeBtn) {
        selectMode(modeBtn.getAttribute('data-mode-id'));
        return;
      }
      const modelBtn = e.target.closest('[data-model-id]');
      if (modelBtn) {
        selectModel(modelBtn.getAttribute('data-model-id'));
        return;
      }
      const mentionBtn = e.target.closest('[data-mention-idx]');
      if (mentionBtn) {
        acceptMention(Number(mentionBtn.getAttribute('data-mention-idx')));
        return;
      }
      const slashBtn = e.target.closest('[data-slash-idx]');
      if (slashBtn) {
        acceptSlash(Number(slashBtn.getAttribute('data-slash-idx')));
        return;
      }
      const attachBtn = e.target.closest('[data-attach-action]');
      if (attachBtn) {
        const action = attachBtn.getAttribute('data-attach-action');
        if (action === 'workspace') openFileBrowser(getWorkspace() || '/');
        else if (action === 'storage') openFileBrowser('/storage/emulated/0');
        else if (action === 'system') triggerExternalFilePicker();
        else if (action === 'selection') attachActiveSelection();
        else if (action === 'terminal') attachLastTerminalOutput();
      }
    });

    els.stream.addEventListener('click', (e) => {
      const starterBtn = e.target.closest('[data-starter-idx]');
      if (starterBtn) {
        const item = STARTER_PROMPTS[Number(starterBtn.getAttribute('data-starter-idx'))];
        if (item) {
          els.prompt.value = item.prompt;
          autoSizeTextarea();
          els.prompt.focus();
        }
        return;
      }
      const copyTurnBtn = e.target.closest('[data-copy-turn]');
      if (copyTurnBtn) {
        const t = state.turns[Number(copyTurnBtn.getAttribute('data-copy-turn'))];
        if (t && t.output && navigator.clipboard && navigator.clipboard.writeText) {
          navigator.clipboard.writeText(t.output).then(() => {
            showToast('Jawaban disalin.', false);
          }).catch(() => {});
        }
        return;
      }
      const copyBtn = e.target.closest('.cd-code-copy');
      if (copyBtn) {
        const code = copyBtn.closest('.cd-code-block').querySelector('pre code');
        if (code && navigator.clipboard && navigator.clipboard.writeText) {
          navigator.clipboard.writeText(code.textContent || '').then(() => {
            copyBtn.textContent = 'Copied';
            window.setTimeout(() => { copyBtn.textContent = 'Copy'; }, 1400);
          }).catch(() => {});
        }
        return;
      }
      const fileCard = e.target.closest('[data-diff-path]');
      if (fileCard) {
        openDiffViewer(fileCard.getAttribute('data-diff-path'));
        return;
      }
      const verifyBtn = e.target.closest('[data-open-verify-url]');
      if (verifyBtn) {
        openExternalUrl(verifyBtn.getAttribute('data-open-verify-url'));
        return;
      }
      const switchBtn = e.target.closest('[data-switch-google-account]');
      if (switchBtn) {
        switchGoogleAccount();
      }
    });

    els.modalRoot.addEventListener('click', (e) => {
      const verifyBtn = e.target.closest('[data-open-verify-url]');
      if (verifyBtn) {
        openExternalUrl(verifyBtn.getAttribute('data-open-verify-url'));
        return;
      }
      const switchBtn = e.target.closest('[data-switch-google-account]');
      if (switchBtn) {
        switchGoogleAccount();
        return;
      }
      if (e.target === els.modalRoot || e.target.closest('[data-close-modal]')) {
        closeModal();
      }
    });

    document.addEventListener('click', (e) => {
      if (state.activePopover && !els.popover.contains(e.target) &&
          !els.btnAttach.contains(e.target) && !els.btnModel.contains(e.target) &&
          !els.btnMode.contains(e.target) && e.target !== els.prompt) {
        closePopover();
      }
      if (state.activeTopPopover && !els.topPopover.contains(e.target) &&
          !els.btnAccount.contains(e.target) && !els.btnHistory.contains(e.target) &&
          !els.btnThread.contains(e.target)) {
        closeTopPopover();
      }
    });

    window.addEventListener('keydown', (e) => {
      if ((e.ctrlKey || e.metaKey) && e.shiftKey && e.key.toLowerCase() === 'i') {
        e.preventDefault();
        setOpen(!state.open);
      } else if (e.key === 'Escape') {
        if (els.modalRoot.classList.contains('is-open')) closeModal();
        else if (state.activeTopPopover) closeTopPopover();
        else if (state.activePopover) closePopover();
        else if (state.open) setOpen(false);
      }
    });

    window.addEventListener('focus', () => refreshAuthStatus(false));
    document.addEventListener('visibilitychange', () => {
      if (document.visibilityState === 'visible') {
        refreshAuthStatus(false);
      }
    });

    window.addEventListener('codedroid:auth-updated', (e) => {
      if (e.detail && typeof e.detail === 'object') {
        applyAuthStatus(e.detail);
      } else {
        refreshAuthStatus(true);
      }
    });

    window.addEventListener('codedroid:files-picked', (e) => {
      if (e.detail && Array.isArray(e.detail.paths) && !e.detail.handledByPromise) {
        addAttachmentPaths(e.detail.paths);
      }
    });

    window.addEventListener('codedroid:board-toggle', (e) => {
      if (e.detail && typeof e.detail.open === 'boolean') {
        setOpen(e.detail.open);
      } else {
        setOpen(!state.open);
      }
    });

    wireResizeHandle();
  }

  /* =========================================================================
   * Real On-Device Run & Debug Workbench
   * (HTML Live Preview + Node.js/TS + Python 3 + Go/Yaegi + Interactive Git Bash)
   * Hooks VS Code's Run & Debug Activity Bar/Sidebar, F5, and native ▶ Run key.
   * ========================================================================= */
  const RUNNABLE_EXT_RE = /\.(html?|m?js|cjs|ts|py|go|sh)$/i;
  const runner = {
    open: false,
    targets: [],
    selectedId: '',
    mode: 'console',
    running: false,
    debugActive: false,
    debuggerKind: 'node',
    isInteractiveShell: false,
    sessionId: null,
    ws: null,
    pollTimer: null,
    receivedWsData: false,
    consoleText: '',
    previewLogs: [],
    previewUrl: '',
    lastExitCode: null,
    lastTargetLabel: '',
    els: {}
  };

  function stripAnsiLite(str) {
    return String(str || '').replace(/\x1b\[[0-9;?]*[ -/]*[@-~]/g, '').replace(/\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)/g, '');
  }

  function shellSingleQuote(str) {
    return "'" + String(str || '').replace(/'/g, "'\\''") + "'";
  }

  function targetPrefixForFile(relPath) {
    if (/\.html?$/i.test(relPath)) return 'HTML: ';
    if (/\.py$/i.test(relPath)) return 'Python: ';
    if (/\.go$/i.test(relPath)) return 'Go: ';
    if (/\.ts$/i.test(relPath)) return 'TS: ';
    if (/\.sh$/i.test(relPath)) return 'Bash: ';
    return 'Node: ';
  }

  function getActiveEditorFileRel() {
    const ws = (getWorkspace() || '').replace(/\/+$/, '');
    try {
      if (window.monaco && window.monaco.editor && typeof window.monaco.editor.getEditors === 'function') {
        const editors = window.monaco.editor.getEditors();
        for (let i = 0; i < editors.length; i++) {
          const model = editors[i] && typeof editors[i].getModel === 'function' ? editors[i].getModel() : null;
          const uri = model && model.uri;
          if (uri && uri.path) {
            const p = String(uri.path);
            if (ws && p.startsWith(ws + '/')) return p.slice(ws.length + 1);
            return p.replace(/^\/+/, '');
          }
        }
      }
    } catch (_) {}
    const tab = document.querySelector('.tabs-container .tab.active[data-resource-name], .tabs-container .tab.active .label-name');
    if (tab) {
      const name = (tab.getAttribute('data-resource-name') || tab.textContent || '').trim();
      if (name && name.includes('.')) return name;
    }
    return '';
  }

  function buildRunnerDom() {
    const drawer = document.createElement('aside');
    drawer.id = 'cd-runner-drawer';
    drawer.setAttribute('aria-label', 'Run and Debug');
    drawer.innerHTML =
      '<div class="cd-runner-head">' +
        '<div class="cd-runner-title">' +
          '<span>&#x25B6; Run &amp; Debug</span>' +
          '<span class="cd-runner-status" id="cd-run-status">Idle</span>' +
        '</div>' +
        '<div class="cd-header-actions">' +
          '<button type="button" class="cd-pill-btn" id="cd-run-bash-btn" title="Open interactive Git Bash terminal">&gt;_ Bash</button>' +
          '<button type="button" class="cd-pill-btn" id="cd-run-launch-btn" title="Create .vscode/launch.json">launch.json</button>' +
          '<button type="button" class="cd-icon-btn" id="cd-run-refresh-targets" title="Rescan workspace">&#x21bb;</button>' +
          '<button type="button" class="cd-icon-btn" id="cd-run-close" aria-label="Close">&#x2715;</button>' +
        '</div>' +
      '</div>' +
      '<div class="cd-runner-controls">' +
        '<div class="cd-runner-row">' +
          '<select class="cd-runner-select" id="cd-run-target" aria-label="Target file or configuration"></select>' +
        '</div>' +
        '<div class="cd-runner-row" id="cd-run-custom-row" style="display:none">' +
          '<input type="text" class="cd-runner-input" id="cd-run-custom-cmd" placeholder="Command (e.g. python3 main.py, go version, node index.js, git status)" />' +
        '</div>' +
        '<div class="cd-runner-btns">' +
          '<button type="button" class="cd-run-primary" id="cd-run-start">&#x25B6; Run</button>' +
          '<button type="button" class="cd-run-debug" id="cd-run-debug-btn">&#x1F41E; Debug</button>' +
          '<button type="button" class="cd-run-stop" id="cd-run-stop" disabled>&#x25A0; Stop</button>' +
        '</div>' +
      '</div>' +
      '<div class="cd-runner-tabs">' +
        '<button type="button" class="cd-runner-tab is-active" id="cd-run-tab-console">Console</button>' +
        '<button type="button" class="cd-runner-tab" id="cd-run-tab-preview">Live Preview</button>' +
        '<div style="flex:1"></div>' +
        '<button type="button" class="cd-pill-btn" id="cd-run-clear" style="margin-bottom:6px">Clear</button>' +
      '</div>' +
      '<div class="cd-debug-stepbar is-hidden" id="cd-debug-stepbar"></div>' +
      '<div class="cd-runner-body">' +
        '<div class="cd-runner-console-wrap" id="cd-run-console-wrap">' +
          '<pre class="cd-runner-console" id="cd-run-console">Pilih file HTML, Node/TS, Python, Go, Bash, atau klik &gt;_ Bash untuk terminal Git Bash interaktif.</pre>' +
          '<form class="cd-runner-stdin" id="cd-run-stdin-form">' +
            '<input type="text" class="cd-runner-input" id="cd-run-stdin" placeholder="Ketik perintah bash / stdin / debugger lalu Enter…" autocomplete="off" />' +
            '<button type="submit" class="cd-pill-btn">Send</button>' +
          '</form>' +
        '</div>' +
        '<div class="cd-runner-preview-wrap is-hidden" id="cd-run-preview-wrap">' +
          '<div class="cd-browser-bar">' +
            '<button type="button" class="cd-pill-btn" id="cd-preview-reload">&#x21bb; Reload</button>' +
            '<span class="cd-browser-path" id="cd-preview-url"></span>' +
          '</div>' +
          '<iframe class="cd-runner-iframe" id="cd-run-iframe" sandbox="allow-scripts allow-forms allow-modals allow-same-origin"></iframe>' +
          '<div class="cd-preview-console" id="cd-preview-console"><div class="cd-preview-log">HTML Debug Console siap — console.log &amp; JS error akan tampil di sini.</div></div>' +
        '</div>' +
      '</div>' +
      '<div class="cd-runner-footer-bar is-hidden" id="cd-run-fix-bar">' +
        '<button type="button" class="cd-run-fix" id="cd-run-fix-btn">&#x2726; Perbaiki Error dengan Antigravity Agent</button>' +
      '</div>';

    document.body.appendChild(drawer);
    runner.els = {
      drawer,
      status: document.getElementById('cd-run-status'),
      target: document.getElementById('cd-run-target'),
      customRow: document.getElementById('cd-run-custom-row'),
      customCmd: document.getElementById('cd-run-custom-cmd'),
      btnStart: document.getElementById('cd-run-start'),
      btnDebug: document.getElementById('cd-run-debug-btn'),
      btnStop: document.getElementById('cd-run-stop'),
      btnBash: document.getElementById('cd-run-bash-btn'),
      btnLaunch: document.getElementById('cd-run-launch-btn'),
      btnRefresh: document.getElementById('cd-run-refresh-targets'),
      btnClose: document.getElementById('cd-run-close'),
      tabConsole: document.getElementById('cd-run-tab-console'),
      tabPreview: document.getElementById('cd-run-tab-preview'),
      btnClear: document.getElementById('cd-run-clear'),
      stepBar: document.getElementById('cd-debug-stepbar'),
      consoleWrap: document.getElementById('cd-run-console-wrap'),
      consolePre: document.getElementById('cd-run-console'),
      stdinForm: document.getElementById('cd-run-stdin-form'),
      stdinInput: document.getElementById('cd-run-stdin'),
      previewWrap: document.getElementById('cd-run-preview-wrap'),
      previewReload: document.getElementById('cd-preview-reload'),
      previewUrl: document.getElementById('cd-preview-url'),
      iframe: document.getElementById('cd-run-iframe'),
      previewConsole: document.getElementById('cd-preview-console'),
      fixBar: document.getElementById('cd-run-fix-bar'),
      fixBtn: document.getElementById('cd-run-fix-btn')
    };
    renderDebugStepBar('node');
  }

  function renderDebugStepBar(kind) {
    runner.debuggerKind = kind || 'node';
    const cmds = kind === 'pdb'
      ? [
          { cmd: 'c', label: 'Cont (c)' },
          { cmd: 'n', label: 'Next (n)' },
          { cmd: 's', label: 'Step (s)' },
          { cmd: 'r', label: 'Return (r)' },
          { cmd: 'w', label: 'Where (w)' },
          { cmd: 'l', label: 'List (l)' }
        ]
      : [
          { cmd: 'c', label: 'Cont (c)' },
          { cmd: 'n', label: 'Next (n)' },
          { cmd: 's', label: 'Step (s)' },
          { cmd: 'o', label: 'Out (o)' },
          { cmd: 'bt', label: 'Stack (bt)' },
          { cmd: 'list(8)', label: 'List' }
        ];
    runner.els.stepBar.innerHTML = cmds
      .map((item) => '<button type="button" class="cd-step-btn" data-dbg-cmd="' + escapeHtml(item.cmd) + '">' + escapeHtml(item.label) + '</button>')
      .join('');
  }

  function setRunnerTab(tab) {
    runner.mode = tab === 'preview' ? 'preview' : 'console';
    runner.els.tabConsole.classList.toggle('is-active', runner.mode === 'console');
    runner.els.tabPreview.classList.toggle('is-active', runner.mode === 'preview');
    runner.els.consoleWrap.classList.toggle('is-hidden', runner.mode !== 'console');
    runner.els.previewWrap.classList.toggle('is-hidden', runner.mode !== 'preview');
  }

  function setRunnerStatus(text, kind) {
    runner.els.status.textContent = text;
    runner.els.status.className = 'cd-runner-status' + (kind ? ' is-' + kind : '');
    runner.els.btnStop.disabled = !runner.running;
    runner.els.stepBar.classList.toggle('is-hidden', !(runner.running && runner.debugActive));
  }

  function appendRunnerConsole(chunk) {
    runner.consoleText += chunk;
    if (runner.consoleText.length > 64000) {
      runner.consoleText = runner.consoleText.slice(-48000);
    }
    runner.els.consolePre.textContent = runner.consoleText;
    runner.els.consolePre.scrollTop = runner.els.consolePre.scrollHeight;
  }

  function renderPreviewLogs() {
    if (runner.previewLogs.length === 0) {
      runner.els.previewConsole.innerHTML = '<div class="cd-preview-log">HTML Debug Console siap — console.log &amp; JS error akan tampil di sini.</div>';
      return;
    }
    runner.els.previewConsole.innerHTML = runner.previewLogs
      .map((l) => '<div class="cd-preview-log is-' + escapeHtml(l.level) + '">[' + escapeHtml(l.level.toUpperCase()) + '] ' + escapeHtml(l.text) + '</div>')
      .join('');
    runner.els.previewConsole.scrollTop = runner.els.previewConsole.scrollHeight;
  }

  async function readWorkspaceTextFile(absPath) {
    try {
      const resp = await apiFetch('/api/fs/rpc', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ method: 'fs.readFile', params: { path: absPath, encoding: 'utf8' } })
      });
      const data = await resp.json().catch(() => null);
      if (resp.ok && data && data.ok && data.result && typeof data.result.content === 'string') {
        return data.result.content;
      }
    } catch (_) {}
    return null;
  }

  async function scanRunnerTargets() {
    const ws = (getWorkspace() || '').replace(/\/+$/, '');
    const list = [];
    const seen = new Set();

    function pushTarget(item) {
      if (seen.has(item.id)) return;
      seen.add(item.id);
      list.push(item);
    }

    const activeRel = getActiveEditorFileRel();
    if (activeRel && RUNNABLE_EXT_RE.test(activeRel)) {
      pushTarget({
        id: 'file:' + activeRel,
        kind: /\.html?$/i.test(activeRel) ? 'html' : 'file',
        relPath: activeRel,
        label: 'Active: ' + activeRel
      });
    }

    if (ws) {
      // 1. Check .vscode/launch.json
      const launchRaw = await readWorkspaceTextFile(ws + '/.vscode/launch.json');
      if (launchRaw) {
        try {
          const stripped = launchRaw.replace(/^\s*\/\/.*$/gm, '');
          const parsed = JSON.parse(stripped);
          const configs = Array.isArray(parsed.configurations) ? parsed.configurations : [];
          configs.forEach((cfg, idx) => {
            if (!cfg || typeof cfg !== 'object') return;
            const prog = String(cfg.program || '').replace(/\$\{workspaceFolder\}\/?/g, '').replace(/\$\{file\}/g, activeRel || '');
            const runtime = String(cfg.runtimeExecutable || 'node');
            const args = Array.isArray(cfg.args) ? cfg.args.map(shellSingleQuote).join(' ') : '';
            const cmd = prog ? (runtime + ' ' + shellSingleQuote(prog) + (args ? ' ' + args : '')) : '';
            if (cmd) {
              pushTarget({
                id: 'launch:' + idx,
                kind: 'command',
                command: cmd,
                relPath: prog,
                label: 'launch.json: ' + (cfg.name || prog)
              });
            }
          });
        } catch (_) {}
      }

      // 2. Check package.json scripts
      const pkgRaw = await readWorkspaceTextFile(ws + '/package.json');
      if (pkgRaw) {
        try {
          const pkg = JSON.parse(pkgRaw);
          if (pkg && pkg.scripts && typeof pkg.scripts === 'object') {
            Object.keys(pkg.scripts).forEach((name) => {
              pushTarget({
                id: 'pkg:' + name,
                kind: 'command',
                command: String(pkg.scripts[name]),
                label: 'npm script: ' + name + ' (' + String(pkg.scripts[name]).slice(0, 32) + ')'
              });
            });
          }
        } catch (_) {}
      }

      // 3. Check go.mod for Go build/vet target
      const goModRaw = await readWorkspaceTextFile(ws + '/go.mod');
      if (goModRaw) {
        pushTarget({
          id: 'go:build',
          kind: 'command',
          command: 'go vet ./... && go build ./...',
          label: 'Go Project: go vet && go build ./...'
        });
      }

      // 4. Scan workspace files via /api/agent/files (returns array directly)
      let scannedFiles = [];
      try {
        const params = new URLSearchParams({ q: '', workspace: ws, limit: '80' });
        const resp = await apiFetch('/api/agent/files?' + params.toString(), { method: 'GET' });
        if (resp.ok) {
          const data = await resp.json().catch(() => []);
          scannedFiles = Array.isArray(data) ? data : (Array.isArray(data.files) ? data.files : []);
        }
      } catch (_) {}

      // Fallback to direct fs.readDirectory on workspace root if search returned nothing
      if (scannedFiles.length === 0) {
        try {
          const resp = await apiFetch('/api/fs/rpc', {
            method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify({ method: 'fs.readDirectory', params: { path: ws } })
          });
          const data = await resp.json().catch(() => ({}));
          if (resp.ok && data && data.ok && Array.isArray(data.result)) {
            scannedFiles = data.result.map((entry) => ({
              name: entry.name,
              relative_path: entry.name,
              is_dir: (entry.type & 2) !== 0
            }));
          }
        } catch (_) {}
      }

      const runnable = scannedFiles
        .filter((f) => f && !f.is_dir && RUNNABLE_EXT_RE.test(f.relative_path || f.name || ''))
        .sort((a, b) => {
          const entryRe = /^(index\.html?|main\.(py|go|js|ts)|app\.(py|js|ts)|server\.(js|ts|py|go))$/i;
          const pa = entryRe.test(a.name || '') ? 0 : 1;
          const pb = entryRe.test(b.name || '') ? 0 : 1;
          return pa - pb || (a.relative_path || '').localeCompare(b.relative_path || '');
        });

      runnable.forEach((f) => {
        const rel = f.relative_path || f.name;
        pushTarget({
          id: 'file:' + rel,
          kind: /\.html?$/i.test(rel) ? 'html' : 'file',
          relPath: rel,
          label: targetPrefixForFile(rel) + rel
        });
      });
    }

    pushTarget({
      id: 'shell:bash',
      kind: 'shell',
      label: 'Terminal: Interactive Git Bash (git / node / python3 / go)'
    });
    pushTarget({
      id: 'custom',
      kind: 'custom',
      label: 'Custom command (node / python3 / go / bash / git)…'
    });

    runner.targets = list;
    if (!runner.selectedId || !list.some((t) => t.id === runner.selectedId)) {
      runner.selectedId = list[0].id;
    }
    runner.els.target.innerHTML = list
      .map((t) => '<option value="' + escapeHtml(t.id) + '"' + (t.id === runner.selectedId ? ' selected' : '') + '>' + escapeHtml(t.label) + '</option>')
      .join('');
    runner.els.customRow.style.display = runner.selectedId === 'custom' ? '' : 'none';
  }

  function buildCommandForTarget(target, debugMode) {
    if (!target) return null;
    if (target.kind === 'shell') {
      return { type: 'pty', command: null, interactiveDebug: false, isShell: true };
    }
    if (target.kind === 'custom') {
      const cmd = (runner.els.customCmd.value || '').trim();
      return cmd ? { type: 'pty', command: cmd, interactiveDebug: false } : null;
    }
    if (target.kind === 'command') {
      return { type: 'pty', command: target.command, interactiveDebug: false };
    }
    if (target.kind === 'html') {
      return { type: 'html', relPath: target.relPath, debug: Boolean(debugMode) };
    }
    const rel = target.relPath || '';
    const q = shellSingleQuote(rel);
    if (/\.py$/i.test(rel)) {
      return {
        type: 'pty',
        command: (debugMode ? 'python3 -m pdb ' : 'python3 ') + q,
        interactiveDebug: Boolean(debugMode),
        debuggerKind: 'pdb'
      };
    }
    if (/\.go$/i.test(rel)) {
      const runGo = 'if command -v yaegi >/dev/null 2>&1; then yaegi ' + q + '; else go run ' + q + '; fi';
      return {
        type: 'pty',
        command: debugMode ? ('go vet ' + q + ' && ' + runGo) : runGo,
        interactiveDebug: false
      };
    }
    if (/\.sh$/i.test(rel)) {
      return { type: 'pty', command: (debugMode ? 'bash -x ' : 'bash ') + q, interactiveDebug: false };
    }
    if (/\.ts$/i.test(rel)) {
      return {
        type: 'pty',
        command: (debugMode ? 'node inspect --experimental-strip-types ' : 'node --experimental-strip-types --enable-source-maps ') + q,
        interactiveDebug: Boolean(debugMode),
        debuggerKind: 'node'
      };
    }
    return {
      type: 'pty',
      command: (debugMode ? 'node inspect ' : 'node --enable-source-maps ') + q,
      interactiveDebug: Boolean(debugMode),
      debuggerKind: 'node'
    };
  }

  function clearRunnerPoll() {
    if (runner.pollTimer) {
      clearInterval(runner.pollTimer);
      runner.pollTimer = null;
    }
  }

  async function syncRunnerOutputSnapshot(sid, headerPrefix) {
    if (!sid) return null;
    try {
      const resp = await apiFetch(
        '/api/pty/sessions/' + encodeURIComponent(sid) + '/output?strip_ansi=true&max_bytes=65536',
        { method: 'GET' }
      );
      if (!resp.ok) return null;
      const data = await resp.json();
      if (data && typeof data.output === 'string') {
        const fullText = (headerPrefix || '') + data.output;
        if (fullText.length > runner.consoleText.length || !runner.receivedWsData) {
          runner.consoleText = fullText;
          runner.els.consolePre.textContent = runner.consoleText;
          runner.els.consolePre.scrollTop = runner.els.consolePre.scrollHeight;
        }
      }
      if (data && data.alive === false && runner.running && runner.sessionId === sid) {
        finishRunnerSession(data.exit_code);
      }
      return data;
    } catch (_) {
      return null;
    }
  }

  function finishRunnerSession(exitCode) {
    clearRunnerPoll();
    if (!runner.running) return;
    runner.running = false;
    runner.debugActive = false;
    runner.isInteractiveShell = false;
    runner.lastExitCode = exitCode;
    const ok = exitCode === 0 || exitCode == null;
    appendRunnerConsole('\n--- Process exited with code ' + (exitCode == null ? '?' : exitCode) + ' ---\n');
    setRunnerStatus(ok ? 'Exited (0)' : ('Exit ' + exitCode), ok ? '' : 'error');
    if (!ok) {
      runner.els.fixBar.classList.remove('is-hidden');
    }
  }

  async function stopRunnerProcess() {
    clearRunnerPoll();
    if (runner.ws) {
      try {
        if (runner.ws.readyState === WebSocket.OPEN) {
          runner.ws.send(JSON.stringify({ type: 'signal', signal: 'SIGINT' }));
        }
        runner.ws.close();
      } catch (_) {}
      runner.ws = null;
    }
    if (runner.sessionId) {
      const sid = runner.sessionId;
      runner.sessionId = null;
      try {
        await apiFetch('/api/pty/sessions/' + encodeURIComponent(sid), { method: 'DELETE' });
      } catch (_) {}
    }
    runner.running = false;
    runner.debugActive = false;
    runner.isInteractiveShell = false;
    setRunnerStatus('Stopped', '');
  }

  async function openInteractiveBash() {
    runner.selectedId = 'shell:bash';
    if (runner.els.target) {
      const opt = runner.els.target.querySelector('option[value="shell:bash"]');
      if (opt) runner.els.target.value = 'shell:bash';
    }
    if (runner.els.customRow) runner.els.customRow.style.display = 'none';
    await startRunner(false);
    window.setTimeout(() => {
      if (runner.els.stdinInput) runner.els.stdinInput.focus();
    }, 120);
  }

  async function startRunner(debugMode) {
    const target = runner.targets.find((t) => t.id === runner.selectedId);
    const plan = buildCommandForTarget(target, debugMode);
    if (!plan) {
      showToast('Pilih file atau masukkan command terlebih dahulu.', true);
      return;
    }

    runner.els.fixBar.classList.add('is-hidden');
    runner.lastExitCode = null;
    runner.lastTargetLabel = target.label;

    if (plan.type === 'html') {
      await stopRunnerProcess();
      const ws = getWorkspace() || '';
      const cfg = window.__CODEDROID_CONFIG__ || {};
      const tok = (bridge() && typeof bridge().getSessionToken === 'function' && bridge().getSessionToken()) || cfg.token || '';
      const encodedRel = plan.relPath.split('/').map(encodeURIComponent).join('/');
      const params = new URLSearchParams({ debug: '1', _t: String(Date.now()) });
      if (ws) params.set('workspace', ws);
      if (tok) params.set('token', tok);
      const url = '/api/preview/' + encodedRel + '?' + params.toString();

      runner.previewUrl = url;
      runner.previewLogs = [];
      renderPreviewLogs();
      runner.els.previewUrl.textContent = plan.relPath;
      runner.els.iframe.src = url;
      setRunnerTab('preview');
      setRunnerStatus(debugMode ? 'HTML Debug' : 'Live Preview', 'running');
      return;
    }

    await stopRunnerProcess();
    setRunnerTab('console');
    if (plan.debuggerKind) {
      renderDebugStepBar(plan.debuggerKind);
    }
    const headerPrefix = plan.isShell
      ? 'SukiCode Git Bash — git, bash, node, npm, python3, go, yaegi, agy siap dipakai.\n$ '
      : ('$ ' + plan.command + '\n');
    runner.consoleText = headerPrefix;
    runner.els.consolePre.textContent = runner.consoleText;
    runner.receivedWsData = false;

    const sid = (plan.isShell ? 'bash-' : 'run-') + Date.now().toString(36) + Math.random().toString(36).slice(2, 6);
    try {
      const bodyPayload = {
        session_id: sid,
        cwd: getWorkspace() || undefined,
        cols: 80,
        rows: 26
      };
      if (plan.command) {
        bodyPayload.command = plan.command;
      }
      const resp = await apiFetch('/api/pty/sessions', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(bodyPayload)
      });
      const info = await resp.json().catch(() => ({}));
      if (!resp.ok) {
        appendRunnerConsole('\n[Error] ' + (info.message || ('HTTP ' + resp.status)) + '\n');
        setRunnerStatus('Failed', 'error');
        runner.els.fixBar.classList.remove('is-hidden');
        return;
      }

      const activeSid = info.session_id || sid;
      runner.sessionId = activeSid;
      runner.running = true;
      runner.debugActive = Boolean(plan.interactiveDebug);
      runner.isInteractiveShell = Boolean(plan.isShell);
      setRunnerStatus(plan.isShell ? 'Git Bash' : (plan.interactiveDebug ? 'Debugging' : 'Running'), 'running');

      const wsUrl = buildWsUrl('/ws/pty/' + encodeURIComponent(activeSid), { replay: 'true' });
      const ws = new WebSocket(wsUrl);
      ws.binaryType = 'arraybuffer';
      runner.ws = ws;
      const decoder = new TextDecoder('utf-8', { fatal: false });

      ws.onmessage = (evt) => {
        if (evt.data instanceof ArrayBuffer) {
          runner.receivedWsData = true;
          const text = stripAnsiLite(decoder.decode(evt.data, { stream: true }));
          if (text) appendRunnerConsole(text);
          return;
        }
        try {
          const msg = JSON.parse(evt.data);
          if (msg.type === 'exit') {
            finishRunnerSession(msg.exit_code);
          }
        } catch (_) {}
      };

      ws.onerror = () => {
        if (runner.sessionId === activeSid && !runner.pollTimer) {
          runner.pollTimer = window.setInterval(() => {
            if (runner.sessionId !== activeSid || !runner.running) {
              clearRunnerPoll();
              return;
            }
            syncRunnerOutputSnapshot(activeSid, headerPrefix);
          }, 450);
        }
      };

      ws.onclose = () => {
        if (runner.ws === ws) runner.ws = null;
        if (runner.sessionId === activeSid) {
          syncRunnerOutputSnapshot(activeSid, headerPrefix).then((snap) => {
            if (runner.sessionId === activeSid && runner.running) {
              if (!snap || snap.alive === false) {
                finishRunnerSession(snap ? snap.exit_code : 0);
              }
            }
          });
        }
      };

      // Safety snapshot for ultra-fast commands that finish right after spawn
      if (!plan.isShell) {
        window.setTimeout(() => {
          if (runner.sessionId === activeSid && !runner.receivedWsData) {
            syncRunnerOutputSnapshot(activeSid, headerPrefix);
          }
        }, 500);
      }
    } catch (err) {
      appendRunnerConsole('\n[Error] ' + err.message + '\n');
      setRunnerStatus('Error', 'error');
      runner.els.fixBar.classList.remove('is-hidden');
    }
  }

  function sendRunnerInput(text) {
    if (!runner.ws || runner.ws.readyState !== WebSocket.OPEN) {
      if (!runner.running && text.trim()) {
        // Auto-launch custom command if user typed in the console input while idle
        runner.selectedId = 'custom';
        runner.els.customCmd.value = text.trim();
        startRunner(false);
      }
      return;
    }
    if (runner.isInteractiveShell) {
      appendRunnerConsole(text + '\n');
    }
    runner.ws.send(JSON.stringify({ type: 'input', data: text + '\n' }));
  }

  async function createLaunchJson() {
    const ws = (getWorkspace() || '').replace(/\/+$/, '');
    if (!ws) return;
    const activeRel = getActiveEditorFileRel() || 'index.js';
    let runtimeExec = 'node';
    if (/\.py$/i.test(activeRel)) runtimeExec = 'python3';
    else if (/\.go$/i.test(activeRel)) runtimeExec = 'yaegi';
    else if (/\.sh$/i.test(activeRel)) runtimeExec = 'bash';
    const launchObj = {
      version: '0.2.0',
      configurations: [
        {
          type: runtimeExec === 'python3' ? 'python' : (runtimeExec === 'yaegi' ? 'go' : 'node'),
          request: 'launch',
          name: 'Run ' + basename(activeRel),
          runtimeExecutable: runtimeExec,
          program: '${workspaceFolder}/' + activeRel,
          args: []
        }
      ]
    };
    try {
      await apiFetch('/api/fs/rpc', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ method: 'fs.mkdir', params: { path: ws + '/.vscode', recursive: true } })
      });
      const resp = await apiFetch('/api/fs/rpc', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          method: 'fs.writeFile',
          params: {
            path: ws + '/.vscode/launch.json',
            content: JSON.stringify(launchObj, null, 2) + '\n',
            encoding: 'utf8',
            create: true,
            overwrite: true,
            atomic: true
          }
        })
      });
      if (resp.ok) {
        showToast('.vscode/launch.json dibuat.', false);
        await scanRunnerTargets();
      }
    } catch (err) {
      showToast('Gagal membuat launch.json: ' + err.message, true);
    }
  }

  function injectDebugSidebarBanner() {
    const debugView = document.querySelector(
      '.part.sidebar [id*="workbench.view.debug"], .part.sidebar .debug-view-content, .part.sidebar .welcome-view-content'
    );
    if (!debugView) return;
    const sidebar = debugView.closest('.part.sidebar');
    if (!sidebar) return;
    const headerTitle = (sidebar.querySelector('.title-label h2, .composite.title h2')?.textContent || '').toLowerCase();
    const isDebugView = headerTitle.includes('run and debug') || headerTitle.includes('debug') || Boolean(sidebar.querySelector('[id*="workbench.view.debug"]'));
    if (!isDebugView || sidebar.querySelector('#cd-debug-sidebar-cta')) return;

    const card = document.createElement('div');
    card.id = 'cd-debug-sidebar-cta';
    card.className = 'cd-debug-sidebar-cta';
    card.innerHTML =
      '<div class="cd-debug-cta-title">SukiCode Native Runner</div>' +
      '<p class="cd-debug-cta-desc">Jalankan &amp; debug HTML, Node/TS, Python 3, Go, dan Git Bash langsung di HP.</p>' +
      '<div class="cd-debug-cta-btns">' +
        '<button type="button" class="cd-run-primary" data-cd-open-runner="1">&#x25B6; Run &amp; Debug</button>' +
        '<button type="button" class="cd-pill-btn" data-cd-open-bash="1">&gt;_ Git Bash</button>' +
      '</div>';
    card.addEventListener('click', (ev) => {
      if (ev.target.closest('[data-cd-open-bash]')) {
        setRunnerOpen(true, { openBash: true });
      } else if (ev.target.closest('[data-cd-open-runner]')) {
        setRunnerOpen(true);
      }
    });
    const host = sidebar.querySelector('.content') || debugView;
    host.insertBefore(card, host.firstChild);
  }

  function setRunnerOpen(nextOpen, opts) {
    runner.open = Boolean(nextOpen);
    if (runner.open && state.open) {
      setOpen(false);
    }
    runner.els.drawer.classList.toggle('is-open', runner.open);
    if (runner.open) {
      scanRunnerTargets().then(() => {
        if (opts && opts.openBash) {
          openInteractiveBash();
        } else if (opts && opts.autoRun) {
          startRunner(Boolean(opts.debug));
        }
      });
    }
  }

  function wireRunner() {
    const r = runner.els;
    r.btnClose.addEventListener('click', () => setRunnerOpen(false));
    r.btnRefresh.addEventListener('click', () => scanRunnerTargets());
    r.btnBash.addEventListener('click', () => openInteractiveBash());
    r.btnLaunch.addEventListener('click', () => createLaunchJson());
    r.btnStart.addEventListener('click', () => startRunner(false));
    r.btnDebug.addEventListener('click', () => startRunner(true));
    r.btnStop.addEventListener('click', () => stopRunnerProcess());
    r.tabConsole.addEventListener('click', () => setRunnerTab('console'));
    r.tabPreview.addEventListener('click', () => setRunnerTab('preview'));
    r.btnClear.addEventListener('click', () => {
      if (runner.mode === 'preview') {
        runner.previewLogs = [];
        renderPreviewLogs();
      } else {
        runner.consoleText = '';
        r.consolePre.textContent = '';
      }
    });
    r.previewReload.addEventListener('click', () => {
      if (!runner.previewUrl) return;
      runner.previewLogs = [];
      renderPreviewLogs();
      const base = runner.previewUrl.replace(/&_t=\d+/, '');
      runner.previewUrl = base + '&_t=' + Date.now();
      r.iframe.src = runner.previewUrl;
    });
    r.target.addEventListener('change', () => {
      runner.selectedId = r.target.value;
      r.customRow.style.display = runner.selectedId === 'custom' ? '' : 'none';
    });
    r.stdinForm.addEventListener('submit', (e) => {
      e.preventDefault();
      const val = r.stdinInput.value;
      r.stdinInput.value = '';
      sendRunnerInput(val);
    });
    r.stepBar.addEventListener('click', (e) => {
      const btn = e.target.closest('[data-dbg-cmd]');
      if (btn) sendRunnerInput(btn.getAttribute('data-dbg-cmd'));
    });
    r.fixBtn.addEventListener('click', () => {
      const errSnippet = runner.mode === 'preview'
        ? runner.previewLogs.filter((l) => l.level === 'error').map((l) => l.text).join('\n')
        : runner.consoleText.slice(-3000);
      setRunnerOpen(false);
      setOpen(true);
      els.prompt.value = 'Tolong perbaiki error saat menjalankan ' + (runner.lastTargetLabel || 'kode ini') + ':\n\n```\n' + errSnippet.trim() + '\n```';
      autoSizeTextarea();
      els.prompt.focus();
    });

    // Listen to live HTML Preview console.log / JS error messages
    window.addEventListener('message', (e) => {
      if (e.origin !== window.location.origin || !e.data || !e.data.__cdPreviewLog) return;
      const lvl = String(e.data.level || 'log');
      runner.previewLogs.push({ level: lvl, text: String(e.data.text || '') });
      if (runner.previewLogs.length > 200) runner.previewLogs.shift();
      renderPreviewLogs();
      if (lvl === 'error') {
        runner.els.fixBar.classList.remove('is-hidden');
      }
    });

    // Intercept VS Code's built-in Run and Debug Activity Bar icon & empty debug CTA
    document.addEventListener('click', (e) => {
      const el = e.target && e.target.closest
        ? e.target.closest(
            '.part.activitybar [class*="codicon-debug"], ' +
            '.part.activitybar [aria-label*="Run and Debug"], ' +
            '.part.activitybar [title*="Run and Debug"], ' +
            '.part.sidebar .welcome-view-content .monaco-button, ' +
            '.part.sidebar .debug-start-action'
          )
        : null;
      if (!el) return;
      const label = (
        (el.getAttribute('aria-label') || el.getAttribute('title') || el.textContent || '') +
        ' ' +
        (el.className || '')
      ).toLowerCase();
      if (label.includes('debug') || label.includes('run and debug') || label.includes('codicon-debug')) {
        setRunnerOpen(true);
      }
    }, true);

    // Watch VS Code sidebar to inject a quick-launch card in the Debug view
    const debugObserver = new MutationObserver(() => injectDebugSidebarBanner());
    debugObserver.observe(document.body, { childList: true, subtree: true });
    injectDebugSidebarBanner();

    // Keyboard shortcut F5 / Ctrl+F5
    window.addEventListener('keydown', (e) => {
      if (e.key === 'F5') {
        e.preventDefault();
        setRunnerOpen(true, { autoRun: true, debug: !e.ctrlKey });
      }
    });

    window.addEventListener('codedroid:runner-toggle', (e) => {
      const d = e.detail || {};
      if (typeof d.open === 'boolean') setRunnerOpen(d.open, d);
      else setRunnerOpen(!runner.open, d);
    });
  }

  function init() {
    loadSavedThreads();
    buildDom();
    buildRunnerDom();
    wireEvents();
    wireRunner();
    watchActivityBar();
    updateModelLabel();
    updateModeLabel();
    updateThreadTitle();
    updateAuthUi();
    renderStream(false);
    refreshAuthStatus(false);
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', init, { once: true });
  } else {
    init();
  }
})();
