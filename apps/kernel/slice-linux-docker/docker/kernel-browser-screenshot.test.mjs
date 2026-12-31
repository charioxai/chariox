// MP-08/MP-10/MP-11: screenshot ownership uses the existing event authority; masking and cold checks remain shared.
import test from 'node:test';
import assert from 'node:assert/strict';
import {KernelBrowserHost} from './kernel-browser-host.mjs';
import { viewerDensityStill } from './kernel-browser-viewer-still.mjs';
function setup(warm=true,replaceDuringCapture=false){
 const calls=[],tab={tab_id:'tab',target_id:'target',document_id:'doc'};let frame;
 const connection={send:async method=>{calls.push(method);if(method==='Page.getFrameTree')return {frameTree:{frame:{loaderId:'doc'}}};if(method==='Page.captureScreenshot'){if(replaceDuringCapture)frame={...frame};return {data:'cG5n'};}assert.fail('unexpected CDP');}};
 frame={connection,sessionId:'s',frame:{id:'top',loaderId:'doc'}};
 const browser={connection,currentPageFrame:warm?()=>frame:undefined,resolvePageTarget:async()=>{assert(!warm,'a warm capture never resolves the same target again');return {connection,sessionId:'s'};},fillTargets:new Map(),inputCapture:{run:async(_c,_s,read)=>read()}};
 const host={browser,generation:1,scales:new Map([['tab',1]]),viewport:()=>({device_scale_factor:1}),protection:{unknown:false,values:[],targets:[]},compositors:new Map(),sampleLane:()=>({run:(_kind,read)=>read()}),timing:()=>{}};
 return {host,tab,calls};
}
test('MP-08/MP-10/MP-11 a warm protected screenshot avoids duplicate target/frame discovery',async()=>{
 const {host,tab,calls}=setup();const shot=await KernelBrowserHost.prototype.screenshot.call(host,tab,null,true);
 assert.equal(shot.document_id,'doc');assert.deepEqual(shot.protected_regions,[]);assert.deepEqual(calls,['Page.captureScreenshot']);
});
test('MP-11 replacing the capture owner with the same loader refuses the screenshot',async()=>{
 const {host,tab}=setup(true,true);await assert.rejects(KernelBrowserHost.prototype.screenshot.call(host,tab,null,true),error=>error.code==='stale_document_reference');
});
test('MP-08/MP-11 an unknown screenshot owner retains fresh renderer checks before and after capture',async()=>{
 const {host,tab,calls}=setup(false);await KernelBrowserHost.prototype.screenshot.call(host,tab,null,true);
 assert.deepEqual(calls,['Page.getFrameTree','Page.captureScreenshot','Page.getFrameTree']);
});
const pngHeader=(width,height)=>{const b=Buffer.alloc(33);Buffer.from([137,80,78,71,13,10,26,10]).copy(b);b.writeUInt32BE(13,8);b.write('IHDR',12,'ascii');b.writeUInt32BE(width,16);b.writeUInt32BE(height,20);return b.toString('base64');};
// After a cross-site navigation the page can keep the old viewport while the controller believes the layout is applied;
// the kernel then refused the region capture ("Screenshot dimensions changed") for as long as the page stayed there.
test('a screenshot that lost the layout viewport applies it again and captures again',async()=>{
 const calls=[],tab={tab_id:'tab',target_id:'target',document_id:'doc'};let reapplied=false;
 const connection={send:async(method,params)=>{calls.push(method);
  if(method==='Page.getFrameTree')return {frameTree:{frame:{loaderId:'doc'}}};
  if(method==='Page.captureScreenshot')return {data:reapplied?pngHeader(506,622):pngHeader(1280,800)};
  assert.fail('unexpected CDP '+method);}};
 const frame={connection,sessionId:'s',frame:{id:'top',loaderId:'doc'}};
 const browser={connection,currentPageFrame:()=>frame,fillTargets:new Map(),inputCapture:{run:async(_c,_s,read)=>read()},reapplyLayout:async target=>{calls.push('reapplyLayout '+target);reapplied=true;}};
 const host={browser,generation:1,scales:new Map([['tab',1]]),layouts:new Map([['tab',{width:506,height:622}]]),viewport:()=>({device_scale_factor:1}),protection:{unknown:false,values:[],targets:[]},compositors:new Map(),sampleLane:()=>({run:(_kind,read)=>read()}),timing:()=>{}};
 const shot=await KernelBrowserHost.prototype.screenshot.call(host,tab,null,true);
 assert.ok(shot.width===506&&shot.height===622,'reports the layout size');
 assert.ok(Buffer.from(shot.data_base64,'base64').readUInt32BE(16)===506,'the PNG follows the layout');
 assert.ok(calls.join()==='Page.captureScreenshot,reapplyLayout target,Page.captureScreenshot','captured, applied the layout again, captured again: '+calls.join());
});
test('a screenshot that already has the layout size is captured once',async()=>{
 const calls=[],tab={tab_id:'tab',target_id:'target',document_id:'doc'};
 const connection={send:async method=>{calls.push(method);if(method==='Page.captureScreenshot')return {data:pngHeader(1012,1244)};assert.fail('unexpected CDP '+method);}};
 const frame={connection,sessionId:'s',frame:{id:'top',loaderId:'doc'}};
 const browser={connection,currentPageFrame:()=>frame,fillTargets:new Map(),inputCapture:{run:async(_c,_s,read)=>read()}};
 const host={browser,generation:1,scales:new Map([['tab',2]]),layouts:new Map([['tab',{width:506,height:622}]]),viewport:()=>({device_scale_factor:2}),protection:{unknown:false,values:[],targets:[]},compositors:new Map(),sampleLane:()=>({run:(_kind,read)=>read()}),timing:()=>{}};
 await KernelBrowserHost.prototype.screenshot.call(host,tab,null,true);
 assert.ok(calls.join()==='Page.captureScreenshot',calls.join());
});

