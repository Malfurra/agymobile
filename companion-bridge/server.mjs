#!/usr/bin/env node
import crypto from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { execFile, spawn } from 'node:child_process';

const BIND_HOST = process.env.SUKICODE_BRIDGE_HOST || '127.0.0.1';
const BIND_PORT = Number(process.env.SUKICODE_BRIDGE_PORT || 18787);
const MAX_BODY_BYTES = 32 * 1024 * 1024;
const MAX_ATTACHMENT_BYTES = 10 * 1024 * 1024;

const STATE_DIR =
  process.platform === 'win32'
    ? path.join(process.env.LOCALAPPDATA || path.join(os.homedir(), 'AppData', 'Local'), 'SukiCode')
    : path.join(process.env.XDG_CONFIG_HOME || path.join(os.homedir(), '.config'), 'sukicode');

const FALLBACK_AGY_MODELS = [
  {
    id: 'gemini-4-neon',
    label: 'Gemini 4 Neon',
    provider: 'antigravity',
    description: 'Frontier deep reasoning & coding (Pro / Ultra)'
  },
  {
    id: 'gemini-4-carbon',
    label: 'Gemini 4 Carbon',
    provider: 'antigravity',
    description: 'Fast high-capability reasoning & edits (Pro / Ultra)'
  },
  {
    id: 'gemini-4-hydrogen',
    label: 'Gemini 4 Hydrogen',
    provider: 'antigravity',
    description: 'Fast everyday coding model (Free & Paid)'
  },
  {
    id: 'gemini-pro-orchestrator',
    label: 'Orchestrator',
    provider: 'antigravity',
    description: 'Planner + Executor multi-step orchestration (Pro / Ultra)'
  },
  {
    id: 'claude-opus-5-5',
    label: 'Claude Opus 5.5 (thinking)',
    provider: 'anthropic',
    description: 'Deep architecture & complex debugging (Pro / Ultra)'
  },
  {
    id: 'claude-sonnet-5-5',
    label: 'Claude Sonnet 5.5 (thinking)',
    provider: 'anthropic',
    description: 'Balanced frontier software engineering (Pro / Ultra)'
  },
  {
    id: 'gemini-3.1-pro',
    label: 'Gemini 3.1 Pro',
    provider: 'google',
    description: 'Multi-file coding & analysis'
  },
  {
    id: 'gemini-3.8-flash',
    label: 'Gemini 3.8 Flash',
    provider: 'google',
    description: 'Latest high-speed Flash coding model'
  }
];

const ALLOWED_HOSTS = new Set([
  '127.0.0.1',
  'localhost',
  '10.0.2.2',
  '::1',
  '[::1]'
]);

const OPTIONAL_TOKEN = (process.env.SUKICODE_BRIDGE_TOKEN || '').trim();
const OPTIONAL_TOKEN_HASH = OPTIONAL_TOKEN
  ? crypto.createHash('sha256').update(OPTIONAL_TOKEN).digest()
  : null;

function verifyLoopbackRequest(req) {
  // Reject cross-origin browser requests to prevent CSRF / DNS rebinding.
  if (req.headers.origin) return false;
  const hostHeader = String(req.headers.host || '').trim().toLowerCase();
  if (hostHeader) {
    const bareHost = hostHeader.startsWith('[')
      ? hostHeader.slice(0, hostHeader.indexOf(']') + 1)
      : hostHeader.split(':')[0];
    if (!ALLOWED_HOSTS.has(bareHost)) return false;
  }
  if (!OPTIONAL_TOKEN_HASH) return true;
  const auth = req.headers.authorization || '';
  let candidate = '';
  if (auth.toLowerCase().startsWith('bearer ')) {
    candidate = auth.slice(7).trim();
  } else if (typeof req.headers['x-sukicode-bridge-token'] === 'string') {
    candidate = req.headers['x-sukicode-bridge-token'].trim();
  }
  if (!candidate) return false;
  const candHash = crypto.createHash('sha256').update(candidate).digest();
  return crypto.timingSafeEqual(OPTIONAL_TOKEN_HASH, candHash);
}

