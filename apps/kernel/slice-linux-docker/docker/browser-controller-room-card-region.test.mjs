import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtemp, writeFile, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { roomCardRegion, releaseRoomCardRegion, disposeRoomCardRegions } from './browser-controller-room-card-region.mjs';
import { BrowserControllerError } from './browser-controller-cdp.mjs';

const scope = 'home-room';
const key = `${scope}\0card`;
const frame = tab_id => ({tab_id,frame:{page_origin:'https://site.test',frame_origin:'https://challenge.test',id:'challenge',name:'challenge',title:'Verification'}});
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
    await writeFile(state_path,JSON.stringify({[scope]:[[key,frame('room-tab')],[`${scope}\0other`,frame('other-tab')]]}));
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
    assert.deepEqual(JSON.parse(await readFile(state_path,'utf8'))[scope],[[`${scope}\0other`,frame('other-tab')]]);
  });
});

test('controller restart restores and releases the retained frame with no live target; repeated release is idempotent', async () => {
  await withRegistry(async state_path => {
    const otherRoom = 'another-room';
    const saved = {[scope]:[[key,frame('room-tab')]], [otherRoom]:[[`${otherRoom}\0card`,frame('room-tab')]]};
    await writeFile(state_path,JSON.stringify(saved));
    const restartedBrowser = noDomBrowser();
    assert.deepEqual(await releaseRoomCardRegion(restartedBrowser,{...retained(),state_path}),{released:true});
    assert.deepEqual(await releaseRoomCardRegion(restartedBrowser,{...retained(),state_path}),{released:true});
    assert.equal(restartedBrowser.reads,0);
    const persisted = JSON.parse(await readFile(state_path,'utf8'));
    assert.deepEqual(persisted[scope],[]);
    assert.deepEqual(persisted[otherRoom],saved[otherRoom]);
  });
});

test('wrong retained Tab is refused and another Room scope cannot remove the card', async () => {
  await withRegistry(async state_path => {
    const saved = {[scope]:[[key,frame('room-tab')]]};
    const bytes = JSON.stringify(saved);await writeFile(state_path,bytes);
    const browser = noDomBrowser();
    await assert.rejects(releaseRoomCardRegion(browser,{...retained(),state_path,request:{card_id:'card',tab_id:'wrong-tab'}}),error=>error.code==='user_domain_stale_reference');
    assert.equal(await readFile(state_path,'utf8'),bytes);
    assert.equal(browser.roomCardRegionHost.cardFrames.has(key),true);
    await assert.rejects(releaseRoomCardRegion(browser,{session_id:'wrong-room',state_path,request:retained().request}),error=>error.code==='user_domain_foreign_owner');
    assert.equal(await readFile(state_path,'utf8'),bytes);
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
    await writeFile(state_path,JSON.stringify({[scope]:[[key,frame('room-tab')]]}));
    const browser = noDomBrowser();
    await releaseRoomCardRegion(browser,{...retained(),state_path,request:{card_id:'absent',tab_id:'room-tab'}});
    const host = browser.roomCardRegionHost;
    host.tabs.set('room-tab',{tab_id:'room-tab',target_id:'owned-target',document_id:'owned-document'});
    host.cardReferences.set(scope,new Map([['room-tab',{refs:new Set(['backend:103'])}]]));
    await releaseRoomCardRegion(browser,{...retained(),state_path});
    assert.equal(host.tabs.has('room-tab'),false);
    assert.equal(host.cardReferences.get(scope).has('room-tab'),false);
    const bytes = JSON.stringify({[scope]:[[key,frame('room-tab')]]});
    await writeFile(state_path,bytes);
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
    assert.equal(await readFile(state_path,'utf8'),bytes);
    assert.equal(browser.reads,0);
  });
});
