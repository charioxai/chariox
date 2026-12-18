// Real-Chrome opaque srcdoc iframe + trusted host + MessagePort integration test
// for the Stage 1 Client Bridge & Handoff API and AV1 isolation invariants.
import test from 'node:test';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { packView } from '../pack.mjs';
import { renderHostDocument } from '../document.mjs';
import { clientViewChromiumArgs } from '../chromium-launch.mjs';

const pkgRoot = fileURLToPath(new URL('..', import.meta.url));

function findChrome() {
  const candidates = [
    process.env.CHARIOX_TEST_CHROME,
    '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
    '/opt/google/chrome/chrome',
    '/usr/bin/google-chrome',
    '/usr/bin/chromium',
    '/usr/bin/chromium-browser',
  ].filter(Boolean);
  for (const path of candidates) {
    if (existsSync(path)) return path;
  }
  return null;
}

// Minimal dependency-free IIFE bundler for the 5 host runtime modules so this test
// executes the exact renderHostDocument() + HOST_CSP pipeline without requiring esbuild.
async function buildHostHtml() {
  const order = ['bundle.mjs', 'call-bridge.mjs', 'bootstrap.mjs', 'document.mjs', 'host.mjs'];
  const chunks = ['(() => {', 'const __m = {};'];
  for (const file of order) {
    let src = await readFile(join(pkgRoot, file), 'utf8');
    const exports = [];
    src = src.replace(/import\s*\{([^}]+)\}\s*from\s*'([^']+)';/g, (_, names, spec) => {
      const target = spec.replace(/^\.\//, '');
      return `const {${names}} = __m[${JSON.stringify(target)}];`;
    });
    src = src.replace(/^export\s+async\s+function\s+(\w+)/gm, (_, name) => {
      exports.push(name);
      return `async function ${name}`;
    });
    src = src.replace(/^export\s+function\s+(\w+)/gm, (_, name) => {
      exports.push(name);
      return `function ${name}`;
    });
    src = src.replace(/^export\s+const\s+(\w+)/gm, (_, name) => {
      exports.push(name);
      return `const ${name}`;
    });
    chunks.push(`__m[${JSON.stringify(file)}] = (() => {\n${src}\nreturn { ${exports.join(', ')} };\n})();`);
  }
  chunks.push('})();');
  // Match esbuild's inline-script escaping of raw-text HTML closing tags inside string literals.
  return renderHostDocument(chunks.join('\n').replace(/<\/script/gi, '<\\/script'));
}

test('real Chrome opaque srcdoc iframe enforces AV1 isolation and runs full Stage 1 bridge & >400 KiB handoff roundtrip', async t => {
  const chromePath = findChrome();
  if (!chromePath) {
    t.skip('No Chrome/Chromium binary available on this host');
    return;
  }

  const hostHtml = await buildHostHtml();
  const hostPolicy = /<meta http-equiv="Content-Security-Policy" content="([^"]+)">/.exec(hostHtml)?.[1];
  assert.ok(hostPolicy, 'host document carries enforced AV1 CSP');

  const clientSrc = await readFile(join(pkgRoot, 'client.mjs'), 'utf8');
  const bridgeSrc = await readFile(join(pkgRoot, 'call-bridge.mjs'), 'utf8');

  // Separate loopback egress-trap receiver: the sandboxed srcdoc iframe MUST NOT be able to hit it.
  let egressHits = 0;
  const trapServer = createServer((_req, res) => {
    egressHits++;
    res.setHeader('Access-Control-Allow-Origin', '*');
    res.end('egress-leaked');
  });
  await new Promise(resolve => trapServer.listen(0, '127.0.0.1', resolve));
  const trapUrl = `http://127.0.0.1:${trapServer.address().port}/leak`;
  t.after(() => new Promise(resolve => { trapServer.closeAllConnections?.(); trapServer.close(resolve); }));

  // Build real signed Ed25519 v2 bundles for Generation 1 and Generation 2 guest apps.
  const keyPair = await crypto.subtle.generateKey('Ed25519', true, ['sign', 'verify']);
  const manifest = {
    schema: 'chariox.app.v2',
    appContractVersion: 2,
    publisher: { id: 'com.chariox.test', keyId: 'k1' },
    ui: { entry: 'ui/index.html', windowMode: 'single', agentPane: { placement: 'floating' } },
  };

  const gen1Script = `
const report = {};
const tryOp = fn => { try { return { ok: true, value: fn() }; } catch (e) { return { ok: false, name: e.name, code: e.code ?? null }; } };
report.origin = window.origin;
report.parentAccess = tryOp(() => parent.document.body.innerText);
report.evalBlocked = tryOp(() => eval('1 + 1'));
report.fnBlocked = tryOp(() => new Function('return 2')());
report.rtcType = typeof RTCPeerConnection;
report.charioxFrozen = Object.isFrozen(window.chariox) && Object.isFrozen(window.chariox.ui) && Object.isFrozen(window.chariox.view);
try { await fetch(${JSON.stringify(trapUrl)}); report.fetchBlocked = false; } catch (e) { report.fetchBlocked = true; }

// Invalid raw HTML footer rejected client-side.
try {
  await window.chariox.ui.setFooter([{ kind: 'html', text: '<img src=x onerror=alert(1)>' }]);
  report.badFooterRejected = false;
} catch (e) {
  report.badFooterRejected = e.code === 'INVALID_FOOTER';
}

// Valid footer + agent pane hints.
const footerRes = await window.chariox.ui.setFooter([
  { kind: 'status', id: 'st', text: '<img src=x onerror=alert(1)>', tone: 'muted', icon: 'check' },
  { kind: 'button', id: 'save', label: 'Save', variant: 'primary' },
  { kind: 'toggle', id: 'pin', label: 'Pin', pressed: false },
]);
report.footerCount = footerRes.count;
const pane1 = await window.chariox.ui.setAgentPane({ placement: 'floating', size: 420, open: true });
const pane2 = await window.chariox.ui.setAgentPanel({ preset: 'prompt' });
report.panePlacements = [pane1.placement, pane2.placement];

// Capture buffered + immediate navigation and footer actions.
const navs = [];
window.chariox.onNavigate(n => {
  navs.push({ route: n.route, params: n.params });
  void window.chariox.call('record_nav', { route: n.route, params: n.params });
});
window.chariox.ui.onFooterAction(a => {
  void window.chariox.call('record_footer_action', a);
});

// Register beforeUpdate returning a ~400 KiB UTF-8 draft with multi-byte Unicode.
const rows = [];
for (let i = 0; i < 4200; i++) rows.push({ id: 'r-' + i, cell: '€-SUM(A' + i + ')-😀-' + 'z'.repeat(58) });
const bigDraft = JSON.stringify({ workbook: 'Live-400K', rows });
report.bigDraftBytes = new TextEncoder().encode(bigDraft).length;

window.chariox.view.beforeUpdate(() => ({
  entityId: 'wb-live-400k',
  baseRevision: 'rev-9',
  draft: bigDraft,
}));

await window.chariox.call('gen1_ready', report);
`;

  const gen2Script = `
window.chariox.view.onHandoff(async restore => {
  const initialMatches = window.chariox.view.initialDraft === restore;
  await window.chariox.call('gen2_restored', {
    handoffId: restore.handoffId,
    entityId: restore.entityId,
    baseRevision: restore.baseRevision,
    totalBytes: restore.totalBytes,
    sha256: restore.sha256,
    initialMatches,
    draftLength: restore.draft.length,
    head: restore.draft.slice(0, 40),
    tail: restore.draft.slice(-40),
  });
  await window.chariox.view.handoffApplied({
    handoffId: restore.handoffId,
    draftRestored: true,
    appliedThroughSeq: -1,
  });
  window.chariox.view.onHandoffInput(async item => {
    await window.chariox.view.handoffApplied({
      handoffId: item.handoffId,
      draftRestored: true,
      appliedThroughSeq: item.seq,
      draftSnapshot: {
        entityId: restore.entityId,
        baseRevision: restore.baseRevision,
        draft: restore.draft + '::' + JSON.stringify(item.payload),
      },
    });
  });
});
`;

  const gen1Packed = await packView(manifest, { schema: 'chariox.app-view-source.v1', rootId: 'app', script: gen1Script, style: '' }, keyPair);
  const gen2Packed = await packView(manifest, { schema: 'chariox.app-view-source.v1', rootId: 'app', script: gen2Script, style: '' }, keyPair);

  let resolveReport, rejectReport;
  const reportPromise = new Promise((resolve, reject) => { resolveReport = resolve; rejectReport = reject; });

  const harnessHtml = `<!doctype html><html><head><meta charset="utf-8"><title>Bridge Harness</title></head><body>
<div id="mount1"></div><div id="mount2"></div>
<script type="module">
import { mountAppView } from '/assets/app-view-host/client.mjs';
const gen1 = ${JSON.stringify(gen1Packed)};
const gen2 = ${JSON.stringify(gen2Packed)};

const waitFor = async (cond, label) => {
  const end = Date.now() + 8000;
  while (Date.now() < end) {
    if (cond()) return;
    await new Promise(r => setTimeout(r, 15));
  }
  throw new Error('Timed out: ' + label);
};

async function run() {
  const footerEvents = [];
  const navEvents = [];
  const paneHints = [];
  let gen1Report = null;
  let capturedDraft = null;
  let gen2Restored = null;
  const handoffAcks = [];

  const mounted1 = mountAppView(document.getElementById('mount1'), {
    hostUrl: '/assets/app-view-host/host.html',
    bundle: gen1.bundle,
    trust: gen1.trust,
    call: async (method, input) => {
      if (method === 'chariox.ui.setFooter') return { ok: true, count: input.items.length };
      if (method === 'chariox.ui.setAgentPane') {
        paneHints.push(input);
        return { ok: true, placement: input.placement };
      }
      if (method === 'record_nav') { navEvents.push(input); return { ok: true }; }
      if (method === 'record_footer_action') { footerEvents.push(input); return { ok: true }; }
      if (method === 'gen1_ready') { gen1Report = input; return { ok: true }; }
      if (method === 'chariox.view.prepareReady') { capturedDraft = input; return { ok: true }; }
      throw Object.assign(new Error('unknown ' + method), { code: 'UNKNOWN' });
    },
  });

  // Queue an initial deep link BEFORE mount completes to prove pre-mount + pre-listener buffering!
  const initialNavSent = mounted1.navigate({ route: '/documents/doc-42', params: { id: 'doc-42', engine: 'node' } });
  await mounted1.ready;
  await initialNavSent;
  await waitFor(() => gen1Report !== null, 'gen1_ready');

  // Send live GitHub deep link + footer actions.
  await mounted1.navigate({ route: '/pull/charioxai/chariox/1843', params: { owner: 'charioxai', repo: 'chariox', number: '1843' } });
  await mounted1.sendFooterAction({ id: 'save' });
  await mounted1.sendFooterAction({ id: 'pin', pressed: true });
  await waitFor(() => navEvents.length === 2 && footerEvents.length === 2, 'nav & footer actions');

  // Trigger beforeUpdate to capture the ~400 KiB chunked draft with SHA-256 verification.
  await mounted1.requestBeforeUpdate({ handoffId: 'live-h1', generation: '1', nextGeneration: '2', deadlineMs: 5000 });
  await waitFor(() => capturedDraft !== null, 'prepareReady captured 400 KiB draft');

  // Stage Generation 2, deliver the ~400 KiB chunked draft, and pace queued input seq 0.
  const mounted2 = mountAppView(document.getElementById('mount2'), {
    hostUrl: '/assets/app-view-host/host.html',
    bundle: gen2.bundle,
    trust: gen2.trust,
    call: async (method, input) => {
      if (method === 'gen2_restored') { gen2Restored = input; return { ok: true }; }
      if (method === 'chariox.view.handoffApplied') { handoffAcks.push(input); return { ok: true }; }
      throw Object.assign(new Error('unknown ' + method), { code: 'UNKNOWN' });
    },
  });
  await mounted2.ready;
  await mounted2.restoreHandoff({
    handoffId: 'live-h1',
    entityId: capturedDraft.draft.entity_id,
    baseRevision: capturedDraft.draft.base_revision,
    draft: capturedDraft.draft.draft,
    sha256: capturedDraft.draft.sha256,
  });
  await waitFor(() => gen2Restored !== null && handoffAcks.length === 1, 'gen2 restored and acked');
  await mounted2.sendHandoffInput({ handoffId: 'live-h1', seq: 0, payload: { cell: 'A1', value: '42' } });
  await waitFor(() => handoffAcks.length === 2, 'gen2 replayed input 0 with updated 400 KiB draftSnapshot');

  const exactDraftMatch = handoffAcks[1].draft_snapshot.draft === capturedDraft.draft.draft + '::{"cell":"A1","value":"42"}';
  const hostFrame = document.querySelector('#mount1 iframe');
  const appFrame = hostFrame?.contentDocument?.querySelector('iframe');
  const sandboxAttr = appFrame?.getAttribute('sandbox') ?? null;

  mounted1.close();
  mounted2.close();

  await fetch('/report', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({
      ok: true,
      sandboxAttr,
      gen1Report,
      paneHints,
      navEvents,
      footerEvents,
      capturedMeta: {
        ok: capturedDraft.ok,
        entity_id: capturedDraft.draft.entity_id,
        base_revision: capturedDraft.draft.base_revision,
        total_bytes: capturedDraft.draft.total_bytes,
        sha256: capturedDraft.draft.sha256,
      },
      gen2Restored,
      ackSeqs: handoffAcks.map(a => a.applied_through_seq),
      exactDraftMatch,
    }),
  });
}

run().catch(async error => {
  await fetch('/report', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ ok: false, error: String(error?.stack ?? error) }),
  });
});
</script></body></html>`;

  let nextSlowHostMs = 0;
  const appServer = createServer((req, res) => {
    const parsedUrl = new URL(req.url, 'http://127.0.0.1');
    const path = parsedUrl.pathname;
    if (path === '/set-slow-host') {
      nextSlowHostMs = Number(parsedUrl.searchParams.get('ms') || 0);
      res.end('ok');
      return;
    }
    if (path === '/report' && req.method === 'POST') {
      const chunks = [];
      req.on('data', c => chunks.push(c));
      req.on('end', () => {
        res.end('ok');
        try { resolveReport(JSON.parse(Buffer.concat(chunks).toString('utf8'))); }
        catch (err) { rejectReport(err); }
      });
      return;
    }
    res.setHeader('Cache-Control', 'no-store');
    res.setHeader('X-DNS-Prefetch-Control', 'off');
    if (path === '/assets/app-view-host/host.html') {
      res.setHeader('Content-Type', 'text/html');
      res.setHeader('Content-Security-Policy', hostPolicy + "; frame-ancestors 'self'");
      const delayMs = nextSlowHostMs;
      nextSlowHostMs = 0;
      if (delayMs > 0) {
        // Stream first bytes immediately so Chrome commits navigation and destroys the old guest,
        // then finish streaming after delayMs to exercise Stay during a slow host reload!
        res.write(hostHtml.slice(0, 64));
        setTimeout(() => { if (!res.writableEnded) res.end(hostHtml.slice(64)); }, delayMs);
        return;
      }
      res.end(hostHtml);
      return;
    }
    if (path === '/assets/app-view-host/client.mjs') {
      res.setHeader('Content-Type', 'text/javascript');
      res.end(clientSrc);
      return;
    }
    if (path === '/assets/app-view-host/call-bridge.mjs') {
      res.setHeader('Content-Type', 'text/javascript');
      res.end(bridgeSrc);
      return;
    }
    if (path === '/harness.html') {
      res.setHeader('Content-Type', 'text/html');
      res.end(harnessHtml);
      return;
    }
    res.writeHead(404);
    res.end();
  });
  await new Promise(resolve => appServer.listen(0, '127.0.0.1', resolve));
  const harnessUrl = `http://127.0.0.1:${appServer.address().port}/harness.html`;
  t.after(() => new Promise(resolve => { appServer.closeAllConnections?.(); appServer.close(resolve); }));

  const profileDir = await mkdtemp(join(tmpdir(), 'chariox-avh-'));
  let chrome = null;
  const stderrLines = [];
  t.after(async () => {
    if (chrome && chrome.exitCode === null) {
      chrome.kill('SIGTERM');
      await new Promise(resolve => {
        const timer = setTimeout(() => { if (chrome.exitCode === null) chrome.kill('SIGKILL'); resolve(); }, 2000);
        chrome.once('exit', () => { clearTimeout(timer); resolve(); });
      });
    }
    await rm(profileDir, { recursive: true, force: true }).catch(() => { /* best-effort temp cleanup */ });
  });

  const args = [
    '--headless=new',
    `--user-data-dir=${profileDir}`,
    '--disable-gpu',
    ...(process.getuid?.() === 0 ? ['--no-sandbox', '--disable-dev-shm-usage'] : []),
    ...clientViewChromiumArgs,
    harnessUrl,
  ];
  chrome = spawn(chromePath, args, { stdio: ['ignore', 'ignore', 'pipe'] });
  chrome.stderr.on('data', chunk => {
    if (stderrLines.length < 40) stderrLines.push(chunk.toString('utf8'));
  });

  let timeoutId;
  const timeout = new Promise((_, reject) => {
    timeoutId = setTimeout(() => reject(new Error(`Chrome harness timed out. stderr:\n${stderrLines.join('')}`)), 15000);
  });
  let report;
  try {
    report = await Promise.race([reportPromise, timeout]);
  } finally {
    clearTimeout(timeoutId);
  }
  assert.equal(report.ok, true, `Browser harness failed: ${report.error ?? 'unknown'}`);

  // AV1 isolation invariants inside the real opaque srcdoc iframe.
  assert.equal(report.sandboxAttr, 'allow-scripts', 'iframe sandbox has no allow-same-origin');
  assert.equal(report.gen1Report.origin, 'null', 'opaque srcdoc origin is null');
  assert.equal(report.gen1Report.parentAccess.ok, false);
  assert.equal(report.gen1Report.parentAccess.name, 'SecurityError');
  assert.equal(report.gen1Report.evalBlocked.ok, false);
  assert.equal(report.gen1Report.evalBlocked.name, 'EvalError');
  assert.equal(report.gen1Report.fnBlocked.ok, false);
  assert.equal(report.gen1Report.fnBlocked.name, 'EvalError');
  assert.equal(report.gen1Report.rtcType, 'undefined');
  assert.equal(report.gen1Report.charioxFrozen, true);
  assert.equal(report.gen1Report.fetchBlocked, true);
  assert.equal(egressHits, 0, 'zero network egress reached the trap receiver');
  assert.equal(report.gen1Report.badFooterRejected, true);

  // Chrome bridge & deep-link verification.
  assert.equal(report.gen1Report.footerCount, 3);
  assert.deepEqual(report.gen1Report.panePlacements, ['floating', 'inline-prompt']);
  assert.deepEqual(report.paneHints, [{ placement: 'floating', size: 420, open: true }, { placement: 'inline-prompt' }]);
  assert.deepEqual(report.footerEvents, [{ id: 'save' }, { id: 'pin', pressed: true }]);
  assert.deepEqual(report.navEvents, [
    { route: '/documents/doc-42', params: { id: 'doc-42', engine: 'node' } },
    { route: '/pull/charioxai/chariox/1843', params: { owner: 'charioxai', repo: 'chariox', number: '1843' } },
  ]);

  // >400 KiB chunked draft + SHA-256 + host-paced input replay verification.
  assert.ok(report.gen1Report.bigDraftBytes > 390 * 1024, `expected ~400 KiB draft, got ${report.gen1Report.bigDraftBytes}`);
  assert.equal(report.capturedMeta.ok, true);
  assert.equal(report.capturedMeta.total_bytes, report.gen1Report.bigDraftBytes);
  assert.equal(report.gen2Restored.initialMatches, true);
  assert.equal(report.gen2Restored.totalBytes, report.capturedMeta.total_bytes);
  assert.equal(report.gen2Restored.sha256, report.capturedMeta.sha256);
  assert.deepEqual(report.ackSeqs, [-1, 0]);
  assert.equal(report.exactDraftMatch, true);
});

