// MP-08/MP-10/MP-11: §2a private resolver regressions; not live acceptance.
import test from 'node:test';
import assert from 'node:assert/strict';
import { Mirror2Regions } from './kernel-browser-mirror2-regions.mjs';

function fixture() {
  const tab = { tab_id: 'tab', document_id: 'doc', target_id: 'target' };
  const host = { generation: 7, protection: {}, pageSize: () => ({width:1280,height:800}), tabs: new Map([['tab', tab]]), scales: new Map([['tab', 2]]), displays: new Map(), removed: [],
    async removeDisplay(id) { this.removed.push(id); this.displays.delete(id); } };
  const stream = { id: 'mirror', scope: 'owner', tab_id: 'tab', wire: 2, document_id: 'doc', issued: 6, resetAt: 3, policy: host.protection, chain: Promise.resolve(), frames: new Map(), frameSlots: new Map(),
    introduced: new Map([['n1', 3], ['n2', 3], ['n3', 3]]), identity: new Map(), world: { ref: 'observer', connection: { isOpen: () => true }, frame: { loaderId: 'doc' } } };
  stream.world.sessionId='s';stream.world.contextId=77;stream.world.frame.id='frame';
  let layerListener;
  Object.assign(stream.world.connection,{subscribe(fn){layerListener=fn;return()=>{layerListener=null}},async send(method,params){
    if(method==='LayerTree.enable')layerListener?.({sessionId:'s',method:'LayerTree.layerTreeDidChange',params:{layers:[{backendNodeId:42,drawsContent:true,width:200,height:100}]}});
    if(method==='Runtime.evaluate')return{result:params.awaitPromise?{value:true}:{objectId:'media'}};
    if(method==='DOM.describeNode')return{node:{nodeType:1,nodeName:'CANVAS',backendNodeId:42}};
    return{};
  }});
  host.browser = { connection: stream.world.connection };
  const service = { host, streams: new Map([['mirror', stream]]), require(id, scope, generation) { if (id !== 'mirror' || scope !== stream.scope || generation !== host.generation || !this.streams.has(id)) throw Error('foreign'); return stream; } };
  let boxes = [{ id: 'n3', box: [10, 20, 200, 100] }];
  const mirror = { host, service, frames:{loaderId:async()=>tab.document_id}, hurry() {}, async regionBoxes() { return boxes; }, async resolveInput(s, t, input) { return { input }; } };
  const regions = new Mirror2Regions(mirror);
  regions.record(stream, { reset: true, nodes: [{id:'n1', parent:null, kind:'document'}, {id:'n2', parent:'n1', kind:'element'}, {id:'n3', parent:'n2', kind:'tile'}] });
  const target = {mirror_subscription_id:'mirror', generation:7, document_id:'doc', sequence:5, region_id:'n3'};
  return { host, stream, service, mirror, regions, target, tab, boxes, setBoxes: value => { boxes = value; } };
}

