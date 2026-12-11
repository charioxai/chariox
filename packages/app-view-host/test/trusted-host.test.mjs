// App trust tiers (owner decision 2026-12-05): a trusted App's window, in an ordinary browser, reaches
// exactly the origins the kernel sent and nothing else; the AV1 host cannot be widened by the same list.
import test from 'node:test';
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createServer as createHttpsServer } from 'node:https';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { packView } from '../pack.mjs';
import { HOST_CSP, TRUSTED_HOST_CSP } from '../document.mjs';
import { buildHostHtml, hostPolicyOf } from './host-document.mjs';

const pkgRoot = fileURLToPath(new URL('..', import.meta.url));
const chromePath = [process.env.CHARIOX_TEST_CHROME, '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
  '/opt/google/chrome/chrome', '/usr/bin/google-chrome', '/usr/bin/chromium', '/usr/bin/chromium-browser'].filter(Boolean).find(existsSync);
const openssl = spawnSync('openssl', ['version']).status === 0;

async function listen(server) {
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  return server.address().port;
}
const stop = server => new Promise(resolve => { server.closeAllConnections?.(); server.close(resolve); });

// One self-signed certificate for 127.0.0.1; the browser is told to accept it.
async function certificate(dir) {
  const key = join(dir, 'key.pem'), cert = join(dir, 'cert.pem');
  const made = spawnSync('openssl', ['req', '-x509', '-newkey', 'ec', '-pkeyopt', 'ec_paramgen_curve:prime256v1', '-nodes', '-days', '1',
    '-subj', '/CN=127.0.0.1', '-addext', 'subjectAltName=IP:127.0.0.1', '-keyout', key, '-out', cert], { stdio: 'ignore' });
  assert.equal(made.status, 0, 'openssl made the test certificate');
  return { key: await readFile(key), cert: await readFile(cert) };
}

// Counts requests; answers any origin so a successful read proves the request was allowed.
function receiver(tls) {
  const hits = [];
  const handler = (req, res) => { hits.push(req.url); res.setHeader('Access-Control-Allow-Origin', '*'); res.end('reached'); };
  return { hits, server: tls ? createHttpsServer(tls, handler) : createServer(handler) };
}

const probeScript = targets => `
const targets = ${JSON.stringify(targets)};
const results = {};
for (const [name, url] of Object.entries(targets)) {
  try { results[name] = await (await fetch(url)).text(); } catch (error) { results[name] = 'blocked:' + error.name; }
}
const violations = [];
addEventListener('securitypolicyviolation', event => violations.push(event.violatedDirective + ' ' + event.blockedURI));
await new Promise(resolve => {
  const image = new Image();
  image.onload = image.onerror = resolve;
  image.src = targets.undeclared + '?image';
});
await new Promise(resolve => setTimeout(resolve, 100));
await window.chariox.call('probe', { results, violations });
`;