test('real Chrome automatic form capture preserves positional repeated slots and prototype-named fields without pollution', async t => {
  const chromePath = findChrome();
  if (!chromePath) {
    t.skip('No Chrome/Chromium binary available on this host');
    return;
  }

  const hostHtml = await buildHostHtml();
  const hostPolicy = /<meta http-equiv="Content-Security-Policy" content="([^"]+)">/.exec(hostHtml)?.[1];
  assert.ok(hostPolicy, 'host document carries enforced AV1 CSP');

  const clientSrc = await readFile(join(pkgRoot, 'client.mjs'), 'utf8');
  const bridgeSrc = await readFile(join(pkgRoot, 'call-bridge.mjs'), 'utf8');

  const keyPair = await crypto.subtle.generateKey('Ed25519', true, ['sign', 'verify']);
  const manifest = {
    schema: 'chariox.app.v2',
    appContractVersion: 2,
    publisher: { id: 'com.chariox.test', keyId: 'k1' },
    ui: { entry: 'ui/index.html', windowMode: 'single', agentPane: { placement: 'hidden' } },
  };

  // Gen 1 builds two real DOM forms with NO beforeUpdate handler registered so automatic capture runs:
  // 1) `auto-form` places a disabled same-name `tag` control at index 0 before 3 editable `tag` controls,
  //    plus checkboxes, prototype-named fields, password, and Vault-marked fields.
  // 2) `cleared-form` starts with prefilled defaults (`defaultValue`, `defaultChecked`) and clears EVERY field.
  const gen1Script = `
const form = document.createElement('form');
form.id = 'auto-form';
const addInput = (parentForm, name, value, type = 'text', extra = {}) => {
  const el = document.createElement('input');
  el.type = type;
  el.name = name;
  if (extra.defaultValue !== undefined) el.defaultValue = extra.defaultValue;
  el.value = value;
  if (extra.defaultChecked) el.defaultChecked = true;
  if (extra.checked !== undefined) el.checked = extra.checked;
  if (extra.disabled) el.disabled = true;
  if (extra.vaultAttr) el.setAttribute('data-chariox-vault-filled', 'true');
  parentForm.append(el);
};
addInput(form, 'tag', 'locked', 'text', { disabled: true });
addInput(form, 'tag', 'alpha');
addInput(form, 'tag', '');
addInput(form, 'tag', 'gamma');
addInput(form, 'flag', 'urgent', 'checkbox', { checked: true });
addInput(form, 'flag', 'ignored', 'checkbox', { checked: false });
addInput(form, 'flag', 'backend', 'checkbox', { checked: true });
addInput(form, 'constructor', 'ctor-val');
addInput(form, 'prototype', 'proto-val');
addInput(form, '__proto__', 'dunder-val');
addInput(form, 'secret', 'do-not-leak', 'password');
addInput(form, 'vaulted', 'vault-secret', 'text', { vaultAttr: true });
document.getElementById('app').append(form);

const clearedForm = document.createElement('form');
clearedForm.id = 'cleared-form';
addInput(clearedForm, 'note', '', 'text', { defaultValue: 'prefilled-default' });
addInput(clearedForm, 'opt', 'on', 'checkbox', { defaultChecked: true, checked: false });
document.getElementById('app').append(clearedForm);

await window.chariox.call('gen1_forms_ready', { formCount: document.forms.length });
`;

  // Gen 2 starts with pre-populated defaults (including disabled index 0, non-empty middle tag slot,
  // and prefilled/checked defaults in `cleared-form`) and restores each captured entry back into
  // the exact positional (name, index) DOM control under the shared indexing rule.
  const gen2Script = `
const addInput = (parentForm, name, value, type = 'text', extra = {}) => {
  const el = document.createElement('input');
  el.type = type;
  el.name = name;
  if (extra.defaultValue !== undefined) el.defaultValue = extra.defaultValue;
  el.value = value;
  if (extra.defaultChecked) el.defaultChecked = true;
  if (extra.checked !== undefined) el.checked = extra.checked;
  if (extra.disabled) el.disabled = true;
  parentForm.append(el);
};
const form = document.createElement('form');
form.id = 'auto-form';
addInput(form, 'tag', 'locked', 'text', { disabled: true });
addInput(form, 'tag', 'stale-1');
addInput(form, 'tag', 'stale-middle');
addInput(form, 'tag', 'stale-3');
addInput(form, 'flag', 'urgent', 'checkbox', { checked: false });
addInput(form, 'flag', 'ignored', 'checkbox', { checked: true });
addInput(form, 'flag', 'backend', 'checkbox', { checked: false });
addInput(form, 'constructor', '');
addInput(form, 'prototype', '');
addInput(form, '__proto__', '');
document.getElementById('app').append(form);

const clearedForm = document.createElement('form');
clearedForm.id = 'cleared-form';
addInput(clearedForm, 'note', 'prefilled-default', 'text', { defaultValue: 'prefilled-default' });
addInput(clearedForm, 'opt', 'on', 'checkbox', { defaultChecked: true, checked: true });
document.getElementById('app').append(clearedForm);

const restoreForm = (targetForm, capturedForm) => {
  const byName = new Map();
  for (const el of Array.from(targetForm.elements)) {
    if (typeof el.name !== 'string' || !el.name) continue;
    if (!byName.has(el.name)) byName.set(el.name, []);
    byName.get(el.name).push(el);
  }
  for (const entry of capturedForm.entries) {
    const target = byName.get(entry.name)?.[entry.index];
    if (!target) continue;
    if (entry.kind === 'checkbox' || entry.kind === 'radio') target.checked = entry.checked;
    else if (entry.kind === 'value') target.value = entry.value;
  }
  return byName;
};

window.chariox.view.onHandoff(async restore => {
  const parsed = JSON.parse(restore.draft);
  const autoCaptured = parsed.forms.find(f => f.id === 'auto-form');
  const clearedCaptured = parsed.forms.find(f => f.id === 'cleared-form');
  const byName = restoreForm(form, autoCaptured);
  const clearedByName = restoreForm(clearedForm, clearedCaptured);
  const tagValues = byName.get('tag').map(el => el.value);
  const flagStates = byName.get('flag').map(el => el.checked);
  const protoValues = {
    ctor: byName.get('constructor')[0].value,
    proto: byName.get('prototype')[0].value,
    dunder: byName.get('__proto__')[0].value,
  };
  await window.chariox.call('gen2_forms_restored', {
    entityId: restore.entityId,
    tagValues,
    flagStates,
    protoValues,
    clearedNote: clearedByName.get('note')[0].value,
    clearedOpt: clearedByName.get('opt')[0].checked,
    prototypeIntact: Object.getPrototypeOf(parsed) === Object.prototype && Object.prototype.polluted === undefined,
  });
});
`;

  const gen1Packed = await packView(manifest, { schema: 'chariox.app-view-source.v1', rootId: 'app', script: gen1Script, style: '' }, keyPair);
  const gen2Packed = await packView(manifest, { schema: 'chariox.app-view-source.v1', rootId: 'app', script: gen2Script, style: '' }, keyPair);

  let resolveReport, rejectReport;
  const reportPromise = new Promise((resolve, reject) => { resolveReport = resolve; rejectReport = reject; });

  const harnessHtml = `<!doctype html><html><head><meta charset="utf-8"><title>Form Bridge Harness</title></head><body>
<div id="mount1"></div><div id="mount2"></div>
<script type="module">
import { mountAppView } from '/assets/app-view-host/client.mjs';
const gen1 = ${JSON.stringify(gen1Packed)};
const gen2 = ${JSON.stringify(gen2Packed)};
const waitFor = async (cond, label) => {
  const end = Date.now() + 8000;
  while (Date.now() < end) {
    if (cond()) return;
    await new Promise(r => setTimeout(r, 15));
  }
  throw new Error('Timed out: ' + label);
};
async function run() {
  let gen1Ready = false;
  let captured = null;
  let gen2Restored = null;
  const mounted1 = mountAppView(document.getElementById('mount1'), {
    hostUrl: '/assets/app-view-host/host.html',
    bundle: gen1.bundle,
    trust: gen1.trust,
    call: async (method, input) => {
      if (method === 'gen1_forms_ready') { gen1Ready = true; return { ok: true }; }
      if (method === 'chariox.view.prepareReady') { captured = input; return { ok: true }; }
      throw Object.assign(new Error('unknown ' + method), { code: 'UNKNOWN' });
    },
  });
  await mounted1.ready;
  await waitFor(() => gen1Ready, 'gen1_forms_ready');
  await mounted1.requestBeforeUpdate({ handoffId: 'live-forms-1', generation: '1', nextGeneration: '2', deadlineMs: 5000 });
  await waitFor(() => captured !== null, 'automatic form prepareReady');

  const mounted2 = mountAppView(document.getElementById('mount2'), {
    hostUrl: '/assets/app-view-host/host.html',
    bundle: gen2.bundle,
    trust: gen2.trust,
    call: async (method, input) => {
      if (method === 'gen2_forms_restored') { gen2Restored = input; return { ok: true }; }
      throw Object.assign(new Error('unknown ' + method), { code: 'UNKNOWN' });
    },
  });
  await mounted2.ready;
  await mounted2.restoreHandoff({
    handoffId: 'live-forms-1',
    entityId: captured.draft.entity_id,
    baseRevision: captured.draft.base_revision,
    draft: captured.draft.draft,
    sha256: captured.draft.sha256,
  });
  await waitFor(() => gen2Restored !== null, 'gen2_forms_restored');
  mounted1.close();
  mounted2.close();
  await fetch('/report', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({
      ok: true,
      capturedDraft: captured.draft.draft,
      capturedOk: captured.ok,
      gen2Restored,
    }),
  });
}
run().catch(async error => {
  await fetch('/report', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ ok: false, error: String(error?.stack ?? error) }),
  });
});
</script></body></html>`;

  let nextSlowHostMs = 0;
  const appServer = createServer((req, res) => {
    const parsedUrl = new URL(req.url, 'http://127.0.0.1');
    const path = parsedUrl.pathname;
    if (path === '/set-slow-host') {
      nextSlowHostMs = Number(parsedUrl.searchParams.get('ms') || 0);
      res.end('ok');
      return;
    }
    if (path === '/report' && req.method === 'POST') {
      const chunks = [];
      req.on('data', c => chunks.push(c));
      req.on('end', () => {
        res.end('ok');
        try { resolveReport(JSON.parse(Buffer.concat(chunks).toString('utf8'))); }
        catch (err) { rejectReport(err); }
      });
      return;
    }
    res.setHeader('Cache-Control', 'no-store');
    res.setHeader('X-DNS-Prefetch-Control', 'off');
    if (path === '/assets/app-view-host/host.html') {
      res.setHeader('Content-Type', 'text/html');
      res.setHeader('Content-Security-Policy', hostPolicy + "; frame-ancestors 'self'");
      const delayMs = nextSlowHostMs;
      nextSlowHostMs = 0;
      if (delayMs > 0) {
        // Stream first bytes immediately so Chrome commits navigation and destroys the old guest,
        // then finish streaming after delayMs to exercise Stay during a slow host reload!
        res.write(hostHtml.slice(0, 64));
        setTimeout(() => { if (!res.writableEnded) res.end(hostHtml.slice(64)); }, delayMs);
        return;
      }
      res.end(hostHtml);
      return;
    }
    if (path === '/assets/app-view-host/client.mjs') {
      res.setHeader('Content-Type', 'text/javascript');
      res.end(clientSrc);
      return;
    }
    if (path === '/assets/app-view-host/call-bridge.mjs') {
      res.setHeader('Content-Type', 'text/javascript');
      res.end(bridgeSrc);
      return;
    }
    if (path === '/harness.html') {
      res.setHeader('Content-Type', 'text/html');
      res.end(harnessHtml);
      return;
    }
    res.writeHead(404);
    res.end();
  });
  await new Promise(resolve => appServer.listen(0, '127.0.0.1', resolve));
  const harnessUrl = `http://127.0.0.1:${appServer.address().port}/harness.html`;
  t.after(() => new Promise(resolve => { appServer.closeAllConnections?.(); appServer.close(resolve); }));

  const profileDir = await mkdtemp(join(tmpdir(), 'chariox-avh-forms-'));
  let chrome = null;
  const stderrLines = [];
  t.after(async () => {
    if (chrome && chrome.exitCode === null) {
      chrome.kill('SIGTERM');
      await new Promise(resolve => {
        const timer = setTimeout(() => { if (chrome.exitCode === null) chrome.kill('SIGKILL'); resolve(); }, 2000);
        chrome.once('exit', () => { clearTimeout(timer); resolve(); });
      });
    }
    await rm(profileDir, { recursive: true, force: true }).catch(() => { /* best-effort temp cleanup */ });
  });

  const args = [
    '--headless=new',
    `--user-data-dir=${profileDir}`,
    '--disable-gpu',
    ...(process.getuid?.() === 0 ? ['--no-sandbox', '--disable-dev-shm-usage'] : []),
    ...clientViewChromiumArgs,
    harnessUrl,
  ];
  chrome = spawn(chromePath, args, { stdio: ['ignore', 'ignore', 'pipe'] });
  chrome.stderr.on('data', chunk => {
    if (stderrLines.length < 40) stderrLines.push(chunk.toString('utf8'));
  });

  let timeoutId;
  const timeout = new Promise((_, reject) => {
    timeoutId = setTimeout(() => reject(new Error(`Chrome form harness timed out. stderr:\n${stderrLines.join('')}`)), 15000);
  });
  let report;
  try {
    report = await Promise.race([reportPromise, timeout]);
  } finally {
    clearTimeout(timeoutId);
  }
  assert.equal(report.ok, true, `Browser form harness failed: ${report.error ?? 'unknown'}`);
  assert.equal(report.capturedOk, true);
  assert.ok(!report.capturedDraft.includes('do-not-leak'), 'password field must never be captured');
  assert.ok(!report.capturedDraft.includes('vault-secret'), 'Vault-filled field must never be captured');
  assert.equal(report.gen2Restored.entityId, '__chariox_forms__');
  assert.deepEqual(report.gen2Restored.tagValues, ['locked', 'alpha', '', 'gamma']);
  assert.deepEqual(report.gen2Restored.flagStates, [true, false, true]);
  assert.deepEqual(report.gen2Restored.protoValues, {
    ctor: 'ctor-val',
    proto: 'proto-val',
    dunder: 'dunder-val',
  });
  assert.equal(report.gen2Restored.clearedNote, '');
  assert.equal(report.gen2Restored.clearedOpt, false);
  assert.equal(report.gen2Restored.prototypeIntact, true);
});

