#!/usr/bin/env node
import crypto from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const BUNDLE_DIR = path.resolve(__dirname, '..', 'bundle');
const GEMINI_ENTRY = path.join(BUNDLE_DIR, 'gemini.js');

const HOME_DIR = process.env.HOME || os.homedir();
const XDG_CONFIG_HOME = process.env.XDG_CONFIG_HOME || path.join(HOME_DIR, '.config');
const GEMINI_DIR = path.join(HOME_DIR, '.gemini');
const GEMINI_CREDS_PATH = path.join(GEMINI_DIR, 'oauth_creds.json');
const GEMINI_ACCOUNTS_PATH = path.join(GEMINI_DIR, 'google_accounts.json');
const GEMINI_SETTINGS_PATH = path.join(GEMINI_DIR, 'settings.json');
const AGY_CREDS_PATH =
  process.env.AGY_CREDENTIALS_FILE || path.join(XDG_CONFIG_HOME, 'agy', 'credentials.json');
const BRIDGE_CONFIG_PATH = path.join(XDG_CONFIG_HOME, 'codedroid', 'bridge.json');
const MAX_BRIDGE_ATTACHMENT_BYTES = 10 * 1024 * 1024;
const MAX_BRIDGE_ATTACHMENTS = 32;

const STRIPPED_API_KEYS = [
  'GEMINI_API_KEY',
  'GOOGLE_API_KEY',
  'OPENAI_API_KEY',
  'ANTHROPIC_API_KEY',
  'AGY_API_KEY'
];

const FALLBACK_OAUTH_SCOPE = [
  'https://www.googleapis.com/auth/cloud-platform',
  'https://www.googleapis.com/auth/userinfo.email',
  'https://www.googleapis.com/auth/userinfo.profile'
];

const CODE_ASSIST_LOAD_URL = 'https://cloudcode-pa.googleapis.com/v1internal:loadCodeAssist';

const MODEL_ALIASES = new Map([
  ['gemini-4-orchestra', 'gemini-pro-orchestrator'],
  ['claude-opus-4-6', 'claude-opus-5-5'],
  ['claude-sonnet-4-6', 'claude-sonnet-5-5']
]);

const ANTIGRAVITY_EXCLUSIVE_MODELS = new Map([
  ['gemini-4-neon', 'Gemini 4 Neon'],
  ['gemini-4-carbon', 'Gemini 4 Carbon'],
  ['gemini-4-hydrogen', 'Gemini 4 Hydrogen'],
  ['gemini-pro-orchestrator', 'Orchestrator'],
  ['claude-opus-5-5', 'Claude Opus 5.5 (thinking)'],
  ['claude-sonnet-5-5', 'Claude Sonnet 5.5 (thinking)']
]);

function normalizeModelId(rawId) {
  if (!rawId) return null;
  const trimmed = String(rawId).trim();
  return MODEL_ALIASES.get(trimmed) || trimmed;
}

function loadBridgeConfig() {
  const raw = readJsonSafe(BRIDGE_CONFIG_PATH);
  if (!raw || typeof raw !== 'object') {
    return { enabled: true, url: '', token: '', route_all: false };
  }
  return {
    enabled: raw.enabled !== false,
    url: String(raw.url || '').trim().replace(/\/+$/, ''),
    token: String(raw.token || '').trim(),
    route_all: Boolean(raw.route_all)
  };
}

const AUTO_BRIDGE_CANDIDATES = ['http://10.0.2.2:18787', 'http://127.0.0.1:18787'];

async function probeBridgeUrl(baseUrl, token, timeoutMs = 800) {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  try {
    const headers = { Accept: 'application/json' };
    if (token) headers.Authorization = `Bearer ${token}`;
    const resp = await fetch(`${baseUrl}/health`, {
      method: 'GET',
      headers,
      signal: controller.signal
    });
    if (!resp.ok) return null;
    const data = await resp.json().catch(() => null);
    if (data && data.ok && data.service === 'sukicode-companion-bridge') {
      return { url: baseUrl, token: token || '', agy_installed: Boolean(data.agy_installed) };
    }
    return null;
  } catch (_) {
    return null;
  } finally {
    clearTimeout(timer);
  }
}

async function discoverHostBridge() {
  const cfg = loadBridgeConfig();
  const candidates = [];
  if (cfg.url) candidates.push(cfg.url);
  for (const fallback of AUTO_BRIDGE_CANDIDATES) {
    if (!candidates.includes(fallback)) candidates.push(fallback);
  }
  const results = await Promise.all(candidates.map((u) => probeBridgeUrl(u, cfg.token, 800)));
  const active = results.find(Boolean) || null;
  if (!active) return null;
  return { ...active, enabled: true, route_all: cfg.route_all };
}

async function fetchBridgeJson(bridgeCfg, endpointPath, timeoutMs = 3500) {
  if (!bridgeCfg || !bridgeCfg.url) return null;
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  try {
    const headers = { Accept: 'application/json' };
    if (bridgeCfg.token) {
      headers.Authorization = `Bearer ${bridgeCfg.token}`;
    }
    const resp = await fetch(`${bridgeCfg.url}${endpointPath}`, {
      method: 'GET',
      headers,
      signal: controller.signal
    });
    if (!resp.ok) return null;
    return await resp.json().catch(() => null);
  } catch (_) {
    return null;
  } finally {
    clearTimeout(timer);
  }
}

