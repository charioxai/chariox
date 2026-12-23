// MP-08/MP-10/MP-11: §2a private resolver regressions; not live acceptance.
import test from 'node:test';
import assert from 'node:assert/strict';
import { Mirror2Regions, packetAffectsRegionLayout } from './kernel-browser-mirror2-regions.mjs';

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

test('MP-08/MP-10: endDirectLeases scopes to scrolled subtree so unrelated sibling scrollers never disturb live video leases', async () => {
  const f = fixture();
  // Tree: n1 (doc) -> n2 (main) -> n3 (tile video), n1 -> n4 (unrelated sidebar) -> n5 (sidebar tile)
  f.regions.record(f.stream, {
    reset: true,
    nodes: [
      { id: 'n1', parent: null, kind: 'document' },
      { id: 'n2', parent: 'n1', kind: 'element' },
      { id: 'n3', parent: 'n2', kind: 'tile' },
      { id: 'n4', parent: 'n1', kind: 'element' },
      { id: 'n5', parent: 'n4', kind: 'tile' },
    ],
  });
  f.stream.introduced.set('n4', 3);
  f.stream.introduced.set('n5', 3);
  f.setBoxes([
    { id: 'n3', box: [10, 20, 200, 100] },
    { id: 'n5', box: [250, 20, 100, 100] },
  ]);
  let measureCalls = 0;
  const origRegionBoxes = f.mirror.regionBoxes;
  f.mirror.regionBoxes = async (...args) => { measureCalls++; return origRegionBoxes(...args); };
  const leaseMain = await f.regions.resolve({ ...f.target, region_id: 'n3' }, 'owner');
  const leaseSide = await f.regions.resolve({ ...f.target, region_id: 'n5' }, 'owner');
  let mainEnded = 0, sideEnded = 0;
  leaseMain.attachDisplay({ subscription_id: 'disp-main', observed_by: 'owner', tab_id: 'tab', endLease() { mainEnded++; } });
  leaseSide.attachDisplay({ subscription_id: 'disp-side', observed_by: 'owner', tab_id: 'tab', endLease() { sideEnded++; } });
  measureCalls = 0;

  // Scrolling unrelated sidebar n4 must only end leaseSide, keeping leaseMain steady without extra CDP measure.
  f.regions.endDirectLeases(f.stream, 'n4');
  assert.equal(mainEnded, 0, 'unrelated main video lease must not receive endLease on sidebar scroll');
  assert.equal(sideEnded, 1, 'descendant tile inside scrolled sidebar must receive endLease');
  assert.equal(leaseMain.isSteady(), true, 'unrelated main video lease stays steady');
  assert.equal(leaseSide.isSteady(), false, 'affected sidebar lease marks non-steady');
  assert.equal(await leaseMain.publishCurrent(), true);
  assert.equal(measureCalls, 0, 'steady unrelated lease skips redundant CDP measure in publishCurrent');

  // Scrolling ancestor n2 ends leaseMain only.
  f.regions.endDirectLeases(f.stream, 'n2');
  assert.equal(mainEnded, 1);
  assert.equal(sideEnded, 1);

  // Root scroll (null) ends both.
  f.regions.endDirectLeases(f.stream, null);
  assert.equal(mainEnded, 2);
  assert.equal(sideEnded, 2);
});