test('Row 1097: top-level navigation cancels an orphaned Page.captureScreenshot and unblocks SampleLane and BrowserInputCapture for the next document', { timeout: 2000 }, async () => {
 const { CdpConnection } = await import('./browser-controller-cdp.mjs');
 const { SampleLane } = await import('./kernel-browser-sample-lane.mjs');
 const { BrowserInputCapture } = await import('./browser-controller-input.mjs');
 const listeners = new Map();
 const sent = [];
 const socket = {
  readyState: 1,
  addEventListener(type, fn) { const set = listeners.get(type) ?? new Set(); set.add(fn); listeners.set(type, set); },
  send(raw) {
   const msg = JSON.parse(raw);
   sent.push(msg);
   if (msg.method === 'Page.getLayoutMetrics') {
    queueMicrotask(() => emit({ id: msg.id, result: { cssVisualViewport: { pageX: 0, pageY: 0 } } }));
   }
  },
  close() { this.readyState = 3; },
 };
 const emit = (msg) => { for (const fn of listeners.get('message') ?? []) fn({ data: JSON.stringify(msg) }); };
 const connection = new CdpConnection(socket, 60_000);
 const inputCapture = new BrowserInputCapture();
 const lane = new SampleLane();
 // Pre-populate physical visibility so runTransient enters Page.captureScreenshot directly.
 inputCapture.visibilityBySession.set('s', { visible: true });
 let frame = { connection, sessionId: 's', frame: { id: 'top', loaderId: 'doc-1' } };
 connection.subscribe((msg) => {
  if (msg.method === 'Page.frameNavigated' && !msg.params?.frame?.parentId) {
   frame = { connection, sessionId: 's', frame: msg.params.frame };
  }
 });
 const browser = { connection, currentPageFrame: () => frame, fillTargets: new Map(), inputCapture };
 const host = {
  browser, generation: 1, scales: new Map([['tab', 1]]), viewport: () => ({ device_scale_factor: 1 }),
  protection: { unknown: false, values: [], targets: [] }, compositors: new Map(),
  sampleLane: () => lane, timing: () => {},
 };
 const tabDoc1 = { tab_id: 'tab', target_id: 'target', document_id: 'doc-1' };
 const tabDoc2 = { tab_id: 'tab', target_id: 'target', document_id: 'doc-2' };
 const clip = { x: 0, y: 0, width: 100, height: 100, scale: 1 };
 // Start doc-1's capture (now stuck waiting on Chrome's dropped Page.captureScreenshot) and queue a second doc-1 capture behind it.
 const firstDoc1 = KernelBrowserHost.prototype.screenshot.call(host, tabDoc1, clip, true, 'png', false, true);
 const queuedDoc1 = KernelBrowserHost.prototype.screenshot.call(host, tabDoc1, clip, true, 'png', false, true);
 while (!sent.some(m => m.method === 'Page.captureScreenshot')) await new Promise(r => setTimeout(r, 5));
 assert.equal(sent.filter(m => m.method === 'Page.captureScreenshot').length, 1);
 // Top-level navigation commits doc-2; Chrome never answers the doc-1 Page.captureScreenshot.
 emit({ method: 'Page.frameNavigated', sessionId: 's', params: { frame: { id: 'top', loaderId: 'doc-2' } } });
 await assert.rejects(firstDoc1, error => error.code === 'stale_document_reference');
 await assert.rejects(queuedDoc1, error => error.code === 'stale_document_reference');
 // Queued doc-1 capture must not have sent a redundant Page.captureScreenshot after navigation.
 assert.equal(sent.filter(m => m.method === 'Page.captureScreenshot').length, 1);
 // Now doc-2's exact capture proceeds immediately without waiting for doc-1's 60s timeout.
 const doc2Shot = KernelBrowserHost.prototype.screenshot.call(host, tabDoc2, clip, true, 'png', false, true);
 while (sent.filter(m => m.method === 'Page.captureScreenshot').length < 2) await new Promise(r => setTimeout(r, 5));
 const doc2Req = sent.filter(m => m.method === 'Page.captureScreenshot')[1];
 emit({ id: doc2Req.id, result: { data: pngHeader(100, 100) } });
 const result = await doc2Shot;
 assert.equal(result.document_id, 'doc-2');
 assert.equal(result.width, 100);
 await connection.close();
});

