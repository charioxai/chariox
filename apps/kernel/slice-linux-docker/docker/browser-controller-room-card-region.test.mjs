import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtemp, mkdir, writeFile, readFile, readdir, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { createHash } from 'node:crypto';
import { runInNewContext } from 'node:vm';
import { roomCardRegion, releaseRoomCardRegion, disposeRoomCardRegions } from './browser-controller-room-card-region.mjs';
import { BrowserCdpClient, BrowserControllerError, CdpConnection } from './browser-controller-cdp.mjs';

const scope = 'home-room';
const key = `${scope}\0card`;
const frame = tab_id => ({tab_id,frame:{page_origin:'https://site.test',frame_origin:'https://challenge.test',id:'challenge',name:'challenge',title:'Verification'}});
const roomFile = (base, room = scope) => `${base}.${createHash('sha256').update(room).digest('hex')}.json`;
const retained = () => ({session_id:scope,request:{card_id:'card',tab_id:'room-tab'}});
async function withRegistry(run) {
  const directory = await mkdtemp(path.join(tmpdir(), 'room-card-release-'));
  const state_path = path.join(directory, 'frames.json');
  try { await run(state_path); } finally { await rm(directory,{recursive:true,force:true}); }
}
function noDomBrowser() {
  let reads = 0;
  return {get reads(){return reads;},snapshot(){reads++;throw new Error('release must not read a closed browser target');}};
}

// The production adapter and shared release engine run; a disappeared external DOM cannot answer reads.
test('closed Tab Done/Cancel cleanup releases only the retained Room card and persists it without a DOM read', async () => {
  await withRegistry(async state_path => {
    await writeFile(roomFile(state_path),JSON.stringify([[key,frame('room-tab')],[`${scope}\0other`,frame('other-tab')]]));
    const browser = noDomBrowser();
    // Load retained private registry, then model an anchor held by the actual region engine.
    await releaseRoomCardRegion(browser,{...retained(),state_path,request:{card_id:'absent',tab_id:'room-tab'}});
    const host = browser.roomCardRegionHost;
    let released = 0;
    host.cardAnchors.set(key,{tab_id:'room-tab',expires:Date.now()+15_000,releaseElement(){released++;}});
    assert.deepEqual(await releaseRoomCardRegion(browser,{...retained(),state_path}),{released:true});
    assert.equal(browser.reads,0);
    assert.equal(released,1);
    assert.equal(host.cardAnchors.has(key),false);
    assert.equal(host.cardFrames.has(key),false);
    assert.deepEqual(JSON.parse(await readFile(roomFile(state_path),'utf8')),[[`${scope}\0other`,frame('other-tab')]]);
  });
});

test('controller restart restores and releases the retained frame with no live target; repeated release is idempotent', async () => {
  await withRegistry(async state_path => {
    const otherRoom = 'another-room';
    const saved = {[scope]:[[key,frame('room-tab')]], [otherRoom]:[[`${otherRoom}\0card`,frame('room-tab')]]};
    for (const [room, entries] of Object.entries(saved)) await writeFile(roomFile(state_path,room),JSON.stringify(entries));
    const restartedBrowser = noDomBrowser();
    assert.deepEqual(await releaseRoomCardRegion(restartedBrowser,{...retained(),state_path}),{released:true});
    assert.deepEqual(await releaseRoomCardRegion(restartedBrowser,{...retained(),state_path}),{released:true});
    assert.equal(restartedBrowser.reads,0);
    const persisted = JSON.parse(await readFile(roomFile(state_path),'utf8'));
    assert.deepEqual(persisted,[]);
    assert.deepEqual(JSON.parse(await readFile(roomFile(state_path,otherRoom),'utf8')),saved[otherRoom]);
  });
});