test('V1-scroll + MP-08/MP-10: a container scroll_to prepares and reconciles only leases inside that scroller', async () => {
  const f = fixture();
  f.regions.record(f.stream, {
    reset: true,
    nodes: [
      { id: 'n1', parent: null, kind: 'document' },
      { id: 'n2', parent: 'n1', kind: 'element' },
      { id: 'n3', parent: 'n2', kind: 'tile' },
      { id: 'n4', parent: 'n1', kind: 'element' },
      { id: 'n5', parent: 'n4', kind: 'tile' },
    ],
  });
  f.stream.introduced.set('n4', 3);
  f.stream.introduced.set('n5', 3);
  f.setBoxes([{ id: 'n3', box: [10, 20, 200, 100] }, { id: 'n5', box: [250, 20, 100, 100] }]);
  const leaseMain = await f.regions.resolve({ ...f.target, region_id: 'n3' }, 'owner');
  const leaseSide = await f.regions.resolve({ ...f.target, region_id: 'n5' }, 'owner');
  let mainEnded = 0, sideEnded = 0;
  const dispMain = { subscription_id: 'disp-main', observed_by: 'owner', tab_id: 'tab', endLease() { mainEnded++; } };
  const dispSide = { subscription_id: 'disp-side', observed_by: 'owner', tab_id: 'tab', endLease() { sideEnded++; } };
  leaseMain.attachDisplay(dispMain);
  leaseSide.attachDisplay(dispSide);
  f.host.displays.set('disp-main', dispMain);
  f.host.displays.set('disp-side', dispSide);
  // Sidebar n4 scroll: only n5 is watched and ended; the reconcile (which reports no box for n3) leaves n3 alone.
  assert.deepEqual(f.regions.prepareScroll(f.stream, 'n4'), ['n5']);
  f.regions.reconcileScroll(f.stream, [{ id: 'n5', box: [250, 60, 100, 100] }], 1001, 'n4');
  assert.equal(mainEnded, 0, 'a lease outside the scrolled container keeps its direct lease');
  assert.equal(leaseMain.isSteady(), true);
  assert.ok(sideEnded >= 1, 'a lease inside the scrolled container ends its direct lease');
  assert.equal(leaseSide.isSteady(), false);
  // A main-document scroll (null) still prepares every lease.
  assert.deepEqual(f.regions.prepareScroll(f.stream, null).sort(), ['n3', 'n5']);
  assert.equal(mainEnded, 1);
});

test('MP-08/MP-10/MP-11: ancestor attribute mutations bust publishCurrent cache and end only affected direct leases', async () => {
  const f = fixture();
  f.stream.attrSequence = new Map();
  f.regions.record(f.stream, {
    reset: true,
    nodes: [
      { id: 'n1', parent: null, kind: 'document' },
      { id: 'n2', parent: 'n1', kind: 'element' },
      { id: 'n3', parent: 'n2', kind: 'tile' },
      { id: 'n4', parent: 'n1', kind: 'element' },
      { id: 'n5', parent: 'n4', kind: 'tile' },
    ],
  });
  f.stream.introduced = new Map([['n1', 3], ['n2', 3], ['n3', 3], ['n4', 3], ['n5', 3]]);
  let boxCalls = 0;
  let currentBoxes = [
    { id: 'n3', box: [10, 20, 200, 100] },
    { id: 'n5', box: [300, 20, 200, 100] },
  ];
  f.mirror.regionBoxes = async () => { boxCalls++; return currentBoxes; };

  const leaseA = await f.regions.resolve({ ...f.target, region_id: 'n3' }, 'owner');
  const leaseB = await f.regions.resolve({ ...f.target, region_id: 'n5' }, 'owner');
  let endedA = 0, endedB = 0;
  leaseA.attachDisplay({ subscription_id: 'dispA', observed_by: 'owner', tab_id: 'tab', endLease() { endedA++; } });
  leaseB.attachDisplay({ subscription_id: 'dispB', observed_by: 'owner', tab_id: 'tab', endLease() { endedB++; } });

  boxCalls = 0;
  // Unrelated sibling n4 mutates -> leaseA stays cached and steady (0 regionBoxes calls).
  f.stream.attrSequence.set('n4', 7);
  assert.equal(leaseA.isSteady(), true, 'unrelated branch attribute change keeps leaseA steady');
  assert.equal(await leaseA.publishCurrent(), true);
  assert.equal(boxCalls, 0, 'unrelated branch attribute change must not bust leaseA publishCurrent cache');

  // Ancestor n2 of leaseA mutates (e.g. carousel track transform/scale) -> leaseA immediately loses steady cache & proactively retires on changed box even without another publishCurrent call!
  currentBoxes = [
    { id: 'n3', box: [250, 20, 200, 100] },
    { id: 'n5', box: [300, 20, 200, 100] },
  ];
  f.stream.attrSequence.set('n2', 8);
  f.regions.endDirectLeasesForNodes(f.stream, ['n2']);
  assert.equal(endedA, 1, 'affected leaseA ends its direct lease immediately on ancestor mutation');
  assert.equal(endedB, 0, 'unrelated leaseB keeps its direct lease uninterrupted');
  assert.equal(leaseA.isSteady(), false, 'ancestor attribute change invalidates leaseA.isSteady()');
  await f.stream.chain;
  assert.equal(boxCalls, 1, 'coalesced proactive revalidation measures regionBoxes once');
  assert.equal(leaseA.isAlive(), false, 'moved leaseA proactively retires even when old crop has no new pixel damage');
  assert.equal(leaseB.isAlive(), true, 'unrelated leaseB stays alive');
  assert.deepEqual(f.host.removed, ['dispA']);
});