function normalizePaidTierText(raw) {
  const text = String(raw || '').trim();
  if (!text) return null;
  const lower = text.toLowerCase();
  if (
    lower === 'free' ||
    lower === 'free-tier' ||
    lower === 'legacy-tier' ||
    lower === 'none' ||
    lower === 'google account'
  ) {
    return null;
  }
  if (lower.includes('ultra')) return 'Ultra';
  if (lower.includes('enterprise')) return 'Enterprise';
  if (lower.includes('team') || lower.includes('business')) return 'Team';
  if (lower.includes('pro') || lower.includes('standard') || lower.includes('plus')) return 'Pro';
  return text;
}

function discoverGeminiBundleMetadata() {
  const meta = {
    clientId: null,
    clientSecret: null,
    scopes: FALLBACK_OAUTH_SCOPE,
    previewProModel: null
  };
  try {
    const files = fs.readdirSync(BUNDLE_DIR).filter((f) => f.startsWith('chunk-') && f.endsWith('.js'));
    files.sort((a, b) => fs.statSync(path.join(BUNDLE_DIR, b)).size - fs.statSync(path.join(BUNDLE_DIR, a)).size);
    for (const file of files.slice(0, 4)) {
      const content = fs.readFileSync(path.join(BUNDLE_DIR, file), 'utf8');
      if (!meta.clientId) {
        const idMatch = content.match(/var\s+OAUTH_CLIENT_ID\s*=\s*"([^"]+)"/);
        if (idMatch) meta.clientId = idMatch[1];
      }
      if (!meta.clientSecret) {
        const secMatch = content.match(/var\s+OAUTH_CLIENT_SECRET\s*=\s*"([^"]+)"/);
        if (secMatch) meta.clientSecret = secMatch[1];
      }
      if (!meta.previewProModel) {
        const modMatch = content.match(/var\s+PREVIEW_GEMINI_3_1_MODEL\s*=\s*"([^"]+)"/);
        if (modMatch) meta.previewProModel = modMatch[1];
      }
      if (meta.clientId && meta.clientSecret) break;
    }
  } catch (_) {}
  return meta;
}

function writeJsonPrivate(targetPath, data) {
  fs.mkdirSync(path.dirname(targetPath), { recursive: true, mode: 0o700 });
  const tmpPath = path.join(
    path.dirname(targetPath),
    `.tmp-${path.basename(targetPath)}-${crypto.randomBytes(6).toString('hex')}`
  );
  const payload = JSON.stringify(data, null, 2);
  fs.writeFileSync(tmpPath, payload, { mode: 0o600 });
  try {
    fs.chmodSync(tmpPath, 0o600);
  } catch (_) {}
  fs.renameSync(tmpPath, targetPath);
}

function readJsonSafe(filePath) {
  try {
    return JSON.parse(fs.readFileSync(filePath, 'utf8'));
  } catch (_) {
    return null;
  }
}

function decodeJwtPayload(jwt) {
  if (!jwt || typeof jwt !== 'string') return null;
  const parts = jwt.split('.');
  if (parts.length < 2) return null;
  try {
    const b64 = parts[1].replace(/-/g, '+').replace(/_/g, '/');
    return JSON.parse(Buffer.from(b64, 'base64').toString('utf8'));
  } catch (_) {
    return null;
  }
}

function ensureGeminiOAuthSettings() {
  const current = readJsonSafe(GEMINI_SETTINGS_PATH) || {};
  const next = {
    ...current,
    security: {
      ...(current.security || {}),
      auth: {
        ...((current.security && current.security.auth) || {}),
        selectedType: 'oauth-personal'
      }
    }
  };
  writeJsonPrivate(GEMINI_SETTINGS_PATH, next);
}

function normalizePaidSubscriptionTier(paidTier, currentTier) {
  const candidates = [];
  if (paidTier && typeof paidTier === 'object') {
    if (paidTier.id) candidates.push(String(paidTier.id));
    if (paidTier.name) candidates.push(String(paidTier.name));
  }
  const currentId = currentTier && currentTier.id ? String(currentTier.id).toLowerCase() : '';
  const currentName = currentTier && currentTier.name ? String(currentTier.name).toLowerCase() : '';
  if (candidates.length === 0) {
    if (!currentId && !currentName) return null;
    if (currentId.includes('free') || currentId.includes('legacy') || currentName.includes('free')) {
      return null;
    }
    candidates.push(currentId, currentName);
  }
  const combined = candidates.join(' ').toLowerCase();
  if (combined.includes('ultra')) return 'Ultra';
  if (combined.includes('enterprise')) return 'Enterprise';
  if (combined.includes('team') || combined.includes('business')) return 'Team';
  if (
    combined.includes('pro') ||
    combined.includes('standard') ||
    combined.includes('g1') ||
    combined.includes('paid')
  ) {
    return 'Pro';
  }
  if (paidTier && paidTier.name && !String(paidTier.name).toLowerCase().includes('free')) {
    return String(paidTier.name).trim();
  }
  return null;
}

