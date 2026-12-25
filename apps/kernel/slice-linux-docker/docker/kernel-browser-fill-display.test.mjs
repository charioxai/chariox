// MP-08/MP-10/MP-11: display consumes only the shared Vault fill-target boxes.
// Exact native/CDP fill fences are supplementary to real live drills.
import test from 'node:test';
import assert from 'node:assert/strict';
import {captureRegionMasks, captureProtectionFence, NativeRegionProtection, hasProtectedTarget} from './kernel-browser-region-protection.mjs';

test('MP-08/MP-11 the home display audience never disables the model capture fence',async()=>{
 const policy={display_masked:false,targets:[{kind:'browser'}],values:['synthetic']};
 const browser={fillTargets:new Map([['fill',{}]])};
 assert.equal(hasProtectedTarget(policy,browser),false);
 assert.deepEqual(await new NativeRegionProtection(null,'S',{policy,browser}).measure(),[]);
 const display=await captureRegionMasks(null,'S',{policy});
 assert.deepEqual(await display.afterCapture({width:1280,height:800}),[]);
 let calls=0;
 const model=await captureProtectionFence(null,'S','T',policy,{measure:async()=>{calls++;return page([[10,20,30,40]]);}});
 assert.deepEqual(await model.afterCapture({width:1280,height:800}),[{x:10,y:20,width:30,height:40}]);
 assert.equal(calls,2,'model captures always measure the Vault target');
 assert.equal(hasProtectedTarget({...policy,display_masked:true},browser),true);
});

test('MP-11 display has no independent generic field, frame or shadow masks', async () => {
  const calls=[];
  const connection={async send(method){calls.push(method);if(method==='DOM.getDocument')return {root:{nodeId:1,children:[{nodeId:2,localName:'iframe'},{nodeId:3,localName:'input',attributes:['type','password']}]}};if(method==='DOM.querySelectorAll')return {nodeIds:[2,3]};return {model:{border:[0,0,100,0,100,100,0,100]}};}};
  const guard=await captureRegionMasks(connection,'s');
  assert.deepEqual(await guard.afterCapture({width:1280,height:800}),[]);
  assert.deepEqual(calls,[], 'the fill-target collector owns inspection');
});

test('MP-11 changing field boxes refuse a capture instead of masking the frame', async () => {
  let count=0;
  const measure=async()=>({viewport:[1280,800],regions:[[10+(count++?10:0),20,30,40]],withheld:[]});
  const fence=await captureProtectionFence({},'s','t',{targets:[{}]}, {measure});
  await assert.rejects(fence.afterCapture({width:1280,height:800}), /fill-target capture/);
});

test('MP-11 unavailable collector refuses capture without inventing a full-frame mask', async () => {
  await assert.rejects(async()=>{const fence=await captureProtectionFence({},'s','t',{targets:[{}]}, {measure:async()=>{throw Error('unavailable');}});await fence.afterCapture({width:1280,height:800});}, /fill-target capture/);
});

const policy={unknown:false,targets:[],values:[]};
const page=regions=>({document_id:'D',viewport:[1280,800],regions,withheld:[]});
test('MP-08/MP-11 native fill fence masks only field pixels at DPR2',async()=>{
 const fence=await captureProtectionFence(null,'S','T',policy,{measure:async()=>page([[10,20,100,30]])});
 assert.deepEqual(await fence.afterCapture({width:2560,height:1600}),[{x:20,y:40,width:200,height:60}]);
 const source=new NativeRegionProtection(null,'S',{policy});source.measure=async()=>[[10,20,100,30]];
 await source.refresh();assert.deepEqual(await source.regions({width:1280,height:800,captured_ms:source.beforeAt+1}),[{x:10,y:20,width:100,height:30}]);
});
test('MP-08/MP-11 password-to-plain and moved fields retry without a page mask',async()=>{
 for(const after of [[[10,20,100,30]],[[11,20,100,30]]]){
  let n=0;const before=after[0][0]===10?[]:[[10,20,100,30]];
  const fence=await captureProtectionFence(null,'S','T',policy,{measure:async()=>page(n++?after:before)});
  await assert.rejects(fence.afterCapture({width:1280,height:800}),e=>e.code==='fill_capture_retry');
 }
});
test('MP-08/MP-11 unbound or stale native captures retry instead of broad masking',async()=>{
 await assert.rejects(captureProtectionFence(null,'S','T',{...policy,unknown:true}),e=>e.code==='fill_capture_retry');
 const source=new NativeRegionProtection(null,'S',{policy});source.measure=async()=>[];await source.refresh();
 await assert.rejects(source.regions({width:1280,height:800,captured_ms:source.beforeAt-1}),e=>e.code==='fill_capture_retry');
 assert.deepEqual(await source.regions({width:1280,height:800,captured_ms:source.beforeAt+1}),[]);
});