test('MP-11: stale/ahead/unintroduced sequences and foreign caller refuse', async () => {
  const f = fixture();
  for (const sequence of [0, 2, 7, 3.5]) await assert.rejects(f.regions.resolve({...f.target, sequence}, 'owner'));
  f.stream.introduced.set('n3', 6); await assert.rejects(f.regions.resolve(f.target, 'owner'));
  await assert.rejects(f.regions.resolve(f.target, 'other'));
  await assert.rejects(f.regions.resolve({...f.target, rect: {x:0,y:0,width:1280,height:800}}, 'owner'));
});
test('MP-11: changed identity retires the exact display and cannot be re-used', async () => {
  const f = fixture(), lease = await f.regions.resolve(f.target, 'owner');
  assert.equal(await lease.isCurrent(), true);
  lease.attachDisplay({subscription_id:'display', observed_by:'owner', tab_id:'tab'});
  f.stream.identity.set('n3', 6);
  assert.equal(await lease.isCurrent(), false); assert.deepEqual(f.host.removed, ['display']);
  await assert.rejects(f.regions.resolve(f.target, 'owner'));
});
test('MP-11: a transformed region leases its on-screen rect; masks and ordinary elements never grant a crop', async () => {
  const f = fixture(); f.boxes[0].distorted = 'transform';
  const lease = await f.regions.resolve(f.target, 'owner');
  assert.deepEqual(lease.rect, {x:10,y:20,width:200,height:100}); assert.deepEqual(lease.element_offset, {x:0,y:0});
  for (const kind of ['mask', 'element']) { f.regions.record(f.stream, {reset:true,nodes:[{id:'n3',parent:null,kind}]}); await assert.rejects(f.regions.resolve(f.target,'owner')); }
});
test('MP-11: navigation, subscription loss, policy change and removal retire', async () => {
  for (const mutate of [f => f.tab.document_id='next', f => f.service.streams.clear(), f => f.host.protection={}, f => f.regions.record(f.stream,{ops:[{op:'children',id:'n2',nodes:[]}]})]) {
    const f=fixture(), lease=await f.regions.resolve(f.target,'owner'); mutate(f);
    assert.equal(await lease.isCurrent(),false); await assert.rejects(lease.resolveInput({sequence:5,x:1,y:1,kind:'click'},'owner'));
  }
});
test('MP-08/MP-10/MP-11: clipped live geometry and region input use mirror fences', async () => {
  const f=fixture(); f.setBoxes([{id:'n3',box:[-20,20,100,100]}]);
  const lease=await f.regions.resolve(f.target,'owner');
  assert.deepEqual(lease.rect,{x:0,y:20,width:80,height:100}); assert.equal(lease.device_scale_factor,2);
  const resolved=await lease.resolveInput({sequence:5,x:4,y:8,kind:'click'},'owner');
  assert.deepEqual(resolved.input.action,{kind:'click',node_id:'n3',x:24,y:8});
  await assert.rejects(lease.resolveInput({sequence:5,x:80,y:8,kind:'click'},'owner'));
  await assert.rejects(lease.resolveInput({sequence:5,x:4,y:8,kind:'click',_agent_input:true},'owner'));
  f.setBoxes([{id:'n3',box:[-20,21,100,100]}]); assert.equal(await lease.isCurrent(),false);
});
test('MP-08/MP-10/MP-11: private placement is relative to the original opaque element, including frame/viewport clipping', async () => {
  for (const [box,clip,expected] of [
    [[-20,20,100,100],undefined,{x:20,y:0}],
    [[50,60,200,100],[70,80,80,40],{x:20,y:20}],
    [[10.25,20.75,200,100],undefined,{x:0,y:0}],
  ]) {
    const f=fixture(); f.setBoxes([{id:'n3',box,...(clip?{clip}:{})}]);
    const lease=await f.regions.resolve(f.target,'owner');
    assert.deepEqual(lease.element_offset,expected);assert(Object.isFrozen(lease.element_offset));
    await assert.rejects(f.regions.resolve({...f.target,element_offset:expected},'owner'));
    await lease.close();assert.equal(await lease.isCurrent(),false);
  }
});
test('MP-11: resolver serializes behind the issued packet and rechecks after live measurement', async () => {
  const f=fixture(); let release; f.stream.chain=new Promise(r=>release=r); let done=false;
  const pending=f.regions.resolve(f.target,'owner').then(x=>{done=true;return x}); await new Promise(r=>setImmediate(r)); assert.equal(done,false); release(); await pending;
  f.mirror.regionBoxes=async()=>{f.host.protection={};return f.boxes;}; await assert.rejects(f.regions.resolve(f.target,'owner'));
});

test('MP-11: a children delta retains issued opaque siblings and removes departed subtrees', async () => {
  const f=fixture(); f.regions.record(f.stream,{ops:[{op:'children',id:'n2',children:['n3','n4'],nodes:[{id:'n4',parent:'n2',kind:'element'}]}]});
  assert.equal((await f.regions.resolve(f.target,'owner')).region_id,'n3');
  f.regions.record(f.stream,{ops:[{op:'children',id:'n1',children:[],nodes:[]}]});
  await assert.rejects(f.regions.resolve(f.target,'owner'));
});