test('MP-08/MP-10: sibling/document layout mutations proactively revalidate and retire moved region leases while preserving steady leases', async () => {
  assert.equal(packetAffectsRegionLayout([{ op: 'attr', id: 'n9', name: 'class', value: 'collapsed' }]), true);
  assert.equal(packetAffectsRegionLayout([{ op: 'children', id: 'n1', children: ['n2'], nodes: [] }]), true);
  assert.equal(packetAffectsRegionLayout([{ op: 'css', id: 'n5', css: 'body{}' }]), true);
  assert.equal(packetAffectsRegionLayout([{ op: 'text', id: 'n9', text: 'tick 42' }]), false);
  assert.equal(packetAffectsRegionLayout([{ op: 'attr', id: 'n9', name: 'aria-label', value: 'tick' }]), false);

  const f = fixture();
  let calls = 0;
  const readBoxes = f.mirror.regionBoxes;
  f.mirror.regionBoxes = async () => { calls++; return readBoxes(); };
  f.setBoxes([{ id: 'n3', box: [24, 234, 480, 260] }]);
  const lease = await f.regions.resolve(f.target, 'owner');
  let endedDirect = 0;
  lease.attachDisplay({ subscription_id: 'display-1', observed_by: 'owner', tab_id: 'tab', endLease: () => { endedDirect++; } });
  const before = calls;

  // Unchanged box after a layout-affecting delta keeps the lease and direct stream alive.
  assert.equal(f.regions.revalidateStreamLeases(f.stream), true);
  await f.stream.chain;
  assert.equal(calls, before + 1);
  assert.equal(lease.isAlive(), true);
  assert.equal(endedDirect, 0);
  assert.deepEqual(f.host.removed, []);

  // Sibling banner collapses, shifting region n3 vertically from y=234 to y=74 without mutating n3 or its ancestors.
  f.setBoxes([{ id: 'n3', box: [24, 74, 480, 260] }]);
  assert.equal(f.regions.revalidateStreamLeases(f.stream), true);
  await f.stream.chain;
  assert.equal(calls, before + 2);
  assert.equal(lease.isAlive(), false);
  assert.equal(endedDirect >= 1, true);
  assert.deepEqual(f.host.removed, ['display-1']);

  // No live leases left -> zero work.
  assert.equal(f.regions.revalidateStreamLeases(f.stream), false);
  assert.equal(calls, before + 2);
});

test('MP-08/MP-10: revalidateStreamLeases coalesces overlapping layout deltas and re-checks a shift arriving mid-flight', async () => {
  const f = fixture();
  let resolveFirst;
  let calls = 0;
  f.setBoxes([{ id: 'n3', box: [24, 234, 480, 260] }]);
  const lease = await f.regions.resolve(f.target, 'owner');
  lease.attachDisplay({ subscription_id: 'display-2', observed_by: 'owner', tab_id: 'tab' });
  const readBoxes = f.mirror.regionBoxes;
  f.mirror.regionBoxes = async () => {
    calls++;
    if (calls === 1) {
      const snap = await readBoxes();
      await new Promise(r => { resolveFirst = r; });
      return snap;
    }
    return readBoxes();
  };

  assert.equal(f.regions.revalidateStreamLeases(f.stream), true);
  await new Promise(r => setImmediate(r));
  // Second layout shift arrives while first regionBoxes() is still in flight.
  f.setBoxes([{ id: 'n3', box: [184, 74, 480, 260] }]);
  assert.equal(f.regions.revalidateStreamLeases(f.stream), true);
  resolveFirst();
  await f.stream.chain;
  assert.equal(calls, 2);
  assert.equal(lease.isAlive(), false);
  assert.deepEqual(f.host.removed, ['display-2']);
});