async function fetchCodeAssistTier(accessToken) {
  if (!accessToken) return { tier: null, quotaSummary: '' };
  try {
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), 6000);
    const resp = await fetch(CODE_ASSIST_LOAD_URL, {
      method: 'POST',
      headers: {
        Authorization: `Bearer ${accessToken}`,
        'Content-Type': 'application/json',
        Accept: 'application/json'
      },
      body: JSON.stringify({
        metadata: {
          ideType: 'IDE_UNSPECIFIED',
          platform: 'PLATFORM_UNSPECIFIED',
          pluginType: 'GEMINI'
        }
      }),
      signal: controller.signal
    });
    clearTimeout(timer);
    if (!resp.ok) return { tier: null, quotaSummary: '' };
    const data = await resp.json().catch(() => ({}));
    const tier = normalizePaidSubscriptionTier(data.paidTier, data.currentTier);
    let quotaSummary = '';
    const credits = data.paidTier && Array.isArray(data.paidTier.availableCredits)
      ? data.paidTier.availableCredits
      : null;
    if (credits && credits.length > 0 && credits[0] && credits[0].creditAmount != null) {
      quotaSummary = `Credits: ${credits[0].creditAmount}`;
    } else if (tier) {
      quotaSummary = `${tier} active`;
    }
    return { tier, quotaSummary };
  } catch (_) {
    return { tier: null, quotaSummary: '' };
  }
}

function persistUnifiedCredentials(tokens, profile, tierInfo) {
  const nowSec = Math.floor(Date.now() / 1000);
  const expiryMs =
    typeof tokens.expiry_date === 'number'
      ? tokens.expiry_date
      : (nowSec + Number(tokens.expires_in || 3600)) * 1000;
  const expiresAtEpoch = Math.floor(expiryMs / 1000);
  const jwtClaims = decodeJwtPayload(tokens.id_token) || {};
  const email = (profile && profile.email) || jwtClaims.email || null;
  const displayName = (profile && profile.name) || jwtClaims.name || null;
  const subject = (profile && (profile.id || profile.sub)) || jwtClaims.sub || null;
  const subscriptionTier = tierInfo && tierInfo.tier ? tierInfo.tier : null;
  const quotaSummary = (tierInfo && tierInfo.quotaSummary) || '';

  const geminiCreds = {
    access_token: tokens.access_token,
    refresh_token: tokens.refresh_token,
    scope: tokens.scope || FALLBACK_OAUTH_SCOPE.join(' '),
    token_type: tokens.token_type || 'Bearer',
    id_token: tokens.id_token,
    expiry_date: expiryMs
  };
  writeJsonPrivate(GEMINI_CREDS_PATH, geminiCreds);
  ensureGeminiOAuthSettings();

  if (email) {
    const accounts = readJsonSafe(GEMINI_ACCOUNTS_PATH) || { active: null, old: [] };
    const oldList = Array.isArray(accounts.old) ? accounts.old.filter((e) => e && e !== email) : [];
    if (accounts.active && accounts.active !== email && !oldList.includes(accounts.active)) {
      oldList.push(accounts.active);
    }
    writeJsonPrivate(GEMINI_ACCOUNTS_PATH, { active: email, old: oldList });
  }

  const agyCreds = {
    auth_type: 'subscription_oauth',
    access_token: tokens.access_token,
    refresh_token: tokens.refresh_token || null,
    token_type: tokens.token_type || 'Bearer',
    scope: geminiCreds.scope,
    id_token: tokens.id_token || null,
    issued_at_epoch: nowSec,
    expires_at_epoch: expiresAtEpoch,
    updated_at_epoch: nowSec,
    subject,
    email,
    display_name: displayName,
    subscription_tier: subscriptionTier,
    quota_status: {
      status: 'active',
      summary: quotaSummary
    }
  };
  writeJsonPrivate(AGY_CREDS_PATH, agyCreds);
  return agyCreds;
}

function syncAgyCredentialsToGemini() {
  const agy = readJsonSafe(AGY_CREDS_PATH);
  const gem = readJsonSafe(GEMINI_CREDS_PATH);

  if (agy && agy.access_token) {
    const agyExpMs = Number(agy.expires_at_epoch || 0) * 1000;
    const gemExpMs = Number((gem && gem.expiry_date) || 0);
    if (!gem || !gem.access_token || agyExpMs >= gemExpMs) {
      writeJsonPrivate(GEMINI_CREDS_PATH, {
        access_token: agy.access_token,
        refresh_token: agy.refresh_token || (gem && gem.refresh_token) || undefined,
        scope: agy.scope || FALLBACK_OAUTH_SCOPE.join(' '),
        token_type: agy.token_type || 'Bearer',
        id_token: agy.id_token || (gem && gem.id_token) || undefined,
        expiry_date: agyExpMs || Date.now() + 3600 * 1000
      });
    }
    if (agy.email) {
      const existingAcc = readJsonSafe(GEMINI_ACCOUNTS_PATH);
      if (!existingAcc || existingAcc.active !== agy.email) {
        writeJsonPrivate(GEMINI_ACCOUNTS_PATH, { active: agy.email, old: [] });
      }
    }
    ensureGeminiOAuthSettings();
    return agy;
  }

  if (gem && gem.access_token) {
    const acc = readJsonSafe(GEMINI_ACCOUNTS_PATH);
    return persistUnifiedCredentials(gem, acc && acc.active ? { email: acc.active } : null);
  }
  return null;
}