test('MP-11: only current kernel-reported media gets a comparison exclusion',async()=>{
 const f=fixture(),lease=await f.regions.resolve(f.target,'owner');
 assert.deepEqual((await lease.attestationState()).media,[]);
 f.boxes[0].media=true;
 assert.deepEqual((await lease.attestationState()).media.map(({id,box})=>({id,box})),[{id:'n3',box:[10,20,200,100]}]);
 await assert.rejects(f.regions.resolve({...f.target,media:[f.boxes[0]]},'owner'));
 f.boxes.push({id:'n4',box:[0,0,10,10],media:true});
 await assert.rejects(lease.attestationState(),/region_target/,'unissued media cannot supply an exclusion');
});
test('MP-11: stale documents and wrong target identities refuse attestation evidence',async()=>{
 for(const mutate of [f=>f.tab.document_id='next',f=>f.host.tabs.set('tab',{...f.tab,target_id:'other'}),f=>f.stream.identity.set('n3',6)]){
  const f=fixture(),lease=await f.regions.resolve(f.target,'owner');f.boxes[0].media=true;mutate(f);
  await assert.rejects(lease.attestationState(),/retired/);
 }
});
test('MP-08/MP-10/MP-11 completed subscribe cancellation does not poison the owned region lease',async()=>{
 const f=fixture(),request=new AbortController();f.boxes[0].media=true;
 const cancelled=new AbortController();cancelled.abort();
 await assert.rejects(f.regions.resolve(f.target,'owner',{signal:cancelled.signal}));
 const lease=await f.regions.resolve(f.target,'owner',{signal:request.signal});
 request.abort(); // RPC lifetime ended; the display has its own close/expiry.
 assert.equal(await lease.isCurrent(),true);
 assert.equal((await lease.attestationState()).media.length,1);
 await lease.close();assert.equal(await lease.isCurrent(),false);
});

test('MP-08/MP-10/MP-11: region leases cover the resized viewport and retire when it changes', async () => {
  const f=fixture(); let size={width:1610,height:900}; f.host.pageSize=()=>({...size});
  f.setBoxes([{id:'n3',box:[1250,780,500,200]}]);
  const lease=await f.regions.resolve(f.target,'owner');
  assert.deepEqual(lease.rect,{x:1250,y:780,width:360,height:120});
  assert.equal(lease.css_width,1610); assert.equal(lease.css_height,900);
  lease.attachDisplay({subscription_id:'display',observed_by:'owner',tab_id:'tab'});
  size={width:1700,height:900};
  assert.equal(lease.isAlive(),false);
  assert.equal(await lease.isCurrent(),false); assert.deepEqual(f.host.removed,['display']);
});

test('V1-B region lease translates crop on scroll via moveRegionCrop and updates resolveInput coordinates', async () => {
  const f=fixture();
  const lease=await f.regions.resolve(f.target,'owner');
  const moves=[];
  const display={subscription_id:'disp',observed_by:'owner',tab_id:'tab',
    moveRegionCrop:async now=>{moves.push(now.rect);return now.rect.width===200&&now.rect.height===100;}};
  lease.attachDisplay(display);
  // Vertical scroll shifts box from y=20 to y=140 (same dimensions): moves crop in place without retiring.
  f.setBoxes([{id:'n3',box:[10,140,200,100]}]);
  assert.equal(await lease.isCurrent(),true);
  assert.deepEqual(moves,[{x:10,y:140,width:200,height:100}]);
  assert.deepEqual(f.host.removed,[]);
  const resolved=await lease.resolveInput({sequence:5,x:15,y:25,kind:'click'},'owner');
  assert.deepEqual(resolved.input.action,{kind:'click',node_id:'n3',x:15,y:25});
  // Clipping shrinks height: moveRegionCrop returns false -> lease retires cleanly.
  f.setBoxes([{id:'n3',box:[10,-40,200,100]}]);
  assert.equal(await lease.isCurrent(),false);
  assert.deepEqual(f.host.removed,['disp']);
});