test('Row 1449: Shadow DOM container scroll fences slotted light-DOM and nested-shadow leases while sparing same-shadow and external siblings', async () => {
  const f = fixture();
  // Tree:
  // n1 (doc)
  //  ├─ n2 (scroll-host)
  //  │   ├─ n3 (shadow)
  //  │   │   ├─ n4 (scroller inside shadow)
  //  │   │   │   └─ n12 (inner-host) -> n13 (shadow) -> n14 (deep scroller)
  //  │   │   └─ n10 (sibling tile in same shadow, NOT inside n4)
  //  │   ├─ n6 (slotted light-DOM tile)
  //  │   └─ n7 (slotted card host) -> n8 (shadow) -> n9 (nested shadow tile)
  //  └─ n11 (unrelated external tile)
  f.regions.record(f.stream, {
    reset: true,
    nodes: [
      { id: 'n1', parent: null, kind: 'document' },
      { id: 'n2', parent: 'n1', kind: 'element' },
      { id: 'n3', parent: 'n2', kind: 'shadow' },
      { id: 'n4', parent: 'n3', kind: 'element' },
      { id: 'n12', parent: 'n4', kind: 'element' },
      { id: 'n13', parent: 'n12', kind: 'shadow' },
      { id: 'n14', parent: 'n13', kind: 'element' },
      { id: 'n10', parent: 'n3', kind: 'tile' },
      { id: 'n6', parent: 'n2', kind: 'tile' },
      { id: 'n7', parent: 'n2', kind: 'element' },
      { id: 'n8', parent: 'n7', kind: 'shadow' },
      { id: 'n9', parent: 'n8', kind: 'tile' },
      { id: 'n11', parent: 'n1', kind: 'tile' },
    ],
  });
  for (const id of ['n4', 'n6', 'n7', 'n8', 'n9', 'n10', 'n11', 'n12', 'n13', 'n14']) f.stream.introduced.set(id, 3);
  f.setBoxes([
    { id: 'n6', box: [10, 20, 200, 100] },
    { id: 'n9', box: [10, 140, 200, 100] },
    { id: 'n10', box: [240, 20, 120, 80] },
    { id: 'n11', box: [400, 20, 120, 80] },
  ]);
  const ended = { n6: 0, n9: 0, n10: 0, n11: 0 };
  const leases = {};
  for (const rid of ['n6', 'n9', 'n10', 'n11']) {
    const l = await f.regions.resolve({ ...f.target, region_id: rid }, 'owner');
    const disp = { subscription_id: `disp-${rid}`, observed_by: 'owner', tab_id: 'tab', endLease() { ended[rid]++; } };
    l.attachDisplay(disp);
    f.host.displays.set(disp.subscription_id, disp);
    leases[rid] = l;
  }

  // Scrolling n4 (inside n2's shadow) must fence n6 (slotted light tile) and n9 (tile inside slotted card shadow),
  // while keeping n10 (same-shadow sibling of n4) and n11 (external sibling) steady!
  const watchedOuter = f.regions.prepareScroll(f.stream, 'n4').sort();
  assert.deepEqual(watchedOuter, ['n6', 'n9'], 'Shadow DOM scroller n4 must watch slotted n6 and nested-shadow n9 only');
  assert.equal(ended.n6, 1, 'slotted light-DOM tile n6 must end direct lease');
  assert.equal(ended.n9, 1, 'nested-shadow tile n9 inside slotted card must end direct lease');
  assert.equal(ended.n10, 0, 'same-shadow sibling n10 outside n4 must stay untouched');
  assert.equal(ended.n11, 0, 'unrelated external tile n11 must stay untouched');
  assert.equal(leases.n10.isSteady(), true);
  assert.equal(leases.n11.isSteady(), true);

  // Scrolling deeper nested Shadow DOM scroller n14 (inside n12 -> n4 -> n3 -> n2) must also watch n6 and n9, never n10/n11!
  const watchedDeep = f.regions.prepareScroll(f.stream, 'n14').sort();
  assert.deepEqual(watchedDeep, ['n6', 'n9'], 'nested Shadow DOM scroller n14 must still watch outer slotted n6 and n9 only');
  assert.equal(ended.n10, 0);
  assert.equal(ended.n11, 0);
});