test('Row 1449: NativeRegionProtection fences concurrent refresh() monotonically, clears fencedAt on retire, and fails closed on unknown policy', async () => {
  // Case 1: unknown policy with display_masked !== false must fail closed with fill_capture_retry instead of returning [].
  const unknownSource = new NativeRegionProtection(null, 'S', { policy: { unknown: true, targets: [], values: [] } });
  await assert.rejects(unknownSource.measure(), e => e.code === 'fill_capture_retry');

  // Case 2: overlapping refresh() calls must not let an older slower measurement overwrite a newer fence.
  const source = new NativeRegionProtection(null, 'S', { policy });
  let releaseFirst;
  let calls = 0;
  source.measure = async () => {
    calls++;
    if (calls === 1) {
      await new Promise(resolve => { releaseFirst = resolve; });
      return [[1, 1, 10, 10]];
    }
    return [[50, 50, 20, 20]];
  };
  const firstRefresh = source.refresh();
  await new Promise(r => setImmediate(r));
  await source.refresh();
  const newerGuard = source.guard;
  releaseFirst();
  await assert.rejects(firstRefresh, /retired/, 'superseded concurrent refresh() must reject as retired');
  assert.equal(source.guard, newerGuard, 'older refresh() must not overwrite newer guard');

  // Case 3: retire() must reset beforeAt to -Infinity.
  source.retire();
  assert.equal(source.beforeAt, -Infinity, 'retire() must reset fencedAt to -Infinity');
});

test('Row 2273: displayCredit forces protected masking and bypasses unmasked compositor when stream.masked is true', async () => {
  const { displayCredit } = await import('./kernel-browser-display-credit.mjs');
  const { DisplayStream } = await import('./kernel-browser-display.mjs');
  const { encodePng } = await import('./kernel-browser-pixels.mjs');
  const screenshotCalls = [];
  let compositorLookups = 0;
  const pixels = Buffer.alloc(64 * 64 * 4, 200);
  const fullPng = encodePng(64, 64, pixels);
  const thumbPng = encodePng(8, 8, Buffer.alloc(8 * 8 * 4, 200));
  const tab = { tab_id: 'tab-1', target_id: 'target-1', document_id: 'doc-1', input_epoch: 0 };
  const stream = new DisplayStream(
    { subscription_id: 'sub-1', tab_id: 'tab-1', device_scale_factor: 1, bitrate: 2_000_000, codec: 'png', css_width: 64, css_height: 64 },
    { now: () => 0, wait: async () => {}, encoder: { close: async () => {} } }
  );
  stream.masked = true;
  const host = {
    generation: 1,
    protection: { display_masked: false, unknown: false, targets: [{ kind: 'browser' }], values: [] },
    inputEpochs: new Map(),
    inputChangedAt: new Map(),
    scrolling: new Map(),
    compositors: new Map(),
    browser: {
      fillTargets: new Map(),
      resolvePageTarget: async () => ({
        connection: {
          send: async (method) => method === 'Page.getFrameTree'
            ? { frameTree: { frame: { loaderId: 'doc-1' } } }
            : { cssVisualViewport: { pageX: 0, pageY: 0 }, visualViewport: { scale: 1 } },
        },
        sessionId: 'sess-1',
      }),
    },
    timing: () => {},
    pageSize: () => ({ width: 64, height: 64 }),
    displayTarget: async () => tab,
    compositorFor: async () => { compositorLookups++; return { native: true, attested: true, sample: () => null }; },
    displayScreenshot: async (_tab, clip, display, forceMask) => {
      screenshotCalls.push({ clip, display, forceMask });
      return {
        generation: 1,
        tab_id: 'tab-1',
        document_id: 'doc-1',
        data_base64: clip ? thumbPng : fullPng,
      };
    },
  };
  try {
    const res = await displayCredit(host, stream, { generation: 1, after_sequence: 0 }, new AbortController().signal);
    assert.equal(res.frame_sent, true);
    assert.equal(compositorLookups, 0, 'masked agent display stream must bypass unmasked native compositor when Vault targets exist');
    assert.ok(screenshotCalls.length >= 1, 'must capture through displayScreenshot');
    assert.ok(screenshotCalls.every(c => c.forceMask === true), 'every capture for a masked agent display stream must pass forceMask=true');
  } finally {
    await stream.close();
  }
});