test('row 1218 fix 5: transient same-document frameStartedNavigating does not retire a healthy region lease while cross-document loader change still retires', async () => {
  const { BrowserActionError } = await import('./browser-controller-actions.mjs');
  const f = fixture();
  let currentLoader = 'doc';
  f.stream.world = {
    sessionId: 'sess-1',
    connection: {
      isOpen: () => true,
      send: async (method) => {
        if (method === 'Page.getFrameTree') return { frameTree: { frame: { id: 'main', loaderId: currentLoader } } };
        return {};
      },
    },
  };
  f.host.browser = {
    documentIdsByTarget: new Map([['target', 'doc']]),
    suspendedPageFrames: new Map([['target', { frame: { id: 'main', loaderId: 'doc' } }]]),
  };
  const lease = await f.regions.resolve(f.target, 'owner');
  let removed = 0;
  f.host.removeDisplay = async () => { removed++; };
  lease.attachDisplay({ subscription_id: 'disp-1', observed_by: 'owner', tab_id: 'tab', endLease() {} });

  // Simulate a transient captureDocumentOwner stale_document_reference while pageFramesByTarget
  // was briefly suspended by a same-document navigation (loaderId is still 'doc').
  let calls = 0;
  f.mirror.regionBoxes = async () => {
    calls++;
    if (calls === 1) throw new BrowserActionError('stale_document_reference', 'browser capture owner retired');
    return f.boxes;
  };
  assert.equal(await lease.isCurrent(), true, 'same-document transient owner suspension must not retire region lease');
  assert.equal(removed, 0, 'display must remain attached across same-document URL change');
  assert.equal(lease.isAlive(), true);

  // Now simulate a REAL cross-document navigation (loaderId changes to 'doc-2'): MUST retire immediately.
  currentLoader = 'doc-2';
  f.mirror.regionBoxes = async () => { throw new BrowserActionError('stale_document_reference', 'browser capture owner retired'); };
  assert.equal(await lease.isCurrent(), false, 'real cross-document navigation must retire region lease');
  assert.equal(removed, 1, 'display must be removed on real cross-document navigation');
  assert.equal(lease.isAlive(), false);
});

test('row 1218 fix 6: periodic re-measure uses targeted regionBox, absorbs sub-pixel DPR rounding, updates moves in place, and only retires on real removal', async () => {
  const f = fixture();
  const marks = [];
  f.host.timing = label => marks.push(label);
  let fullRegionBoxesCalls = 0, targetedRegionBoxCalls = 0;
  let currentBox = { id: 'n3', box: [10, 20, 200, 100], clip: [10, 20, 200, 100], distorted: false };
  f.mirror.regionBoxes = async () => { fullRegionBoxesCalls++; return []; };
  // Initial resolve uses regionBoxes; make sure n3 is visible at resolve time, then omit n3 from full
  // regionBoxes (simulating sibling sameClip/coveredBy churn) while targeted regionBox still sees n3 alive.
  f.mirror.regionBoxes = async () => {
    fullRegionBoxesCalls++;
    return fullRegionBoxesCalls === 1 ? [currentBox] : [];
  };
  f.mirror.regionBox = async (_stream, _tab, regionId) => {
    targetedRegionBoxCalls++;
    return regionId === 'n3' && currentBox ? { box: currentBox } : { missing: 'stale' };
  };
  const lease = await f.regions.resolve(f.target, 'owner');
  assert.equal(fullRegionBoxesCalls, 1, 'initial resolve checks full regionBoxes admission');
  const moves = [];
  const display = {
    subscription_id: 'disp-fix6', observed_by: 'owner', tab_id: 'tab',
    moveRegionCrop: async now => {
      moves.push(now.rect);
      return Math.abs(now.rect.width - 200) <= 1 && Math.abs(now.rect.height - 100) <= 1;
    },
  };
  lease.attachDisplay(display);

  // 1) Repeated periodic re-measures on a static player with sibling regionBoxes churn must NOT retire.
  for (let i = 0; i < 4; i++) {
    assert.equal(await lease.isCurrent(), true, `static periodic re-measure #${i + 1} must not retire`);
  }
  assert.equal(fullRegionBoxesCalls, 1, 'periodic validate must use targeted regionBox instead of full-page regionBoxes');
  assert.equal(targetedRegionBoxCalls, 4);
  assert.deepEqual(f.host.removed, []);

  // 2) Sub-pixel / DPR 2 rounding jitter (< 1/scale px) must update in place without retiring even when display has no moveRegionCrop.
  const fSub = fixture();
  let subBox = { id: 'n3', box: [10, 20, 200, 100], clip: [10, 20, 200, 100], distorted: false };
  fSub.mirror.regionBoxes = async () => [subBox];
  fSub.mirror.regionBox = async () => ({ box: subBox });
  const subLease = await fSub.regions.resolve(fSub.target, 'owner');
  subBox = { id: 'n3', box: [10.25, 20.25, 199.75, 100.25], clip: [10.25, 20.25, 199.75, 100.25], distorted: false };
  assert.equal(await subLease.isCurrent(), true, 'sub-pixel DPR rounding (< 0.5 css px at DPR 2) must update lease in place without retiring');

  // 3) Real move (including fractional phase) updates in place via moveRegionCrop; resolveInput follows moved coordinates.
  currentBox = { id: 'n3', box: [10.25, 140.25, 200, 100], clip: [10.25, 140.25, 200, 100], distorted: false };
  assert.equal(await lease.isCurrent(), true, 'real move must update lease in place');
  assert.equal(moves.length, 1);
  assert.deepEqual(f.host.removed, []);
  const resolved = await lease.resolveInput({ sequence: 5, x: 15, y: 25, kind: 'click' }, 'owner');
  assert.deepEqual(resolved.input.action, { kind: 'click', node_id: 'n3', x: 15, y: 25 });

  // 4) Real target disappearance still retires immediately and records measure_region_target.
  currentBox = null;
  assert.equal(await lease.isCurrent(), false, 'actually removed target must retire lease');
  assert.deepEqual(f.host.removed, ['disp-fix6']);
  assert.ok(marks.some(m => m.startsWith('region_lease_retired measure_region_target')), `expected measure_region_target mark, got: ${marks.join(', ')}`);
});