async function refreshTokenIfNeeded(creds, force = false) {
  if (!creds || !creds.refresh_token) return creds;
  const nowSec = Math.floor(Date.now() / 1000);
  if (!force && creds.expires_at_epoch && nowSec + 120 < creds.expires_at_epoch) {
    return creds;
  }
  const meta = discoverGeminiBundleMetadata();
  if (!meta.clientId || !meta.clientSecret) return creds;

  try {
    const body = new URLSearchParams({
      client_id: meta.clientId,
      client_secret: meta.clientSecret,
      refresh_token: creds.refresh_token,
      grant_type: 'refresh_token'
    });
    const resp = await fetch('https://oauth2.googleapis.com/token', {
      method: 'POST',
      headers: { 'Content-Type': 'application/x-www-form-urlencoded', Accept: 'application/json' },
      body: body.toString()
    });
    if (!resp.ok) return creds;
    const refreshed = await resp.json();
    if (!refreshed.access_token) return creds;
    const tierInfo = await fetchCodeAssistTier(refreshed.access_token);
    return persistUnifiedCredentials(
      {
        ...refreshed,
        refresh_token: refreshed.refresh_token || creds.refresh_token,
        id_token: refreshed.id_token || creds.id_token
      },
      { email: creds.email, name: creds.display_name, sub: creds.subject },
      tierInfo
    );
  } catch (_) {
    return creds;
  }
}

function htmlPage(title, bodyHtml, autoReturn) {
  const metaRefresh = autoReturn
    ? '<meta http-equiv="refresh" content="0;url=codedroid://auth/done">'
    : '';
  return `<!doctype html><html><head><meta charset="utf-8">${metaRefresh}
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>${title}</title>
<style>
body{font-family:system-ui,sans-serif;background:#1e1e1e;color:#e5e5e5;display:flex;align-items:center;justify-content:center;min-height:100vh;margin:0;padding:24px}
.card{max-width:420px;background:#252526;border:1px solid #3c3c3c;border-radius:12px;padding:24px;text-align:center}
a.btn{display:inline-block;margin-top:16px;padding:10px 20px;background:#0e639c;color:#fff;text-decoration:none;border-radius:8px;font-weight:600}
</style></head><body><div class="card">${bodyHtml}</div></body></html>`;
}

async function runAuthLogin() {
  const meta = discoverGeminiBundleMetadata();
  if (!meta.clientId || !meta.clientSecret) {
    console.error('Unable to resolve Google OAuth client configuration from bundled @google/gemini-cli.');
    process.exit(1);
  }

  const codeVerifier = crypto.randomBytes(48).toString('base64url');
  const codeChallenge = crypto.createHash('sha256').update(codeVerifier).digest('base64url');
  const state = crypto.randomBytes(32).toString('hex');

  let resolveDone;
  let rejectDone;
  const donePromise = new Promise((resolve, reject) => {
    resolveDone = resolve;
    rejectDone = reject;
  });

  const server = http.createServer(async (req, res) => {
    try {
      const reqUrl = new URL(req.url || '/', 'http://127.0.0.1');
      if (reqUrl.pathname !== '/oauth2callback') {
        res.writeHead(404, { 'Content-Type': 'text/plain; charset=utf-8' });
        res.end('Not found');
        return;
      }

      const errCode = reqUrl.searchParams.get('error');
      if (errCode) {
        const desc = reqUrl.searchParams.get('error_description') || 'Login dibatalkan.';
        res.writeHead(400, { 'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store' });
        res.end(htmlPage('Login Dibatalkan', `<h2>Login Gagal</h2><p>${errCode}: ${desc}</p><a class="btn" href="codedroid://auth/done">Kembali ke SukiCode</a>`, false));
        rejectDone(new Error(`Google OAuth error: ${errCode}`));
        return;
      }

      if (reqUrl.searchParams.get('state') !== state) {
        res.writeHead(400, { 'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store' });
        res.end(htmlPage('State Tidak Valid', '<h2>State OAuth tidak cocok</h2><p>Silakan ulangi login dari SukiCode.</p>', false));
        rejectDone(new Error('OAuth state mismatch'));
        return;
      }

      const code = reqUrl.searchParams.get('code');
      if (!code) {
        res.writeHead(400, { 'Content-Type': 'text/plain; charset=utf-8' });
        res.end('Missing authorization code');
        rejectDone(new Error('Missing authorization code'));
        return;
      }

      const addr = server.address();
      const redirectUri = `http://127.0.0.1:${addr.port}/oauth2callback`;
      const tokenBody = new URLSearchParams({
        code,
        client_id: meta.clientId,
        client_secret: meta.clientSecret,
        redirect_uri: redirectUri,
        grant_type: 'authorization_code',
        code_verifier: codeVerifier
      });

      const tokenResp = await fetch('https://oauth2.googleapis.com/token', {
        method: 'POST',
        headers: { 'Content-Type': 'application/x-www-form-urlencoded', Accept: 'application/json' },
        body: tokenBody.toString()
      });
      const tokenJson = await tokenResp.json().catch(() => ({}));
      if (!tokenResp.ok || !tokenJson.access_token) {
        const detail = tokenJson.error_description || tokenJson.error || `HTTP ${tokenResp.status}`;
        res.writeHead(502, { 'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store' });
        res.end(htmlPage('Login Gagal', `<h2>Gagal menukar token</h2><p>${detail}</p><a class="btn" href="codedroid://auth/done">Kembali ke SukiCode</a>`, false));
        rejectDone(new Error(`Token exchange failed: ${detail}`));
        return;
      }

      let profile = null;
      try {
        const uiResp = await fetch('https://www.googleapis.com/oauth2/v2/userinfo', {
          headers: { Authorization: `Bearer ${tokenJson.access_token}`, Accept: 'application/json' }
        });
        if (uiResp.ok) profile = await uiResp.json();
      } catch (_) {}

      const tierInfo = await fetchCodeAssistTier(tokenJson.access_token);
      const saved = persistUnifiedCredentials(tokenJson, profile, tierInfo);
      const label = saved.email || saved.display_name || 'Akun Google';
      res.writeHead(200, {
        'Content-Type': 'text/html; charset=utf-8',
        'Cache-Control': 'no-store',
        'Referrer-Policy': 'no-referrer'
      });
      res.end(
        htmlPage(
          'Login SukiCode Berhasil',
          `<h2>Login Berhasil</h2><p>Masuk sebagai <strong>${label}</strong>. Mengembalikan ke SukiCode…</p><a class="btn" href="codedroid://auth/done">Kembali ke SukiCode</a>`,
          true
        )
      );
      resolveDone(saved);
    } catch (err) {
      try {
        res.writeHead(500, { 'Content-Type': 'text/plain; charset=utf-8' });
        res.end('Internal auth callback error');
      } catch (_) {}
      rejectDone(err);
    }
  });

  await new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', resolve);
  });

  const port = server.address().port;
  const redirectUri = `http://127.0.0.1:${port}/oauth2callback`;
  const authUrl = new URL('https://accounts.google.com/o/oauth2/v2/auth');
  authUrl.searchParams.set('client_id', meta.clientId);
  authUrl.searchParams.set('redirect_uri', redirectUri);
  authUrl.searchParams.set('response_type', 'code');
  authUrl.searchParams.set('scope', meta.scopes.join(' '));
  authUrl.searchParams.set('access_type', 'offline');
  authUrl.searchParams.set('prompt', 'consent');
  authUrl.searchParams.set('state', state);
  authUrl.searchParams.set('code_challenge', codeChallenge);
  authUrl.searchParams.set('code_challenge_method', 'S256');

  process.stdout.write(`${authUrl.toString()}\n`);

  const timeout = setTimeout(() => {
    rejectDone(new Error('OAuth login timed out after 5 minutes'));
  }, 5 * 60 * 1000);

  try {
    await donePromise;
    // Give Custom Tabs a brief moment to consume the redirect response before closing socket.
    await new Promise((r) => setTimeout(r, 800));
    clearTimeout(timeout);
    server.close();
    process.exit(0);
  } catch (err) {
    clearTimeout(timeout);
    server.close();
    console.error(err.message || String(err));
    process.exit(1);
  }
}