test('Row 1449: cropped viewport screenshots add cssVisualViewport pageX/pageY for CDP Page.captureScreenshot', async () => {
 const cdpCalls = [];
 const tab = { tab_id: 'tab', target_id: 'target', document_id: 'doc' };
 const connection = {
  send: async (method, params) => {
   cdpCalls.push({ method, params });
   if (method === 'Page.getLayoutMetrics') return { cssVisualViewport: { pageX: 125.5, pageY: 1200 } };
   if (method === 'Page.captureScreenshot') return { data: pngHeader(600, 240) };
   assert.fail('unexpected CDP ' + method);
  },
 };
 const frame = { connection, sessionId: 's', frame: { id: 'top', loaderId: 'doc' } };
 const browser = { connection, currentPageFrame: () => frame, fillTargets: new Map(), inputCapture: { run: async (_c, _s, read) => read() } };
 const host = {
  browser, generation: 1, scales: new Map([['tab', 2]]), layouts: new Map([['tab', { width: 768, height: 842 }]]),
  viewport: () => ({ device_scale_factor: 2 }), protection: { unknown: false, values: [], targets: [] },
  compositors: new Map(), sampleLane: () => ({ run: (_kind, read) => read() }), timing: () => {},
 };
 const clip = { x: 5, y: 441, width: 300, height: 120, scale: 1 };
 const shot = await KernelBrowserHost.prototype.screenshot.call(host, tab, clip, false);
 assert.equal(shot.width, 600);
 assert.equal(shot.height, 240);
 assert.deepEqual(clip, { x: 5, y: 441, width: 300, height: 120, scale: 1 }, 'caller viewport clip is not mutated');
 assert.deepEqual(cdpCalls.map(c => c.method), ['Page.getLayoutMetrics', 'Page.captureScreenshot']);
 assert.deepEqual(cdpCalls[1].params.clip, { x: 130.5, y: 1641, width: 300, height: 120, scale: 1 });
});