test('Row 1449: Shadow DOM wrapper attr mutations end direct leases and break steadiness for slotted regions while sparing same-shadow and external siblings', async () => {
  const f = fixture();
  f.stream.attrSequence = new Map();
  const nodes = [
    { id: 'n1', parent: null, kind: 'document' },
    { id: 'n2', parent: 'n1', kind: 'element' },
    { id: 'n3', parent: 'n2', kind: 'element' }, // shadow host
    { id: 'n4', parent: 'n3', kind: 'shadow' },  // host's shadow root
    { id: 'n5', parent: 'n4', kind: 'element' }, // wrapper around <slot> inside shadow root
    { id: 'n6', parent: 'n4', kind: 'tile' },    // same-shadow sibling region
    { id: 'n7', parent: 'n3', kind: 'tile' },    // slotted light-DOM region
    { id: 'n8', parent: 'n3', kind: 'element' }, // slotted light-DOM nested host
    { id: 'n9', parent: 'n8', kind: 'shadow' },  // nested shadow root
    { id: 'n10', parent: 'n9', kind: 'tile' },   // nested-shadow slotted region
    { id: 'n11', parent: 'n2', kind: 'tile' },   // external sibling region
  ];
  for (const n of nodes) f.stream.introduced.set(n.id, 1);
  f.regions.record(f.stream, { reset: true, nodes });
  const boxes = [
    { id: 'n6', box: [10, 10, 100, 60] },
    { id: 'n7', box: [10, 90, 100, 60] },
    { id: 'n10', box: [10, 170, 100, 60] },
    { id: 'n11', box: [200, 10, 100, 60] },
  ];
  f.setBoxes(boxes);
  const open = async (region_id, sub) => {
    const lease = await f.regions.resolve({ ...f.target, region_id }, 'owner');
    let ended = 0;
    lease.attachDisplay({ subscription_id: sub, observed_by: 'owner', tab_id: 'tab', endLease: () => { ended++; } });
    return { lease, ended: () => ended };
  };
  const sameShadow = await open('n6', 'd-same');
  const slotted = await open('n7', 'd-slotted');
  const nestedSlotted = await open('n10', 'd-nested');
  const external = await open('n11', 'd-ext');

  assert.equal(sameShadow.lease.isSteady(), true);
  assert.equal(slotted.lease.isSteady(), true);
  assert.equal(nestedSlotted.lease.isSteady(), true);
  assert.equal(external.lease.isSteady(), true);

  // 1. Non-layout attribute mutation (e.g. data-zoom="1") on Shadow DOM wrapper n5 breaks steadiness for slotted regions only.
  f.stream.attrSequence.set('n5', 7);
  f.regions.noteAttrNodes?.(f.stream, ['n5'], 7);
  assert.equal(slotted.lease.isSteady(), false, 'slotted light-DOM region must break steadiness on shadow wrapper attr');
  assert.equal(nestedSlotted.lease.isSteady(), false, 'nested-shadow slotted region must break steadiness on outer shadow wrapper attr');
  assert.equal(sameShadow.lease.isSteady(), true, 'same-shadow sibling must stay steady');
  assert.equal(external.lease.isSteady(), true, 'external sibling must stay steady');

  // Re-verify slotted leases via publishCurrent().
  assert.equal(await slotted.lease.publishCurrent(), true);
  assert.equal(await nestedSlotted.lease.publishCurrent(), true);
  assert.equal(slotted.lease.isSteady(), true);
  assert.equal(nestedSlotted.lease.isSteady(), true);

  // 2. Layout-affecting attr mutation on Shadow DOM wrapper n5 ends direct leases for slotted regions only.
  f.regions.endDirectLeasesForNodes(f.stream, ['n5']);
  assert.equal(slotted.ended(), 1, 'slotted light-DOM region direct lease must end on shadow wrapper layout attr');
  assert.equal(nestedSlotted.ended(), 1, 'nested-shadow slotted region direct lease must end on outer shadow wrapper layout attr');
  assert.equal(sameShadow.ended(), 0, 'same-shadow sibling direct lease must stay active');
  assert.equal(external.ended(), 0, 'external sibling direct lease must stay active');
  await f.stream.chain;
});