test('row 1218 fix 7: resolve refuses duplicate active display for same region and classifies excluded tiles as region_excluded', async () => {
  const f = fixture();
  const lease1 = await f.regions.resolve(f.target, 'owner');
  lease1.attachDisplay({ subscription_id: 'disp-owner', observed_by: 'owner', tab_id: 'tab', regionLease: lease1 });

  // A second independent subscribe for the exact same (stream, region_id) must be refused while disp-owner is active.
  await assert.rejects(
    f.regions.resolve(f.target, 'owner'),
    err => err?.mirrorReason === 'region_duplicate',
    'second independent resolve for an already-active region display must refuse with region_duplicate',
  );

  // Rebinding with the SAME bindingId (resizeRebind) must still succeed.
  const rebound = await f.regions.resolve(f.target, 'owner', { bindingId: lease1.binding_id });
  assert.equal(rebound.binding_id, lease1.binding_id);
  await lease1.close();
  await rebound.close();

  // Resolving a tile excluded from regionBoxes() (e.g. hidden/occluded ambient canvas) marks resolveExcluded while keeping region_target.
  const f2 = fixture();
  f2.setBoxes([]);
  await assert.rejects(
    f2.regions.resolve(f2.target, 'owner'),
    err => err?.mirrorReason === 'region_target' && err?.resolveExcluded === true,
    'tile excluded from regionBoxes at resolve time must mark resolveExcluded while keeping region_target',
  );

  // An already-admitted canvas lease must retire cleanly when targeted regionBox reports excluded
  // (e.g. an opaque player or playing <video> later appears above the backdrop canvas).
  const f3 = fixture();
  const marks = [];
  f3.host.timing = m => marks.push(m);
  let excluded = false;
  f3.mirror.regionBox = async () => (excluded ? { missing: 'excluded' } : { box: f3.boxes[0] });
  const canvasLease = await f3.regions.resolve(f3.target, 'owner');
  canvasLease.attachDisplay({ subscription_id: 'disp-canvas', observed_by: 'owner', tab_id: 'tab', regionLease: canvasLease });
  assert.equal(await canvasLease.isCurrent(), true, 'uncovered canvas lease stays current while valid');
  excluded = true;
  assert.equal(await canvasLease.isCurrent(), false, 'canvas lease must retire once targeted measureRegion excludes it');
  assert.deepEqual(f3.host.removed, ['disp-canvas']);
  assert.ok(marks.includes('region_lease_retired measure_region_target_excluded'), `expected measure_region_target_excluded mark, got: ${marks.join(', ')}`);
});