async function runAuthStatus(asJson) {
  let creds = syncAgyCredentialsToGemini();
  const nowSec = Math.floor(Date.now() / 1000);
  const authenticated = Boolean(
    creds && creds.access_token && (!creds.expires_at_epoch || creds.expires_at_epoch > nowSec || creds.refresh_token)
  );
  const activeBridge = await discoverHostBridge();
  let bridgeTier = null;
  let bridgeSummary = '';
  let hostSynced = false;
  if (activeBridge) {
    const bridgeStatus = await fetchBridgeJson(activeBridge, '/v1/status', 2500);
    if (bridgeStatus && bridgeStatus.bridge_connected) {
      hostSynced = Boolean(bridgeStatus.agy_installed && bridgeStatus.authenticated);
      if (bridgeStatus.authenticated) {
        bridgeTier = normalizePaidTierText(bridgeStatus.subscription_tier);
        if (bridgeStatus.quota_status && bridgeStatus.quota_status.summary) {
          bridgeSummary = String(bridgeStatus.quota_status.summary);
        }
      }
    }
  }

  if (authenticated && creds.access_token) {
    creds = await refreshTokenIfNeeded(creds, false);
    const tierInfo = await fetchCodeAssistTier(creds.access_token);
    const resolvedTier = bridgeTier || tierInfo.tier || null;
    const resolvedSummary = bridgeSummary || tierInfo.quotaSummary || (hostSynced ? 'Antigravity host synced' : '');
    if (
      creds.subscription_tier !== resolvedTier ||
      (resolvedSummary && creds.quota_status?.summary !== resolvedSummary)
    ) {
      creds = persistUnifiedCredentials(
        {
          access_token: creds.access_token,
          refresh_token: creds.refresh_token,
          scope: creds.scope,
          token_type: creds.token_type,
          id_token: creds.id_token,
          expiry_date: Number(creds.expires_at_epoch || 0) * 1000
        },
        { email: creds.email, name: creds.display_name, sub: creds.subject },
        { tier: resolvedTier, quotaSummary: resolvedSummary }
      );
    }
  }
  const cleanTier = normalizePaidTierText(bridgeTier || (creds && creds.subscription_tier));
  const payload = {
    authenticated,
    email: (creds && creds.email) || null,
    display_name: (creds && creds.display_name) || null,
    subscription_tier: authenticated ? cleanTier : null,
    host_agy_synced: hostSynced,
    quota_status: authenticated
      ? {
          status: 'active',
          summary: bridgeSummary || (creds && creds.quota_status && creds.quota_status.summary) || ''
        }
      : { status: 'unauthenticated', summary: 'Sign in with Google' }
  };
  if (asJson) {
    process.stdout.write(JSON.stringify(payload) + '\n');
  } else {
    const tierSuffix = payload.subscription_tier ? ` [${payload.subscription_tier}]` : '';
    process.stdout.write(
      authenticated
        ? `Signed in as ${payload.email || 'Google Account'}${tierSuffix}\n`
        : 'Not signed in. Run `agy auth login` or sign in from the Agent Prompt Board.\n'
    );
  }
}