test('Row 1724: translucent cookie cover marks video distorted=overlay in observer and retires lease cleanly when dismissed', async () => {
  // 1. Real observer expression detects translucent overlay above <video> and clears it once removed.
  const vm = await import('node:vm');
  const { mirror2ObserverExpression } = await import('./kernel-browser-mirror2-observer.mjs');
  const HTML = 'http://www.w3.org/1999/xhtml';
  const makeNode = (tag, style, rect) => {
    const node = {
      nodeType: 1,
      namespaceURI: HTML,
      localName: tag,
      tagName: tag.toUpperCase(),
      attributes: [],
      childNodes: [],
      children: [],
      isConnected: true,
      parentNode: null,
      parentElement: null,
      offsetWidth: rect.width,
      offsetHeight: rect.height,
      clientLeft: 0,
      clientTop: 0,
      clientWidth: rect.width,
      clientHeight: rect.height,
      readyState: tag === 'video' ? 4 : 0,
      videoWidth: tag === 'video' ? rect.width : 0,
      videoHeight: tag === 'video' ? rect.height : 0,
      _style: style,
      getBoundingClientRect: () => rect,
      getAttribute: () => null,
      hasAttribute: () => false,
      getRootNode: () => doc,
      matches: () => false,
      querySelectorAll: () => [],
      getElementsByTagName: () => [],
      addEventListener: () => {},
      removeEventListener: () => {},
      style: { cssText: '' },
      classList: [],
      contains: other => other === node,
      compareDocumentPosition: () => 0,
    };
    return node;
  };
  const baseStyle = {
    display: 'block', visibility: 'visible', opacity: '1', filter: 'none', transform: 'none',
    rotate: 'none', scale: 'none', mixBlendMode: 'normal', maskImage: 'none', webkitMaskImage: 'none',
    backgroundColor: 'rgba(0, 0, 0, 0)', backgroundImage: 'none', backdropFilter: 'none',
    position: 'static', zIndex: 'auto', overflow: 'visible', overflowX: 'visible', overflowY: 'visible',
    clipPath: 'none', isolation: 'auto', perspective: 'none', contain: 'none', willChange: 'auto',
    contentVisibility: 'visible', borderTopWidth: '0px', borderRightWidth: '0px', borderBottomWidth: '0px', borderLeftWidth: '0px',
    paddingTop: '0px', paddingRight: '0px', paddingBottom: '0px', paddingLeft: '0px', objectFit: 'contain',
    content: 'none', fontFamily: 'sans-serif', fontWeight: '400', fontStyle: 'normal', fontStretch: '100%',
  };
  const videoRect = { x: 400, y: 120, left: 400, top: 120, right: 900, bottom: 420, width: 500, height: 300 };
  const fullRect = { x: 0, y: 0, left: 0, top: 0, right: 1280, bottom: 800, width: 1280, height: 800 };
  const htmlEl = makeNode('html', { ...baseStyle }, fullRect);
  const bodyEl = makeNode('body', { ...baseStyle }, fullRect);
  const videoEl = makeNode('video', { ...baseStyle }, videoRect);
  const overlayEl = makeNode('div', { ...baseStyle, position: 'fixed', backgroundColor: 'rgba(0, 0, 0, 0.5)' }, fullRect);
  bodyEl.parentNode = bodyEl.parentElement = htmlEl;
  videoEl.parentNode = videoEl.parentElement = bodyEl;
  overlayEl.parentNode = overlayEl.parentElement = bodyEl;
  htmlEl.childNodes = htmlEl.children = [bodyEl];
  bodyEl.childNodes = bodyEl.children = [videoEl, overlayEl];

  let activeStack = [overlayEl, videoEl, bodyEl, htmlEl];
  const doc = {
    nodeType: 9,
    documentElement: htmlEl,
    body: bodyEl,
    head: null,
    childNodes: [htmlEl],
    baseURI: 'https://cnn.example/',
    location: { href: 'https://cnn.example/', hash: '' },
    styleSheets: [],
    adoptedStyleSheets: [],
    fonts: { status: 'loaded', size: 0, [Symbol.iterator]: function* () {}, addEventListener() {}, removeEventListener() {} },
    activeElement: bodyEl,
    getSelection: () => null,
    compatMode: 'CSS1Compat',
    readyState: 'complete',
    elementsFromPoint: () => activeStack,
    querySelectorAll: () => [],
    getElementsByTagName: () => [],
    addEventListener: () => {},
    removeEventListener: () => {},
  };
  htmlEl.parentNode = doc;
  const win = {
    document: doc,
    innerWidth: 1280,
    innerHeight: 800,
    scrollX: 0,
    scrollY: 0,
    devicePixelRatio: 2,
    location: doc.location,
    getComputedStyle: el => el._style ?? baseStyle,
    matchMedia: () => ({ matches: true }),
    addEventListener: () => {},
    removeEventListener: () => {},
    MutationObserver: class { observe() {} disconnect() {} takeRecords() { return []; } },
    ResizeObserver: class { observe() {} disconnect() {} },
    PerformanceObserver: class { observe() {} disconnect() {} },
    DOMMatrixReadOnly: class { constructor() { this.is2D = true; this.a = 1; this.b = 0; this.c = 0; this.d = 1; } },
    Node: { ELEMENT_NODE: 1, TEXT_NODE: 3, DOCUMENT_NODE: 9, DOCUMENT_FRAGMENT_NODE: 11 },
    CSSStyleSheet: class {},
    AbortController, URL, TextEncoder, Map, Set, WeakMap, WeakSet, Promise, RegExp, Math, JSON, Object, Array, Number, String, Boolean, Error,
    setTimeout: () => 0, clearTimeout: () => {},
    performance: { now: () => 1000, getEntriesByType: () => [] },
  };
  doc.defaultView = win;
  for (const n of [htmlEl, bodyEl, videoEl, overlayEl]) n.ownerDocument = doc;
  win.window = win; win.self = win; win.top = win; win.parent = win; win.globalThis = win;
  vm.runInNewContext(mirror2ObserverExpression(), win);
  const api = win.__charioxMirror2.get('s-r1724');
  assert.ok(api, 'mirror2 observer initialized');
  api.snapshot([]);
  const withCover = api.opaqueBoxes();
  assert.equal(withCover.length, 1);
  assert.equal(withCover[0].distorted, 'overlay', 'translucent cookie backdrop must mark video distorted=overlay');

  // Transparent click wrapper (alpha 0) must NOT mark video distorted.
  overlayEl._style = { ...baseStyle, position: 'fixed', backgroundColor: 'rgba(0, 0, 0, 0)' };
  assert.equal(api.opaqueBoxes()[0].distorted, undefined, 'transparent wrapper must not mark video distorted');

  // OneTrust style: solid color with opacity < 1 must mark video distorted=overlay.
  overlayEl._style = { ...baseStyle, position: 'fixed', backgroundColor: 'rgb(0, 0, 0)', opacity: '0.5' };
  assert.equal(api.opaqueBoxes()[0].distorted, 'overlay', 'opacity < 1 solid backdrop must mark video distorted=overlay');

  // Dismissing the cookie overlay clears distorted so lease transitions back cleanly.
  activeStack = [videoEl, bodyEl, htmlEl];
  assert.equal(api.opaqueBoxes()[0].distorted, undefined, 'removing overlay clears distorted');

  // 2. Mirror2Regions lease stays steady while overlay persists and retires cleanly when sibling overlay is dismissed.
  const f = fixture();
  f.boxes[0].distorted = 'overlay';
  const lease = await f.regions.resolve(f.target, 'owner');
  assert.equal(await lease.publishCurrent(), true, 'overlay lease stays steady while cover remains');
  f.boxes[0].distorted = false;
  f.regions.revalidateStreamLeases(f.stream);
  await f.stream.chain;
  assert.equal(lease.isAlive(), false, 'dismissing translucent cover retires overlay lease for clean re-open');
});
