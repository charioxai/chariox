// Row 1720: a page whose server answers later than one browser request may take is still loading for an agent, as it is
// for a person. The agent is told so and waits for the page. Real Chromium and the real host.
import test from 'node:test';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createServer } from 'node:http';
import { mkdtemp, mkdir, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { KernelBrowserHost } from './kernel-browser-host.mjs';
import { connectCdpPipe } from './kernel-browser-cdp-pipe.mjs';

const SLOW_MS = 9_000;

function chromium(root) {
  return {
    child: null,
    async start() {
      const profile = path.join(root, 'profile');
      await mkdir(profile, { recursive: true, mode: 0o700 });
      this.child = spawn(process.env.CHARIOX_KERNEL_BROWSER_EXECUTABLE, [`--user-data-dir=${profile}`, '--remote-debugging-pipe', '--no-first-run',
        '--no-default-browser-check', '--headless=new', '--no-sandbox', 'about:blank'], { stdio: ['ignore', 'ignore', 'ignore', 'pipe', 'pipe'] });
      const connection = connectCdpPipe(this.child.stdio[3], this.child.stdio[4]);
      this.child.once('exit', () => { void connection.close(); });
      await connection.send('Browser.getVersion', {}, undefined, { timeoutMs: 20_000 });
      return connection;
    },
    async stop() {
      const child = this.child;
      this.child = null;
      if (child && child.exitCode === null && child.signalCode === null) { child.kill('SIGKILL'); await new Promise(resolve => child.once('exit', resolve)); }
    },
  };
}

async function stack(t) {
  const root = await mkdtemp(path.join(tmpdir(), 'chariox-slow-page-'));
  const asked = [];
  const server = createServer((request, response) => {
    asked.push(request.url);
    if (request.url === '/empty') return void response.writeHead(204).end();
    setTimeout(() => response.writeHead(200, { 'content-type': 'text/html' }).end(`<title>${request.url}</title><h1>words of ${request.url}</h1>`), request.url === '/slow' ? SLOW_MS : 0);
  });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  const host = new KernelBrowserHost(root, { chromium: chromium(root) });
  t.after(async () => { await host.stop(); server.closeAllConnections(); server.close(); await rm(root, { recursive: true, force: true, maxRetries: 5 }); });
  const origin = `http://127.0.0.1:${server.address().port}`, agent = { focused_agent: true };
  return { host, asked, origin, agent };
}

for (const way of ['navigate', 'open']) test(`an agent's ${way} to a slow page answers "still loading", and wait ends when the page is there`, { timeout: 60_000 }, async t => {
  const { host, asked, origin, agent } = await stack(t);
  const first = await host.request({ op: 'open', url: `${origin}/first`, ...agent });
  const started = Date.now();
  const reply = way === 'open'
    ? await host.request({ op: 'open', url: `${origin}/slow`, ...agent })
    : await host.request({ op: 'navigate', tab_id: first.tab_id, generation: first.generation, url: `${origin}/slow`, ...agent });
  const target = { tab_id: way === 'open' ? reply.tab_id : first.tab_id, generation: first.generation, ...agent };
  assert.equal(reply.still_loading, true);
  assert.equal(reply.load_failed, undefined, 'a slow server is no failed page');
  assert.ok(Date.now() - started < 6_500, 'the answer comes before the page');

  // Chrome names the new address at once; neither condition is met before the page is there.
  const looked = Date.now();
  const early = await host.request({ op: 'wait', url_contains: '/slow', timeout_ms: 500, ...target });
  assert.equal(early.matched, false, 'the address alone is not the page');
  assert.ok(Date.now() - looked < 1_500, 'a look at a page that has not arrived holds nobody up');
  const text = await host.request({ op: 'wait', text: 'words of /slow', timeout_ms: 15_000, ...target });
  assert.equal(text.matched, true);
  assert.ok(Date.now() - started >= SLOW_MS);
  assert.equal((await host.request({ op: 'wait', url_contains: '/slow', timeout_ms: 2000, ...target })).matched, true);
  assert.equal(asked.filter(url => url === '/slow').length, 1, 'the page is asked for once');
});

test('an agent leaves a slow page for another address at once', { timeout: 60_000 }, async t => {
  const { host, origin, agent } = await stack(t);
  const first = await host.request({ op: 'open', url: `${origin}/first`, ...agent });
  const target = { tab_id: first.tab_id, generation: first.generation, ...agent };
  assert.equal((await host.request({ op: 'navigate', url: `${origin}/slow`, ...target })).still_loading, true);
  const started = Date.now();
  const reply = await host.request({ op: 'navigate', url: `${origin}/other`, ...target });
  assert.equal(reply.still_loading, undefined);
  assert.ok(Date.now() - started < 1_500, 'the slow page holds nothing up');
  assert.equal((await host.request({ op: 'wait', text: 'words of /other', timeout_ms: 3_000, ...target })).matched, true);
});

test('an empty answer keeps the page, and a wait on it goes on as before', { timeout: 60_000 }, async t => {
  const { host, origin, agent } = await stack(t);
  const first = await host.request({ op: 'open', url: `${origin}/first`, ...agent });
  const target = { tab_id: first.tab_id, generation: first.generation, ...agent };
  await host.request({ op: 'navigate', url: `${origin}/empty`, ...target }).catch(() => {});
  assert.equal(host.browser.arrivingTargets.size, 0);
  assert.equal((await host.request({ op: 'wait', text: 'words of /first', timeout_ms: 3_000, ...target })).matched, true);
  assert.equal((await host.request({ op: 'wait', url_contains: '/first', timeout_ms: 1_000, ...target })).matched, true);
});