function runAuthLogout() {
  for (const p of [AGY_CREDS_PATH, GEMINI_CREDS_PATH, GEMINI_ACCOUNTS_PATH]) {
    try {
      if (fs.existsSync(p)) fs.unlinkSync(p);
    } catch (_) {}
  }
  process.stdout.write('Signed out.\n');
}

async function runModelsList(asJson) {
  const meta = discoverGeminiBundleMetadata();
  const proId = meta.previewProModel || 'gemini-3.1-pro-preview';
  const activeBridge = await discoverHostBridge();

  const localGeminiModels = [
    {
      id: proId,
      label: 'Gemini 3.1 Pro',
      provider: 'google',
      description: 'Deep reasoning & multi-file coding · Google Account'
    },
    {
      id: 'gemini-3.8-flash',
      label: 'Gemini 3.8 Flash',
      provider: 'google',
      description: 'Latest high-speed Flash coding model · Google Account'
    },
    {
      id: 'gemini-3.5-flash',
      label: 'Gemini 3.5 Flash',
      provider: 'google',
      description: 'Balanced speed & coding quality · Google Account'
    },
    {
      id: 'gemini-3-flash',
      label: 'Gemini 3 Flash',
      provider: 'google',
      description: 'Low-latency edits & iteration · Google Account'
    },
    {
      id: 'gemini-2.5-pro',
      label: 'Gemini 2.5 Pro',
      provider: 'google',
      description: 'Stable Pro reasoning · Google Account'
    },
    {
      id: 'auto',
      label: 'Auto',
      provider: 'google',
      description: 'Automatic model routing · Google Account'
    }
  ];

  const defaultAgyModels = [
    {
      id: 'gemini-4-neon',
      label: 'Gemini 4 Neon',
      provider: 'antigravity',
      description: 'Frontier deep reasoning & coding'
    },
    {
      id: 'gemini-4-carbon',
      label: 'Gemini 4 Carbon',
      provider: 'antigravity',
      description: 'Fast high-capability reasoning & edits'
    },
    {
      id: 'gemini-4-hydrogen',
      label: 'Gemini 4 Hydrogen',
      provider: 'antigravity',
      description: 'Fast everyday coding model'
    },
    {
      id: 'gemini-pro-orchestrator',
      label: 'Orchestrator',
      provider: 'antigravity',
      description: 'Planner + Executor multi-step orchestration'
    },
    {
      id: 'claude-opus-5-5',
      label: 'Claude Opus 5.5 (thinking)',
      provider: 'anthropic',
      description: 'Deep architecture & complex debugging'
    },
    {
      id: 'claude-sonnet-5-5',
      label: 'Claude Sonnet 5.5 (thinking)',
      provider: 'anthropic',
      description: 'Balanced frontier software engineering'
    }
  ];

  let models = [...defaultAgyModels, ...localGeminiModels];
  if (activeBridge) {
    const live = await fetchBridgeJson(activeBridge, '/v1/models', 3000);
    if (live && Array.isArray(live.models) && live.models.length > 0) {
      const merged = [];
      const seen = new Set();
      for (const item of live.models) {
        if (!item || !item.id || seen.has(item.id)) continue;
        seen.add(item.id);
        merged.push({
          id: String(item.id),
          label: String(item.label || item.id),
          provider: item.provider || 'antigravity',
          description: item.description || 'Antigravity synced'
        });
      }
      for (const local of localGeminiModels) {
        if (!seen.has(local.id)) {
          seen.add(local.id);
          merged.push(local);
        }
      }
      models = merged;
    }
  }

  if (asJson) {
    process.stdout.write(JSON.stringify({ models }) + '\n');
  } else {
    for (const m of models) {
      process.stdout.write(`${m.id}\t${m.label}\n`);
    }
  }
}

function parsePromptInvocation(argv) {
  let model = null;
  let effort = null;
  let mode = null;
  let prompt = null;
  const files = [];
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === '--model' || arg === '-m') {
      model = argv[++i] || null;
    } else if (arg === '--effort') {
      effort = argv[++i] || null;
    } else if (arg === '--mode') {
      mode = argv[++i] || null;
    } else if (arg === '--prompt' || arg === '-p') {
      prompt = argv[++i] ?? '';
    } else if (arg === '--files') {
      while (i + 1 < argv.length && !argv[i + 1].startsWith('--')) {
        files.push(argv[++i]);
      }
    }
  }
  return { model, effort, mode, prompt, files };
}

function buildSanitizedEnv() {
  const env = { ...process.env };
  for (const key of STRIPPED_API_KEYS) {
    delete env[key];
  }
  env.GEMINI_FORCE_FILE_STORAGE = 'true';
  env.NO_BROWSER = 'true';
  return env;
}