test('wrong retained Tab is refused and another Room scope cannot remove the card', async () => {
  await withRegistry(async state_path => {
    const saved = {[scope]:[[key,frame('room-tab')]]};
    const bytes = JSON.stringify(saved[scope]);await writeFile(roomFile(state_path),bytes);
    const browser = noDomBrowser();
    await assert.rejects(releaseRoomCardRegion(browser,{...retained(),state_path,request:{card_id:'card',tab_id:'wrong-tab'}}),error=>error.code==='user_domain_stale_reference');
    assert.equal(await readFile(roomFile(state_path),'utf8'),bytes);
    assert.equal(browser.roomCardRegionHost.cardFrames.has(key),true);
    await assert.rejects(releaseRoomCardRegion(browser,{session_id:'wrong-room',state_path,request:retained().request}),error=>error.code==='user_domain_foreign_owner');
    assert.equal(await readFile(roomFile(state_path),'utf8'),bytes);
    assert.equal(browser.roomCardRegionHost.cardFrames.has(key),true);
    assert.equal(browser.reads,0);
  });
});

test('only an already-bound plain card observes closure as condition_met; text/proof cards never gain completion', async () => {
  const browser = {async snapshot(){throw new BrowserControllerError('browser_target_not_found','closed');}};
  const params = {...retained(),target_id:'gone',document_id:'old-document',request:{...retained().request,node_ref:'backend:103',
    previous:{tab_id:'room-tab',generation:1,document_id:'old-document'}}};
  assert.deepEqual(await roomCardRegion(browser,params),{state:'condition_met',reason:'Browser tab closed'});
  for (const condition of [{done_text:'Signed in'},{verification:{challenge_id:'c',url:'https://site.test/verify',accepted_json_pointer:'/accepted'}}]) {
    assert.deepEqual(await roomCardRegion(browser,{...params,request:{...params.request,...condition}}),{state:'unavailable',reason:'Browser tab closed'});
  }
  const initial = {...params,request:{...params.request,previous:null}};
  await assert.rejects(roomCardRegion(browser,initial),error=>error.code==='browser_target_not_found');
  const wrongTab = {...params,request:{...params.request,previous:{...params.request.previous,tab_id:'another-tab'}}};
  await assert.rejects(roomCardRegion(browser,wrongTab),error=>error.code==='user_domain_stale_reference');
});

test('restart generation still uses the shared engine restart result, never a new Tab selection', async () => {
  await withRegistry(async state_path => {
    const browser = {async snapshot(args){assert.equal(args.target_id,'current-target');assert.equal(args.document_id,'document');
      return {target_id:'current-target',document_id:'document',browser_generation:2,dom_nodes:[],dom_documents:[{document_index:0,url:'https://site.test'}]};}};
    const params = {...retained(),state_path,target_id:'current-target',document_id:'document',request:{...retained().request,node_ref:'backend:103',
      previous:{tab_id:'room-tab',generation:1,document_id:'document',rect:{x:0,y:0,width:10,height:10},viewport_width:1280,viewport_height:800}}};
    assert.deepEqual(await roomCardRegion(browser,params),{state:'condition_met',reason:'Browser restarted'});
  });
});


test('retained Tab cache is retired after its last card and controller disposal preserves recovery frames', async () => {
  await withRegistry(async state_path => {
    await writeFile(roomFile(state_path),JSON.stringify([[key,frame('room-tab')]]));
    const browser = noDomBrowser();
    await releaseRoomCardRegion(browser,{...retained(),state_path,request:{card_id:'absent',tab_id:'room-tab'}});
    const host = browser.roomCardRegionHost;
    host.tabs.set('room-tab',{tab_id:'room-tab',target_id:'owned-target',document_id:'owned-document'});
    host.cardReferences.set(scope,new Map([['room-tab',{refs:new Set(['backend:103'])}]]));
    await releaseRoomCardRegion(browser,{...retained(),state_path});
    assert.equal(host.tabs.has('room-tab'),false);
    assert.equal(host.cardReferences.get(scope).has('room-tab'),false);
    const bytes = JSON.stringify([[key,frame('room-tab')]]);
    await writeFile(roomFile(state_path),bytes);
    // Recreate the same owned controller after its preceding object is disposed.
    disposeRoomCardRegions(browser);
    assert.equal(browser.roomCardRegionHost,undefined);
    await releaseRoomCardRegion(browser,{...retained(),state_path,request:{card_id:'absent',tab_id:'room-tab'}});
    const recovered = browser.roomCardRegionHost;
    let released = 0;
    recovered.cardAnchors.set(key,{tab_id:'room-tab',expires:Date.now()+15_000,releaseElement(){released++;}});
    recovered.tabs.set('room-tab',{tab_id:'room-tab'});
    recovered.cardReferences.set(scope,new Map([['room-tab',{}]]));
    disposeRoomCardRegions(browser);
    assert.equal(released,1);
    assert.equal(recovered.tabs.size,0);
    assert.equal(recovered.cardReferences.size,0);
    assert.equal(browser.roomCardRegionHost,undefined);
    assert.equal(await readFile(roomFile(state_path),'utf8'),bytes);
    assert.equal(browser.reads,0);
  });
});