function resolveAgyBinary() {
  const explicit = (process.env.AGY_BIN || '').trim();
  if (explicit && fs.existsSync(explicit)) return explicit;

  const candidates = [];
  if (process.platform === 'win32') {
    const localApp = process.env.LOCALAPPDATA || path.join(os.homedir(), 'AppData', 'Local');
    candidates.push(
      path.join(localApp, 'agy', 'bin', 'agy.exe'),
      path.join(localApp, 'Programs', 'agy', 'agy.exe'),
      path.join(os.homedir(), '.agy', 'bin', 'agy.exe')
    );
  } else {
    candidates.push(
      path.join(os.homedir(), '.local', 'bin', 'agy'),
      path.join(os.homedir(), '.agy', 'bin', 'agy'),
      '/usr/local/bin/agy',
      '/opt/homebrew/bin/agy'
    );
  }
  for (const c of candidates) {
    if (fs.existsSync(c)) return c;
  }

  const pathDirs = (process.env.PATH || '').split(path.delimiter).filter(Boolean);
  const binNames = process.platform === 'win32' ? ['agy.exe', 'agy.cmd'] : ['agy'];
  for (const dir of pathDirs) {
    for (const name of binNames) {
      const full = path.join(dir, name);
      if (fs.existsSync(full)) return full;
    }
  }
  return null;
}

function execCapture(bin, args, timeoutMs = 10000) {
  return new Promise((resolve) => {
    execFile(
      bin,
      args,
      { timeout: timeoutMs, maxBuffer: 4 * 1024 * 1024, windowsHide: true },
      (err, stdout, stderr) => {
        resolve({
          ok: !err,
          code: err && typeof err.code === 'number' ? err.code : err ? 1 : 0,
          stdout: String(stdout || ''),
          stderr: String(stderr || '')
        });
      }
    );
  });
}

function normalizePaidTier(raw) {
  const text = String(raw || '').trim();
  if (!text) return null;
  const lower = text.toLowerCase();
  if (lower.includes('free') || lower.includes('legacy') || lower === 'none') return null;
  if (lower.includes('ultra')) return 'Ultra';
  if (lower.includes('enterprise')) return 'Enterprise';
  if (lower.includes('team') || lower.includes('business')) return 'Team';
  if (lower.includes('pro') || lower.includes('plus')) return 'Pro';
  return null;
}

function inferProvider(id) {
  const lower = String(id || '').toLowerCase();
  if (lower.includes('claude')) return 'anthropic';
  if (lower.includes('neon') || lower.includes('carbon') || lower.includes('hydrogen') || lower.includes('orchestr') || lower.includes('argon')) {
    return 'antigravity';
  }
  return 'google';
}

function parseAgyModelsOutput(stdout) {
  const trimmed = stdout.trim();
  if (!trimmed) return null;
  if (trimmed.startsWith('[') || trimmed.startsWith('{')) {
    try {
      const parsed = JSON.parse(trimmed);
      const list = Array.isArray(parsed) ? parsed : parsed.models || parsed.data;
      if (Array.isArray(list) && list.length > 0) {
        return list
          .map((item) => {
            if (typeof item === 'string') {
              return { id: item, label: item, provider: inferProvider(item), description: 'Host agy CLI' };
            }
            const id = item.id || item.model || item.slug || item.name;
            if (!id) return null;
            return {
              id: String(id),
              label: String(item.label || item.displayName || item.display_name || item.name || id),
              provider: item.provider || inferProvider(id),
              description: item.description || 'Aktif via Host agy CLI'
            };
          })
          .filter(Boolean);
      }
    } catch (_) {}
  }

  const parsedLines = [];
  for (const line of trimmed.split(/\r?\n/)) {
    const clean = line.trim();
    if (!clean || /^[-=]+$/.test(clean) || /^model\b/i.test(clean)) continue;
    const match = clean.match(/^([a-zA-Z0-9._:@/-]{3,80})(?:\s+[-–|]\s+|\s{2,})(.*)$/);
    if (match) {
      const id = match[1];
      const desc = match[2].trim();
      parsedLines.push({
        id,
        label: desc && desc.length < 48 ? desc : id,
        provider: inferProvider(id),
        description: desc || 'Aktif via Host agy CLI'
      });
    }
  }
  return parsedLines.length > 0 ? parsedLines : null;
}

function validateModelId(raw) {
  const trimmed = String(raw || '').trim();
  if (!trimmed || trimmed.length > 128 || trimmed.startsWith('-')) return null;
  return /^[A-Za-z0-9._:@/-]+$/.test(trimmed) ? trimmed : null;
}