function translateGeminiStreamLine(line) {
  const trimmed = line.trim();
  if (!trimmed) return null;
  if (!trimmed.startsWith('{')) return line;
  let obj;
  try {
    obj = JSON.parse(trimmed);
  } catch (_) {
    return line;
  }
  const type = String(obj.type || '').toLowerCase();
  if (type === 'init') {
    return null;
  }
  if (type === 'message') {
    if (obj.role && obj.role !== 'assistant') return null;
    const text = typeof obj.content === 'string' ? obj.content : '';
    if (!text) return null;
    return JSON.stringify({ type: 'delta', text }) + '\n';
  }
  if (type === 'tool_use') {
    return (
      JSON.stringify({
        type: 'tool_call',
        id: obj.tool_id || obj.id || null,
        name: obj.tool_name || obj.name || 'tool',
        input: obj.parameters ?? obj.input ?? null
      }) + '\n'
    );
  }
  if (type === 'tool_result') {
    return (
      JSON.stringify({
        type: 'tool_result',
        id: obj.tool_id || obj.id || null,
        name: obj.tool_name || obj.name || null,
        is_error: obj.status === 'error' || Boolean(obj.is_error),
        output: obj.output ?? obj.error ?? null
      }) + '\n'
    );
  }
  if (type === 'result') {
    if (obj.stats) {
      return JSON.stringify({ type: 'usage', usage: obj.stats }) + '\n';
    }
    return null;
  }
  if (type === 'error') {
    return JSON.stringify({ type: 'error', message: obj.message || obj.error || trimmed }) + '\n';
  }
  return line;
}

function collectBridgeAttachments(cwd, rawFiles) {
  const out = [];
  for (const raw of rawFiles) {
    if (out.length >= MAX_BRIDGE_ATTACHMENTS) break;
    const abs = path.resolve(cwd, raw);
    let stat;
    try {
      stat = fs.statSync(abs);
    } catch (_) {
      continue;
    }
    if (stat.isDirectory()) {
      let entries = [];
      try {
        entries = fs.readdirSync(abs, { withFileTypes: true }).slice(0, 64);
      } catch (_) {}
      const listing = entries
        .map((e) => `${e.isDirectory() ? '[DIR] ' : '[FILE] '}${e.name}`)
        .join('\n');
      out.push({
        name: `${path.basename(abs) || 'dir'}-listing.txt`,
        content_base64: Buffer.from(`Directory: ${abs}\n\n${listing}\n`, 'utf8').toString('base64')
      });
      continue;
    }
    if (!stat.isFile() || stat.size > MAX_BRIDGE_ATTACHMENT_BYTES) continue;
    try {
      const buf = fs.readFileSync(abs);
      out.push({
        name: path.basename(abs),
        content_base64: buf.toString('base64')
      });
    } catch (_) {}
  }
  return out;
}

async function runViaCompanionBridge(bridgeCfg, parsed, effectiveModel) {
  const cwd = process.cwd();
  const files = collectBridgeAttachments(cwd, parsed.files);
  const controller = new AbortController();
  const abortRun = () => {
    try {
      controller.abort();
    } catch (_) {}
  };
  process.on('SIGTERM', abortRun);
  process.on('SIGINT', abortRun);

  const headers = {
    'Content-Type': 'application/json',
    Accept: 'application/x-ndjson, application/json'
  };
  if (bridgeCfg.token) {
    headers.Authorization = `Bearer ${bridgeCfg.token}`;
  }

  let resp;
  try {
    resp = await fetch(`${bridgeCfg.url}/v1/run`, {
      method: 'POST',
      headers,
      body: JSON.stringify({
        prompt: parsed.prompt,
        model: effectiveModel || 'auto',
        effort: parsed.effort || undefined,
        mode: parsed.mode || undefined,
        files
      }),
      signal: controller.signal
    });
  } catch (err) {
    const msg =
      err && err.name === 'AbortError'
        ? 'Run dibatalkan.'
        : `Gagal terhubung ke Host Companion Bridge (${bridgeCfg.url}): ${err.message || err}`;
    process.stdout.write(JSON.stringify({ type: 'error', message: msg }) + '\n');
    process.exit(err && err.name === 'AbortError' ? 130 : 2);
  }

  if (!resp.ok) {
    let detail = `HTTP ${resp.status}`;
    try {
      const body = await resp.json();
      if (body && body.message) detail = body.message;
    } catch (_) {}
    process.stdout.write(
      JSON.stringify({
        type: 'error',
        message: `Host Companion Bridge error (${resp.status}): ${detail}`
      }) + '\n'
    );
    process.exit(2);
  }

  if (!resp.body) {
    const text = await resp.text();
    if (text) process.stdout.write(text.endsWith('\n') ? text : text + '\n');
    process.exit(0);
  }

  const reader = resp.body.getReader();
  const decoder = new TextDecoder();
  let hadErrorEvent = false;
  let carry = '';
  try {
    while (true) {
      const { value, done } = await reader.read();
      if (done) break;
      const chunk = decoder.decode(value, { stream: true });
      carry += chunk;
      const lines = carry.split('\n');
      carry = lines.pop() || '';
      for (const line of lines) {
        const trimmed = line.trim();
        if (!trimmed) continue;
        try {
          const obj = JSON.parse(trimmed);
          if (obj && obj.type === 'error') hadErrorEvent = true;
        } catch (_) {}
        process.stdout.write(line + '\n');
      }
    }
    const tail = (carry + decoder.decode()).trim();
    if (tail) {
      try {
        const obj = JSON.parse(tail);
        if (obj && obj.type === 'error') hadErrorEvent = true;
      } catch (_) {}
      process.stdout.write(tail + '\n');
    }
  } catch (err) {
    if (err && err.name === 'AbortError') {
      process.exit(130);
    }
    process.stdout.write(
      JSON.stringify({ type: 'error', message: `Stream Host Bridge terputus: ${err.message || err}` }) + '\n'
    );
    process.exit(1);
  }
  process.exit(hadErrorEvent ? 1 : 0);
}