// Only external CDP/page replies are synthetic; the production region engine computes both regions.
function regionBrowser() {
  const document = {elementFromPoint:()=>null};
  const node = {isConnected:true,ownerDocument:document,localName:'button',querySelector:()=>null,
    getBoundingClientRect:()=>({left:10,top:20,right:110,bottom:50})};
  const connection = {async send(method,params) {
    if (method==='Page.getFrameTree') return {frameTree:{frame:{id:'frame',loaderId:'document'}}};
    if (method==='DOM.resolveNode') return {object:{objectId:`node-${params.backendNodeId}`}};
    if (method==='Runtime.releaseObject') return {};
    if (method==='Runtime.callFunctionOn') {
      const fn = runInNewContext(`(${params.functionDeclaration})`,{document,innerWidth:1280,innerHeight:800});
      return {result:{value:fn.call(node,...(params.arguments??[]).map(argument=>argument.value))}};
    }
    throw new Error(`unexpected external CDP method ${method}`);
  }};
  return {async snapshot(){return {target_id:'target',document_id:'document',browser_generation:1,
    dom_documents:[{document_index:0,url:'https://site.test'}],dom_nodes:[{document_index:0,node_ref:'backend:103'},{document_index:0,node_ref:'backend:104'}]};},
    async ensureConnection(){return connection;},async ensureTargetSession(){return 'session';},async ensureFocusWorld(){return {contextId:1};}};
}

test('simultaneous first registrations share one initialized host and retain both real engine anchors', async () => {
  await withRegistry(async state_path => {
    const browser = regionBrowser();
    const request = (card_id,node_ref) => ({session_id:scope,state_path,target_id:'target',document_id:'document',
      request:{card_id,tab_id:'room-tab',node_ref,previous:null,verification:null,done_text:null,rebind:false}});
    const regions = await Promise.all([roomCardRegion(browser,request('one','backend:103')),roomCardRegion(browser,request('two','backend:104'))]);
    assert.deepEqual(regions.map(region=>region.state),['present','present']);
    assert.deepEqual([...browser.roomCardRegionHost.cardAnchors.keys()].sort(),[`${scope}\0one`,`${scope}\0two`]);
    assert.equal(regions[0].region.ref,'backend:103');assert.equal(regions[1].region.ref,'backend:104');
    disposeRoomCardRegions(browser);
  });
});

test('two controllers alternate Room saves and restart without overwriting each other in one private root', async () => {
  await withRegistry(async state_path => {
    const owners = ['room-A','room-B'];const browsers = owners.map(()=>noDomBrowser());
    const load = (browser,room) => releaseRoomCardRegion(browser,{session_id:room,state_path,request:{card_id:'absent',tab_id:'room-tab'}});
    await Promise.all(owners.map((room,index)=>load(browsers[index],room)));
    for (const index of [0,1,0,1]) {
      const host=browsers[index].roomCardRegionHost;
      host.cardFrames.set(`${owners[index]}\0${host.cardFrames.size}`,frame('room-tab'));
      host.cardFrameRevision++;await host.save();
    }
    assert.notEqual(roomFile(state_path,owners[0]),roomFile(state_path,owners[1]));
    browsers.forEach(disposeRoomCardRegions);
    const restarted = owners.map(()=>noDomBrowser());
    await Promise.all(owners.map((room,index)=>load(restarted[index],room)));
    for (const [index,room] of owners.entries()) {
      assert.deepEqual([...restarted[index].roomCardRegionHost.cardFrames.keys()],[`${room}\0${0}`,`${room}\0${1}`]);
      assert.equal(restarted[index].reads,0);
    }
    restarted.forEach(disposeRoomCardRegions);
  });
});