test('V5-C retiring an old lease after resizeRebind does not delete the rebound lease or remove the shared display', async () => {
  const f=fixture();
  const lease1=await f.regions.resolve(f.target,'owner');
  const display={subscription_id:'disp',observed_by:'owner',tab_id:'tab',regionLease:lease1};
  lease1.attachDisplay(display);
  const lease2=await f.regions.resolve(f.target,'owner',{bindingId:lease1.binding_id});
  assert.equal(lease2.binding_id,lease1.binding_id);
  display.regionLease=lease2;
  lease2.attachDisplay(display);
  await lease1.close();
  assert.equal(f.regions.leases.get(lease2.binding_id),lease2,'old lease close must not evict rebound lease');
  assert.deepEqual(f.host.removed,[],'old lease close must not remove display owned by rebound lease');
  await lease2.close();
  assert.deepEqual(f.host.removed,['disp']);
});

test('V1-scroll: stationary sticky regions keep their direct lease across scrolls; moving/un-sticking regions end it', async () => {
  const f=fixture();
  const lease=await f.regions.resolve(f.target,'owner');
  let ended=0, regionBoxReads=0;
  f.mirror.regionBoxes=async()=>{regionBoxReads++;return f.boxes;};
  const display={subscription_id:'disp',observed_by:'owner',tab_id:'tab',endLease(){ended++;}};
  lease.attachDisplay(display);
  // First scroll: un-pinned region ends direct lease up front (MP-11 safety before scrolling Chrome),
  // then reconcileScroll sees the box stayed identical and marks it scroll-pinned + verified.
  const watch1=f.regions.prepareScroll(f.stream);
  assert.deepEqual(watch1,['n3']);
  assert.equal(ended,1,'un-pinned lease ends direct lease before first scroll');
  f.stream.movedAt=1001;
  f.regions.reconcileScroll(f.stream,[{id:'n3',box:[10,20,200,100],clip:[10,20,200,100],distorted:false}],1001);
  assert.equal(await lease.publishCurrent(),true);
  assert.equal(regionBoxReads,0,'reconcileScroll refreshes publishCurrent cache without extra CDP round trip');

  // Subsequent scrolls while stationary: direct lease stays alive (no keyframe storm, no stall).
  const watch2=f.regions.prepareScroll(f.stream);
  assert.deepEqual(watch2,['n3']);
  assert.equal(ended,1,'pinned stationary lease keeps direct lease alive across subsequent scrolls');
  f.stream.movedAt=1017;
  f.regions.reconcileScroll(f.stream,[{id:'n3',box:[10,20,200,100],clip:[10,20,200,100],distorted:false}],1017);
  assert.equal(ended,1,'stationary box keeps direct lease alive');
  assert.equal(await lease.publishCurrent(),true);
  assert.equal(regionBoxReads,0);

  // If the sticky region un-sticks and moves on a later scroll, reconcileScroll immediately ends the direct lease.
  const watch3=f.regions.prepareScroll(f.stream);
  assert.deepEqual(watch3,['n3']);
  assert.equal(ended,1);
  f.stream.movedAt=1033;
  f.regions.reconcileScroll(f.stream,[{id:'n3',box:[10,-12,200,100],clip:[10,0,200,88],distorted:false}],1033);
  assert.equal(ended,2,'moving/un-sticking region immediately ends direct lease');
  // Next prepareScroll treats it as un-pinned again.
  f.regions.prepareScroll(f.stream);
  assert.equal(ended,3,'un-pinned region ends direct lease before scroll again');
});

test('row 1218: mirror2 observer listens to window resize so CSS-resized tiles emit size updates',async()=>{
 const {readFileSync}=await import('node:fs');
 const source=readFileSync(new URL('./kernel-browser-mirror2-observer.mjs',import.meta.url),'utf8');
 assert.match(source,/addEventListener\(['"]resize['"],\s*wake/,'observer watch() must wake on window resize for pure-CSS tile resizes');
});
