// MP-08/MP-09/MP-10/MP-11 BROWSER09: real Chromium + existing host dialog path.
import test from 'node:test';
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { spawn } from 'node:child_process';
import { mkdtemp, rm } from 'node:fs/promises';
import path from 'node:path';
import { KernelBrowserHost } from './kernel-browser-host.mjs';
import { BrowserCdpClient } from './browser-controller-cdp.mjs';
import { connectCdpPipe } from './kernel-browser-cdp-pipe.mjs';
import { candidates } from './kernel-browser-linux.mjs';

const root = process.env.CHARIOX_MDACCESS_DRILL_ROOT;
assert(root, 'explicit disposable drill root required');
const nativeGeolocationState = `new Promise(resolve => { const worker = new Worker(URL.createObjectURL(new Blob(["navigator.permissions.query({name:'geolocation'}).then(s => postMessage(s.state))"]))); worker.onmessage = event => resolve(event.data); })`;
const delay = ms => new Promise(r => setTimeout(r, ms));

test('MP-08/09/10/11 permission requests share state, answer, timeout, session and cleanup', {timeout:90000}, async () => {
  const home = await mkdtemp(path.join(root, 'permissions-'));
  const host = new KernelBrowserHost(home, {appStorageRoot: path.join(home, 'apps')});
  const server = createServer((_q, r) => r.end('<!doctype html><title>Permissions</title><p>Permission regression</p>'));
  try {
    await new Promise(r => server.listen(0, '127.0.0.1', r));
    const url = `http://127.0.0.1:${server.address().port}/`;
    const opened = await host.request({op:'open',url});
    let tab = host.tabs.get(opened.tabs[0].tab_id);
    let {connection,sessionId} = await host.browser.resolvePageTarget(tab.target_id);
    const evaluate = async expression => {
      const response = await connection.send('Runtime.evaluate', {expression,returnByValue:true,userGesture:true,awaitPromise:true}, sessionId);
      assert.ok(!response.exceptionDetails, 'fixture evaluation threw'); return response.result?.value;
    };
    const pending = async (permission, origin = new URL(url).origin) => {
      for (let i=0;i<100;i++) {
        const state = await host.request({op:'state'});
        const dialog = state.dialogs?.find(d => d.kind === 'permission' && d.message === permission);
        if (dialog) {assert.equal(dialog.origin,origin);return dialog;}
        await delay(20);
      }
      assert.fail(`${permission} did not surface in shared state`);
    };
    const answer = (d,action) => host.request({op:'dialog',tab_id:d.tab_id,generation:d.generation,document_id:d.document_id,dialog_id:d.dialog_id,action});
    assert.equal(await evaluate('navigator.permissions.query({name:"geolocation"}).then(s=>s.state)'), 'prompt');
    await evaluate('navigator.geolocation.getCurrentPosition(()=>{window.geo="ok"},e=>{window.geo=e.code});undefined');
    const geo = await pending('geolocation'); await answer(geo,'accept');
    assert.equal(await evaluate('navigator.permissions.query({name:"geolocation"}).then(s=>s.state)'), 'granted');
    // A worker has no page shim, so it reads the state Chromium itself holds.
    assert.equal(await evaluate(nativeGeolocationState), 'granted', 'Chromium must receive the real native grant');
    await assert.rejects(answer(geo,'accept'), {code:'browser_dialog_invalid'});
    await evaluate('Notification.requestPermission().then(s=>window.notified=s);undefined');
    const notifications = await pending('notifications'); await answer(notifications,'dismiss');
    for(let i=0;i<100 && await evaluate('window.notified')!=='denied';i++) await delay(10);
    assert.equal(await evaluate('window.notified'), 'denied');
    assert.equal(await evaluate('Notification.permission'), 'denied');
    assert.match(await evaluate('navigator.mediaDevices.getUserMedia({audio:true}).catch(e=>e.message)'), /unavailable/);
    assert.match(await evaluate('navigator.mediaDevices.getUserMedia({video:true}).catch(e=>e.message)'), /unavailable/);
    assert.match(await evaluate('navigator.mediaDevices.getUserMedia({audio:true,video:true}).catch(e=>e.message)'), /unavailable/);
    assert.match(await evaluate('navigator.mediaDevices.getDisplayMedia({video:true}).catch(e=>e.message)'), /unavailable/);
    assert.equal(await evaluate('navigator.permissions.query({name:"microphone"}).then(s=>s.state)'), 'denied');
    assert.equal(await evaluate('navigator.permissions.query({name:"camera"}).then(s=>s.state)'), 'denied');
    // Real 30-second default, no test-only shortened clock.
    const started=Date.now();
    await evaluate('navigator.clipboard.readText().then(()=>window.clip="allowed",e=>window.clip=e.name);undefined');
    await pending('clipboard-read');
    for(let i=0;i<350 && await evaluate('window.clip')!=='NotAllowedError';i++) await delay(100);
    assert.equal(await evaluate('window.clip'), 'NotAllowedError'); assert.ok(Date.now()-started>=29000);
    assert.deepEqual((await host.request({op:'state'})).dialogs,[]);
    // New origins cannot reuse a grant. Closing the tab cancels its timer/dialog.
    const other=await host.request({op:'open',url:url.replace('127.0.0.1','localhost')});
    tab=host.tabs.get(other.tab_id); ({connection,sessionId}=await host.browser.resolvePageTarget(tab.target_id));
    await evaluate('navigator.geolocation.getCurrentPosition(()=>{},()=>{});undefined');
    const isolated=await pending('geolocation',new URL(url.replace('127.0.0.1','localhost')).origin); assert.equal(isolated.origin,new URL(url.replace('127.0.0.1','localhost')).origin);
    await host.request({op:'close',tab_id:tab.tab_id,generation:other.generation});
    assert.equal(host.browser.pagePermissions.requests.size,0);
    await host.stop();
    const restarted=await host.request({op:'open',url});
    tab=host.tabs.get(restarted.tab_id); ({connection,sessionId}=await host.browser.resolvePageTarget(tab.target_id));
    assert.equal(await evaluate('navigator.permissions.query({name:"geolocation"}).then(s=>s.state)'), 'prompt');
    await evaluate('navigator.geolocation.getCurrentPosition(()=>{},()=>{});undefined');
    await answer(await pending('geolocation'),'dismiss');
  } finally {await host.stop();await new Promise(r=>server.close(r));await rm(home,{recursive:true,force:true});}
});