test('concurrent saves within one owner retain the latest complete frame state', async () => {
  await withRegistry(async state_path => {
    const browser=noDomBrowser();await releaseRoomCardRegion(browser,{...retained(),state_path});
    const host=browser.roomCardRegionHost;
    host.cardFrames.set(`${scope}\0one`,frame('tab-one'));host.cardFrameRevision++;
    const first=host.save();
    host.cardFrames.set(`${scope}\0two`,frame('tab-two'));host.cardFrameRevision++;
    const second=host.save();
    await Promise.all([first,second]);
    assert.deepEqual(JSON.parse(await readFile(roomFile(state_path),'utf8')),[...host.cardFrames]);
    disposeRoomCardRegions(browser);
  });
});

test('failed first registry read or parse retries on the same controller while retaining its Room authority', async () => {
  for (const fault of ['read','parse']) await withRegistry(async state_path => {
    const registry = roomFile(state_path), browser = noDomBrowser();
    if (fault === 'read') await mkdir(registry);
    else await writeFile(registry, '{invalid-json');
    await assert.rejects(releaseRoomCardRegion(browser,{...retained(),state_path}),
      error => fault === 'read' ? error.code === 'EISDIR' : error instanceof SyntaxError);
    const owner = browser.roomCardRegionInitialization;
    assert.equal(owner.scope,scope);
    assert.equal(browser.roomCardRegionHost,undefined);
    await assert.rejects(releaseRoomCardRegion(browser,{session_id:'wrong-room',state_path,request:retained().request}),
      error=>error.code==='user_domain_foreign_owner');
    if (fault === 'read') await rm(registry,{recursive:true});
    await writeFile(registry,JSON.stringify([[key,frame('room-tab')]]));
    assert.deepEqual(await releaseRoomCardRegion(browser,{...retained(),state_path}),{released:true});
    assert.equal(browser.roomCardRegionInitialization,owner,'successful retry retains the admitted Room owner');
    assert.deepEqual(JSON.parse(await readFile(registry,'utf8')),[]);
    assert.equal(browser.reads,0);
    disposeRoomCardRegions(browser);
  });
});

// Deferred rejected attempts model only promise settlement order; the owner and
// host are initialized/replaced through the real adapter and filesystem above.
test('late rejected initialization cannot erase a replacement owner or a newer attempt on the same owner', async () => {
  for (const replacement of ['owner','attempt']) await withRegistry(async state_path => {
    const browser=noDomBrowser(),load=()=>releaseRoomCardRegion(browser,{...retained(),state_path});
    await load();
    const oldOwner=browser.roomCardRegionInitialization,original=oldOwner.promise;
    let reject;
    const stale=new Promise((_,fail)=>{reject=fail;});
    oldOwner.promise=stale;
    const error=new Error('retired initialization read failed');
    const rejected=assert.rejects(load(),actual=>actual===error);
    if (replacement === 'owner') {
      disposeRoomCardRegions(browser);
      await load();
      assert.notEqual(browser.roomCardRegionInitialization,oldOwner);
    } else oldOwner.promise=original;
    const current=browser.roomCardRegionInitialization,currentAttempt=current.promise,host=browser.roomCardRegionHost;
    reject(error);
    await rejected;
    if (replacement === 'owner') assert.equal(oldOwner.promise,stale,'a retired owner attempt is not cleared');
    assert.equal(browser.roomCardRegionInitialization,current);
    assert.equal(current.promise,currentAttempt,'late rejection preserves the current attempt');
    assert.equal(browser.roomCardRegionHost,host);
    assert.deepEqual(await load(),{released:true});
    assert.equal(browser.reads,0);
    disposeRoomCardRegions(browser);
  });
});