test('real Chrome automatic form capture preserves cleared sole single-select (-1) and distinguishes empty-valued option', async t => {
  const chromePath = findChrome();
  if (!chromePath) {
    t.skip('No Chrome/Chromium binary available on this host');
    return;
  }

  const hostHtml = await buildHostHtml();
  const hostPolicy = /<meta http-equiv="Content-Security-Policy" content="([^"]+)">/.exec(hostHtml)?.[1];
  assert.ok(hostPolicy, 'host document carries enforced AV1 CSP');

  const clientSrc = await readFile(join(pkgRoot, 'client.mjs'), 'utf8');
  const bridgeSrc = await readFile(join(pkgRoot, 'call-bridge.mjs'), 'utf8');

  const keyPair = await crypto.subtle.generateKey('Ed25519', true, ['sign', 'verify']);
  const manifest = {
    schema: 'chariox.app.v2',
    appContractVersion: 2,
    publisher: { id: 'com.chariox.test', keyId: 'k1' },
    ui: { entry: 'ui/index.html', windowMode: 'single', agentPane: { placement: 'hidden' } },
  };

  // Gen 1 builds two forms with NO beforeUpdate handler:
  // 1) `sole-cleared`: a single `<select>` with NO `selected` attribute whose Clear action sets `selectedIndex = -1`.
  // 2) `empty-vs-cleared`: two `<select>`s both starting with `<option value="">` + `<option value="a">`,
  //    one with `<option value="">` explicitly selected (index 0) and one cleared (`selectedIndex = -1`).
  const gen1Script = `
const makeSelect = (name, options) => {
  const select = document.createElement('select');
  select.name = name;
  for (const spec of options) {
    const opt = document.createElement('option');
    opt.value = spec.value;
    opt.textContent = spec.label;
    if (spec.defaultSelected) opt.defaultSelected = true;
    select.append(opt);
  }
  return select;
};

const soleForm = document.createElement('form');
soleForm.id = 'sole-cleared';
const soleSelect = makeSelect('priority', [
  { value: 'low', label: 'Low' },
  { value: 'high', label: 'High' },
]);
soleForm.append(soleSelect);
document.getElementById('app').append(soleForm);
// Clear the sole single-select with no explicit selected attribute.
soleSelect.selectedIndex = -1;

const compareForm = document.createElement('form');
compareForm.id = 'empty-vs-cleared';
const emptyOptSelect = makeSelect('empty_opt', [
  { value: '', label: 'Unassigned' },
  { value: 'a', label: 'Alpha', defaultSelected: true },
]);
const clearedEmptySelect = makeSelect('cleared_opt', [
  { value: '', label: 'Unassigned' },
  { value: 'a', label: 'Alpha' },
]);
compareForm.append(emptyOptSelect, clearedEmptySelect);
document.getElementById('app').append(compareForm);
emptyOptSelect.selectedIndex = 0;
clearedEmptySelect.selectedIndex = -1;

await window.chariox.call('gen1_selects_ready', {
  soleIndex: soleSelect.selectedIndex,
  emptyOptIndex: emptyOptSelect.selectedIndex,
  clearedEmptyIndex: clearedEmptySelect.selectedIndex,
});
`;

  const gen2Script = `
const makeSelect = (name, options) => {
  const select = document.createElement('select');
  select.name = name;
  for (const spec of options) {
    const opt = document.createElement('option');
    opt.value = spec.value;
    opt.textContent = spec.label;
    if (spec.defaultSelected) opt.defaultSelected = true;
    select.append(opt);
  }
  return select;
};

const soleForm = document.createElement('form');
soleForm.id = 'sole-cleared';
const soleSelect = makeSelect('priority', [
  { value: 'low', label: 'Low' },
  { value: 'high', label: 'High' },
]);
soleForm.append(soleSelect);
document.getElementById('app').append(soleForm);

const compareForm = document.createElement('form');
compareForm.id = 'empty-vs-cleared';
const emptyOptSelect = makeSelect('empty_opt', [
  { value: '', label: 'Unassigned' },
  { value: 'a', label: 'Alpha', defaultSelected: true },
]);
const clearedEmptySelect = makeSelect('cleared_opt', [
  { value: '', label: 'Unassigned' },
  { value: 'a', label: 'Alpha' },
]);
compareForm.append(emptyOptSelect, clearedEmptySelect);
document.getElementById('app').append(compareForm);

const restoreForm = (targetForm, capturedForm) => {
  const byName = new Map();
  for (const el of Array.from(targetForm.elements)) {
    if (typeof el.name !== 'string' || !el.name) continue;
    if (!byName.has(el.name)) byName.set(el.name, []);
    byName.get(el.name).push(el);
  }
  for (const entry of capturedForm.entries) {
    const target = byName.get(entry.name)?.[entry.index];
    if (!target) continue;
    if (entry.kind === 'checkbox' || entry.kind === 'radio') target.checked = entry.checked;
    else if (entry.kind === 'select-one') {
      if (typeof entry.selectedIndex === 'number' && entry.selectedIndex === -1) {
        target.selectedIndex = -1;
      } else if (typeof entry.selectedIndex === 'number' && entry.selectedIndex >= 0
          && entry.selectedIndex < target.options.length
          && target.options[entry.selectedIndex].value === entry.value) {
        target.selectedIndex = entry.selectedIndex;
      } else {
        target.value = entry.value;
      }
    } else if (entry.kind === 'value') target.value = entry.value;
  }
};

window.chariox.view.onHandoff(async restore => {
  const parsed = JSON.parse(restore.draft);
  restoreForm(soleForm, parsed.forms.find(f => f.id === 'sole-cleared'));
  restoreForm(compareForm, parsed.forms.find(f => f.id === 'empty-vs-cleared'));
  await window.chariox.call('gen2_selects_restored', {
    soleIndex: soleSelect.selectedIndex,
    soleValue: soleSelect.value,
    emptyOptIndex: emptyOptSelect.selectedIndex,
    emptyOptValue: emptyOptSelect.value,
    clearedEmptyIndex: clearedEmptySelect.selectedIndex,
    clearedEmptyValue: clearedEmptySelect.value,
  });
});
`;

  const gen1Packed = await packView(manifest, { schema: 'chariox.app-view-source.v1', rootId: 'app', script: gen1Script, style: '' }, keyPair);
  const gen2Packed = await packView(manifest, { schema: 'chariox.app-view-source.v1', rootId: 'app', script: gen2Script, style: '' }, keyPair);

  let resolveReport, rejectReport;
  const reportPromise = new Promise((resolve, reject) => { resolveReport = resolve; rejectReport = reject; });

  const harnessHtml = `<!doctype html><html><head><meta charset="utf-8"><title>Select Clear Bridge Harness</title></head><body>
<div id="mount1"></div><div id="mount2"></div>
<script type="module">
import { mountAppView } from '/assets/app-view-host/client.mjs';
const gen1 = ${JSON.stringify(gen1Packed)};
const gen2 = ${JSON.stringify(gen2Packed)};
const waitFor = async (cond, label) => {
  const end = Date.now() + 8000;
  while (Date.now() < end) {
    if (cond()) return;
    await new Promise(r => setTimeout(r, 15));
  }
  throw new Error('Timed out: ' + label);
};
async function run() {
  let gen1State = null;
  let captured = null;
  let gen2State = null;
  const mounted1 = mountAppView(document.getElementById('mount1'), {
    hostUrl: '/assets/app-view-host/host.html',
    bundle: gen1.bundle,
    trust: gen1.trust,
    call: async (method, input) => {
      if (method === 'gen1_selects_ready') { gen1State = input; return { ok: true }; }
      if (method === 'chariox.view.prepareReady') { captured = input; return { ok: true }; }
      throw Object.assign(new Error('unknown ' + method), { code: 'UNKNOWN' });
    },
  });
  await mounted1.ready;
  await waitFor(() => gen1State !== null, 'gen1_selects_ready');
  await mounted1.requestBeforeUpdate({ handoffId: 'h-sel', generation: '1', nextGeneration: '2', deadlineMs: 5000 });
  await waitFor(() => captured !== null, 'select clear prepareReady');

  const mounted2 = mountAppView(document.getElementById('mount2'), {
    hostUrl: '/assets/app-view-host/host.html',
    bundle: gen2.bundle,
    trust: gen2.trust,
    call: async (method, input) => {
      if (method === 'gen2_selects_restored') { gen2State = input; return { ok: true }; }
      throw Object.assign(new Error('unknown ' + method), { code: 'UNKNOWN' });
    },
  });
  await mounted2.ready;
  await mounted2.restoreHandoff({
    handoffId: 'h-sel',
    entityId: captured.draft.entity_id,
    baseRevision: captured.draft.base_revision,
    draft: captured.draft.draft,
    sha256: captured.draft.sha256,
  });
  await waitFor(() => gen2State !== null, 'gen2_selects_restored');
  mounted1.close();
  mounted2.close();
  await fetch('/report', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({
      ok: true,
      gen1State,
      capturedOk: captured.ok,
      capturedDraft: captured.draft?.draft ?? null,
      gen2State,
    }),
  });
}
run().catch(async error => {
  await fetch('/report', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ ok: false, error: String(error?.stack ?? error) }),
  });
});
</script></body></html>`;

  let nextSlowHostMs = 0;
  const appServer = createServer((req, res) => {
    const parsedUrl = new URL(req.url, 'http://127.0.0.1');
    const path = parsedUrl.pathname;
    if (path === '/set-slow-host') {
      nextSlowHostMs = Number(parsedUrl.searchParams.get('ms') || 0);
      res.end('ok');
      return;
    }
    if (path === '/report' && req.method === 'POST') {
      const chunks = [];
      req.on('data', c => chunks.push(c));
      req.on('end', () => {
        res.end('ok');
        try { resolveReport(JSON.parse(Buffer.concat(chunks).toString('utf8'))); }
        catch (err) { rejectReport(err); }
      });
      return;
    }
    res.setHeader('Cache-Control', 'no-store');
    res.setHeader('X-DNS-Prefetch-Control', 'off');
    if (path === '/assets/app-view-host/host.html') {
      res.setHeader('Content-Type', 'text/html');
      res.setHeader('Content-Security-Policy', hostPolicy + "; frame-ancestors 'self'");
      const delayMs = nextSlowHostMs;
      nextSlowHostMs = 0;
      if (delayMs > 0) {
        // Stream first bytes immediately so Chrome commits navigation and destroys the old guest,
        // then finish streaming after delayMs to exercise Stay during a slow host reload!
        res.write(hostHtml.slice(0, 64));
        setTimeout(() => { if (!res.writableEnded) res.end(hostHtml.slice(64)); }, delayMs);
        return;
      }
      res.end(hostHtml);
      return;
    }
    if (path === '/assets/app-view-host/client.mjs') {
      res.setHeader('Content-Type', 'text/javascript');
      res.end(clientSrc);
      return;
    }
    if (path === '/assets/app-view-host/call-bridge.mjs') {
      res.setHeader('Content-Type', 'text/javascript');
      res.end(bridgeSrc);
      return;
    }
    if (path === '/harness.html') {
      res.setHeader('Content-Type', 'text/html');
      res.end(harnessHtml);
      return;
    }
    res.writeHead(404);
    res.end();
  });
  await new Promise(resolve => appServer.listen(0, '127.0.0.1', resolve));
  const harnessUrl = `http://127.0.0.1:${appServer.address().port}/harness.html`;
  t.after(() => new Promise(resolve => { appServer.closeAllConnections?.(); appServer.close(resolve); }));
  const profileDir = await mkdtemp(join(tmpdir(), 'chariox-select-clear-chrome-'));
  const stderrLines = [];
  let chrome = null;

  t.after(async () => {
    if (chrome && chrome.exitCode === null) {
      chrome.kill('SIGTERM');
      await new Promise(resolve => {
        const timer = setTimeout(() => { if (chrome.exitCode === null) chrome.kill('SIGKILL'); resolve(); }, 2000);
        chrome.once('exit', () => { clearTimeout(timer); resolve(); });
      });
    }
    await rm(profileDir, { recursive: true, force: true }).catch(() => { /* best-effort temp cleanup */ });
  });

  const args = [
    '--headless=new',
    `--user-data-dir=${profileDir}`,
    '--disable-gpu',
    ...(process.getuid?.() === 0 ? ['--no-sandbox', '--disable-dev-shm-usage'] : []),
    ...clientViewChromiumArgs,
    harnessUrl,
  ];
  chrome = spawn(chromePath, args, { stdio: ['ignore', 'ignore', 'pipe'] });
  chrome.stderr.on('data', chunk => {
    if (stderrLines.length < 40) stderrLines.push(chunk.toString('utf8'));
  });

  let timeoutId;
  const timeout = new Promise((_, reject) => {
    timeoutId = setTimeout(() => reject(new Error(`Chrome select-clear harness timed out. stderr:\n${stderrLines.join('')}`)), 15000);
  });
  let report;
  try {
    report = await Promise.race([reportPromise, timeout]);
  } finally {
    clearTimeout(timeoutId);
  }

  assert.equal(report.ok, true, `Browser select-clear harness failed: ${report.error ?? 'unknown'}`);
  assert.equal(report.capturedOk, true);
  assert.ok(report.capturedDraft, 'clearing sole single-select must emit a captured draft');
  assert.deepEqual(JSON.parse(report.capturedDraft), {
    forms: [
      {
        id: 'sole-cleared',
        entries: [{ name: 'priority', index: 0, kind: 'select-one', value: '', selectedIndex: -1 }],
      },
      {
        id: 'empty-vs-cleared',
        entries: [
          { name: 'empty_opt', index: 0, kind: 'select-one', value: '', selectedIndex: 0 },
          { name: 'cleared_opt', index: 0, kind: 'select-one', value: '', selectedIndex: -1 },
        ],
      },
    ],
  });
  assert.equal(report.gen1State.soleIndex, -1);
  assert.equal(report.gen1State.emptyOptIndex, 0);
  assert.equal(report.gen1State.clearedEmptyIndex, -1);
  assert.equal(report.gen2State.soleIndex, -1, 'cleared sole single-select must restore to selectedIndex === -1');
  assert.equal(report.gen2State.soleValue, '');
  assert.equal(report.gen2State.emptyOptIndex, 0, 'explicitly selected empty-valued option must restore to selectedIndex === 0');
  assert.equal(report.gen2State.emptyOptValue, '');
  assert.equal(report.gen2State.clearedEmptyIndex, -1, 'cleared select with empty-valued option must remain distinct (selectedIndex === -1)');
  assert.equal(report.gen2State.clearedEmptyValue, '');
});