function validateEffort(raw) {
  const lower = String(raw || '').trim().toLowerCase();
  if (!lower) return null;
  return ['low', 'medium', 'high', 'xhigh', 'max'].includes(lower) ? lower : null;
}

function readJsonBody(req) {
  return new Promise((resolve, reject) => {
    const chunks = [];
    let total = 0;
    req.on('data', (chunk) => {
      total += chunk.length;
      if (total > MAX_BODY_BYTES) {
        reject(new Error('Request payload exceeds 32 MiB limit'));
        req.destroy();
        return;
      }
      chunks.push(chunk);
    });
    req.on('end', () => {
      try {
        const text = Buffer.concat(chunks).toString('utf8');
        resolve(text ? JSON.parse(text) : {});
      } catch (err) {
        reject(new Error('Invalid JSON body'));
      }
    });
    req.on('error', reject);
  });
}

function sendJson(res, status, payload) {
  res.writeHead(status, {
    'Content-Type': 'application/json; charset=utf-8',
    'Cache-Control': 'no-store'
  });
  res.end(JSON.stringify(payload));
}

function translateAgyStreamLine(line) {
  const trimmed = line.trim();
  if (!trimmed) return null;
  if (!trimmed.startsWith('{')) {
    return JSON.stringify({ type: 'delta', text: line }) + '\n';
  }
  let obj;
  try {
    obj = JSON.parse(trimmed);
  } catch (_) {
    return JSON.stringify({ type: 'delta', text: line }) + '\n';
  }
  const kind = String(obj.type || obj.event || '').toLowerCase();
  if (kind === 'init' || kind === 'session' || kind === 'ping') return null;
  if (kind === 'message' || kind === 'delta' || kind === 'text' || kind === 'chunk' || kind === 'assistant') {
    if (obj.role && obj.role !== 'assistant') return null;
    const text = obj.text ?? obj.delta ?? obj.content ?? '';
    if (typeof text !== 'string' || !text) return null;
    return JSON.stringify({ type: 'delta', text }) + '\n';
  }
  if (kind === 'thinking' || kind === 'thought' || kind === 'reasoning') {
    const text = obj.text ?? obj.content ?? '';
    if (!text) return null;
    return JSON.stringify({ type: 'thinking', text: String(text) }) + '\n';
  }
  if (kind === 'tool_use' || kind === 'tool_call' || kind === 'tool_start') {
    return (
      JSON.stringify({
        type: 'tool_call',
        id: obj.tool_id || obj.id || null,
        name: obj.tool_name || obj.name || obj.tool || 'tool',
        input: obj.parameters ?? obj.input ?? obj.arguments ?? null
      }) + '\n'
    );
  }
  if (kind === 'tool_result' || kind === 'tool_end' || kind === 'tool_output') {
    return (
      JSON.stringify({
        type: 'tool_result',
        id: obj.tool_id || obj.tool_use_id || obj.id || null,
        name: obj.tool_name || obj.name || null,
        is_error: obj.status === 'error' || Boolean(obj.is_error),
        output: obj.output ?? obj.result ?? obj.content ?? null
      }) + '\n'
    );
  }
  if (kind === 'file_change' || kind === 'file_modified' || kind === 'diff') {
    return JSON.stringify(obj) + '\n';
  }
  if (kind === 'result' || kind === 'usage' || kind === 'metrics') {
    const data = obj.stats || obj.usage || null;
    return data ? JSON.stringify({ type: 'usage', usage: data }) + '\n' : null;
  }
  if (kind === 'error') {
    return JSON.stringify({ type: 'error', message: obj.message || obj.error || trimmed }) + '\n';
  }
  return null;
}