test('Row 1449: roomCardRegion cancels in-flight BrowserCdpClient.snapshot on AbortSignal (including attached iframe with delayed detach) and save() removes orphaned tmp file', async () => {
  await withRegistry(async state_path => {
    // Real BrowserCdpClient + CdpConnection with an attached isolated iframe,
    // a deliberately delayed DOMSnapshot.captureSnapshot reply, and a delayed Target.detachFromTarget reply.
    const listeners = new Map();
    let heldSnapshotId = null;
    let heldDetachId = null;
    const detachSent = Promise.withResolvers();
    const snapshotReached = Promise.withResolvers();
    const reply = (id, result) => {
      const data = JSON.stringify({ id, result });
      for (const fn of listeners.get('message') ?? []) fn({ data });
    };
    const socket = {
      readyState: 1,
      addEventListener(type, fn) {
        const set = listeners.get(type) ?? new Set();
        set.add(fn);
        listeners.set(type, set);
      },
      send(raw) {
        const msg = JSON.parse(raw);
        queueMicrotask(() => {
          if (msg.method === 'Target.getTargets') {
            return reply(msg.id, {
              targetInfos: [
                { targetId: 't1', type: 'page', url: 'https://example.com' },
                { targetId: 'iframe-1', type: 'iframe', parentFrameId: 'f1', url: 'https://frame.example' },
              ],
            });
          }
          if (msg.method === 'Target.attachToTarget') return reply(msg.id, { sessionId: 'iframe-sess-1' });
          if (msg.method === 'Page.getFrameTree') {
            if (msg.sessionId === 'iframe-sess-1') {
              return reply(msg.id, { frameTree: { frame: { id: 'iframe-1', loaderId: 'iframe-d1', url: 'https://frame.example' } } });
            }
            return reply(msg.id, {
              frameTree: {
                frame: { id: 'f1', loaderId: 'd1', url: 'https://example.com' },
                childFrames: [{ frame: { id: 'iframe-1', parentId: 'f1', loaderId: 'iframe-d1', url: 'https://frame.example' } }],
              },
            });
          }
          if (msg.method === 'DOMSnapshot.captureSnapshot') { heldSnapshotId = msg.id; snapshotReached.resolve(); return; }
          if (msg.method === 'Accessibility.getFullAXTree') return;
          if (msg.method === 'Target.detachFromTarget') { heldDetachId = msg.id; detachSent.resolve(msg.params?.sessionId); return; }
          reply(msg.id, {});
        });
      },
      close() { this.readyState = 3; },
    };
    const connection = new CdpConnection(socket, 5000);
    const browser = new BrowserCdpClient({
      connectionFactory: async () => connection,
      requestTimeoutMs: 5000,
    });
    browser.connection = connection;
    browser.sessionsByTarget.set('t1', 'sess-1');

    const controller = new AbortController();
    const started = performance.now();
    const pending = roomCardRegion(browser, {
      session_id: 'room-sig',
      state_path,
      target_id: 't1',
      document_id: 'd1',
      request: { card_id: 'c1', tab_id: 'tab-1', node_ref: 'backend:1' },
    }, { signal: controller.signal });

    await snapshotReached.promise;
    controller.abort();
    await assert.rejects(pending, error => error.code === 'browser_action_cancelled');
    assert.ok(performance.now() - started < 1000, 'cancellation must abort promptly without waiting for 5s snapshot or iframe detach timeouts');
    assert.equal(await detachSent.promise, 'iframe-sess-1', 'iframe detach must still be sent in background');
    assert.equal(browser.snapshotStateByTarget.has('t1'), false, 'aborted snapshot must roll back snapshotStateByTarget');
    assert.equal(connection.isOpen(), true, 'cancelling a snapshot must keep the shared CDP connection open');
    // Late replies for both the cancelled snapshot and the delayed iframe detach settle cleanly.
    reply(heldSnapshotId, { documents: [], strings: [] });
    reply(heldDetachId, {});
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(connection.pending.size, 0, 'all pending CDP requests must settle cleanly');
    await connection.close();

    const saveBrowser = noDomBrowser();
    await releaseRoomCardRegion(saveBrowser, { ...retained(), state_path });
    const registryPath = roomFile(state_path);
    await rm(registryPath, { force: true });
    await mkdir(registryPath);
    await assert.rejects(saveBrowser.roomCardRegionHost.save());
    const leftover = (await readdir(path.dirname(state_path))).filter(name => name.endsWith('.tmp'));
    assert.deepEqual(leftover, [], 'failed save() must unlink temporary file instead of leaking .tmp files');
    disposeRoomCardRegions(saveBrowser);
  });
});