test('row 1346: agent microphone grant is refused and cross-origin iframe getUserMedia fails with NotAllowedError even with fake media devices', {timeout:60000}, async () => {
  const { accessSync, constants } = await import('node:fs');
  const chromeBinary = [process.env.CHARIOX_KERNEL_BROWSER_EXECUTABLE, ...candidates(process.env)]
    .find(bin => { if (!bin) return false; try { accessSync(bin, constants.X_OK); return true; } catch { return false; } });
  assert.ok(chromeBinary, 'Chrome/Chromium binary required for media capture privacy test');

  const profile = await mkdtemp(path.join(root, 'mic-oopif-'));
  const iframeServer = createServer((_req, res) => {
    res.setHeader('Content-Type', 'text/html');
    res.end(`<!doctype html><script>
      window.addEventListener('message', async (event) => {
        if (event.data === 'query-geo') {
          const started = performance.now();
          const status = await navigator.permissions.query({ name: 'geolocation' });
          event.source.postMessage({ state: status.state, elapsedMs: performance.now() - started }, '*');
          return;
        }
        if (event.data === 'query-mic') {
          const started = performance.now();
          const status = await navigator.permissions.query({ name: 'microphone' });
          event.source.postMessage({ state: status.state, elapsedMs: performance.now() - started }, '*');
          return;
        }
        try {
          const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
          const labels = stream.getTracks().map(t => { const l = t.label; t.stop(); return l; });
          event.source.postMessage({ ok: true, labels }, '*');
        } catch (err) {
          event.source.postMessage({ ok: false, name: err?.name ?? 'Error', message: err?.message ?? String(err) }, '*');
        }
      });
    </script>`);
  });
  let topServer;
  let child;
  let connection;
  try {
    await new Promise(r => iframeServer.listen(0, '127.0.0.1', r));
    const iframeOrigin = `http://localhost:${iframeServer.address().port}`;
    topServer = createServer((_req, res) => {
      res.setHeader('Content-Type', 'text/html');
      res.end(`<!doctype html>
        <iframe id="child" allow="microphone; camera; geolocation" onload="window.__childLoaded=true" src="${iframeOrigin}/"></iframe>
        <script>
          window.askFrame = (cmd = 'go') => new Promise((resolve) => {
            const onMsg = (e) => { window.removeEventListener('message', onMsg); resolve(e.data); };
            window.addEventListener('message', onMsg);
            document.getElementById('child').contentWindow.postMessage(cmd, '*');
          });
        </script>`);
    });
    await new Promise(r => topServer.listen(0, '127.0.0.1', r));
    const topUrl = `http://127.0.0.1:${topServer.address().port}/`;

    child = spawn(chromeBinary, [
      `--user-data-dir=${profile}`,
      '--headless=new',
      '--no-sandbox',
      '--no-first-run',
      '--no-default-browser-check',
      '--use-fake-device-for-media-stream',
      '--remote-debugging-pipe',
      'about:blank',
    ], { stdio: ['ignore', 'ignore', 'ignore', 'pipe', 'pipe'] });
    connection = connectCdpPipe(child.stdio[3], child.stdio[4]);
    const browser = new BrowserCdpClient({ connectionFactory: async () => connection, permissionRequests: true });
    const reconciled = await browser.reconcile({ css_width: 800, css_height: 600, device_scale_factor: 1, desktop_pixel_width: 800, desktop_pixel_height: 600 });
    const [tab] = reconciled.tabs;
    const nav = await browser.navigate({ target_id: tab.target_id, document_id: tab.document_id, url: topUrl });
    const { sessionId } = await browser.resolvePageTarget(tab.target_id);
    // Wait for cross-origin OOPIF iframe to load.
    const evalTop = async expression => {
      const response = await connection.send('Runtime.evaluate', { expression, returnByValue: true, userGesture: true, awaitPromise: true }, sessionId);
      assert.ok(!response.exceptionDetails, `eval threw: ${JSON.stringify(response.exceptionDetails)}`);
      return response.result?.value;
    };
    for (let i = 0; i < 60; i++) {
      const loaded = await evalTop(`Boolean(window.__childLoaded)`);
      if (loaded && browser.frameSessions.sessions.size > 0 && browser.frameSessions.pending.size === 0) break;
      await delay(50);
    }
    assert.ok(browser.frameSessions.sessions.size > 0, 'cross-origin iframe must attach as an OOPIF session');

    // Agent attempts to grant microphone & camera via the controller permission path: must be refused!
    for (const permission of ['microphone', 'camera', 'display-capture']) {
      await assert.rejects(
        browser.setPermission({ target_id: tab.target_id, document_id: nav.document_id, permission, setting: 'granted' }),
        err => err?.code === 'browser_permission_invalid',
        `agent grant for ${permission} must be refused`,
      );
    }

    // Main frame getUserMedia must fail with NotAllowedError.
    const topResult = await evalTop(`navigator.mediaDevices.getUserMedia({ audio: true }).then(() => ({ ok: true }), e => ({ ok: false, name: e.name }))`);
    assert.equal(topResult.ok, false, `top frame must not capture audio: ${JSON.stringify(topResult)}`);
    assert.equal(topResult.name, 'NotAllowedError');

    // Cross-origin <iframe allow="microphone"> getUserMedia must ALSO fail with NotAllowedError
    // (protected both by the refused CDP grant and by the OOPIF-installed permission shim).
    const frameResult = await evalTop('window.askFrame()');
    assert.equal(frameResult.ok, false, `cross-origin iframe must not capture audio: ${JSON.stringify(frameResult)}`);
    assert.equal(frameResult.name, 'NotAllowedError');
    assert.match(frameResult.message, /unavailable/i, `OOPIF permission shim must reject getUserMedia: ${JSON.stringify(frameResult)}`);

    // Non-blocked permissions (e.g. geolocation) in a cross-origin OOPIF must resolve promptly
    // natively without hitting the 5 s / 31 s page-shim timeout, while microphone stays denied.
    const micQuery = await evalTop(`window.askFrame('query-mic')`);
    assert.equal(micQuery.state, 'denied');
    assert.ok(micQuery.elapsedMs < 1000, `OOPIF microphone query stalled (${micQuery.elapsedMs} ms)`);
    const geoQuery = await evalTop(`window.askFrame('query-geo')`);
    assert.ok(geoQuery.elapsedMs < 1000, `OOPIF geolocation query must not stall on page-shim timeout (${geoQuery.elapsedMs} ms)`);
    assert.equal(geoQuery.state, 'denied');
  } finally {
    await connection?.close().catch(() => {});
    if (child && child.exitCode === null) { child.kill('SIGKILL'); await new Promise(r => child.once('exit', r)); }
    if (topServer) await new Promise(r => topServer.close(r));
    await new Promise(r => iframeServer.close(r));
    await rm(profile, { recursive: true, force: true });
  }
});