async function handleStatus(res) {
  const agyBin = resolveAgyBinary();
  if (!agyBin) {
    return sendJson(res, 200, {
      bridge_connected: true,
      agy_installed: false,
      authenticated: false,
      subscription_tier: null,
      quota_status: {
        status: 'unauthenticated',
        summary: 'Install agy CLI on host: irm https://antigravity.google/cli/install.ps1 | iex'
      },
      message: 'agy CLI belum terpasang di PC host.'
    });
  }

  const [verRes, usageRes] = await Promise.all([
    execCapture(agyBin, ['--version'], 5000),
    execCapture(agyBin, ['usage', '--json'], 8000)
  ]);

  let email = null;
  let subscriptionTier = null;
  let authenticated = false;
  let quotaSummary = '';

  if (usageRes.ok && usageRes.stdout.trim()) {
    authenticated = true;
    try {
      const parsed = JSON.parse(usageRes.stdout.trim());
      email = parsed.email || (parsed.account && parsed.account.email) || null;
      const rawTier =
        parsed.plan ||
        parsed.tier ||
        parsed.subscription_tier ||
        (parsed.account && (parsed.account.plan || parsed.account.tier)) ||
        '';
      subscriptionTier = normalizePaidTier(rawTier);
      if (parsed.summary) quotaSummary = String(parsed.summary);
      else if (subscriptionTier) quotaSummary = `${subscriptionTier} via host agy`;
    } catch (_) {
      subscriptionTier = normalizePaidTier(usageRes.stdout);
      if (subscriptionTier) quotaSummary = `${subscriptionTier} via host agy`;
    }
  }

  return sendJson(res, 200, {
    bridge_connected: true,
    agy_installed: true,
    agy_version: verRes.stdout.trim() || null,
    authenticated,
    email,
    subscription_tier: subscriptionTier,
    quota_status: {
      status: authenticated ? 'active' : 'unauthenticated',
      summary: authenticated
        ? quotaSummary
        : 'Jalankan `agy` di terminal PC host sekali untuk login akun Antigravity.'
    }
  });
}

async function handleModels(res) {
  const agyBin = resolveAgyBinary();
  if (!agyBin) {
    return sendJson(res, 200, {
      models: FALLBACK_AGY_MODELS,
      source: 'bridge_fallback',
      agy_installed: false
    });
  }
  const out = await execCapture(agyBin, ['models'], 8000);
  const parsed = out.ok ? parseAgyModelsOutput(out.stdout) : null;
  return sendJson(res, 200, {
    models: parsed || FALLBACK_AGY_MODELS,
    source: parsed ? 'host_agy_cli' : 'bridge_fallback',
    agy_installed: true
  });
}