async function runHarness(t, { hostHtml, allowedOrigins, targets }) {
  const keyPair = await crypto.subtle.generateKey('Ed25519', true, ['sign', 'verify']);
  const packed = await packView({ schema: 'chariox.app.v2', appContractVersion: 2, publisher: { id: 'com.chariox', keyId: 'builtin-1' }, ui: { entry: 'ui/index.html' } },
    { schema: 'chariox.app-view-source.v1', rootId: 'app', script: probeScript(targets), style: '' }, keyPair);
  const [clientSrc, bridgeSrc] = await Promise.all(['client.mjs', 'call-bridge.mjs'].map(file => readFile(join(pkgRoot, file), 'utf8')));
  const harness = `<!doctype html><meta charset="utf-8"><body><div id="mount"></div><script type="module">
import { mountAppView } from '/assets/app-view-host/client.mjs';
const packed = ${JSON.stringify(packed)};
const report = body => fetch('/report', { method: 'POST', body: JSON.stringify(body) });
const view = mountAppView(document.getElementById('mount'), {
  hostUrl: '/assets/app-view-host/host.html', bundle: packed.bundle, trust: packed.trust, allowedOrigins: ${JSON.stringify(allowedOrigins)},
  call: async (method, input) => { if (method === 'probe') { await report({ ok: true, ...input }); return {}; } throw new Error(method); },
});
view.ready.catch(error => report({ ok: false, error: String(error) }));
</script>`;
  let resolveReport;
  const reported = new Promise(resolve => { resolveReport = resolve; });
  const app = createServer((req, res) => {
    const path = new URL(req.url, 'http://127.0.0.1').pathname;
    res.setHeader('Cache-Control', 'no-store');
    if (path === '/report') {
      const chunks = [];
      req.on('data', chunk => chunks.push(chunk));
      req.on('end', () => { res.end(); resolveReport(JSON.parse(Buffer.concat(chunks).toString('utf8'))); });
      return;
    }
    const body = { '/': harness, '/assets/app-view-host/host.html': hostHtml, '/assets/app-view-host/client.mjs': clientSrc,
      '/assets/app-view-host/call-bridge.mjs': bridgeSrc }[path];
    if (body === undefined) { res.writeHead(404); res.end(); return; }
    res.setHeader('Content-Type', path.endsWith('.mjs') ? 'text/javascript' : 'text/html');
    if (path.endsWith('host.html')) res.setHeader('Content-Security-Policy', hostPolicyOf(hostHtml) + "; frame-ancestors 'self'");
    res.end(body);
  });
  const port = await listen(app);
  t.after(() => stop(app));
  const profile = await mkdtemp(join(tmpdir(), 'chariox-trusted-'));
  // An ordinary browser: none of the AV1 restricted launch flags.
  const chrome = spawn(chromePath, ['--headless=new', `--user-data-dir=${profile}`, '--disable-gpu', '--ignore-certificate-errors', ...(process.env.TRUSTED_DEBUG ? ['--enable-logging=stderr', '--v=0'] : []),
    ...(process.getuid?.() === 0 ? ['--no-sandbox', '--disable-dev-shm-usage'] : []), `http://127.0.0.1:${port}/`], { stdio: ['ignore', 'ignore', process.env.TRUSTED_DEBUG ? 'inherit' : 'ignore'] });
  t.after(async () => {
    if (chrome.exitCode === null) {
      chrome.kill('SIGTERM');
      await new Promise(resolve => chrome.once('exit', resolve));
    }
    await rm(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
  });
  let timer;
  try {
    return await Promise.race([reported, new Promise((_, reject) => { timer = setTimeout(() => reject(new Error('Chrome harness timed out')), 20000); })]);
  } finally { clearTimeout(timer); }
}

async function receivers(t) {
  const dir = await mkdtemp(join(tmpdir(), 'chariox-tls-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const tls = await certificate(dir);
  const declared = receiver(tls), undeclared = receiver(tls), plain = receiver(null);
  const ports = await Promise.all([declared, undeclared, plain].map(r => listen(r.server)));
  t.after(() => Promise.all([declared, undeclared, plain].map(r => stop(r.server))));
  const targets = { declared: `https://127.0.0.1:${ports[0]}/declared`, undeclared: `https://127.0.0.1:${ports[1]}/undeclared`,
    plain: `http://127.0.0.1:${ports[2]}/plain` };
  return { declared, undeclared, plain, targets, allowedOrigins: [`https://127.0.0.1:${ports[0]}`] };
}

test('a trusted App window reaches its declared origin and no other', { skip: !chromePath || !openssl }, async t => {
  const r = await receivers(t);
  const hostHtml = await buildHostHtml(TRUSTED_HOST_CSP);
  assert.equal(hostPolicyOf(hostHtml), TRUSTED_HOST_CSP);
  const report = await runHarness(t, { hostHtml, allowedOrigins: r.allowedOrigins, targets: r.targets });
  assert.equal(report.ok, true, report.error);
  assert.equal(report.results.declared, 'reached');
  assert.deepEqual(r.declared.hits, ['/declared']);
  assert.match(report.results.undeclared, /^blocked:/);
  assert.match(report.results.plain, /^blocked:/);
  assert.deepEqual([r.undeclared.hits, r.plain.hits], [[], []], 'no request reached an undeclared host');
  assert.ok(report.violations.some(line => line.startsWith('img-src')), 'the undeclared image was refused by policy');
});

test('the AV1 host ignores an allowed-origin list: an untrusted App still reaches nothing', { skip: !chromePath || !openssl }, async t => {
  const r = await receivers(t);
  const hostHtml = await buildHostHtml(HOST_CSP);
  const report = await runHarness(t, { hostHtml, allowedOrigins: r.allowedOrigins, targets: r.targets });
  assert.equal(report.ok, true, report.error);
  for (const name of ['declared', 'undeclared', 'plain']) assert.match(report.results[name], /^blocked:/, name);
  assert.deepEqual([r.declared.hits, r.undeclared.hits, r.plain.hits], [[], [], []]);
});

test('host documents carry only the two known policies', async () => {
  await assert.rejects(buildHostHtml("default-src *"), /Unknown App host policy/);
});
