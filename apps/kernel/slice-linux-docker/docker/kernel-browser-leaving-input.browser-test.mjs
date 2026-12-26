// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Rows 1667 & 1768: plain Chrome keeps the current page usable while a slow next page loads.
// Real Chromium + real KernelBrowserHost + real BrowserControllerStdioServer barrier.
import test from 'node:test';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createServer } from 'node:http';
import { mkdtemp, mkdir, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { PassThrough } from 'node:stream';
import { createInterface } from 'node:readline';
import { createInflateRaw, constants as zlibConstants } from 'node:zlib';
import { BrowserControllerStdioServer } from './browser-controller.mjs';
import { KernelBrowserHost, scheduleHostRequest } from './kernel-browser-host.mjs';
import { connectCdpPipe } from './kernel-browser-cdp-pipe.mjs';

function chromium(root) {
  return {
    child: null,
    async start() {
      const profile = path.join(root, 'profile');
      await mkdir(profile, { recursive: true, mode: 0o700 });
      this.child = spawn(process.env.CHARIOX_KERNEL_BROWSER_EXECUTABLE, [
        `--user-data-dir=${profile}`, '--remote-debugging-pipe', '--no-first-run',
        '--no-default-browser-check', '--headless=new', '--no-sandbox', 'about:blank',
      ], { stdio: ['ignore', 'ignore', 'ignore', 'pipe', 'pipe'] });
      const connection = connectCdpPipe(this.child.stdio[3], this.child.stdio[4]);
      this.child.once('exit', () => { void connection.close(); });
      await connection.send('Browser.getVersion', {}, undefined, { timeoutMs: 20_000 });
      return connection;
    },
    async stop() {
      const child = this.child;
      this.child = null;
      if (child && child.exitCode === null && child.signalCode === null) {
        child.kill('SIGKILL');
        await new Promise(resolve => child.once('exit', resolve));
      }
    },
  };
}

const settle = ms => new Promise(resolve => setTimeout(resolve, ms));

function makeUnpacker() {
  let inflator = null;
  const inflate = base64 => new Promise((resolve, reject) => {
    const chunks = [];
    const onData = c => chunks.push(c);
    const onErr = e => { cleanup(); reject(e); };
    const cleanup = () => { inflator.off('data', onData); inflator.off('error', onErr); };
    inflator.on('data', onData);
    inflator.on('error', onErr);
    inflator.write(Buffer.from(base64, 'base64'));
    inflator.flush(zlibConstants.Z_SYNC_FLUSH, () => { cleanup(); resolve(Buffer.concat(chunks).toString('utf8')); });
  });
  return async packet => {
    if (packet?.reset) inflator = createInflateRaw();
    if (packet?.encoding === 'deflate' && typeof packet.packet_base64 === 'string') {
      if (!inflator) inflator = createInflateRaw();
      return { ...packet, ...JSON.parse(await inflate(packet.packet_base64)) };
    }
    return packet;
  };
}

const findElementId = (packet, htmlId) => {
  let id = 0;
  for (const row of packet.nodes ?? []) {
    if (Array.isArray(row)) {
      id += row[0];
      if (typeof row[2] === 'string' && row[3]?.id === htmlId) return `n${id}`;
    } else if (row?.kind === 'element' && row.attrs?.id === htmlId) {
      return row.id;
    }
  }
  return null;
};

async function createStack(t, routes) {
  const root = await mkdtemp(path.join(tmpdir(), 'chariox-leaving-input-'));
  const pendingSlow = [];
  const server = createServer((req, res) => {
    const handler = routes[req.url];
    if (!handler) { res.writeHead(404).end('not found'); return; }
    if (handler.hold) { pendingSlow.push({ url: req.url, res }); return; }
    res.writeHead(handler.status ?? 200, { 'content-type': handler.type ?? 'text/html' });
    res.end(handler.body ?? '');
  });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  const origin = `http://127.0.0.1:${server.address().port}`;

  const host = new KernelBrowserHost(root, { chromium: chromium(root) });
  const input = new PassThrough();
  const output = new PassThrough();
  const pending = new Map();
  let nextId = 0;
  const lines = createInterface({ input: output });
  lines.on('line', line => {
    const msg = JSON.parse(line);
    const waiter = pending.get(msg.id);
    if (!waiter) return;
    pending.delete(msg.id);
    if (msg.ok) waiter.resolve(msg.result);
    else waiter.reject(Object.assign(new Error(msg.error?.message ?? 'host error'), { code: msg.error?.code }));
  });
  const serverRun = new BrowserControllerStdioServer({
    input,
    output,
    scheduleRequest: req => scheduleHostRequest(req, host.browser, host.viewport(), false),
    handleRequest: (req, options) => host.handle(req, options),
  }).run();

  const call = (params, method = 'host.browser') => new Promise((resolve, reject) => {
    const id = ++nextId;
    pending.set(id, { resolve, reject });
    input.write(`${JSON.stringify({ id, method, params })}\n`);
  });

  t.after(async () => {
    for (const item of pendingSlow) { try { item.res.destroy(); } catch {} }
    input.end();
    await serverRun.catch(() => {});
    lines.close();
    await host.stop();
    server.closeAllConnections();
    server.close();
    await rm(root, { recursive: true, force: true, maxRetries: 5 });
  });

  const openMirrored = async urlPath => {
    const opened = await call({ op: 'open', url: `${origin}${urlPath}` });
    const { tab_id, generation } = opened;
    const sub = await call({ op: 'mirror_subscribe', tab_id, generation, device_scale_factor: 1, wire: 2 });
    const unpack = makeUnpacker();
    const snap = await unpack(await call({ op: 'mirror_next', subscription_id: sub.subscription_id, generation, after_sequence: 0, drift_nodes: [], wait_ms: 0 }));
    const document_id = snap.document_id;
    let seq = snap.sequence;
    const next = async (wait_ms = 1000) => {
      const pkt = await unpack(await call({ op: 'mirror_next', subscription_id: sub.subscription_id, generation, after_sequence: seq, drift_nodes: [], wait_ms }));
      if (Number.isInteger(pkt.sequence)) seq = pkt.sequence;
      return pkt;
    };
    const sendMirror = (action, docId = document_id) => call({
      op: 'input', tab_id, generation, document_id: docId,
      input: { kind: 'mirror', subscription_id: sub.subscription_id, sequence: seq, action },
    });
    const evaluate = async expression => {
      const targetId = host.tabs.get(tab_id).target_id;
      const { connection, sessionId } = await host.browser.resolvePageTarget(targetId);
      return (await connection.send('Runtime.evaluate', { expression, returnByValue: true }, sessionId)).result?.value;
    };
    return { tab_id, generation, document_id, subscription_id: sub.subscription_id, snap, next, sendMirror, evaluate };
  };

  return { host, origin, call, openMirrored, pendingSlow };
}

test('Row 1667: clicking checkbox, focusing input, and typing work live while address-bar navigation waits on slow server', { timeout: 30_000 }, async t => {
  const formHtml = `<!doctype html>
    <p><label><input id="cb" type="checkbox"> Bacon</label></p>
    <p><label>Customer name: <input id="nm" value="PRE"></label></p>
    <p id="fc">F=0</p>
    <script>
      let f = 0;
      document.getElementById('nm').addEventListener('focus', () => {
        f++;
        document.getElementById('fc').textContent = 'F=' + f;
      });
    </script>`;
  const nextHtml = '<!doctype html><title>Next</title><input id="d2" autofocus>';
  const { call, openMirrored, pendingSlow, origin } = await createStack(t, {
    '/form': { body: formHtml },
    '/slow': { hold: true },
  });
  const m = await openMirrored('/form');
  const cbId = findElementId(m.snap, 'cb');
  const nmId = findElementId(m.snap, 'nm');
  assert.ok(cbId && nmId, 'checkbox and text input exist in snapshot');

  // Start slow address-bar navigation (Row 1667).
  const navStart = performance.now();
  const navPromise = call({ op: 'navigate', tab_id: m.tab_id, generation: m.generation, url: `${origin}/slow` });
  for (let i = 0; i < 100 && pendingSlow.length === 0; i++) await settle(20);
  assert.equal(pendingSlow.length, 1, 'slow request reached server');
  const navReply = await navPromise;
  const navMs = performance.now() - navStart;
  assert.equal(navReply.still_loading, true, 'human navigate to slow server answers still_loading promptly');
  assert.ok(navMs < 1500, `human navigate returned in ${Math.round(navMs)} ms instead of holding the 5s barrier`);

  // While /slow is STILL waiting for headers: click Bacon, click Customer name, type HELLO1667.
  const tClick1 = performance.now();
  await m.sendMirror({ kind: 'click', node_id: cbId, x: 6, y: 6 });
  assert.ok(performance.now() - tClick1 < 1500, 'checkbox click accepted promptly');

  const tClick2 = performance.now();
  await m.sendMirror({ kind: 'click', node_id: nmId, x: 40, y: 8 });
  assert.ok(performance.now() - tClick2 < 1500, 'input click accepted promptly');

  // Type HELLO1667 via individual keys (real keyboard) and text.
  for (const ch of 'HELLO') {
    const tKey = performance.now();
    await m.sendMirror({ kind: 'key', key: ch });
    assert.ok(performance.now() - tKey < 1500, `key ${ch} accepted promptly`);
  }
  const tText = performance.now();
  await m.sendMirror({ kind: 'text', text: '1667' });
  assert.ok(performance.now() - tText < 1500, 'text 1667 accepted promptly');

  // Live mirror_next deltas MUST deliver checkbox=true, value=PREHELLO1667, and F=1 while /slow is STILL pending!
  let sawChecked = false, sawValue = '', sawFocusText = false;
  const deadline = performance.now() + 3000;
  while (performance.now() < deadline && !(sawChecked && sawValue === 'PREHELLO1667' && sawFocusText)) {
    const pkt = await m.next(500);
    for (const op of pkt.ops ?? []) {
      if (op.op === 'form' && op.id === cbId && op.form?.checked === true) sawChecked = true;
      if (op.op === 'form' && op.id === nmId && typeof op.form?.value === 'string') sawValue = op.form.value;
      if (op.op === 'text' && op.text === 'F=1') sawFocusText = true;
    }
  }
  assert.equal(sawChecked, true, 'Bacon checkbox echoed checked=true while /slow still loading');
  assert.equal(sawValue, 'PREHELLO1667', 'Customer name echoed PREHELLO1667 while /slow still loading');
  assert.equal(sawFocusText, true, 'focus listener DOM update F=1 echoed while /slow still loading');

  // Now finish /slow with a new document D2: verify D2 commits cleanly and nothing leaks into D2.
  const slow = pendingSlow.shift();
  slow.res.writeHead(200, { 'content-type': 'text/html' });
  slow.res.end(nextHtml);
  let sawReset = false;
  for (let i = 0; i < 20 && !sawReset; i++) {
    const pkt = await m.next(500);
    if (pkt.reset && pkt.document_id !== m.document_id) sawReset = true;
  }
  assert.equal(sawReset, true, 'mirror transitioned cleanly to D2 once /slow committed');
  assert.equal(await m.evaluate("document.getElementById('d2')?.value"), '', 'nothing typed on D1 leaked into D2');
});

test('Row 1768: clicking field and typing work live after clicking a slow link, and survive a 204', { timeout: 30_000 }, async t => {
  const linkHtml = `<!doctype html>
    <p><a id="go" href="/slow">GO_SLOW_7S</a> <span id="fc">F=0</span></p>
    <p><input id="fld"></p>
    <script>
      let f = 0;
      document.getElementById('fld').addEventListener('focus', () => {
        f++;
        document.getElementById('fc').textContent = 'F=' + f;
      });
    </script>`;
  const { openMirrored, pendingSlow } = await createStack(t, {
    '/page': { body: linkHtml },
    '/slow': { hold: true },
  });
  const m = await openMirrored('/page');
  const goId = findElementId(m.snap, 'go');
  const fldId = findElementId(m.snap, 'fld');
  assert.ok(goId && fldId, 'link and field exist in snapshot');

  // Click slow link, wait 550 ms like union19.
  await m.sendMirror({ kind: 'click', node_id: goId, x: 20, y: 8 });
  for (let i = 0; i < 100 && pendingSlow.length === 0; i++) await settle(20);
  assert.equal(pendingSlow.length, 1, 'slow link request reached server');
  await settle(550);

  // Click #fld and type Zq7xZq7x while /slow is pending.
  await m.sendMirror({ kind: 'click', node_id: fldId, x: 20, y: 8 });
  for (const ch of 'Zq7xZq7x') await m.sendMirror({ kind: 'key', key: ch });

  let sawValue = '', sawFocusText = false;
  const deadline = performance.now() + 3000;
  while (performance.now() < deadline && !(sawValue === 'Zq7xZq7x' && sawFocusText)) {
    const pkt = await m.next(500);
    for (const op of pkt.ops ?? []) {
      if (op.op === 'form' && op.id === fldId && typeof op.form?.value === 'string') sawValue = op.form.value;
      if (op.op === 'text' && op.text === 'F=1') sawFocusText = true;
    }
  }
  assert.equal(sawValue, 'Zq7xZq7x', 'all 8 letters echoed while /slow link pending');
  assert.equal(sawFocusText, true, 'click reached #fld (F=1) while /slow link pending');

  // Finish /slow with HTTP 204 (page stays!): value and focus persist, and subsequent typing works.
  const slow = pendingSlow.shift();
  slow.res.writeHead(204);
  slow.res.end();
  await settle(200);
  assert.equal(await m.evaluate("document.getElementById('fld').value"), 'Zq7xZq7x');
  assert.equal(await m.evaluate("document.getElementById('fc').textContent"), 'F=1');
  await m.sendMirror({ kind: 'text', text: '!' });
  assert.equal(await m.evaluate("document.getElementById('fld').value"), 'Zq7xZq7x!');
});

test('Condition 2: input bound to D1 never lands in D2 when the page changes between press and arrival', { timeout: 30_000 }, async t => {
  const d1Html = '<!doctype html><input id="nm" value="D1" autofocus>';
  const d2Html = '<!doctype html><title>D2</title><input id="d2" value="" autofocus>';
  const { call, openMirrored, pendingSlow, origin } = await createStack(t, {
    '/d1': { body: d1Html },
    '/slow': { hold: true },
  });
  const m = await openMirrored('/d1');
  const nmId = findElementId(m.snap, 'nm');
  assert.ok(nmId);

  const navReply = await call({ op: 'navigate', tab_id: m.tab_id, generation: m.generation, url: `${origin}/slow` });
  assert.equal(navReply.still_loading, true);
  assert.equal(pendingSlow.length, 1);

  // Release /slow so D2 commits BEFORE D1-bound click and typing arrive.
  const slow = pendingSlow.shift();
  slow.res.writeHead(200, { 'content-type': 'text/html' });
  slow.res.end(d2Html);
  for (let i = 0; i < 100 && await m.evaluate('document.title').catch(() => '') !== 'D2'; i++) await settle(20);
  assert.equal(await m.evaluate('document.title'), 'D2');

  // Late D1-bound click and letters MUST be refused and MUST NOT reach D2's autofocus input.
  await assert.rejects(m.sendMirror({ kind: 'click', node_id: nmId, x: 10, y: 8 }, m.document_id));
  await assert.rejects(m.sendMirror({ kind: 'key', key: 'X' }, m.document_id));
  await assert.rejects(m.sendMirror({ kind: 'text', text: 'LEAK' }, m.document_id));
  assert.equal(await m.evaluate("document.getElementById('d2')?.value"), '', 'D2 autofocus field stayed clean');
});

test('Condition 3: slow address-bar navigation on Tab A blocks neither Tab B nor Tab A', { timeout: 30_000 }, async t => {
  const tabAHtml = '<!doctype html><input id="a" value="">';
  const tabBHtml = '<!doctype html><button id="btn" onclick="this.textContent=\'OK\'">GO</button><input id="b" value="">';
  const { call, openMirrored, pendingSlow, origin } = await createStack(t, {
    '/a': { body: tabAHtml },
    '/b': { body: tabBHtml },
    '/slow5': { hold: true },
  });
  const tabA = await openMirrored('/a');
  const tabB = await openMirrored('/b');
  const aId = findElementId(tabA.snap, 'a');
  const btnId = findElementId(tabB.snap, 'btn');
  const bId = findElementId(tabB.snap, 'b');
  assert.ok(aId && btnId && bId);

  // Start slow address-bar navigation on Tab A.
  const navStart = performance.now();
  const navReply = await call({ op: 'navigate', tab_id: tabA.tab_id, generation: tabA.generation, url: `${origin}/slow5` });
  assert.equal(navReply.still_loading, true);
  assert.ok(performance.now() - navStart < 1500, 'Tab A slow navigate released barrier promptly');
  assert.equal(pendingSlow.length, 1);

  // Click and type on Tab B while Tab A is waiting on /slow5.
  const tB = performance.now();
  await tabB.sendMirror({ kind: 'click', node_id: btnId, x: 10, y: 8 });
  await tabB.sendMirror({ kind: 'click', node_id: bId, x: 10, y: 8 });
  await tabB.sendMirror({ kind: 'text', text: 'TABB' });
  assert.ok(performance.now() - tB < 1500, 'Tab B click and typing not blocked by Tab A navigation');
  assert.equal(await tabB.evaluate("document.getElementById('btn').textContent"), 'OK');
  assert.equal(await tabB.evaluate("document.getElementById('b').value"), 'TABB');

  // Also click and type on Tab A while /slow5 is still pending.
  const tA = performance.now();
  await tabA.sendMirror({ kind: 'click', node_id: aId, x: 10, y: 8 });
  await tabA.sendMirror({ kind: 'text', text: 'TABA' });
  assert.ok(performance.now() - tA < 1500, 'Tab A click and typing not blocked by its own navigation');
  let echoedA = '';
  const deadline = performance.now() + 2500;
  while (performance.now() < deadline && echoedA !== 'TABA') {
    const pkt = await tabA.next(400);
    for (const op of pkt.ops ?? []) if (op.op === 'form' && op.id === aId && typeof op.form?.value === 'string') echoedA = op.form.value;
  }
  assert.equal(echoedA, 'TABA');
});

test('Proof: 5s slow page, 1 click and 20 letters arrive in exact order 3 times in real Chrome', { timeout: 60_000 }, async t => {
  const letters = 'ABCDEFGHIJ0123456789';
  const formHtml = `<!doctype html>
    <p><label><input id="cb" type="checkbox"> Bacon</label></p>
    <p><input id="nm" value=""></p>`;
  const nextHtml = '<!doctype html><title>Done</title><input id="d2" autofocus>';
  for (let run = 1; run <= 3; run++) {
    const { call, openMirrored, pendingSlow, origin } = await createStack(t, {
      '/form': { body: formHtml },
      '/slow5': { hold: true },
    });
    const m = await openMirrored('/form');
    const cbId = findElementId(m.snap, 'cb');
    const nmId = findElementId(m.snap, 'nm');
    assert.ok(cbId && nmId);

    const started = performance.now();
    const navReply = await call({ op: 'navigate', tab_id: m.tab_id, generation: m.generation, url: `${origin}/slow5` });
    assert.equal(navReply.still_loading, true, `run ${run}: still_loading`);
    assert.equal(pendingSlow.length, 1);

    // Hold /slow5 for 5 s from navigation start; click + type all 20 letters while it waits.
    const slow = pendingSlow.shift();
    const releaseTimer = setTimeout(() => {
      slow.res.writeHead(200, { 'content-type': 'text/html' });
      slow.res.end(nextHtml);
    }, Math.max(0, 5000 - (performance.now() - started)));

    try {
      await m.sendMirror({ kind: 'click', node_id: cbId, x: 6, y: 6 });
      await m.sendMirror({ kind: 'click', node_id: nmId, x: 10, y: 8 });
      for (const ch of letters) await m.sendMirror({ kind: 'key', key: ch });

      let checked = false, value = '';
      const deadline = performance.now() + 3000;
      while (performance.now() < deadline && !(checked && value === letters)) {
        const pkt = await m.next(400);
        for (const op of pkt.ops ?? []) {
          if (op.op === 'form' && op.id === cbId && op.form?.checked === true) checked = true;
          if (op.op === 'form' && op.id === nmId && typeof op.form?.value === 'string') value = op.form.value;
        }
      }
      assert.equal(checked, true, `run ${run}: checkbox clicked live`);
      assert.equal(value, letters, `run ${run}: all 20 letters arrived in exact order (${value})`);

      // Wait for the 5 s slow page to commit and verify zero leak into D2.
      let reset = false;
      const commitDeadline = performance.now() + 8000;
      while (performance.now() < commitDeadline && !reset) {
        const pkt = await m.next(500);
        if (pkt.reset && pkt.document_id !== m.document_id) reset = true;
      }
      assert.equal(reset, true, `run ${run}: D2 committed after 5 s`);
      assert.equal(await m.evaluate("document.getElementById('d2')?.value"), '', `run ${run}: D2 clean`);
    } finally {
      clearTimeout(releaseTimer);
    }
  }
});

test('Rows 1667 & 1768: live region video publishCurrent and layout deltas do not stall mirror_next during slow navigation', { timeout: 35_000 }, async t => {
  const formHtml = `<!doctype html>
    <p><label><input id="cb" type="checkbox"> Bacon</label></p>
    <p><label>Customer name: <input id="nm" value="PRE"></label></p>
    <canvas id="vid" width="320" height="180" style="width:320px;height:180px;display:block"></canvas>
    <script>
      const ctx = document.getElementById('vid').getContext('2d');
      let f = 0;
      setInterval(() => { ctx.fillStyle = f++ % 2 ? '#c00' : '#00c'; ctx.fillRect(0, 0, 320, 180); }, 50);
    </script>`;
  const nextHtml = '<!doctype html><title>Next</title><input id="d2" autofocus>';
  const { host, call, openMirrored, pendingSlow, origin } = await createStack(t, {
    '/form': { body: formHtml },
    '/slow': { hold: true },
  });
  const m = await openMirrored('/form');
  const cbId = findElementId(m.snap, 'cb');
  const nmId = findElementId(m.snap, 'nm');
  assert.ok(cbId && nmId, 'checkbox and text input exist in snapshot');

  // Wait for the opaque canvas tile to appear in stream.regionRecords and resolve a live region lease.
  const stream = host.mirror.streams.get(m.subscription_id);
  let regionId = null;
  for (let i = 0; i < 6 && !regionId; i++) {
    for (const [id, rec] of stream?.regionRecords ?? []) if (rec.kind === 'tile') regionId = id;
    if (!regionId) await m.next(400);
  }
  assert.ok(regionId, 'opaque canvas tile registered for region lease');
  const lease = await host.mirror.v2.regions.resolve({
    mirror_subscription_id: m.subscription_id,
    generation: m.generation,
    document_id: stream.document_id,
    sequence: stream.issued,
    region_id: regionId,
  }, 'adapter');
  assert.equal(lease.isAlive(), true);

  // Run a 30 Hz publishCurrent() loop matching an active region video stream.
  let stopPub = false;
  let pubCalls = 0;
  let pubMaxMs = 0;
  const pubLoop = (async () => {
    while (!stopPub && lease.isAlive()) {
      await settle(33);
      if (stopPub) break;
      const t0 = performance.now();
      await lease.publishCurrent().catch(() => false);
      pubMaxMs = Math.max(pubMaxMs, performance.now() - t0);
      pubCalls++;
    }
  })();

  try {
    const navReply = await call({ op: 'navigate', tab_id: m.tab_id, generation: m.generation, url: `${origin}/slow` });
    assert.equal(navReply.still_loading, true, 'slow navigate answers still_loading');
    assert.equal(pendingSlow.length, 1);

    // Wait 600 ms (past the 250 ms publishCurrent re-verify window) so periodic region validation fires during slow load.
    await settle(600);

    // Click checkbox, focus input, and type HELLO1667 while /slow is STILL waiting for headers.
    await m.sendMirror({ kind: 'click', node_id: cbId, x: 6, y: 6 });
    await m.sendMirror({ kind: 'click', node_id: nmId, x: 40, y: 8 });
    for (const ch of 'HELLO1667') {
      await settle(30);
      await m.sendMirror({ kind: 'key', key: ch });
    }

    // mirror_next MUST deliver both checkbox=true and PREHELLO1667 live within 2.5 s while /slow is still pending!
    let sawChecked = false, sawValue = '';
    const deadline = performance.now() + 2500;
    while (performance.now() < deadline && !(sawChecked && sawValue === 'PREHELLO1667')) {
      const pkt = await Promise.race([
        m.next(400),
        settle(1500).then(() => ({ _timeout: true })),
      ]);
      assert.equal(Boolean(pkt?._timeout), false, `mirror_next stalled behind region validation during slow navigation (sawChecked=${sawChecked}, sawValue=${sawValue})`);
      for (const op of pkt.ops ?? []) {
        if (op.op === 'form' && op.id === cbId && op.form?.checked === true) sawChecked = true;
        if (op.op === 'form' && op.id === nmId && typeof op.form?.value === 'string') sawValue = op.form.value;
      }
    }
    assert.equal(sawChecked, true, 'checkbox echoed checked=true live with active video region during slow load');
    assert.equal(sawValue, 'PREHELLO1667', 'typed PREHELLO1667 echoed live with active video region during slow load');
    assert.ok(pubCalls >= 10 && pubMaxMs < 1000, `publishCurrent stayed non-blocking (calls=${pubCalls}, maxMs=${Math.round(pubMaxMs)})`);

    // A region re-subscribe attempt during slow load must fail fast instead of queueing a hanging regionBoxes on stream.chain.
    const tResolve = performance.now();
    await assert.rejects(
      host.mirror.v2.regions.resolve({
        mirror_subscription_id: m.subscription_id,
        generation: m.generation,
        document_id: m.document_id,
        sequence: stream.issued,
        region_id: regionId,
      }, 'adapter'),
      err => err?.mirrorReason === 'region_retired' || err?.mirrorReason === 'region_duplicate',
    );
    assert.ok(performance.now() - tResolve < 1000, 'region resolve during slow load does not hang stream.chain');

    // Finish /slow with D2 and verify clean transition with zero leak.
    const slow = pendingSlow.shift();
    slow.res.writeHead(200, { 'content-type': 'text/html' });
    slow.res.end(nextHtml);
    let sawReset = false;
    for (let i = 0; i < 20 && !sawReset; i++) {
      const pkt = await m.next(500);
      if (pkt.reset && pkt.document_id !== m.document_id) sawReset = true;
    }
    assert.equal(sawReset, true, 'mirror transitioned cleanly to D2 after /slow committed');
    assert.equal(await m.evaluate("document.getElementById('d2')?.value"), '', 'zero leak into D2');
  } finally {
    stopPub = true;
    await pubLoop;
    await lease.close().catch(() => {});
  }
});

test('Rows 1667 & 1768: clicking playing video region during parked leaving mirror_next completes immediately and scrolling retires moved region lease', { timeout: 60_000 }, async t => {
  const videoClickHtml = `<!doctype html><html><body style="margin:0;padding:12px">
    <div id="status">clicks:0</div>
    <video id="vid" width="160" height="120" muted autoplay playsinline style="display:block;width:160px;height:120px;background:#111"></video>
    <div id="spacer" style="height:2400px"></div>
    <script>
      const src = document.createElement('canvas');
      src.width = 160; src.height = 120;
      const ctx = src.getContext('2d');
      let frame = 0;
      setInterval(() => {
        frame++;
        ctx.fillStyle = frame % 2 ? '#246' : '#624';
        ctx.fillRect(0, 0, 160, 120);
        ctx.fillStyle = '#fff';
        ctx.fillText(String(frame), 12, 24);
      }, 40);
      const vid = document.getElementById('vid');
      vid.srcObject = src.captureStream(15);
      vid.play().catch(() => {});
      window.__videoClicks = 0;
      vid.addEventListener('click', () => {
        window.__videoClicks++;
        document.getElementById('status').textContent = 'clicks:' + window.__videoClicks;
      });
    </script>
  </body></html>`;
  const nextHtml = '<!doctype html><title>Next</title><input id="d2" autofocus>';
  const { host, call, openMirrored, pendingSlow, origin } = await createStack(t, {
    '/video-click': { body: videoClickHtml },
    '/slow': { hold: true },
  });
  const m = await openMirrored('/video-click');
  const statusId = findElementId(m.snap, 'status');
  const spacerId = findElementId(m.snap, 'spacer');
  assert.ok(statusId && spacerId, 'status and spacer exist in snapshot');
  await settle(250);

  const stream = host.mirror.streams.get(m.subscription_id);
  let regionId = null;
  for (let i = 0; i < 10 && !regionId; i++) {
    for (const [id, rec] of stream?.regionRecords ?? []) if (rec.kind === 'tile') regionId = id;
    if (!regionId) await m.next(400);
  }
  assert.ok(regionId, 'playing <video> tile registered for region lease');
  await m.next(150);
  const lease = await host.mirror.v2.regions.resolve({
    mirror_subscription_id: m.subscription_id,
    generation: m.generation,
    document_id: stream.document_id,
    sequence: stream.issued,
    region_id: regionId,
  }, 'adapter');
  assert.equal(lease.isAlive(), true);

  // Attach a minimal region display stream so op:'display_input' exercises regionInput -> regionCurrent -> lease.resolveInput.
  const subId = `test-region-display-${Date.now()}`;
  const regionDisplay = {
    subscription_id: subId,
    binding_id: lease.binding_id,
    observed_by: 'adapter',
    tab_id: m.tab_id,
    generation: m.generation,
    source_kind: 'region',
    css_width: Math.max(1, Math.floor(lease.rect.width)),
    css_height: Math.max(1, Math.floor(lease.rect.height)),
    regionTarget: { kind: 'region' },
    regionLease: lease,
    regionOffset: { x: 0, y: 0 },
    regionWindow: { isCurrent: () => true },
    regionCurrent: () => lease.isCurrent(),
    regionSource: { closed: false, valid: () => true, wake: () => {}, close: async () => {} },
    endLease: () => {},
    expires: Date.now() + 60_000,
    close: async () => {},
  };
  lease.attachDisplay(regionDisplay);

  try {
    const navReply = await call({ op: 'navigate', tab_id: m.tab_id, generation: m.generation, url: `${origin}/slow` });
    assert.equal(navReply.still_loading, true, 'slow navigate answers still_loading');
    assert.equal(pendingSlow.length, 1);

    // Park a long-poll mirror_next (4.5 s) in the leaving wait loop while /slow is still pending.
    const parkedNext = m.next(4500);
    await settle(150);

    // 1. lease.isCurrent() must not stall behind the parked leaving mirror_next credit.
    const tCurrent = performance.now();
    const curOk = await Promise.race([
      lease.isCurrent(),
      settle(1500).then(() => 'timeout'),
    ]);
    assert.equal(curOk, true, `lease.isCurrent() stalled behind parked leaving mirror_next (${Math.round(performance.now() - tCurrent)}ms)`);

    // 2. Clicking the playing <video> region via display_input must yield stream.chain, deliver the click live, and return quickly.
    const tClick = performance.now();
    const clickRes = await Promise.race([
      call({
        op: 'input',
        binding_id: lease.binding_id,
        tab_id: m.tab_id,
        document_id: lease.document_id,
        generation: m.generation,
        sequence: lease.sequence,
        input: { kind: 'click', x: 40, y: 40 },
      }),
      settle(2000).then(() => ({ _timeout: true })),
    ]);
    const clickMs = Math.round(performance.now() - tClick);
    assert.equal(Boolean(clickRes?._timeout), false, `display_input click on playing video stalled behind parked mirror_next (${clickMs}ms)`);
    assert.ok(clickMs < 1500, `display_input click took too long during slow load (${clickMs}ms)`);

    // The parked mirror_next should receive the live DOM delta ("clicks:1") produced by clicking the playing video!
    let sawClickDelta = false;
    const firstPkt = await Promise.race([parkedNext, settle(1500).then(() => ({ _timeout: true }))]);
    assert.equal(Boolean(firstPkt?._timeout), false, 'parked mirror_next must deliver click delta promptly');
    const checkOps = pkt => {
      for (const op of pkt?.ops ?? []) {
        if (JSON.stringify(op).includes('clicks:1')) sawClickDelta = true;
      }
    };
    checkOps(firstPkt);
    const deltaDeadline = performance.now() + 1500;
    while (!sawClickDelta && performance.now() < deltaDeadline) {
      const pkt = await m.next(300);
      checkOps(pkt);
    }
    assert.equal(sawClickDelta, true, 'click on playing video must execute in real Chrome and echo clicks:1 live during slow load');

    // 3. Scrolling the page during slow navigation must retire the moved video region lease fail-closed.
    await m.sendMirror({ kind: 'scroll', node_id: spacerId, x: 100, y: 100, delta_x: 0, delta_y: 400 });
    // Drain any pushed scroll delta as well.
    await m.next(300).catch(() => {});
    const pubAfterScroll = await lease.publishCurrent();
    assert.equal(pubAfterScroll, false, 'scrolled video region must retire fail-closed during slow load instead of streaming stale crop');
    assert.equal(lease.isAlive(), false, 'retired video region lease must not stay alive after scroll');

    // Finish /slow with D2.
    const slow = pendingSlow.shift();
    slow.res.writeHead(200, { 'content-type': 'text/html' });
    slow.res.end(nextHtml);
  } finally {
    host.displays.delete(subId);
    await lease.close().catch(() => {});
  }
});