async function runPromptMode(parsed) {
  let creds = syncAgyCredentialsToGemini();
  if (!creds || !creds.access_token) {
    console.error('Subscription login required. Sign in via the Agent Prompt Board first.');
    process.exit(77);
  }
  creds = await refreshTokenIfNeeded(creds);

  let effectiveModel = normalizeModelId(parsed.model);
  const activeBridge = await discoverHostBridge();
  const isAgyModel = Boolean(effectiveModel && ANTIGRAVITY_EXCLUSIVE_MODELS.has(effectiveModel));

  if (activeBridge && (activeBridge.route_all || isAgyModel)) {
    return await runViaCompanionBridge(activeBridge, parsed, effectiveModel);
  }

  if (isAgyModel) {
    const label = ANTIGRAVITY_EXCLUSIVE_MODELS.get(effectiveModel);
    process.stdout.write(
      JSON.stringify({
        type: 'error',
        message: `Model "${label}" butuh layanan sinkron agy aktif di PC (jalankan .\\scripts\\start-companion-bridge.ps1 -InstallAgy — langsung auto-sync tanpa token), atau pilih Gemini 3.1 Pro / Gemini 3.8 Flash untuk jalan langsung di Android.`
      }) + '\n'
    );
    process.exit(2);
  }

  const cwd = process.cwd();
  const includeDirs = new Set();
  const contextLines = [];
  for (const filePath of parsed.files) {
    const abs = path.resolve(cwd, filePath);
    const parent = fs.existsSync(abs) && fs.statSync(abs).isDirectory() ? abs : path.dirname(abs);
    if (!parent.startsWith(cwd)) {
      includeDirs.add(parent);
    }
    const rel = path.relative(cwd, abs);
    const refPath = !rel.startsWith('..') && !path.isAbsolute(rel) ? rel : abs;
    contextLines.push(`@${refPath}`);
  }

  const modePrefix =
    parsed.mode === 'planning'
      ? '[Planning Mode: Outline a concise step-by-step plan before executing edits.]\n\n'
      : '';
  const fullPrompt =
    contextLines.length > 0
      ? `${modePrefix}Attached context files/folders:\n${contextLines.join('\n')}\n\nUser request:\n${parsed.prompt}`
      : `${modePrefix}${parsed.prompt}`;

  const args = ['--max-old-space-size=512', GEMINI_ENTRY, '-p', fullPrompt, '--output-format', 'stream-json', '--approval-mode', 'auto_edit', '--skip-trust'];

  if (effectiveModel === 'gemini-3.1-pro') {
    const meta = discoverGeminiBundleMetadata();
    effectiveModel = meta.previewProModel || 'gemini-2.5-pro';
  }
  if (effectiveModel && effectiveModel !== 'auto') {
    args.push('-m', effectiveModel);
  }
  for (const dir of [...includeDirs].slice(0, 16)) {
    args.push('--include-directories', dir);
  }

  const child = spawn(process.execPath, args, {
    cwd,
    env: buildSanitizedEnv(),
    stdio: ['ignore', 'pipe', 'pipe']
  });

  const forwardSignals = () => {
    try {
      child.kill('SIGTERM');
    } catch (_) {}
  };
  process.on('SIGTERM', forwardSignals);
  process.on('SIGINT', forwardSignals);

  let carry = '';
  child.stdout.setEncoding('utf8');
  child.stdout.on('data', (chunk) => {
    carry += chunk;
    const lines = carry.split('\n');
    carry = lines.pop() || '';
    for (const l of lines) {
      const mapped = translateGeminiStreamLine(l + '\n');
      if (mapped) process.stdout.write(mapped);
    }
  });
  child.stdout.on('end', () => {
    if (carry) {
      const mapped = translateGeminiStreamLine(carry);
      if (mapped) process.stdout.write(mapped);
    }
  });
  child.stderr.pipe(process.stderr);

  child.on('exit', (code) => {
    process.exit(code == null ? 1 : code);
  });
}

async function main() {
  const argv = process.argv.slice(2);
  const cmd = argv[0];

  if (cmd === 'auth') {
    const sub = argv[1];
    if (sub === 'login') return runAuthLogin();
    if (sub === 'status') return await runAuthStatus(argv.includes('--json'));
    if (sub === 'refresh') {
      const creds = syncAgyCredentialsToGemini();
      if (!creds || !creds.refresh_token) {
        console.error('No refresh token available');
        process.exit(1);
      }
      await refreshTokenIfNeeded(creds, true);
      return await runAuthStatus(argv.includes('--json'));
    }
    if (sub === 'logout') return runAuthLogout();
  }
  if (cmd === 'login') return runAuthLogin();
  if (cmd === 'logout') return runAuthLogout();
  if (cmd === 'models' && (argv[1] === 'list' || !argv[1])) {
    return await runModelsList(argv.includes('--json'));
  }

  if (argv.includes('--prompt') || argv.includes('-p')) {
    const parsed = parsePromptInvocation(argv);
    if (parsed.prompt != null) {
      return runPromptMode(parsed);
    }
  }

  // Interactive passthrough inside integrated PTY terminal
  syncAgyCredentialsToGemini();
  const child = spawn(process.execPath, ['--max-old-space-size=512', GEMINI_ENTRY, ...argv], {
    cwd: process.cwd(),
    env: buildSanitizedEnv(),
    stdio: 'inherit'
  });
  child.on('exit', (code) => process.exit(code == null ? 1 : code));
}

main().catch((err) => {
  console.error(err && err.stack ? err.stack : String(err));
  process.exit(1);
});