async function handleRun(req, res) {
  const agyBin = resolveAgyBinary();
  if (!agyBin) {
    return sendJson(res, 503, {
      code: 'AGY_NOT_INSTALLED_ON_HOST',
      message:
        'Binary `agy` belum terpasang di PC host. Pasang di PowerShell: irm https://antigravity.google/cli/install.ps1 | iex lalu login lewat `agy`.'
    });
  }

  let body;
  try {
    body = await readJsonBody(req);
  } catch (err) {
    return sendJson(res, 400, { code: 'INVALID_BODY', message: err.message });
  }

  const prompt = String(body.prompt || '').trim();
  if (!prompt) {
    return sendJson(res, 400, { code: 'EMPTY_PROMPT', message: 'Prompt must not be empty' });
  }
  const model = validateModelId(body.model);
  const effort = validateEffort(body.effort);

  const runScratch = fs.mkdtempSync(path.join(os.tmpdir(), 'sukicode-bridge-'));
  const attachedRefs = [];
  const files = Array.isArray(body.files) ? body.files.slice(0, 32) : [];
  try {
    for (let i = 0; i < files.length; i++) {
      const item = files[i];
      if (!item || typeof item.content_base64 !== 'string') continue;
      const rawBuf = Buffer.from(item.content_base64, 'base64');
      if (rawBuf.length > MAX_ATTACHMENT_BYTES) continue;
      const safeName = String(item.name || `file-${i}`)
        .replace(/[^A-Za-z0-9._-]/g, '_')
        .replace(/^\.+/, '')
        .slice(0, 80) || `file-${i}`;
      const dst = path.join(runScratch, `${i}-${safeName}`);
      fs.writeFileSync(dst, rawBuf);
      attachedRefs.push(dst);
    }
  } catch (err) {
    fs.rmSync(runScratch, { recursive: true, force: true });
    return sendJson(res, 500, { code: 'ATTACHMENT_STAGE_FAILED', message: err.message });
  }

  const composedPrompt =
    attachedRefs.length > 0
      ? `Attached context files:\n${attachedRefs.map((p) => `- ${p}`).join('\n')}\n\nUser request:\n${prompt}`
      : prompt;

  const mode = String(body.mode || '').trim().toLowerCase();
  const finalPrompt =
    mode === 'planning'
      ? `[Planning Mode: Outline a concise implementation plan before applying changes.]\n\n${composedPrompt}`
      : composedPrompt;

  const args = ['-p', finalPrompt, '--output-format', 'stream-json', '--mode', 'accept-edits'];
  if (model && model !== 'auto') {
    args.push('--model', model);
  }
  if (effort) {
    args.push('--effort', effort);
  }
  if (attachedRefs.length > 0) {
    args.push('--add-dir', runScratch);
  }

  const workDir =
    typeof body.host_workspace === 'string' && fs.existsSync(body.host_workspace)
      ? body.host_workspace
      : runScratch;

  res.writeHead(200, {
    'Content-Type': 'application/x-ndjson; charset=utf-8',
    'Cache-Control': 'no-cache',
    'X-Accel-Buffering': 'no'
  });

  const child = spawn(agyBin, args, {
    cwd: workDir,
    stdio: ['ignore', 'pipe', 'pipe'],
    windowsHide: true
  });

  const cleanup = () => {
    try {
      fs.rmSync(runScratch, { recursive: true, force: true });
    } catch (_) {}
  };

  req.on('close', () => {
    if (!child.killed && child.exitCode === null) {
      try {
        child.kill('SIGTERM');
      } catch (_) {}
    }
  });

  let carry = '';
  child.stdout.setEncoding('utf8');
  child.stdout.on('data', (chunk) => {
    carry += chunk;
    const lines = carry.split('\n');
    carry = lines.pop() || '';
    for (const l of lines) {
      const mapped = translateAgyStreamLine(l + '\n');
      if (mapped && !res.writableEnded) res.write(mapped);
    }
  });

  let stderrBuf = '';
  child.stderr.setEncoding('utf8');
  child.stderr.on('data', (chunk) => {
    stderrBuf += chunk;
    if (!res.writableEnded) {
      res.write(JSON.stringify({ type: 'output', stream: 'stderr', text: chunk }) + '\n');
    }
  });

  child.on('error', (err) => {
    if (!res.writableEnded) {
      res.write(JSON.stringify({ type: 'error', message: `Failed executing agy: ${err.message}` }) + '\n');
      res.end();
    }
    cleanup();
  });

  child.on('close', (code) => {
    if (carry) {
      const mapped = translateAgyStreamLine(carry);
      if (mapped && !res.writableEnded) res.write(mapped);
    }
    if (code !== 0 && !stderrBuf.trim() && !res.writableEnded) {
      res.write(JSON.stringify({ type: 'error', message: `Host agy exited with code ${code}` }) + '\n');
    }
    if (!res.writableEnded) res.end();
    cleanup();
  });
}

const server = http.createServer(async (req, res) => {
  const urlObj = new URL(req.url || '/', `http://${BIND_HOST}:${BIND_PORT}`);

  if (!verifyLoopbackRequest(req)) {
    return sendJson(res, 403, {
      code: 'FORBIDDEN',
      message: 'Local loopback SukiCode bridge request rejected'
    });
  }

  if (req.method === 'GET' && urlObj.pathname === '/health') {
    const agyBin = resolveAgyBinary();
    return sendJson(res, 200, {
      ok: true,
      service: 'sukicode-companion-bridge',
      zero_token_sync: !OPTIONAL_TOKEN_HASH,
      agy_installed: Boolean(agyBin)
    });
  }

  if (req.method === 'GET' && urlObj.pathname === '/v1/status') {
    return handleStatus(res);
  }
  if (req.method === 'GET' && urlObj.pathname === '/v1/models') {
    return handleModels(res);
  }
  if (req.method === 'POST' && urlObj.pathname === '/v1/run') {
    return handleRun(req, res);
  }

  return sendJson(res, 404, { code: 'NOT_FOUND', message: 'Endpoint not found' });
});

server.listen(BIND_PORT, BIND_HOST, () => {
  const agyBin = resolveAgyBinary();
  console.log('====================================================');
  console.log(' SukiCode Auto-Sync Companion Bridge (Antigravity)');
  console.log('====================================================');
  console.log(` Host listen : http://${BIND_HOST}:${BIND_PORT} (loopback only)`);
  console.log(` Auto-sync   : http://10.0.2.2:${BIND_PORT} (tanpa token)`);
  console.log(` agy binary  : ${agyBin || 'NOT INSTALLED (run: irm https://antigravity.google/cli/install.ps1 | iex)'}`);
  console.log('====================================================');
});