// o#2692 made the scroll offset part of the capture, while the exact stills of scrolled pages still added it themselves: Chrome
// was asked for the page twice as far down. This runs the still's own code through the real capture, down to the CDP clip.
test('Row 1449: the viewer-density still of a scrolled page asks Chrome for the visible viewport, at the origin it checked', async () => {
 const cdpCalls = [];
 const connection = {
  send: async (method, params) => {
   cdpCalls.push({ method, params });
   if (method === 'Page.getLayoutMetrics') return { cssVisualViewport: { pageX: 0, pageY: 1200, scale: 1 } };
   if (method === 'Page.captureScreenshot') return { data: pngHeader(600, 240) };
   if (method === 'Page.getFrameTree') return { frameTree: { frame: { id: 'top', loaderId: 'doc' } } };
   return {};
  },
 };
 const frame = { connection, sessionId: 's', frame: { id: 'top', loaderId: 'doc' } };
 const browser = { connection, currentPageFrame: () => frame, fillTargets: new Map(), inputCapture: { run: async (_c, _s, read) => read() } };
 const host = {
  browser, generation: 1, scales: new Map([['tab', 1]]), layouts: new Map([['tab', { width: 300, height: 120 }]]),
  viewport: () => ({ device_scale_factor: 1 }), protection: { unknown: false, values: [], targets: [] },
  compositors: new Map(), sampleLane: () => ({ run: (_kind, read) => read() }), timing: () => {},
  screenshot(tab, clip) { return KernelBrowserHost.prototype.screenshot.call(host, tab, clip, false, 'png', false, false); },
 };
 await viewerDensityStill({ host, tab: { tab_id: 'tab', target_id: 'target', document_id: 'doc' }, compositor: { connection, sessionId: 's' }, stream: { device_scale_factor: 1, viewer_scale: 2, css_width: 300, css_height: 120 } });
 const shot = cdpCalls.find(call => call.method === 'Page.captureScreenshot');
 assert.deepEqual(shot.params.clip, { x: 0, y: 1200, width: 300, height: 120, scale: 2 });
 assert.equal(cdpCalls.filter(call => call.method === 'Page.getLayoutMetrics').length, 2, 'only the checks around the capture read the scroll position');
});

test('Row 3250: screenshot with path writes the captured PNG inside the workspace and refuses escapes', async () => {
 const { mkdtemp, mkdir, readFile, rm, symlink, writeFile } = await import('node:fs/promises');
 const { tmpdir } = await import('node:os');
 const path = await import('node:path');
 const root = await mkdtemp(path.join(tmpdir(), 'kernel-shot-path-'));
 const workspace = path.join(root, 'workspace');
 const outside = path.join(root, 'outside');
 await mkdir(workspace);
 await mkdir(outside);
 await symlink(outside, path.join(workspace, 'escape-link'));
 await writeFile(path.join(outside, 'target.png'), 'keep');
 const pngBase64 = pngHeader(300, 120);
 const expectedBytes = Buffer.from(pngBase64, 'base64');
 const tab = { tab_id: 'tab-1', target_id: 'target', document_id: 'doc-1' };
 const host = Object.assign(Object.create(KernelBrowserHost.prototype), {
  generation: 2,
  browser: {},
  scales: new Map([['tab-1', 1]]),
  layouts: new Map([['tab-1', { width: 300, height: 120 }]]),
  viewport: () => ({ device_scale_factor: 1 }),
  protection: { unknown: false, values: [], targets: [] },
  displays: new Map(),
  tabs: new Map([['tab-1', tab]]),
  deferredRestoreTabs: new Set(),
  unloadedTabs: new Set(),
  agentBusy: new Map(),
  noteAgentTabActivity: () => {},
  isDeferredUnloaded: () => false,
  start: async () => {},
  target: async () => tab,
  wakeTarget: async () => {},
  holdBackground: async () => {},
  screenshot: async () => ({
   generation: 2,
   tab_id: 'tab-1',
   document_id: 'doc-1',
   mime_type: 'image/png',
   data_base64: pngBase64,
   width: 300,
   height: 120,
  }),
  displayScreenshot: async () => ({
   generation: 2,
   tab_id: 'tab-1',
   document_id: 'doc-1',
   mime_type: 'image/png',
   data_base64: pngBase64,
   width: 300,
   height: 120,
  }),
  observe: (result) => result,
 });
 try {
  const saved = await KernelBrowserHost.prototype.requestNow.call(
   host,
   { op: 'screenshot', tab_id: 'tab-1', generation: 2, focused_agent: true, path: 'qa/shot.png', _save_roots: [workspace] },
  );
  assert.equal(saved.path, 'qa/shot.png');
  assert.equal(saved.bytes, expectedBytes.length);
  assert.equal(saved.data_base64, pngBase64);
  assert.deepEqual(await readFile(path.join(workspace, 'qa/shot.png')), expectedBytes);

  for (const badPath of ['../outside/p.png', path.join(outside, 'abs.png'), 'escape-link/p.png']) {
   await assert.rejects(
    () => KernelBrowserHost.prototype.requestNow.call(
     host,
     { op: 'screenshot', tab_id: 'tab-1', generation: 2, focused_agent: true, path: badPath, _save_roots: [workspace] },
    ),
    error => error?.code === 'user_domain_not_granted',
    `must refuse escape path ${badPath}`,
   );
  }
  assert.equal(await readFile(path.join(outside, 'target.png'), 'utf8'), 'keep');
 } finally {
  await rm(root, { recursive: true, force: true });
 }
});