test('Row 2273: maskPolicy forces display_masked=true for non-owner mirror streams even when owner browser has display_masked=false', async () => {
  const { maskPolicy } = await import('./kernel-browser-mirror2.mjs');
  const ownerBrowserPolicy = { unknown: false, display_masked: false, targets: [{ kind: 'browser' }], values: ['synthetic'] };
  const agentPolicy = maskPolicy({ audience: 'masked' }, ownerBrowserPolicy);
  assert.equal(agentPolicy.display_masked, true);
  assert.deepEqual(agentPolicy.targets, ownerBrowserPolicy.targets);
  let measured = 0;
  const guard = await captureRegionMasks(null, 'S', {
    targetId: 'T',
    policy: agentPolicy,
    measure: async () => { measured++; return { document_id: 'D', viewport: [1280, 800], regions: [[10, 20, 30, 40]], withheld: [] }; },
  });
  assert.deepEqual(await guard.afterCapture({ width: 1280, height: 800 }), [{ x: 10, y: 20, width: 30, height: 40 }]);
  assert.equal(measured, 2, 'masked agent mirror stream must measure protected Vault targets');

  const ownerView = maskPolicy({ audience: 'owner' }, ownerBrowserPolicy);
  assert.equal(ownerView.display_masked, false, 'owner mirror view must explicitly disable display_masked');
  assert.deepEqual(ownerView.targets, []);
  let ownerMeasured = 0;
  const ownerGuard = await captureRegionMasks(null, 'S', {
    targetId: 'T',
    policy: ownerView,
    measure: async () => { ownerMeasured++; throw new Error('owner view must never run protection measuring'); },
  });
  assert.deepEqual(await ownerGuard.afterCapture({ width: 1280, height: 800 }), []);
  assert.equal(ownerMeasured, 0, 'owner mirror view must skip captureProtectionFence measuring');
});

test('Row 2273: _masked_display refuses native region/window display targets', async () => {
  const { KernelBrowserHost } = await import('./kernel-browser-host.mjs');
  const host = new KernelBrowserHost('/unused-row2273-profile', { chromium: { start: async () => { throw new Error('must not launch'); } } });
  host.start = async () => {};
  host.browser = {};
  host.protection = { unknown: false, targets: [], values: [] };
  await assert.rejects(
    host.request({
      op: 'display_subscribe',
      tab_id: 'tab-1',
      generation: 1,
      _masked_display: true,
      target: { kind: 'browser_window', window_generation: 1 },
      codecs: ['png', 'avc1.420033'],
      bitrate: 2_000_000,
      device_scale_factor: 1,
    }),
    /whole-page tab subscriptions only/,
  );
});