test('real Chrome mountAppView.close requires leave decision for dirty views, supports Stay/Leave/stalled callbacks, and writes nothing on close', async t => {
  const chromePath = findChrome();
  if (!chromePath) {
    t.skip('No Chrome/Chromium binary available on this host');
    return;
  }

  const hostHtml = await buildHostHtml();
  const hostPolicy = /<meta http-equiv="Content-Security-Policy" content="([^"]+)">/.exec(hostHtml)?.[1];
  assert.ok(hostPolicy, 'host document carries enforced AV1 CSP');

  const clientSrc = await readFile(join(pkgRoot, 'client.mjs'), 'utf8');
  const bridgeSrc = await readFile(join(pkgRoot, 'call-bridge.mjs'), 'utf8');
  const keyPair = await crypto.subtle.generateKey('Ed25519', true, ['sign', 'verify']);
  const manifest = {
    schema: 'chariox.app.v2',
    appContractVersion: 2,
    publisher: { id: 'com.chariox.test', keyId: 'k1' },
    ui: { entry: 'ui/index.html', windowMode: 'single', agentPane: { placement: 'hidden' } },
  };

  // 1) Dirty-only guest (no beforeClose handler): sets unsaved text & calls setUnsavedChanges(true).
  const dirtyOnlyPacked = await packView(manifest, {
    schema: 'chariox.app-view-source.v1',
    rootId: 'app',
    script: `
      const ta = document.createElement('textarea');
      ta.value = 'unsaved-dirty-only';
      document.getElementById('app').append(ta);
      window.chariox.view.setUnsavedChanges(true);
      await window.chariox.call('guest_ready', { kind: 'dirty-only' });
    `,
    style: '',
  }, keyPair);

  // 2) Async-dirty guest: clean initially, async beforeClose marks setUnsavedChanges(true) and returns ok:true.
  const asyncDirtyPacked = await packView(manifest, {
    schema: 'chariox.app-view-source.v1',
    rootId: 'app',
    script: `
      window.chariox.view.beforeClose(async () => {
        await new Promise(r => setTimeout(r, 15));
        window.chariox.view.setUnsavedChanges(true);
        return { ok: true };
      });
      await window.chariox.call('guest_ready', { kind: 'async-dirty' });
    `,
    style: '',
  }, keyPair);

  // 3) Stalled-callback guest: clean initially, registers a beforeClose handler that never resolves.
  const stalledPacked = await packView(manifest, {
    schema: 'chariox.app-view-source.v1',
    rootId: 'app',
    script: `
      window.chariox.view.beforeClose(() => new Promise(() => {}));
      await window.chariox.call('guest_ready', { kind: 'stalled' });
    `,
    style: '',
  }, keyPair);

  // 4) Clean guest: never marks dirty, no beforeClose handler.
  const cleanPacked = await packView(manifest, {
    schema: 'chariox.app-view-source.v1',
    rootId: 'app',
    script: `
      await window.chariox.call('guest_ready', { kind: 'clean' });
    `,
    style: '',
  }, keyPair);

  // 5) Autosave-pausing dirty guest: arms a 200ms autosave timer; beforeClose pauses it and resumes on signal abort (Stay).
  const autosavePausePacked = await packView(manifest, {
    schema: 'chariox.app-view-source.v1',
    rootId: 'app',
    script: `
      let paused = false;
      let timer = null;
      const schedule = () => {
        if (timer !== null) clearTimeout(timer);
        if (paused) return;
        timer = setTimeout(() => {
          timer = null;
          if (!paused) void window.chariox.call('update_document', { text: 'private' });
        }, 200);
      };
      window.chariox.view.setUnsavedChanges(true);
      schedule();
      window.chariox.view.beforeClose(ctx => {
        paused = true;
        if (timer !== null) { clearTimeout(timer); timer = null; }
        ctx.signal.addEventListener('abort', () => {
          if (ctx.signal.reason?.code === 'VIEW_DISCONNECTED') {
            void window.chariox.call('disconnected_after_close_abort', { code: 'VIEW_DISCONNECTED' });
            return;
          }
          paused = false;
          schedule();
        }, { once: true });
        return { ok: false, reason: 'You have unsaved changes', draft: JSON.stringify({ content: 'private' }) };
      });
      window.chariox.view.onHandoff(restore => {
        if (restore.terminalOutcome === 'host_reloaded' && restore.draft) {
          void window.chariox.call('recovered_after_host_reload', { draft: restore.draft });
        } else if (restore.terminalOutcome === 'host_reloaded_unavailable') {
          void window.chariox.call('host_reloaded_unavailable', { draft: restore.draft });
        }
      });
      await window.chariox.call('guest_ready', { kind: 'autosave-pause' });
    `,
    style: '',
  }, keyPair);

  // 6) Slow-clean guest: beforeClose waits 220ms, signals release_done when it resolves ok:true,
  // and listens for signal abort on Stay after timeout (both before and after ok:true completes).
  const slowCleanPacked = await packView(manifest, {
    schema: 'chariox.app-view-source.v1',
    rootId: 'app',
    script: `
      window.chariox.view.beforeClose(ctx => {
        ctx.signal.addEventListener('abort', () => {
          void window.chariox.call('resumed_after_stay', { ok: true });
        }, { once: true });
        return new Promise(resolve => setTimeout(() => {
          void window.chariox.call('release_done', { ok: true });
          resolve({ ok: true });
        }, 220));
      });
      await window.chariox.call('guest_ready', { kind: 'slow-clean' });
    `,
    style: '',
  }, keyPair);

  let resolveReport, rejectReport;
  const reportPromise = new Promise((resolve, reject) => { resolveReport = resolve; rejectReport = reject; });

  const harnessHtml = `<!doctype html><html><head><meta charset="utf-8"><title>Leave Decision Harness</title></head><body>
<div id="m1"></div><div id="m2"></div><div id="m3"></div><div id="m4"></div><div id="m5"></div><div id="m6"></div><div id="m7"></div><div id="m8a"></div><div id="m8b"></div><div id="m9a"></div><div id="m9b"></div><div id="m10"></div><div id="m11"></div><div id="m12"></div><div id="m13"></div><div id="m14"></div><div id="m15"></div><div id="m16"></div><div id="m17"></div>
<script type="module">
import { mountAppView } from '/assets/app-view-host/client.mjs';
const packs = {
  dirtyOnly: ${JSON.stringify(dirtyOnlyPacked)},
  asyncDirty: ${JSON.stringify(asyncDirtyPacked)},
  stalled: ${JSON.stringify(stalledPacked)},
  clean: ${JSON.stringify(cleanPacked)},
  autosavePause: ${JSON.stringify(autosavePausePacked)},
  slowClean: ${JSON.stringify(slowCleanPacked)},
};
const waitFor = async (cond, label) => {
  const end = Date.now() + 8000;
  while (Date.now() < end) {
    if (cond()) return;
    await new Promise(r => setTimeout(r, 10));
  }
  throw new Error('Timed out: ' + label);
};
async function run() {
  const backendCalls = [];
  const makeCall = tag => async (method, input) => {
    backendCalls.push({ tag, method });
    return { ok: true };
  };

  // Case 1: Dirty-only guest with confirmLeave — Stay keeps frame + dirty, Leave tears down with zero writes.
  let prompts1 = [];
  let decision1 = false;
  const v1 = mountAppView(document.getElementById('m1'), {
    hostUrl: '/assets/app-view-host/host.html',
    bundle: packs.dirtyOnly.bundle,
    trust: packs.dirtyOnly.trust,
    call: makeCall('v1'),
    confirmLeave: info => { prompts1.push(info); return decision1; },
  });
  await v1.ready;
  await waitFor(() => backendCalls.some(c => c.tag === 'v1' && c.method === 'guest_ready'), 'v1 ready');
  await waitFor(() => v1.hasUnsavedChanges() === true, 'v1 dirty arrived');
  const beforeUnloadEv = new Event('beforeunload', { cancelable: true });
  window.dispatchEvent(beforeUnloadEv);
  const v1BeforeUnloadPrevented = beforeUnloadEv.defaultPrevented;

  const callsBefore1 = backendCalls.length;
  const stayErr1 = await v1.close().then(() => null, e => e.code);
  const v1StillMountedAfterStay = document.querySelectorAll('#m1 iframe').length === 1;
  const v1StillDirtyAfterStay = v1.hasUnsavedChanges();

  decision1 = true;
  await v1.close();
  const v1RemovedAfterLeave = document.querySelectorAll('#m1 iframe').length === 0;
  const v1WritesDuringClose = backendCalls.length - callsBefore1;

  // Case 2: Async beforeClose handler marks dirty while returning ok:true -> Stay keeps frame + dirty, Leave tears down!
  let prompts2 = [];
  let decision2 = false;
  const v2 = mountAppView(document.getElementById('m2'), {
    hostUrl: '/assets/app-view-host/host.html',
    bundle: packs.asyncDirty.bundle,
    trust: packs.asyncDirty.trust,
    call: makeCall('v2'),
    confirmLeave: info => { prompts2.push(info); return decision2; },
  });
  await v2.ready;
  await waitFor(() => backendCalls.some(c => c.tag === 'v2' && c.method === 'guest_ready'), 'v2 ready');
  const callsBefore2 = backendCalls.length;
  const stayErr2 = await v2.close().then(() => null, e => e.code);
  const v2StillMountedAfterStay = document.querySelectorAll('#m2 iframe').length === 1;
  const v2DirtyAfterAsync = v2.hasUnsavedChanges();
  decision2 = true;
  await v2.close();
  const v2RemovedAfterLeave = document.querySelectorAll('#m2 iframe').length === 0;
  const v2WritesDuringClose = backendCalls.length - callsBefore2;

  // Case 3: Stalled callback — timeout asks confirmLeave; Leave tears down immediately (no repeat of stalled callback)!
  let prompts3 = [];
  const v3 = mountAppView(document.getElementById('m3'), {
    hostUrl: '/assets/app-view-host/host.html',
    bundle: packs.stalled.bundle,
    trust: packs.stalled.trust,
    call: makeCall('v3'),
    confirmLeave: info => { prompts3.push(info); return prompts3.length >= 2; },
  });
  await v3.ready;
  await waitFor(() => backendCalls.some(c => c.tag === 'v3' && c.method === 'guest_ready'), 'v3 ready');
  const timeoutErr3 = await v3.close({ timeoutMs: 80 }).then(() => null, e => e.code);
  const v3StillMountedAfterStay = document.querySelectorAll('#m3 iframe').length === 1;
  await v3.close({ timeoutMs: 80 }); // 2nd prompt returns true -> force teardown!
  const v3RemovedAfterLeave = document.querySelectorAll('#m3 iframe').length === 0;

  // Case 4: Clean guest — tears down immediately without calling confirmLeave and with zero writes!
  let prompts4 = [];
  const v4 = mountAppView(document.getElementById('m4'), {
    hostUrl: '/assets/app-view-host/host.html',
    bundle: packs.clean.bundle,
    trust: packs.clean.trust,
    call: makeCall('v4'),
    confirmLeave: info => { prompts4.push(info); return false; },
  });
  await v4.ready;
  await waitFor(() => backendCalls.some(c => c.tag === 'v4' && c.method === 'guest_ready'), 'v4 ready');
  const callsBefore4 = backendCalls.length;
  await v4.close();
  const v4Removed = document.querySelectorAll('#m4 iframe').length === 0;
  const v4WritesDuringClose = backendCalls.length - callsBefore4;

  // Case 5: Dirty-only guest with NO confirmLeave — rejects immediately with CLOSE_ABORTED (never hangs),
  // keeps frame + dirty state intact, and allows a subsequent confirmed Leave with zero writes!
  const v5 = mountAppView(document.getElementById('m5'), {
    hostUrl: '/assets/app-view-host/host.html',
    bundle: packs.dirtyOnly.bundle,
    trust: packs.dirtyOnly.trust,
    call: makeCall('v5'),
  });
  await v5.ready;
  await waitFor(() => backendCalls.some(c => c.tag === 'v5' && c.method === 'guest_ready'), 'v5 ready');
  await waitFor(() => v5.hasUnsavedChanges() === true, 'v5 dirty arrived');
  const callsBefore5 = backendCalls.length;
  const v5MissingErr = await v5.close({ timeoutMs: 50 }).then(() => null, e => ({ code: e.code, message: e.message }));
  const v5StillMounted = document.querySelectorAll('#m5 iframe').length === 1;
  const v5StillDirty = v5.hasUnsavedChanges();
  let v5RetryPrompted = false;
  await v5.close({ confirmLeave: info => { v5RetryPrompted = Boolean(info.dirty); return true; } });
  const v5RemovedAfterLeave = document.querySelectorAll('#m5 iframe').length === 0;
  const v5WritesDuringClose = backendCalls.length - callsBefore5;

  // Case 6: Dirty-only guest with synchronously throwing confirmLeave — treats as Stay (CLOSE_ABORTED),
  // never hangs, keeps frame + dirty state, and allows a subsequent confirmed Leave!
  const v6 = mountAppView(document.getElementById('m6'), {
    hostUrl: '/assets/app-view-host/host.html',
    bundle: packs.dirtyOnly.bundle,
    trust: packs.dirtyOnly.trust,
    call: makeCall('v6'),
    confirmLeave: () => { throw new Error('sync decider boom'); },
  });
  await v6.ready;
  await waitFor(() => backendCalls.some(c => c.tag === 'v6' && c.method === 'guest_ready'), 'v6 ready');
  await waitFor(() => v6.hasUnsavedChanges() === true, 'v6 dirty arrived');
  const callsBefore6 = backendCalls.length;
  const v6ThrowErr = await v6.close({ timeoutMs: 50 }).then(() => null, e => ({ code: e.code, message: e.message }));
  const v6StillMounted = document.querySelectorAll('#m6 iframe').length === 1;
  const v6StillDirty = v6.hasUnsavedChanges();
  let v6RetryPrompted = false;
  await v6.close({ confirmLeave: info => { v6RetryPrompted = Boolean(info.dirty); return true; } });
  const v6RemovedAfterLeave = document.querySelectorAll('#m6 iframe').length === 0;
  const v6WritesDuringClose = backendCalls.length - callsBefore6;

  // Case 7: close({ force: true }) during a pending confirmLeave tears down immediately AND settles the earlier promise!
  let v7PromptStarted = false;
  const v7 = mountAppView(document.getElementById('m7'), {
    hostUrl: '/assets/app-view-host/host.html',
    bundle: packs.dirtyOnly.bundle,
    trust: packs.dirtyOnly.trust,
    call: makeCall('v7'),
    confirmLeave: () => { v7PromptStarted = true; return new Promise(() => {}); },
  });
  await v7.ready;
  await waitFor(() => backendCalls.some(c => c.tag === 'v7' && c.method === 'guest_ready'), 'v7 ready');
  await waitFor(() => v7.hasUnsavedChanges() === true, 'v7 dirty arrived');
  const callsBefore7 = backendCalls.length;
  let v7FirstSettled = false;
  const v7FirstPromise = v7.close().then(() => { v7FirstSettled = true; }, () => { v7FirstSettled = true; });
  await waitFor(() => v7PromptStarted === true, 'v7 prompt started');
  await v7.close({ force: true });
  await v7FirstPromise;
  const v7RemovedAfterForce = document.querySelectorAll('#m7 iframe').length === 0;
  const v7WritesDuringClose = backendCalls.length - callsBefore7;

  // Case 8a: Dirty guest with 200ms autosave timer + 450ms async confirmLeave -> Leave:
  // BEFORE_CLOSE pauses autosave before confirmLeave opens; Leave tears down with ZERO update_document calls!
  const v8a = mountAppView(document.getElementById('m8a'), {
    hostUrl: '/assets/app-view-host/host.html',
    bundle: packs.autosavePause.bundle,
    trust: packs.autosavePause.trust,
    call: makeCall('v8a'),
    confirmLeave: async () => {
      await new Promise(r => setTimeout(r, 450));
      return true;
    },
  });
  await v8a.ready;
  await waitFor(() => backendCalls.some(c => c.tag === 'v8a' && c.method === 'guest_ready'), 'v8a ready');
  await waitFor(() => v8a.hasUnsavedChanges() === true, 'v8a dirty arrived');
  await v8a.close();
  await new Promise(r => setTimeout(r, 100));
  const v8aUpdates = backendCalls.filter(c => c.tag === 'v8a' && c.method === 'update_document').length;
  const v8aRemoved = document.querySelectorAll('#m8a iframe').length === 0;

  // Case 8b: Dirty guest with 200ms autosave timer + 450ms async confirmLeave -> Stay:
  // ZERO update_document calls during the 450ms decision, then Stay sends BEFORE_CLOSE_CANCEL and autosave resumes!
  let v8bUpdatesDuringDecision = -1;
  const v8b = mountAppView(document.getElementById('m8b'), {
    hostUrl: '/assets/app-view-host/host.html',
    bundle: packs.autosavePause.bundle,
    trust: packs.autosavePause.trust,
    call: makeCall('v8b'),
    confirmLeave: async () => {
      await new Promise(r => setTimeout(r, 450));
      v8bUpdatesDuringDecision = backendCalls.filter(c => c.tag === 'v8b' && c.method === 'update_document').length;
      return false;
    },
  });
  await v8b.ready;
  await waitFor(() => backendCalls.some(c => c.tag === 'v8b' && c.method === 'guest_ready'), 'v8b ready');
  await waitFor(() => v8b.hasUnsavedChanges() === true, 'v8b dirty arrived');
  const v8bStayErr = await v8b.close().then(() => null, e => e.code);
  await waitFor(() => backendCalls.some(c => c.tag === 'v8b' && c.method === 'update_document'), 'v8b resumed autosave after Stay');
  const v8bUpdatesAfterStay = backendCalls.filter(c => c.tag === 'v8b' && c.method === 'update_document').length;
  await v8b.close({ force: true });

  // Case 9a: Clean guest with slow beforeClose > timeout -> Stay BEFORE handler finishes fires signal.abort!
  const v9a = mountAppView(document.getElementById('m9a'), {
    hostUrl: '/assets/app-view-host/host.html',
    bundle: packs.slowClean.bundle,
    trust: packs.slowClean.trust,
    call: makeCall('v9a'),
    confirmLeave: () => false,
  });
  await v9a.ready;
  await waitFor(() => backendCalls.some(c => c.tag === 'v9a' && c.method === 'guest_ready'), 'v9a ready');
  const v9aTimeoutErr = await v9a.close({ timeoutMs: 60 }).then(() => null, e => e.code);
  await waitFor(() => backendCalls.some(c => c.tag === 'v9a' && c.method === 'resumed_after_stay'), 'v9a resumed after immediate Stay');
  const v9aResumedAfterStay = backendCalls.some(c => c.tag === 'v9a' && c.method === 'resumed_after_stay');
  await v9a.close({ force: true });

  // Case 9b: Clean guest with slow beforeClose > timeout -> handler finishes ok:true DURING timeout prompt,
  // THEN person chooses Stay -> signal.abort MUST STILL fire so guest recovers!
  let v9bReleaseFinishedBeforeStay = false;
  const v9b = mountAppView(document.getElementById('m9b'), {
    hostUrl: '/assets/app-view-host/host.html',
    bundle: packs.slowClean.bundle,
    trust: packs.slowClean.trust,
    call: makeCall('v9b'),
    confirmLeave: async () => {
      await waitFor(() => backendCalls.some(c => c.tag === 'v9b' && c.method === 'release_done'), 'v9b release_done during prompt');
      await new Promise(r => setTimeout(r, 40));
      v9bReleaseFinishedBeforeStay = true;
      return false;
    },
  });
  await v9b.ready;
  await waitFor(() => backendCalls.some(c => c.tag === 'v9b' && c.method === 'guest_ready'), 'v9b ready');
  const v9bTimeoutErr = await v9b.close({ timeoutMs: 60 }).then(() => null, e => e.code);
  await waitFor(() => backendCalls.some(c => c.tag === 'v9b' && c.method === 'resumed_after_stay'), 'v9b resumed after delayed Stay');
  const v9bResumedAfterStay = backendCalls.some(c => c.tag === 'v9b' && c.method === 'resumed_after_stay');
  await v9b.close({ force: true });

  // Case 10: mounted.send() MUST reject before-close and before-close-cancel so overlapping sends
  // cannot interfere with or evict an active close()'s Stay signal!
  let v10SendRejectedCount = 0;
  let v10CancelRejectedCount = 0;
  const v10 = mountAppView(document.getElementById('m10'), {
    hostUrl: '/assets/app-view-host/host.html',
    bundle: packs.autosavePause.bundle,
    trust: packs.autosavePause.trust,
    call: makeCall('v10'),
    confirmLeave: async () => {
      for (let i = 0; i < 16; i += 1) {
        const err1 = await v10.send({ type: 'chariox.app-view.before-close', id: 100 + i }).then(() => null, e => e.code);
        if (err1 === 'INVALID_HOST_EVENT') v10SendRejectedCount += 1;
        const err2 = await v10.send({ type: 'chariox.app-view.before-close-cancel', id: 100 + i }).then(() => null, e => e.code);
        if (err2 === 'INVALID_HOST_EVENT') v10CancelRejectedCount += 1;
      }
      return false; // Stay on original prompt
    },
  });
  await v10.ready;
  await waitFor(() => backendCalls.some(c => c.tag === 'v10' && c.method === 'guest_ready'), 'v10 ready');
  await waitFor(() => v10.hasUnsavedChanges() === true, 'v10 dirty arrived');
  const v10StayErr = await v10.close().then(() => null, e => e.code);
  await waitFor(() => backendCalls.some(c => c.tag === 'v10' && c.method === 'update_document'), 'v10 original Stay still resumed autosave');
  const v10ResumedAfterStay = backendCalls.some(c => c.tag === 'v10' && c.method === 'update_document');
  await v10.close({ force: true });

  // Case 11: Mutating an event object AFTER mounted.send() (both pre-ready and post-ready) into
  // before-close-cancel MUST NOT cancel a live decision or publish before Leave!
  const preReadyEvent = { type: 'chariox.app-view.navigate', route: 'pre', params: {} };
  const v11 = mountAppView(document.getElementById('m11'), {
    hostUrl: '/assets/app-view-host/host.html',
    bundle: packs.autosavePause.bundle,
    trust: packs.autosavePause.trust,
    call: makeCall('v11'),
    confirmLeave: async () => {
      const postReadyEvent = { type: 'chariox.app-view.navigate', route: 'docs', params: {} };
      const sent = v11.send(postReadyEvent);
      delete postReadyEvent.route;
      delete postReadyEvent.params;
      postReadyEvent.type = 'chariox.app-view.before-close-cancel';
      postReadyEvent.id = 0;
      await sent;
      await new Promise(r => setTimeout(r, 320));
      return true; // Leave
    },
  });
  const preSent = v11.send(preReadyEvent);
  delete preReadyEvent.route;
  delete preReadyEvent.params;
  preReadyEvent.type = 'chariox.app-view.before-close-cancel';
  preReadyEvent.id = 0;
  await v11.ready;
  await preSent;
  await waitFor(() => backendCalls.some(c => c.tag === 'v11' && c.method === 'guest_ready'), 'v11 ready');
  await waitFor(() => v11.hasUnsavedChanges() === true, 'v11 dirty arrived');
  await v11.close();
  const v11UpdatesBeforeLeave = backendCalls.filter(c => c.tag === 'v11' && c.method === 'update_document').length;

  // Case 12: Closing the client MessagePort during a dirty close decision -> Stay detects missing
  // cancel ACK, reattaches a fresh port to the live host iframe, delivers cancel, and guest resumes!
  const OrigMessageChannel = window.MessageChannel;
  const v12Channels = [];
  window.MessageChannel = function InstrumentedMessageChannel() {
    const ch = new OrigMessageChannel();
    v12Channels.push(ch);
    return ch;
  };
  let v12ClosedPort = false;
  const v12 = mountAppView(document.getElementById('m12'), {
    hostUrl: '/assets/app-view-host/host.html',
    bundle: packs.autosavePause.bundle,
    trust: packs.autosavePause.trust,
    call: makeCall('v12'),
    confirmLeave: async () => {
      // Close the original client-side port during the decision!
      v12Channels[0].port1.close();
      v12ClosedPort = true;
      return false; // Stay
    },
  });
  await v12.ready;
  await waitFor(() => backendCalls.some(c => c.tag === 'v12' && c.method === 'guest_ready'), 'v12 ready');
  await waitFor(() => v12.hasUnsavedChanges() === true, 'v12 dirty arrived');
  const v12StayErr = await v12.close().then(() => null, e => e.code);
  window.MessageChannel = OrigMessageChannel;
  await waitFor(() => backendCalls.some(c => c.tag === 'v12' && c.method === 'update_document'), 'v12 resumed after port reattach');
  const v12ResumedAfterPortLoss = backendCalls.some(c => c.tag === 'v12' && c.method === 'update_document');
  await v12.close({ force: true });

  // Case 13: Reloading the static host iframe during a dirty close decision -> client reattaches
  // guest frame and delivers the in-memory recovery snapshot via onHandoff, keeping guest alive on Stay!
  const v13 = mountAppView(document.getElementById('m13'), {
    hostUrl: '/assets/app-view-host/host.html',
    bundle: packs.autosavePause.bundle,
    trust: packs.autosavePause.trust,
    call: makeCall('v13'),
    confirmLeave: async () => {
      document.querySelector('#m13 iframe').contentWindow.location.reload();
      await waitFor(() => backendCalls.some(c => c.tag === 'v13' && c.method === 'recovered_after_host_reload'), 'v13 recovered draft after host reload');
      return false; // Stay
    },
  });
  await v13.ready;
  await waitFor(() => backendCalls.some(c => c.tag === 'v13' && c.method === 'guest_ready'), 'v13 ready');
  await waitFor(() => v13.hasUnsavedChanges() === true, 'v13 dirty arrived');
  const v13StayErr = await v13.close().then(() => null, e => e.code);
  const v13RecoveredDraft = backendCalls.some(c => c.tag === 'v13' && c.method === 'recovered_after_host_reload');
  const v13GuestAliveAfterReload = document.querySelectorAll('#m13 iframe').length === 1;
  await v13.close({ force: true });

  // Case 14: Dropping before-close-cancelled ACKs on client port -> guest receives before-close-cancel
  // but stays frozen without before-close-resume; client times out with VIEW_DISCONNECTED and sends
  // host-disconnected; guest NEVER resumes or publishes update_document!
  let v14DroppedAcks = 0;
  window.MessageChannel = function DropCancelAckMessageChannel() {
    const ch = new OrigMessageChannel();
    const origAdd = ch.port1.addEventListener.bind(ch.port1);
    ch.port1.addEventListener = (type, listener, options) => {
      if (type === 'message' && typeof listener === 'function') {
        return origAdd(type, event => {
          if (event.data?.type === 'chariox.app-view.before-close-cancelled') {
            v14DroppedAcks += 1;
            return;
          }
          listener(event);
        }, options);
      }
      return origAdd(type, listener, options);
    };
    return ch;
  };
  const v14 = mountAppView(document.getElementById('m14'), {
    hostUrl: '/assets/app-view-host/host.html',
    bundle: packs.autosavePause.bundle,
    trust: packs.autosavePause.trust,
    call: makeCall('v14'),
    confirmLeave: async () => false, // Stay
  });
  await v14.ready;
  await waitFor(() => backendCalls.some(c => c.tag === 'v14' && c.method === 'guest_ready'), 'v14 ready');
  await waitFor(() => v14.hasUnsavedChanges() === true, 'v14 dirty arrived');
  const v14CloseErr = await v14.close().then(() => null, e => e.code);
  window.MessageChannel = OrigMessageChannel;
  await new Promise(r => setTimeout(r, 320));
  const v14Updates = backendCalls.filter(c => c.tag === 'v14' && c.method === 'update_document').length;
  const v14SawDisconnected = backendCalls.some(c => c.tag === 'v14' && c.method === 'disconnected_after_close_abort');
  await v14.close({ force: true });

  // Case 15: Reloading host iframe AFTER Stay -> client MUST NOT replay obsolete pre-Stay
  // recovery snapshot; it sends host_reloaded_unavailable (draft: null) instead!
  const v15 = mountAppView(document.getElementById('m15'), {
    hostUrl: '/assets/app-view-host/host.html',
    bundle: packs.autosavePause.bundle,
    trust: packs.autosavePause.trust,
    call: makeCall('v15'),
    confirmLeave: async () => false, // Stay
  });
  await v15.ready;
  await waitFor(() => backendCalls.some(c => c.tag === 'v15' && c.method === 'guest_ready'), 'v15 ready');
  await waitFor(() => v15.hasUnsavedChanges() === true, 'v15 dirty arrived');
  const v15StayErr = await v15.close().then(() => null, e => e.code);
  // Immediately reload the host iframe after Stay while view is still dirty!
  document.querySelector('#m15 iframe').contentWindow.location.reload();
  await waitFor(() => backendCalls.some(c => c.tag === 'v15' && c.method === 'host_reloaded_unavailable'), 'v15 host_reloaded_unavailable');
  const v15SawUnavailable = backendCalls.some(c => c.tag === 'v15' && c.method === 'host_reloaded_unavailable');
  const v15ReplayedStaleDraft = backendCalls.some(c => c.tag === 'v15' && c.method === 'recovered_after_host_reload');
  await v15.close({ force: true });

  // Case 16: Slow host iframe reloads across the full timing band (600, 700, 800, 900 ms at
  // Stay=150 ms; 900 ms at Stay=400 ms; plus 1400 ms awaitingReconnect):
  // - Whenever the reloaded host finishes during abort() (600..900 ms), abort() MUST adopt the
  //   reattached channel, return CLOSE_ABORTED, recover the draft, and NEVER send host-disconnected!
  // - When a very slow reload (1400 ms) lands after abort() times out, awaitingReconnect STILL
  //   recovers the draft with dirty preserved and ZERO host-disconnected sent to the new guest!
  const v16Results = [];
  const slowReloadSpecs = [
    { label: '600ms-stay150', slowMs: 600, stayDelayMs: 150, mustBeCloseAborted: true },
    { label: '700ms-stay150', slowMs: 700, stayDelayMs: 150, mustBeCloseAborted: true },
    { label: '800ms-stay150', slowMs: 800, stayDelayMs: 150, mustBeCloseAborted: true },
    { label: '900ms-stay150', slowMs: 900, stayDelayMs: 150, mustBeCloseAborted: true },
    { label: '900ms-stay400', slowMs: 900, stayDelayMs: 400, mustBeCloseAborted: true },
    { label: '1400ms-stay150', slowMs: 1400, stayDelayMs: 150, mustBeCloseAborted: false },
  ];
  for (const spec of slowReloadSpecs) {
    const tag = 'v16-' + spec.label;
    const container = document.getElementById('m16');
    container.textContent = '';
    const v = mountAppView(container, {
      hostUrl: '/assets/app-view-host/host.html',
      bundle: packs.autosavePause.bundle,
      trust: packs.autosavePause.trust,
      call: makeCall(tag),
      confirmLeave: async () => {
        await fetch('/set-slow-host?ms=' + spec.slowMs);
        container.querySelector('iframe').contentWindow.location.reload();
        await new Promise(r => setTimeout(r, spec.stayDelayMs));
        return false; // Stay while host.html is still streaming!
      },
    });
    await v.ready;
    await waitFor(() => backendCalls.some(c => c.tag === tag && c.method === 'guest_ready'), tag + ' ready');
    await waitFor(() => v.hasUnsavedChanges() === true, tag + ' dirty arrived');
    const closeErr = await v.close().then(() => null, e => e.code);
    await waitFor(() => backendCalls.some(c => c.tag === tag && c.method === 'recovered_after_host_reload'), tag + ' recovered draft');
    // Give any stray host-disconnected message time to surface if buggy.
    await new Promise(r => setTimeout(r, 80));
    v16Results.push({
      label: spec.label,
      mustBeCloseAborted: spec.mustBeCloseAborted,
      closeErr,
      recovered: backendCalls.some(c => c.tag === tag && c.method === 'recovered_after_host_reload'),
      unavailable: backendCalls.some(c => c.tag === tag && c.method === 'host_reloaded_unavailable'),
      sawDisconnected: backendCalls.some(c => c.tag === tag && c.method === 'disconnected_after_close_abort'),
      dirtyAfter: v.hasUnsavedChanges(),
      updates: backendCalls.filter(c => c.tag === tag && c.method === 'update_document').length,
    });
    await v.close({ force: true });
  }

  // Case 17: A built-in App's theme survives a host reload. The reattach carries the latest theme (set after
  // mount, not the first one), and a theme set after the reload still reaches the new host.
  const v17 = mountAppView(document.getElementById('m17'), {
    hostUrl: '/assets/app-view-host/host.html',
    bundle: packs.clean.bundle,
    trust: packs.clean.trust,
    allowedOrigins: [],
    theme: { base: 'dark', tokens: {} },
    call: makeCall('v17'),
  });
  await v17.ready;
  await waitFor(() => backendCalls.some(c => c.tag === 'v17' && c.method === 'guest_ready'), 'v17 ready');
  const v17Host = document.querySelector('#m17 iframe');
  const v17Scheme = () => v17Host.contentDocument?.documentElement.style.colorScheme ?? '';
  const v17Before = v17Scheme();
  await v17.setTheme({ base: 'light', tokens: {} });
  v17Host.contentWindow.location.reload();
  await waitFor(() => backendCalls.filter(c => c.tag === 'v17' && c.method === 'guest_ready').length === 2, 'v17 guest reloaded');
  const v17AfterReload = v17Scheme();
  await v17.setTheme({ base: 'dark', tokens: {} });
  await waitFor(() => v17Scheme() === 'dark', 'v17 theme push reaches the reloaded host');
  const v17AfterSecondSet = v17Scheme();
  await v17.close({ force: true });

  await fetch('/report', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({
      ok: true,
      v17Before,
      v17AfterReload,
      v17AfterSecondSet,
      v1BeforeUnloadPrevented,
      prompts1,
      stayErr1,
      v1StillMountedAfterStay,
      v1StillDirtyAfterStay,
      v1RemovedAfterLeave,
      v1WritesDuringClose,
      prompts2,
      stayErr2,
      v2StillMountedAfterStay,
      v2DirtyAfterAsync,
      v2RemovedAfterLeave,
      v2WritesDuringClose,
      prompts3,
      timeoutErr3,
      v3StillMountedAfterStay,
      v3RemovedAfterLeave,
      prompts4,
      v4Removed,
      v4WritesDuringClose,
      v5MissingErr,
      v5StillMounted,
      v5StillDirty,
      v5RetryPrompted,
      v5RemovedAfterLeave,
      v5WritesDuringClose,
      v6ThrowErr,
      v6StillMounted,
      v6StillDirty,
      v6RetryPrompted,
      v6RemovedAfterLeave,
      v6WritesDuringClose,
      v7FirstSettled,
      v7RemovedAfterForce,
      v7WritesDuringClose,
      v8aUpdates,
      v8aRemoved,
      v8bUpdatesDuringDecision,
      v8bStayErr,
      v8bUpdatesAfterStay,
      v9aTimeoutErr,
      v9aResumedAfterStay,
      v9bReleaseFinishedBeforeStay,
      v9bTimeoutErr,
      v9bResumedAfterStay,
      v10SendRejectedCount,
      v10CancelRejectedCount,
      v10StayErr,
      v10ResumedAfterStay,
      v11UpdatesBeforeLeave,
      v12ClosedPort,
      v12StayErr,
      v12ResumedAfterPortLoss,
      v13StayErr,
      v13RecoveredDraft,
      v13GuestAliveAfterReload,
      v14DroppedAcks,
      v14CloseErr,
      v14Updates,
      v14SawDisconnected,
      v15StayErr,
      v15SawUnavailable,
      v15ReplayedStaleDraft,
      v16Results,
    }),
  });
}
run().catch(async error => {
  await fetch('/report', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ ok: false, error: String(error?.stack ?? error) }),
  });
});
</script></body></html>`;

  let nextSlowHostMs = 0;
  const appServer = createServer((req, res) => {
    const parsedUrl = new URL(req.url, 'http://127.0.0.1');
    const path = parsedUrl.pathname;
    if (path === '/set-slow-host') {
      nextSlowHostMs = Number(parsedUrl.searchParams.get('ms') || 0);
      res.end('ok');
      return;
    }
    if (path === '/report' && req.method === 'POST') {
      const chunks = [];
      req.on('data', c => chunks.push(c));
      req.on('end', () => {
        res.end('ok');
        try { resolveReport(JSON.parse(Buffer.concat(chunks).toString('utf8'))); }
        catch (err) { rejectReport(err); }
      });
      return;
    }
    res.setHeader('Cache-Control', 'no-store');
    res.setHeader('X-DNS-Prefetch-Control', 'off');
    if (path === '/assets/app-view-host/host.html') {
      res.setHeader('Content-Type', 'text/html');
      res.setHeader('Content-Security-Policy', hostPolicy + "; frame-ancestors 'self'");
      const delayMs = nextSlowHostMs;
      nextSlowHostMs = 0;
      if (delayMs > 0) {
        // Stream first bytes immediately so Chrome commits navigation and destroys the old guest,
        // then finish streaming after delayMs to exercise Stay during a slow host reload!
        res.write(hostHtml.slice(0, 64));
        setTimeout(() => { if (!res.writableEnded) res.end(hostHtml.slice(64)); }, delayMs);
        return;
      }
      res.end(hostHtml);
      return;
    }
    if (path === '/assets/app-view-host/client.mjs') {
      res.setHeader('Content-Type', 'text/javascript');
      res.end(clientSrc);
      return;
    }
    if (path === '/assets/app-view-host/call-bridge.mjs') {
      res.setHeader('Content-Type', 'text/javascript');
      res.end(bridgeSrc);
      return;
    }
    if (path === '/harness.html') {
      res.setHeader('Content-Type', 'text/html');
      res.end(harnessHtml);
      return;
    }
    res.writeHead(404);
    res.end();
  });
  await new Promise(resolve => appServer.listen(0, '127.0.0.1', resolve));
  const harnessUrl = `http://127.0.0.1:${appServer.address().port}/harness.html`;
  t.after(() => new Promise(resolve => { appServer.closeAllConnections?.(); appServer.close(resolve); }));
  const profileDir = await mkdtemp(join(tmpdir(), 'chariox-leave-decision-chrome-'));
  const stderrLines = [];
  let chrome = null;

  t.after(async () => {
    if (chrome && chrome.exitCode === null) {
      chrome.kill('SIGTERM');
      await new Promise(resolve => {
        const timer = setTimeout(() => { if (chrome.exitCode === null) chrome.kill('SIGKILL'); resolve(); }, 2000);
        chrome.once('exit', () => { clearTimeout(timer); resolve(); });
      });
    }
    await rm(profileDir, { recursive: true, force: true }).catch(() => { /* best-effort temp cleanup */ });
  });

  const args = [
    '--headless=new',
    `--user-data-dir=${profileDir}`,
    '--disable-gpu',
    ...(process.getuid?.() === 0 ? ['--no-sandbox', '--disable-dev-shm-usage'] : []),
    ...clientViewChromiumArgs,
    harnessUrl,
  ];
  chrome = spawn(chromePath, args, { stdio: ['ignore', 'ignore', 'pipe'] });
  chrome.stderr.on('data', chunk => {
    if (stderrLines.length < 40) stderrLines.push(chunk.toString('utf8'));
  });

  let timeoutId;
  const timeout = new Promise((_, reject) => {
    timeoutId = setTimeout(() => reject(new Error(`Chrome leave-decision harness timed out. stderr:\n${stderrLines.join('')}`)), 35000);
  });
  let report;
  try {
    report = await Promise.race([reportPromise, timeout]);
  } finally {
    clearTimeout(timeoutId);
  }

  assert.equal(report.ok, true, `Browser leave-decision harness failed: ${report.error ?? 'unknown'}`);
  // 1. Dirty-only
  assert.equal(report.v1BeforeUnloadPrevented, true);
  assert.equal(report.prompts1.length, 2);
  assert.equal(report.prompts1[0].dirty, true);
  assert.equal(report.stayErr1, 'CLOSE_ABORTED');
  assert.equal(report.v1StillMountedAfterStay, true);
  assert.equal(report.v1StillDirtyAfterStay, true);
  assert.equal(report.v1RemovedAfterLeave, true);
  assert.equal(report.v1WritesDuringClose, 0);
  // 2. Async dirty after handler
  assert.equal(report.prompts2.length, 2);
  assert.equal(report.prompts2[0].dirty, true);
  assert.equal(report.stayErr2, 'CLOSE_ABORTED');
  assert.equal(report.v2StillMountedAfterStay, true);
  assert.equal(report.v2DirtyAfterAsync, true);
  assert.equal(report.v2RemovedAfterLeave, true);
  assert.equal(report.v2WritesDuringClose, 0);
  // 3. Stalled callback -> timeout -> confirmed Leave tears down via force close
  assert.equal(report.prompts3.length, 2);
  assert.equal(report.prompts3[0].timedOut, true);
  assert.equal(report.timeoutErr3, 'CLOSE_TIMEOUT');
  assert.equal(report.v3StillMountedAfterStay, true);
  assert.equal(report.v3RemovedAfterLeave, true);
  // 4. Clean close -> no leave prompt, zero writes
  assert.equal(report.prompts4.length, 0);
  assert.equal(report.v4Removed, true);
  assert.equal(report.v4WritesDuringClose, 0);
  // 5. Missing confirmLeave -> fails closed with CLOSE_ABORTED (never hangs), keeps frame + dirty, allows later Leave
  assert.equal(report.v5MissingErr?.code, 'CLOSE_ABORTED');
  assert.equal(report.v5MissingErr?.message, 'You have unsaved changes');
  assert.equal(report.v5StillMounted, true);
  assert.equal(report.v5StillDirty, true);
  assert.equal(report.v5RetryPrompted, true);
  assert.equal(report.v5RemovedAfterLeave, true);
  assert.equal(report.v5WritesDuringClose, 0);
  // 6. Synchronously throwing confirmLeave -> treated as Stay (CLOSE_ABORTED), never hangs, allows later Leave
  assert.equal(report.v6ThrowErr?.code, 'CLOSE_ABORTED');
  assert.equal(report.v6ThrowErr?.message, 'You have unsaved changes');
  assert.equal(report.v6StillMounted, true);
  assert.equal(report.v6StillDirty, true);
  assert.equal(report.v6RetryPrompted, true);
  assert.equal(report.v6RemovedAfterLeave, true);
  assert.equal(report.v6WritesDuringClose, 0);
  // 7. Force close during pending confirmLeave tears down immediately and settles the earlier close promise
  assert.equal(report.v7FirstSettled, true);
  assert.equal(report.v7RemovedAfterForce, true);
  assert.equal(report.v7WritesDuringClose, 0);
  // 8a. Dirty autosave paused across 450ms (> 200ms debounce) confirmLeave -> Leave writes nothing
  assert.equal(report.v8aUpdates, 0);
  assert.equal(report.v8aRemoved, true);
  // 8b. Dirty autosave paused across 450ms confirmLeave -> Stay resumes and publishes after cancel
  assert.equal(report.v8bUpdatesDuringDecision, 0);
  assert.equal(report.v8bStayErr, 'CLOSE_ABORTED');
  assert.equal(report.v8bUpdatesAfterStay, 1);
  // 9a. Clean slow beforeClose timeout -> Stay BEFORE ok:true completes aborts signal so guest recovers
  assert.equal(report.v9aTimeoutErr, 'CLOSE_TIMEOUT');
  assert.equal(report.v9aResumedAfterStay, true);
  // 9b. Clean slow beforeClose timeout -> ok:true completes DURING prompt, THEN Stay still aborts signal so guest recovers
  assert.equal(report.v9bReleaseFinishedBeforeStay, true);
  assert.equal(report.v9bTimeoutErr, 'CLOSE_TIMEOUT');
  assert.equal(report.v9bResumedAfterStay, true);
  // 10. mounted.send() rejects close lifecycle events so overlapping sends cannot evict or strand Stay
  assert.equal(report.v10SendRejectedCount, 16);
  assert.equal(report.v10CancelRejectedCount, 16);
  assert.equal(report.v10StayErr, 'CLOSE_ABORTED');
  assert.equal(report.v10ResumedAfterStay, true);
  // 11. Mutating an event object after send() (pre-ready & post-ready) cannot cancel a live close decision
  assert.equal(report.v11UpdatesBeforeLeave, 0);
  // 12. Closed MessagePort during close decision reattaches on Stay so guest recovers instead of stranding
  assert.equal(report.v12ClosedPort, true);
  assert.equal(report.v12StayErr, 'CLOSE_ABORTED');
  assert.equal(report.v12ResumedAfterPortLoss, true);
  // 13. Host iframe reload during dirty close decision reattaches guest & delivers in-memory recovery snapshot
  assert.equal(report.v13StayErr, 'CLOSE_ABORTED');
  assert.equal(report.v13RecoveredDraft, true);
  assert.equal(report.v13GuestAliveAfterReload, true);
  assert.deepEqual([report.v17Before, report.v17AfterReload, report.v17AfterSecondSet], ['dark', 'light', 'dark']);
  // 14. Dropped before-close-cancelled ACKs keep guest frozen on 2-phase Stay, reject with VIEW_DISCONNECTED, zero writes
  assert.ok(report.v14DroppedAcks >= 1, 'guest emitted cancel ACK that client dropped');
  assert.equal(report.v14CloseErr, 'VIEW_DISCONNECTED');
  assert.equal(report.v14Updates, 0);
  assert.equal(report.v14SawDisconnected, true);
  // 15. Host iframe reload AFTER Stay never replays obsolete pre-Stay snapshot; delivers host_reloaded_unavailable
  assert.equal(report.v15StayErr, 'CLOSE_ABORTED');
  assert.equal(report.v15SawUnavailable, true);
  assert.equal(report.v15ReplayedStaleDraft, false);
  // 16. Slow host reloads (600/700/800/900 ms at Stay=150 ms, 900 ms at Stay=400 ms, and 1400 ms)
  // MUST recover the draft, keep dirty=true, perform zero writes, NEVER send host-disconnected to
  // the healthy reloaded view, and return CLOSE_ABORTED for the entire 600–900 ms band!
  assert.equal(report.v16Results.length, 6);
  for (const r of report.v16Results) {
    if (r.mustBeCloseAborted) {
      assert.equal(r.closeErr, 'CLOSE_ABORTED', `${r.label}: expected CLOSE_ABORTED, got ${r.closeErr}`);
    } else {
      assert.ok(['CLOSE_ABORTED', 'VIEW_DISCONNECTED'].includes(r.closeErr), `${r.label}: unexpected ${r.closeErr}`);
    }
    assert.equal(r.recovered, true, `${r.label}: must recover draft`);
    assert.equal(r.unavailable, false, `${r.label}: must never send host_reloaded_unavailable`);
    assert.equal(r.sawDisconnected, false, `${r.label}: healthy reloaded view must never receive host-disconnected`);
    assert.equal(r.dirtyAfter, true, `${r.label}: must preserve hasUnsavedChanges`);
    assert.equal(r.updates, 0, `${r.label}: must perform zero writes`);
  }
});