test('Row 3250: full_page screenshot with path writes PNG bytes even when inline return falls back to JPEG', async () => {
 const { mkdtemp, mkdir, readFile, rm } = await import('node:fs/promises');
 const { tmpdir } = await import('node:os');
 const path = await import('node:path');
 const root = await mkdtemp(path.join(tmpdir(), 'kernel-shot-fullpage-png-'));
 const workspace = path.join(root, 'workspace');
 await mkdir(workspace);
 const pngPrefix = Buffer.from(pngHeader(1200, 3000), 'base64');
 const largePngBytes = Buffer.concat([pngPrefix, Buffer.alloc(3_200_000, 0x42)]);
 const largePngBase64 = largePngBytes.toString('base64');
 assert.ok(largePngBase64.length > 4 * 1024 * 1024, 'fixture PNG must exceed inline 4 MiB base64 cap');
 const jpegBytes = Buffer.from([0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46, 0x00, 0xff, 0xd9]);
 const jpegBase64 = jpegBytes.toString('base64');
 const tab = { tab_id: 'tab-1', target_id: 'target-1', document_id: 'doc-1' };
 const formatsSeen = [];
 const connection = {
  async send(method, params) {
   if (method === 'Runtime.evaluate') return { result: { value: 'doc-1' } };
   if (method === 'Page.getFrameTree') return { frameTree: { frame: { id: 'target-1', loaderId: 'doc-1' } } };
   if (method === 'Page.getLayoutMetrics') return { cssContentSize: { width: 1200, height: 3000 }, cssVisualViewport: { pageX: 0, pageY: 0 } };
   if (method === 'Page.captureScreenshot') {
    formatsSeen.push(params.format);
    return { data: params.format === 'png' ? largePngBase64 : jpegBase64 };
   }
   return {};
  },
 };
 const host = Object.assign(Object.create(KernelBrowserHost.prototype), {
  generation: 3,
  browser: {
   resolvePageTarget: async () => ({ connection, sessionId: 'sess-1' }),
   inputCapture: { run: async (_conn, _sid, fn) => fn() },
   fillTargets: new Map(),
  },
  scales: new Map([['tab-1', 1]]),
  layouts: new Map([['tab-1', { width: 1200, height: 800 }]]),
  viewport: () => ({ device_scale_factor: 1 }),
  pageSize: () => ({ width: 1200, height: 800 }),
  protection: { unknown: false, values: [], targets: [] },
  sampleLane: () => ({ run: (_kind, fn) => fn() }),
  displays: new Map(),
  tabs: new Map([['tab-1', tab]]),
  deferredRestoreTabs: new Set(),
  unloadedTabs: new Set(),
  agentBusy: new Map(),
  noteAgentTabActivity: () => {},
  isDeferredUnloaded: () => false,
  start: async () => {},
  target: async () => tab,
  wakeTarget: async () => {},
  holdBackground: async () => {},
  observe: (result) => result,
 });
 try {
  const saved = await KernelBrowserHost.prototype.requestNow.call(
   host,
   { op: 'screenshot', tab_id: 'tab-1', generation: 3, focused_agent: true, full_page: true, path: 'qa/full.png', _save_roots: [workspace] },
  );
  assert.deepEqual(formatsSeen, ['png', 'jpeg']);
  assert.equal(saved.mime_type, 'image/jpeg');
  assert.equal(saved.data_base64, jpegBase64);
  assert.equal(saved._file_base64, undefined);
  assert.equal(saved.path, 'qa/full.png');
  assert.equal(saved.bytes, largePngBytes.length);
  const onDisk = await readFile(path.join(workspace, 'qa/full.png'));
  assert.deepEqual(onDisk.subarray(0, 8), Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]));
  assert.deepEqual(onDisk, largePngBytes);
 } finally {
  await rm(root, { recursive: true, force: true });
 }
});
