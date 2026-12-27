// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-11: the kernel's tab-groups component extension.
import test from "node:test";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { ChromeTabGroups, TAB_GROUPS_EXTENSION_ID, TAB_GROUPS_REVISION_CHECK, TAB_GROUPS_WORKER_REVISION, writeTabGroupsExtension } from "./kernel-browser-tab-groups.mjs";

test("MP-11 the extension id derives from its public key and asks only for tabs, groups, target ids, favicon cache and tab audio capture", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "chariox-tab-groups-"));
  try {
    const manifest = JSON.parse(await readFile(path.join(await writeTabGroupsExtension(root), "manifest.json"), "utf8"));
    const id = createHash("sha256").update(Buffer.from(manifest.key, "base64")).digest("hex").slice(0, 32).replace(/[0-9a-f]/g, c => String.fromCharCode(97 + parseInt(c, 16)));
    assert.equal(id, TAB_GROUPS_EXTENSION_ID);
    assert.deepEqual(manifest.permissions, ["tabs", "tabGroups", "debugger", "favicon", "tabCapture", "offscreen"]);
    assert.equal(manifest.host_permissions, undefined); assert.equal(manifest.content_scripts, undefined);
  } finally { await rm(root, { recursive: true, force: true }); }
});

test("MP-08 one native group per agent label; unchanged groups are not re-sent", async () => {
  const sent = [];let worker=0;
  const connection = { async send(method, params) {
    sent.push({ method, params });
    if (method === "Extensions.loadUnpacked") return { id: TAB_GROUPS_EXTENSION_ID };
    if (method === "Target.getTargets") return { targetInfos: [{ type: "service_worker", targetId: "sw-"+worker, url: `chrome-extension://${TAB_GROUPS_EXTENSION_ID}/sw.js` }] };
    if (method === "Target.attachToTarget") return { sessionId: "s" };
    if (method === "Runtime.evaluate") {if(params.expression==='chrome.runtime.reload()')worker++;return { result: { value: true } }};
    return {};
  } };
  const groups = new ChromeTabGroups(connection);
  await groups.load("/k/tab-groups-extension");
  assert.equal(await groups.sync([{ label: "Mara", target_ids: ["t2", "t1"] }]), true);
  assert.equal(await groups.sync([{ label: "Mara", target_ids: ["t1", "t2"] }]), false, "same groups, no evaluate");
  const evaluated = sent.filter(call => call.method === "Runtime.evaluate"&&call.params.expression!=='chrome.runtime.reload()'&&call.params.expression!==TAB_GROUPS_REVISION_CHECK).map(call => call.params.expression);
  assert.equal(evaluated.length, 1);
  assert.match(evaluated[0], /^charioxTabs\.sync\(\[\{"target_ids":\["t1","t2"\],"title":"Mara","color":"[a-z]+"\}\]\)$/);
  await assert.rejects(new ChromeTabGroups({ send: async () => ({ id: "other" }) }).load("/k"), /unexpected kernel tab-groups extension id/);
});

// Coordinator 09:41Z: the person removes or disables "Chariox tab groups" in chrome://extensions.
test("MP-08/MP-11 a removed tab-groups extension is loaded again; until then it fails closed", async () => {
  let installed = true, loads = 0, uninstalls = 0, failLoad = false,worker=0;
  const connection = { async send(method, params) {
    if (method === "Extensions.loadUnpacked") { loads++; if (failLoad) throw new Error("load refused"); assert.equal(params.path, "/k/tab-groups-extension"); installed = true; return { id: TAB_GROUPS_EXTENSION_ID }; }
    if (method === "Target.getTargets") return { targetInfos: installed ? [{ type: "service_worker", targetId: "sw-"+worker, url: `chrome-extension://${TAB_GROUPS_EXTENSION_ID}/sw.js` }] : [] };
    if (method === "Target.attachToTarget") return { sessionId: "s" };
    if (method === "Extensions.uninstall") { uninstalls++; if (!installed) throw new Error("not installed"); installed = false; return {}; }
    if (method === "Runtime.evaluate") {if(params.expression===TAB_GROUPS_REVISION_CHECK)return{result:{value:true}};if(params.expression==='chrome.runtime.reload()')worker++; if (!installed) throw new Error("No session with given id"); return { result: { value: "target-b" } }; }
    return {};
  } };
  const groups = new ChromeTabGroups(connection);
  await groups.load("/k/tab-groups-extension");
  assert.equal(await groups.active(), "target-b");
  installed = false;
  assert.equal(await groups.active(), "target-b", "removed: the kernel reloads it and answers");
  assert.equal(loads, 2); assert.equal(uninstalls, 1, "a disabled copy is removed first (loading does not re-enable it)");
  assert.equal(groups.signature, "[]", "groups are sent again to the new copy");
  installed = false; failLoad = true;
  await assert.rejects(groups.active(), /load refused|unavailable/, "not back: band input fails closed");
});

// Coordinator 12:22Z: one browser window. Real Chrome 155 RED/GREEN: evidence browserux/r8/window-fold-*.json.
test("MP-08 a Tab in a second tabbed window folds into the oldest one, also after a drag", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "chariox-tab-groups-"));
  try {
    const source = await readFile(path.join(await writeTabGroupsExtension(root), "sw.js"), "utf8");
    const listeners = {}, calls = [];
    let dragging = 2;
    const tabs = new Map([[1, { id: 1, windowId: 10 }], [2, { id: 2, windowId: 11 }], [3, { id: 3, windowId: 12 }]]);
    const chrome = {
      runtime: { getPlatformInfo() {} },
      windows: { getAll: async () => [{ id: 12, type: "popup" }, { id: 11, type: "normal" }, { id: 10, type: "normal" }].filter(window => window.type === "normal"), update: async (id, value) => calls.push(["focus", id, value]) },
      tabs: {
        onCreated: { addListener: listener => { listeners.created = listener; } },
        onAttached: { addListener: listener => { listeners.attached = listener; } },
        get: async id => tabs.get(id),
        move: async (id, value) => { if (dragging-- > 0) throw new Error("Tabs cannot be edited right now (user may be dragging a tab)."); calls.push(["move", id, value]); },
        update: async (id, value) => calls.push(["update", id, value]),
      },
    };
    const timers = { setInterval() {}, setTimeout: (callback) => queueMicrotask(callback) };
    new Function("chrome", "setInterval", "setTimeout", "globalThis", source)(chrome, timers.setInterval, timers.setTimeout, {});
    listeners.created(tabs.get(1)); listeners.created(tabs.get(3));
    await listeners.attached(2);
    await new Promise(resolve => setTimeout(resolve, 20));
    assert.deepEqual(calls, [["move", 2, { windowId: 10, index: -1 }]],
      "only the second normal window's Tab moves (after the drag ends); the main window's and the popup's stay; no opener on screen, so the view stays");
  } finally { await rm(root, { recursive: true, force: true }); }
});

test("MP-08/MP-10 popup windows become tabs without moving the internal keepalive", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "chariox-popup-fold-"));
  try {
    const source = await readFile(path.join(await writeTabGroupsExtension(root), "sw.js"), "utf8");
    const listeners = {}, moved = [], created = [], worker = {};
    let openerClosed = false;
    const tabs = new Map([[1, { id: 1, windowId: 10 }], [2, { id: 2, windowId: 11 }], [3, { id: 3, windowId: 12 }]]);
    const chrome = {
      runtime: { getPlatformInfo() {} },
      debugger: { getTargets: async () => [{ id: "keepalive", tabId: 2 }] },
      windows: { getAll: async () => [{ id: 10, type: "normal" }, { id: 11, type: "popup" }, { id: 12, type: "popup" }].filter(window => !openerClosed || window.id !== 10), update: async () => {}, create: async spec => created.push(spec) },
      tabs: { onCreated: { addListener: fn => { listeners.created = fn; } }, onAttached: { addListener: fn => { listeners.attached = fn; } },
        get: async id => tabs.get(id), move: async (id, destination) => moved.push([id, destination]), update: async () => {} },
    };
    new Function("chrome", "setInterval", "setTimeout", "globalThis", source)(chrome, () => {}, queueMicrotask, worker);
    await worker.charioxTabs.keepalive("keepalive");
    listeners.created(tabs.get(2)); listeners.created(tabs.get(3));
    await new Promise(resolve => setTimeout(resolve, 20));
    assert.deepEqual(moved, [[3, { windowId: 10, index: -1 }]], "the page popup, including an initially blank popup, joins the real tab strip");
    openerClosed = true;
    listeners.created(tabs.get(3));
    await new Promise(resolve => setTimeout(resolve, 20));
    assert.deepEqual(created, [{ tabId: 3, type: "normal", focused: true }], "the surviving page becomes the tabbed window; no extra blank page");
  } finally { await rm(root, { recursive: true, force: true }); }
});

// MP-08/MP-10/MP-11: every native region read checks this live source. Re-reading
// the same debugger inventory and active Tab amplifies each protected frame's
// admission cost; one fresh query must supply both identity and dimensions.
test('MP-08/MP-10/MP-11 viewport reads one live native Tab and one target inventory',async()=>{
 const root=await mkdtemp(path.join(os.tmpdir(),'chariox-tab-viewport-'));
 try{
  const source=await readFile(path.join(await writeTabGroupsExtension(root),'sw.js'),'utf8');
  const calls=[],state={};let active=7;
  const chrome={runtime:{getPlatformInfo(){}},windows:{getAll:async()=>{calls.push('windows');return [{id:10}]}},
   debugger:{getTargets:async()=>{calls.push('targets');return [{id:'target-a',tabId:7},{id:'target-b',tabId:8}]}},
   tabs:{onCreated:{addListener(){}},onAttached:{addListener(){}},query:async value=>{assert.deepEqual(value,{active:true,windowId:10});calls.push('active');return [{id:active,width:1280,height:713}]},get:async()=>{calls.push('get');return {width:1280,height:713}}}};
  new Function('chrome','setInterval','globalThis',source)(chrome,()=>{},state);
  assert.deepEqual(await state.charioxTabs.viewport(),{target_id:'target-a',width:1280,height:713});
  assert.equal(calls.filter(c=>c==='targets').length,1,'one native identity inventory per live check');
  assert.equal(calls.filter(c=>c==='get').length,0,'active query already carries these exact dimensions');
  active=8;assert.equal((await state.charioxTabs.viewport()).target_id,'target-b','next check sees a native Tab switch without a cache');
  active=99;assert.equal(await state.charioxTabs.viewport(),null,'a Tab absent from native target inventory cannot name a surface');
  assert.equal(await state.charioxTabs.active(),null);
 }finally{await rm(root,{recursive:true,force:true})}
});

// MP-08/MP-10: recovery's keepalive popup can own focus while restored tabs
// are in a background normal window. Group creation must name that window.
test('restored groups use their tab window while a popup is focused',async()=>{
 const root=await mkdtemp(path.join(os.tmpdir(),'chariox-group-window-'));
 try{
  const source=await readFile(path.join(await writeTabGroupsExtension(root),'sw.js'),'utf8'),state={},calls=[];
  const chrome={runtime:{getPlatformInfo(){}},windows:{},debugger:{getTargets:async()=>[{id:'target-a',tabId:7}]},
   tabs:{onCreated:{addListener(){}},onAttached:{addListener(){}},get:async id=>({id,windowId:10}),query:async()=>[{id:7,windowId:10,groupId:42}],
    group:async spec=>{assert.equal(spec.createProperties?.windowId,10,'the implicit current window is a popup');calls.push(spec);return 42},ungroup:async()=>{}},
   tabGroups:{query:async()=>[],update:async()=>{}}};
  new Function('chrome','setInterval','globalThis',source)(chrome,()=>{},state);
  await state.charioxTabs.sync([{target_ids:['target-a'],title:'Agent',color:'blue'}]);
  assert.deepEqual(calls,[{tabIds:[7],createProperties:{windowId:10}}]);
 }finally{await rm(root,{recursive:true,force:true})}
});

test('loading the component replaces a cached older worker',async()=>{
 let installed=true,current='old-target',worker=0;
 const connection={send:async(method,params)=>{
  if(method==='Extensions.uninstall'){installed=false;return{}}
  if(method==='Extensions.loadUnpacked'){if(!installed)current='new-target';installed=true;return{id:TAB_GROUPS_EXTENSION_ID}}
  if(method==='Target.getTargets')return{targetInfos:[{type:'service_worker',targetId:'worker-'+worker,url:`chrome-extension://${TAB_GROUPS_EXTENSION_ID}/sw.js`}]};
  if(method==='Target.attachToTarget')return{sessionId:'session'};
  if(method==='Runtime.evaluate'){if(params.expression===TAB_GROUPS_REVISION_CHECK)return{result:{value:current==='new-target'}};if(params.expression==='chrome.runtime.reload()'){current='new-target';worker++}return{result:{value:current}};}return{};
 }};
 const groups=new ChromeTabGroups(connection);await groups.load('/owned/component');assert.equal(await groups.active(),'new-target');
});

// MP-08/MP-10: never restart a fresh worker during first viewer attachment.
test('a current component worker is attached without reload',async()=>{
 const sent=[];const groups=new ChromeTabGroups({send:async(method,params)=>{
 sent.push({method,params});
 if(method==='Extensions.loadUnpacked')return{id:TAB_GROUPS_EXTENSION_ID};
 if(method==='Target.getTargets')return{targetInfos:[{type:'service_worker',targetId:'fresh',url:`chrome-extension://${TAB_GROUPS_EXTENSION_ID}/sw.js`}]};
 if(method==='Target.attachToTarget')return{sessionId:'fresh-session'};
 if(method==='Runtime.evaluate')return{result:{value:true}};return{};
 }});
 await groups.load('/owned/component');await groups.active();
 assert(!sent.some(call=>call.method==='Target.detachFromTarget'||call.params?.expression==='chrome.runtime.reload()'));
});

test('MP-08/MP-10/MP-11 protocol933 favicons are bounded Chromium-cache PNGs',async()=>{
 const root=await mkdtemp(path.join(os.tmpdir(),'chariox-header-icons-'));
 try{
  const directory=await writeTabGroupsExtension(root),source=await readFile(path.join(directory,'sw.js'),'utf8');
  assert(JSON.parse(await readFile(path.join(directory,'manifest.json'),'utf8')).permissions.includes('favicon'));
  const state={},tab={id:1,url:'https://example.com/',favIconUrl:'https://example.com/icon.svg'};
  const chrome={runtime:{getPlatformInfo(){},getURL:p=>'chrome-extension://'+TAB_GROUPS_EXTENSION_ID+p},debugger:{getTargets:async()=>[{id:'target',tabId:1}]},windows:{},tabs:{get:async()=>tab,onCreated:{addListener(){}},onAttached:{addListener(){}}}};
  const {encodePng}=await import('./kernel-browser-pixels.mjs');let bytes=Buffer.from(encodePng(16,16,Buffer.alloc(16*16*4,255)),'base64'),type='image/png',calls=0;
  const fetchIcon=async url=>{calls++;assert.equal(url.protocol,'chrome-extension:');assert.equal(url.pathname,'/_favicon/');assert.equal(url.searchParams.get('size'),'32');return new Response(bytes,{headers:{'content-type':type}})};
  new Function('chrome','setInterval','setTimeout','globalThis','fetch',source)(chrome,()=>{},queueMicrotask,state,fetchIcon);
  const icon=await state.charioxTabs.favicon('target');assert.equal(icon,bytes.toString('base64'));assert.equal(await state.charioxTabs.favicon('target'),icon);assert.equal(calls,1);
  for(const variant of ['oversized','svg','dimensions']){
   tab.favIconUrl+='?'+variant;
   if(variant==='oversized')bytes=Buffer.alloc(20000);else if(variant==='svg'){type='image/svg+xml';bytes=Buffer.from('<svg/>')}else{type='image/png';bytes=Buffer.from(encodePng(64,64,Buffer.alloc(64*64*4,255)),'base64')}
   assert.equal(await state.charioxTabs.favicon('target'),null,variant);
  }
 }finally{await rm(root,{recursive:true,force:true})}
});

test('MP-08/MP-10/MP-11 favicon cache failure never retires native input',async()=>{
 const root=await mkdtemp(path.join(os.tmpdir(),'chariox-icon-failure-'));
 try{
  const source=await readFile(path.join(await writeTabGroupsExtension(root),'sw.js'),'utf8'),state={};
  const chrome={runtime:{getPlatformInfo(){},getURL:p=>'chrome-extension://'+TAB_GROUPS_EXTENSION_ID+p},debugger:{getTargets:async()=>[{id:'target',tabId:1}]},windows:{},tabs:{get:async()=>({id:1,url:'https://example.com',favIconUrl:'https://example.com/icon'}),onCreated:{addListener(){}},onAttached:{addListener(){}}}};
  new Function('chrome','setInterval','setTimeout','globalThis','fetch',source)(chrome,()=>{},queueMicrotask,state,async()=>{throw Error('cache temporarily unavailable')});
  assert.equal(await state.charioxTabs.favicon('target'),null);
 }finally{await rm(root,{recursive:true,force:true})}
});

// MP-08/MP-10: Chrome headless omits favIconUrl and the cache response MIME header.
test('MP-08/MP-10 real headless favicon cache does not require metadata headers',async()=>{
 const root=await mkdtemp(path.join(os.tmpdir(),'chariox-headless-icon-'));
 try{const source=await readFile(path.join(await writeTabGroupsExtension(root),'sw.js'),'utf8'),state={};const {encodePng}=await import('./kernel-browser-pixels.mjs');const bytes=Buffer.from(encodePng(32,32,Buffer.alloc(32*32*4,255)),'base64');
 const chrome={runtime:{getPlatformInfo(){},getURL:p=>'chrome-extension://'+TAB_GROUPS_EXTENSION_ID+p},debugger:{getTargets:async()=>[{id:'target',tabId:1}]},windows:{},tabs:{get:async()=>({id:1,url:'https://www.wikipedia.org/'}),onCreated:{addListener(){}},onAttached:{addListener(){}}}};
 new Function('chrome','setInterval','setTimeout','globalThis','fetch',source)(chrome,()=>{},queueMicrotask,state,async()=>new Response(bytes));assert.equal(await state.charioxTabs.favicon('target'),bytes.toString('base64'));
 }finally{await rm(root,{recursive:true,force:true})}
});

// Miguel 11-04: agents never change the Tab the person sees.
const activation = async ({ tabs, shown, windows, move, get, update }) => {
  const root = await mkdtemp(path.join(os.tmpdir(), 'chariox-activation-'));
  const source = await readFile(path.join(await writeTabGroupsExtension(root), 'sw.js'), 'utf8');
  await rm(root, { recursive: true, force: true });
  const listeners = {}, calls = [];
  const chrome = {
    runtime: { getPlatformInfo() {} },
    windows: { getAll: async () => windows, update: async (id, value) => calls.push(['focus', id, value]) },
    tabs: {
      onCreated: { addListener: fn => { listeners.created = fn; } }, onAttached: { addListener: fn => { listeners.attached = fn; } },
      onActivated: { addListener: fn => { listeners.activated = fn; } },
      query: async () => shown.map(([windowId, id]) => ({ id, windowId, active: true })),
      get: async id => { await get?.(id); return tabs.get(id); }, move: async (id, value) => { await move?.(); calls.push(['move', id, value]); },
      update: async (id, value) => { calls.push(['update', id, value]); await update?.(id); },
    },
  };
  const worker = {};
  chrome.debugger = { getTargets: async () => [{ id: 'keepalive', tabId: 99 }, ...[...tabs.keys()].map(id => ({ id: `target-${id}`, tabId: id }))] };
  new Function('chrome', 'setInterval', 'setTimeout', 'globalThis', source)(chrome, () => {}, queueMicrotask, worker);
  await worker.charioxTabs.keepalive('keepalive');
  await new Promise(resolve => setTimeout(resolve, 5));
  return { listeners, calls, worker };
};

test('a page opened by a Tab nobody is looking at does not take the view', async () => {
  const tabs = new Map([[1, { id: 1, windowId: 10 }], [5, { id: 5, windowId: 10 }], [9, { id: 9, windowId: 10, active: true, openerTabId: 5 }]]);
  const { listeners, calls } = await activation({ tabs, shown: [[10, 1]], windows: [{ id: 10, type: 'normal' }] });
  listeners.created(tabs.get(9));
  await new Promise(resolve => setTimeout(resolve, 10));
  assert.deepEqual(calls, [['update', 1, { active: true }]], 'the person\'s Tab is shown again');
});

test('a page opened by the Tab on screen stays as Chrome shows it, and a person-made Tab is left alone', async () => {
  const tabs = new Map([[1, { id: 1, windowId: 10 }], [9, { id: 9, windowId: 10, active: true, openerTabId: 1 }], [8, { id: 8, windowId: 10, active: true }]]);
  const { listeners, calls } = await activation({ tabs, shown: [[10, 1]], windows: [{ id: 10, type: 'normal' }] });
  listeners.created(tabs.get(9)); listeners.created(tabs.get(8));
  await new Promise(resolve => setTimeout(resolve, 10));
  assert.deepEqual(calls, []);
});

// Row 664: a popup moved in behind the shown Tab is selected once so Chrome lays it out at this window's size (it kept
// its popup window's size and painted nothing, so no screenshot or view of it could start); the shown Tab is put back.
test('a popup of a background Tab joins the strip without coming to front, one of the shown Tab does', async () => {
  const tabs = new Map([[1, { id: 1, windowId: 10 }], [2, { id: 2, windowId: 11, openerTabId: 5 }], [3, { id: 3, windowId: 12, openerTabId: 1 }]]);
  const { listeners, calls } = await activation({ tabs, shown: [[10, 1]], windows: [{ id: 10, type: 'normal' }, { id: 11, type: 'popup' }, { id: 12, type: 'popup' }] });
  await listeners.attached(2);
  assert.deepEqual(calls, [['move', 2, { windowId: 10, index: -1 }], ['update', 2, { active: true }], ['update', 1, { active: true }]], 'laid out once, then the shown Tab is put back');
  calls.length = 0;
  await listeners.attached(3);
  assert.deepEqual(calls, [['move', 3, { windowId: 10, index: -1 }], ['update', 3, { active: true }], ['focus', 10, { focused: true }]]);
});

test('a group is found by its Tabs, so a changing title never makes a second group', async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), 'chariox-group-title-'));
  try {
    const source = await readFile(path.join(await writeTabGroupsExtension(root), 'sw.js'), 'utf8'), state = {}, calls = [];
    const chrome = { runtime: { getPlatformInfo() {} }, windows: {}, debugger: { getTargets: async () => [{ id: 'target-a', tabId: 7 }] },
      tabs: { onCreated: { addListener() {} }, onAttached: { addListener() {} }, get: async id => ({ id, windowId: 10, groupId: 42 }), query: async () => [{ id: 7, windowId: 10, groupId: 42 }],
        group: async spec => { calls.push(spec); return 42; }, ungroup: async () => {} },
      tabGroups: { query: async () => { throw Error('looked up by title'); }, update: async (id, spec) => calls.push([id, spec.title]) } };
    new Function('chrome', 'setInterval', 'globalThis', source)(chrome, () => {}, state);
    await state.charioxTabs.sync([{ target_ids: ['target-a'], title: '⠋ Agent', color: 'blue' }]);
    assert.deepEqual(calls, [[42, '⠋ Agent']], 'a Tab already in its group is not regrouped');
  } finally { await rm(root, { recursive: true, force: true }); }
});

test('a page opened by a background Tab that Chrome shows a moment after creating it is put back behind the shown Tab', async () => {
  const tabs = new Map([[1, { id: 1, windowId: 10 }], [5, { id: 5, windowId: 10 }], [9, { id: 9, windowId: 10, active: false, openerTabId: 5 }]]);
  const { listeners, calls } = await activation({ tabs, shown: [[10, 1]], windows: [{ id: 10, type: 'normal' }] });
  listeners.created(tabs.get(9));
  listeners.activated({ tabId: 9, windowId: 10 });
  await new Promise(resolve => setTimeout(resolve, 10));
  assert.deepEqual(calls, [['update', 1, { active: true }]], 'the person\'s Tab is shown again');
  calls.length = 0;
  listeners.activated({ tabId: 5, windowId: 10 });
  await new Promise(resolve => setTimeout(resolve, 10));
  assert.deepEqual(calls, [], 'a Tab the person chooses is left alone');
});

// MP-08/MP-10/MP-11: the opening guard must yield to the person's later selection.
test('a person can select a new background popup after its automatic activation is restored', async () => {
  const tabs = new Map([[1, { id: 1, windowId: 10 }], [5, { id: 5, windowId: 10 }], [9, { id: 9, windowId: 10, active: false, openerTabId: 5 }]]);
  const { listeners, calls } = await activation({ tabs, shown: [[10, 1]], windows: [{ id: 10, type: 'normal' }] });
  listeners.created(tabs.get(9));
  listeners.activated({ tabId: 9, windowId: 10 });
  listeners.activated({ tabId: 1, windowId: 10 });
  await new Promise(resolve => setTimeout(resolve, 10));
  assert.deepEqual(calls, [['update', 1, { active: true }]], 'automatic opening stays in the background');
  calls.length = 0;
  listeners.activated({ tabId: 9, windowId: 10 });
  await new Promise(resolve => setTimeout(resolve, 10));
  assert.deepEqual(calls, [], 'the person selects the new popup immediately, within the opening guard window');
});

test('explicit person input can select an inactive new popup before its first activation', async () => {
  const tabs = new Map([[1, { id: 1, windowId: 10 }], [5, { id: 5, windowId: 10 }], [9, { id: 9, windowId: 10, active: false, openerTabId: 5 }]]);
  const { listeners, calls, worker } = await activation({ tabs, shown: [[10, 1]], windows: [{ id: 10, type: 'normal' }] });
  listeners.created(tabs.get(9));
  await worker.charioxTabs.personSelection?.();
  listeners.activated({ tabId: 9, windowId: 10 });
  await new Promise(resolve => setTimeout(resolve, 10));
  assert.deepEqual(calls, [], 'the initial explicit choice of the popup is preserved');
});

for (const active of [false, true]) test(`BTAB-01 an agent opening from the shown tab stays behind it (created active=${active})`, async () => {
  const tabs = new Map([[1, { id: 1, windowId: 10 }], [9, { id: 9, windowId: 10, active, openerTabId: 1 }]]);
  const { listeners, calls, worker } = await activation({ tabs, shown: [[10, 1]], windows: [{ id: 10, type: 'normal' }] });
  await worker.charioxTabs.openingInput?.('target-1', true);
  listeners.created(tabs.get(9));
  if (!active) listeners.activated({ tabId: 9, windowId: 10 });
  await new Promise(resolve => setTimeout(resolve, 10));
  assert.deepEqual(calls, [['update', 1, { active: true }]], 'watching the agent does not authorize its popup to take the view');
  calls.length = 0;
  await worker.charioxTabs.personSelection();
  listeners.activated({ tabId: 9, windowId: 10 });
  assert.deepEqual(calls, [], 'the person can select the new tab immediately');
});

test('BTAB-01 an agent popup from the shown tab folds behind it; a later person click still opens in front', async () => {
  const tabs = new Map([[1, { id: 1, windowId: 10 }], [9, { id: 9, windowId: 11, active: true, openerTabId: 1 }], [8, { id: 8, windowId: 12, active: true, openerTabId: 1 }]]);
  const { listeners, calls, worker } = await activation({ tabs, shown: [[10, 1]], windows: [{ id: 10, type: 'normal' }, { id: 11, type: 'popup' }, { id: 12, type: 'popup' }] });
  await worker.charioxTabs.openingInput?.('target-1', true);
  listeners.created(tabs.get(9));
  // Chrome may activate the popup before its asynchronous fold finishes.
  listeners.activated({ tabId: 9, windowId: 11 });
  await new Promise(resolve => setTimeout(resolve, 10));
  assert.deepEqual(calls, [['move', 9, { windowId: 10, index: -1 }], ['update', 1, { active: true }]]);
  calls.length = 0;
  await worker.charioxTabs.openingInput?.('target-1', false);
  listeners.created(tabs.get(8));
  await new Promise(resolve => setTimeout(resolve, 10));
  assert.deepEqual(calls, [['move', 8, { windowId: 10, index: -1 }], ['update', 8, { active: true }], ['focus', 10, { focused: true }]]);
});

test('BTAB-01 person Chrome input retires the actor of an earlier popup before another fold', async () => {
  const tabs = new Map([[1, { id: 1, windowId: 10 }], [9, { id: 9, windowId: 11, active: true, openerTabId: 1 }]]);
  const { listeners, calls, worker } = await activation({ tabs, shown: [[10, 1]], windows: [{ id: 10, type: 'normal' }, { id: 11, type: 'popup' }] });
  await worker.charioxTabs.openingInput('target-1', true);
  listeners.created(tabs.get(9));
  await new Promise(resolve => setTimeout(resolve, 10));
  calls.length = 0;
  // The person's Chrome action can move this tab to another window later.
  await worker.charioxTabs.personSelection();
  await listeners.attached(9);
  assert.deepEqual(calls, [['move', 9, { windowId: 10, index: -1 }], ['update', 9, { active: true }], ['focus', 10, { focused: true }]]);
});

test('BTAB-01 a person selection made while a popup fold is moving is not undone when the move finishes', async () => {
  const tabs = new Map([[1, { id: 1, windowId: 10 }], [2, { id: 2, windowId: 10 }], [9, { id: 9, windowId: 11, active: true, openerTabId: 1 }]]);
  let release; const held = new Promise(resolve => { release = resolve; });
  const { listeners, calls, worker } = await activation({ tabs, shown: [[10, 1]], windows: [{ id: 10, type: 'normal' }, { id: 11, type: 'popup' }], move: () => held });
  await worker.charioxTabs.openingInput('target-1', true);
  listeners.created(tabs.get(9));
  await new Promise(resolve => setTimeout(resolve, 5));
  // The person picks B while the agent popup is still being moved.
  await worker.charioxTabs.personSelection();
  listeners.activated({ tabId: 2, windowId: 10 });
  release();
  await new Promise(resolve => setTimeout(resolve, 10));
  assert.deepEqual(calls, [['move', 9, { windowId: 10, index: -1 }]], 'the finished move activates and focuses nothing');
});

// Row 664 review: the fold's own select-then-put-back steps wait too; a person's selection made during them wins.
for (const wait of ['get', 'update'])
test(`BTAB-01 a person selection made while a fold lays out a moved popup (${wait}) is not undone`, async () => {
  const tabs = new Map([[1, { id: 1, windowId: 10 }], [2, { id: 2, windowId: 10 }], [9, { id: 9, windowId: 11, active: false, openerTabId: 1 }]]);
  let release, entered; const held = new Promise(resolve => { release = resolve; }), reached = new Promise(resolve => { entered = resolve; });
  // fold reads the popup once before its move; hold the read (or selection) that follows the move.
  let seen = 0; const hold = id => id === 9 && (wait === 'update' || ++seen === 2) ? (entered(), held) : undefined;
  const { listeners, calls, worker } = await activation({ tabs, shown: [[10, 1]], windows: [{ id: 10, type: 'normal' }, { id: 11, type: 'popup' }], [wait]: hold });
  await worker.charioxTabs.openingInput('target-1', true);
  listeners.created(tabs.get(9));
  await reached;
  await worker.charioxTabs.personSelection();
  release();
  await new Promise(resolve => setTimeout(resolve, 10));
  const expected = [['move', 9, { windowId: 10, index: -1 }], ...(wait === 'update' ? [['update', 9, { active: true }]] : [])];
  assert.deepEqual(calls, expected, 'the shown Tab is not put back over the person\'s newer choice');
});

test('BTAB-01 a watched popup does not take the view back from a person selection made during its fold', async () => {
  const tabs = new Map([[1, { id: 1, windowId: 10 }], [2, { id: 2, windowId: 10 }], [9, { id: 9, windowId: 11, active: true, openerTabId: 1 }]]);
  let release; const held = new Promise(resolve => { release = resolve; });
  const { listeners, calls, worker } = await activation({ tabs, shown: [[10, 1]], windows: [{ id: 10, type: 'normal' }, { id: 11, type: 'popup' }], move: () => held });
  await worker.charioxTabs.openingInput('target-1', false);
  listeners.created(tabs.get(9));
  await new Promise(resolve => setTimeout(resolve, 5));
  await worker.charioxTabs.personSelection();
  release();
  await new Promise(resolve => setTimeout(resolve, 10));
  assert.deepEqual(calls, [['move', 9, { windowId: 10, index: -1 }]]);
});

test('a group the person collapsed stays collapsed while an agent spinner advances', async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), 'chariox-group-collapsed-'));
  try {
    const source = await readFile(path.join(await writeTabGroupsExtension(root), 'sw.js'), 'utf8'), state = {}, groups = new Map([[42, { collapsed: false }], [43, { collapsed: false }]]);
    const chrome = { runtime: { getPlatformInfo() {} }, windows: {}, debugger: { getTargets: async () => [{ id: 'target-a', tabId: 7 }, { id: 'target-b', tabId: 8 }] },
      tabs: { onCreated: { addListener() {} }, onAttached: { addListener() {} }, get: async id => ({ id, windowId: 10, groupId: id === 7 ? 42 : 43 }), query: async () => [{ id: 7, windowId: 10, groupId: 42 }, { id: 8, windowId: 10, groupId: 43 }],
        group: async spec => spec.groupId, ungroup: async () => {} },
      tabGroups: { update: async (id, spec) => { Object.assign(groups.get(id), spec); } } };
    new Function('chrome', 'setInterval', 'globalThis', source)(chrome, () => {}, state);
    const sync = frame => state.charioxTabs.sync([{ target_ids: ['target-a'], title: '● Idle', color: 'blue' }, { target_ids: ['target-b'], title: `${frame} Busy`, color: 'red' }]);
    await sync('◐');
    groups.get(42).collapsed = true;
    await sync('◓'); await sync('◑');
    assert.equal(groups.get(42).collapsed, true, 'the idle agent\'s group the person collapsed is not expanded again');
  } finally { await rm(root, { recursive: true, force: true }); }
});

test('openingInput skips extension evaluate for person input unless an agent recently acted on that target', async () => {
  const evals = [];
  const groups = new ChromeTabGroups({
    send: async (method, params) => {
      if (method === 'Target.getTargets') return { targetInfos: [{ type: 'service_worker', targetId: 'w1', url: `chrome-extension://${TAB_GROUPS_EXTENSION_ID}/sw.js` }] };
      if (method === 'Target.attachToTarget') return { sessionId: 's1' };
      if (method === 'Runtime.evaluate') {
        if (params.expression === TAB_GROUPS_REVISION_CHECK) return { result: { value: true } };
        evals.push(params.expression);
        return { result: { value: undefined } };
      }
      return {};
    },
  });
  await groups.openingInput('t1', false);
  assert.deepEqual(evals, [], 'person input with no prior agent opener must skip extension evaluate');
  await groups.openingInput('t1', true);
  assert.deepEqual(evals, ['charioxTabs.openingInput("t1",true)']);
  await groups.openingInput('t1', false);
  assert.deepEqual(evals, ['charioxTabs.openingInput("t1",true)', 'charioxTabs.openingInput("t1",false)']);
  await groups.openingInput('t1', false);
  assert.equal(evals.length, 2, 'subsequent person input after clearing agent opener skips extension evaluate');
});

test('row 871: watched views get dedicated normal windows that never fold back until released warm to main', async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), 'chariox-watched-win-'));
  try {
    const dir = await writeTabGroupsExtension(root);
    const tabs = new Map([
      [1, { id: 1, windowId: 10, active: true, width: 1280, height: 713, groupId: -1 }],
      [2, { id: 2, windowId: 10, active: false, width: 1280, height: 713, groupId: -1 }],
      [3, { id: 3, windowId: 10, active: false, width: 1280, height: 713, groupId: -1 }],
    ]);
    const windows = new Map([[10, { id: 10, type: 'normal', width: 1280, height: 800 }]]);
    let nextWinId = 20;
    const created = [], moved = [], updated = [], grouped = [];
    let onAttached;
    const state = { setInterval() {} };
    state.globalThis = state;
    state.chrome = {
      runtime: { getPlatformInfo: async () => ({}) },
      debugger: { getTargets: async () => [{ id: 'target-1', tabId: 1 }, { id: 'target-2', tabId: 2 }, { id: 'target-3', tabId: 3 }] },
      windows: {
        onRemoved: { addListener() {} },
        onBoundsChanged: { addListener() {} },
        getAll: async () => [...windows.values()],
        create: async opts => {
          created.push(opts);
          const win = { id: nextWinId++, type: opts.type, width: opts.width, height: opts.height };
          windows.set(win.id, win);
          const tab = tabs.get(opts.tabId);
          tab.windowId = win.id;
          tab.active = true;
          return win;
        },
        update: async () => {},
      },
      tabs: {
        onCreated: { addListener() {} },
        onActivated: { addListener() {} },
        onRemoved: { addListener() {} },
        onAttached: { addListener(fn) { onAttached = fn; } },
        onZoomChange: { addListener() {} },
        get: async id => tabs.get(id),
        query: async filter => [...tabs.values()].filter(t => (filter.windowId === undefined || t.windowId === filter.windowId) && (filter.active === undefined || t.active === filter.active)),
        move: async (id, opts) => {
          moved.push([id, opts]);
          const tab = tabs.get(id);
          const oldWin = tab.windowId;
          tab.windowId = opts.windowId;
          tab.active = false;
          if (![...tabs.values()].some(t => t.windowId === oldWin)) windows.delete(oldWin);
        },
        update: async (id, opts) => {
          updated.push([id, opts]);
          const tab = tabs.get(id);
          if (opts.active) {
            for (const other of tabs.values()) if (other.windowId === tab.windowId) other.active = other.id === id;
          }
        },
        group: async opts => { grouped.push(opts); return 50; },
        ungroup: async () => {},
      },
      tabGroups: { update: async () => {} },
    };
    new Function('chrome', 'setInterval', 'globalThis', await readFile(path.join(dir, 'sw.js'), 'utf8'))(state.chrome, () => {}, state);

    // Assign slot 1 and slot 2 -> 2 dedicated non-focused normal windows at distinct (left, top)
    const w1 = await state.charioxTabs.assignWatchedWindow('target-2', 1, 1280, 887, 2560, 2647);
    const w2 = await state.charioxTabs.assignWatchedWindow('target-3', 2, 1280, 887, 2560, 2647);
    assert.equal(w1.created, true);
    assert.equal(w2.created, true);
    assert.notEqual(w1.window_id, w2.window_id);
    assert.equal(created[0].focused, false);
    assert.equal(created[1].focused, false);
    assert.notEqual(created[0].left, created[1].left, 'distinct x offsets prevent X11 window match ambiguity');
    assert.equal(windows.size, 3, 'main + 2 watched views = 3 Chrome windows');

    // fold() triggered by onAttached must NOT fold watched window tabs back into main
    onAttached(2);
    await new Promise(resolve => setTimeout(resolve, 10));
    assert.equal(tabs.get(2).windowId, w1.window_id);
    assert.equal(moved.length, 0);

    // sync(groups) must NOT yank watched tab out of its dedicated window
    await state.charioxTabs.sync([{ target_ids: ['target-2'], title: 'Agent', color: 'blue' }]);
    assert.equal(grouped.length, 0);

    // Per-window active() reports each window's front tab independently
    assert.equal(await state.charioxTabs.active(10), 'target-1');
    assert.equal(await state.charioxTabs.active(w1.window_id), 'target-2');
    assert.equal(await state.charioxTabs.active(w2.window_id), 'target-3');

    // Releasing watched window moves tab 2 back to main inactive (warm) without stealing focus from tab 1
    const rel = await state.charioxTabs.releaseWatchedWindow('target-2');
    assert.equal(rel.released, true);
    assert.equal(tabs.get(2).windowId, 10);
    assert.equal(tabs.get(2).active, false);
    assert.equal(tabs.get(1).active, true);
    assert.equal(windows.size, 2);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('MP-08/MP-10 tab-groups worker revision is a content hash of sw.js and rejects stale numeric revisions', async () => {
  assert.equal(typeof TAB_GROUPS_WORKER_REVISION, 'string');
  assert.match(TAB_GROUPS_WORKER_REVISION, /^[0-9a-f]{16}$/);
  assert.equal(TAB_GROUPS_REVISION_CHECK, `charioxTabs.revision === ${JSON.stringify(TAB_GROUPS_WORKER_REVISION)}`);
  const root = await mkdtemp(path.join(os.tmpdir(), 'chariox-tab-groups-rev-'));
  try {
    const source = await readFile(path.join(await writeTabGroupsExtension(root), 'sw.js'), 'utf8');
    const state = {};
    const chrome = { runtime: { getPlatformInfo() {} }, windows: {}, debugger: { getTargets: async () => [] }, tabs: { onCreated: { addListener() {} }, onAttached: { addListener() {} } } };
    new Function('chrome', 'setInterval', 'globalThis', source)(chrome, () => {}, state);
    assert.equal(state.charioxTabs.revision, TAB_GROUPS_WORKER_REVISION);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('MP-08/MP-10 stale cached revision-12 worker on an existing profile is replaced via uninstall and loadUnpacked', async () => {
  let revision = 12, installed = true, workerAlive = true, workerGen = 0;
  const methods = [];
  const connection = {
    async send(method, params) {
      methods.push(method === 'Runtime.evaluate' ? `${method}:${params.expression}` : method);
      if (method === 'Extensions.uninstall') { installed = false; workerAlive = false; return {}; }
      if (method === 'Extensions.loadUnpacked') {
        if (!installed) { revision = TAB_GROUPS_WORKER_REVISION; workerGen++; }
        installed = true; workerAlive = true;
        return { id: TAB_GROUPS_EXTENSION_ID };
      }
      if (method === 'Target.getTargets') {
        return { targetInfos: workerAlive ? [{ type: 'service_worker', targetId: `sw-${workerGen}`, url: `chrome-extension://${TAB_GROUPS_EXTENSION_ID}/sw.js` }] : [] };
      }
      if (method === 'Target.attachToTarget') return { sessionId: `s-${workerGen}` };
      if (method === 'Runtime.evaluate') {
        // Real Chrome 155 stops the unpacked service worker on chrome.runtime.reload() without restarting it.
        if (params.expression === 'chrome.runtime.reload()') { workerAlive = false; return {}; }
        if (params.expression === TAB_GROUPS_REVISION_CHECK) return { result: { value: revision === TAB_GROUPS_WORKER_REVISION } };
        if (params.expression === 'charioxTabs.active()') {
          if (revision !== TAB_GROUPS_WORKER_REVISION) return { exceptionDetails: { text: 'stale worker' } };
          return { result: { value: 'target-upgraded' } };
        }
        return { result: { value: false } };
      }
      return {};
    },
  };
  const groups = new ChromeTabGroups(connection);
  await groups.load('/owned/tab-groups-extension');
  assert.equal(await groups.active(), 'target-upgraded');
  assert.ok(methods.includes('Extensions.uninstall'), 'must uninstall stale cached unpacked extension before reloading');
  assert.ok(!methods.includes('Runtime.evaluate:chrome.runtime.reload()'), 'must not rely on chrome.runtime.reload() when extension directory is known');
});

async function runOffscreenCaptureHarness({ audioFrames }) {
  const root = await mkdtemp(path.join(os.tmpdir(), 'chariox-offscreen-audio-'));
  try {
    const source = await readFile(path.join(await writeTabGroupsExtension(root), 'offscreen.js'), 'utf8');
    const listeners = [];
    const posted = [];
    const audioContexts = [];
    const encoded = [];
    let trackStopped = 0;
    let frameIndex = 0;
    let releaseWait = null;
    const stream = {
      getAudioTracks: () => [{
        addEventListener() {},
        stop() { trackStopped += 1; },
      }],
      getTracks() { return this.getAudioTracks(); },
    };
    const chrome = {
      runtime: {
        connect: () => ({
          onMessage: { addListener: fn => listeners.push(fn) },
          postMessage: msg => posted.push(msg),
        }),
      },
    };
    const navigator = {
      mediaDevices: {
        getUserMedia: async () => stream,
      },
    };
    class FakeAudioContext {
      constructor() {
        this.destination = { kind: 'host-speaker-destination' };
        this.sources = [];
        this.resumed = 0;
        this.closed = 0;
        audioContexts.push(this);
      }
      createMediaStreamSource(srcStream) {
        const node = {
          stream: srcStream,
          connectedTo: [],
          disconnected: 0,
          connect(dest) { this.connectedTo.push(dest); },
          disconnect() { this.disconnected += 1; },
        };
        this.sources.push(node);
        return node;
      }
      resume() { this.resumed += 1; return Promise.resolve(); }
      close() { this.closed += 1; return Promise.resolve(); }
    }
    const configured = [];
    let flushes = 0;
    let closedFrames = 0;
    class FakeAudioEncoder {
      static isConfigSupported = async () => ({ supported: true });
      constructor({ output }) {
        this.output = output;
        this.state = 'unconfigured';
      }
      configure(cfg) {
        configured.push({ ...cfg });
        this.state = 'configured';
      }
      flush() {
        flushes += 1;
        return Promise.resolve();
      }
      encode(frame) {
        encoded.push(frame);
        const last = configured[configured.length - 1];
        this.output({
          byteLength: 4,
          timestamp: frame.timestamp ?? 0,
          duration: 20_000,
          copyTo(dest) { dest.set([1, 2, 3, 4]); },
        }, { decoderConfig: { sampleRate: 48_000, numberOfChannels: last?.numberOfChannels ?? 2 } });
      }
      close() { this.state = 'closed'; }
    }
    class FakeMediaStreamTrackProcessor {
      constructor() {
        this.readable = {
          getReader: () => ({
            read: async () => {
              if (frameIndex < audioFrames.length) {
                const raw = audioFrames[frameIndex++];
                return {
                  done: false,
                  value: {
                    sampleRate: raw.sampleRate ?? 48_000,
                    numberOfFrames: raw.planes[0].length,
                    numberOfChannels: raw.planes.length,
                    timestamp: raw.timestamp ?? frameIndex * 20_000,
                    copyTo(dest, { planeIndex }) { dest.set(raw.planes[planeIndex]); },
                    close() { closedFrames += 1; },
                  },
                };
              }
              await new Promise(resolve => { releaseWait = resolve; });
              return { done: true, value: undefined };
            },
            cancel: async () => { releaseWait?.(); },
          }),
        };
      }
    }
    new Function(
      'chrome', 'navigator', 'AudioContext', 'AudioEncoder', 'MediaStreamTrackProcessor', 'btoa',
      source,
    )(chrome, navigator, FakeAudioContext, FakeAudioEncoder, FakeMediaStreamTrackProcessor, s => Buffer.from(s, 'binary').toString('base64'));
    const dispatch = msg => Promise.all(listeners.map(fn => fn(msg)));
    return {
      dispatch, stream, posted, audioContexts, encoded, configured,
      getFlushes: () => flushes,
      getClosedFrames: () => closedFrames,
      getTrackStopped: () => trackStopped,
    };
  } finally {
    await rm(root, { recursive: true, force: true });
  }
}

test('Row 1347 offscreen capture preserves host speaker playback via AudioContext destination and disposes it on stop', async () => {
  const audible = { planes: [new Float32Array([0.2, -0.2]), new Float32Array([0.2, -0.2])] };
  const h = await runOffscreenCaptureHarness({ audioFrames: [audible] });
  const run = h.dispatch({ op: 'start', target: 'tab-1', streamId: 'stream-1', sampleRate: 48_000, channels: 2, bitrate: 64_000 });
  await new Promise(resolve => setTimeout(resolve, 25));

  assert.equal(h.audioContexts.length, 1, 'remote capture must loop audio back to a host AudioContext so same-machine local playback is not silenced');
  assert.equal(h.audioContexts[0].sources.length, 1);
  assert.equal(h.audioContexts[0].sources[0].stream, h.stream);
  assert.deepEqual(h.audioContexts[0].sources[0].connectedTo, [h.audioContexts[0].destination]);
  assert.equal(h.audioContexts[0].closed, 0, 'host playback AudioContext stays open while remote capture is active');
  assert.equal(h.posted.filter(m => m.op === 'frame').length, 1, 'remote Opus frame still streams while host speaker playback is connected');

  await h.dispatch({ op: 'stop', target: 'tab-1' });
  await run;
  assert.equal(h.audioContexts[0].sources[0].disconnected, 1, 'host playback source must disconnect when capture stops');
  assert.equal(h.audioContexts[0].closed, 1, 'host playback AudioContext must close when capture stops');
  assert.equal(h.getTrackStopped(), 1);
});

test('Row 1764 a sound that a screen elsewhere hears stays off the speaker of this machine', async () => {
  const h = await runOffscreenCaptureHarness({ audioFrames: [{ planes: [new Float32Array([0.2, -0.2]), new Float32Array([0.2, -0.2])] }] });
  const run = h.dispatch({ op: 'start', target: 'keep', streamId: 'stream-1', sampleRate: 48_000, channels: 2, bitrate: 64_000, speaker: false });
  await new Promise(resolve => setTimeout(resolve, 25));
  assert.equal(h.posted.filter(m => m.op === 'frame').length, 1);
  assert.equal(h.audioContexts.length, 0);
  await h.dispatch({ op: 'stop', target: 'keep' });
  await run;
});

test('Row 2272 offscreen capture toggles host speaker playback live without interrupting remote Opus frames', async () => {
  const audible = { planes: [new Float32Array([0.2, -0.2]), new Float32Array([0.2, -0.2])] };
  const h = await runOffscreenCaptureHarness({ audioFrames: [audible] });
  const run = h.dispatch({ op: 'start', target: 'tab-live', streamId: 'stream-1', sampleRate: 48_000, channels: 2, bitrate: 64_000, speaker: false });
  await new Promise(resolve => setTimeout(resolve, 25));
  assert.equal(h.posted.filter(m => m.op === 'frame').length, 1);
  assert.equal(h.audioContexts.length, 0, 'remote-only capture must stay silent on host speakers');

  // Local viewer joins: speaker=true connects host AudioContext without restarting capture.
  await h.dispatch({ op: 'speaker', target: 'tab-live', speaker: true });
  assert.equal(h.audioContexts.length, 1);
  assert.deepEqual(h.audioContexts[0].sources[0].connectedTo, [h.audioContexts[0].destination]);
  assert.equal(h.audioContexts[0].closed, 0);

  // Redundant speaker=true does not create a second AudioContext.
  await h.dispatch({ op: 'speaker', target: 'tab-live', speaker: true });
  assert.equal(h.audioContexts.length, 1);

  // Local viewer leaves: speaker=false disconnects and closes host AudioContext while track stays alive.
  await h.dispatch({ op: 'speaker', target: 'tab-live', speaker: false });
  assert.equal(h.audioContexts[0].sources[0].disconnected, 1);
  assert.equal(h.audioContexts[0].closed, 1);
  assert.equal(h.getTrackStopped(), 0, 'silencing host speaker must not stop the captured tab track');

  await h.dispatch({ op: 'stop', target: 'tab-live' });
  await run;
  assert.equal(h.getTrackStopped(), 1);
});

test('Row 1347 offscreen frameHasSignal checks all stereo channels (encodes right-channel-only audio and gates only all-channel silence)', async () => {
  const silent = () => ({ planes: [new Float32Array([0, 0, 0, 0]), new Float32Array([0, 0, 0, 0])] });
  const rightOnly = () => ({ planes: [new Float32Array([0, 0, 0, 0]), new Float32Array([0.3, -0.3, 0.25, -0.25])] });
  const h = await runOffscreenCaptureHarness({
    audioFrames: [
      // Start directly with right-channel-only audio (left silent, right audible)
      rightOnly(),
      rightOnly(),
      // Followed by 8 all-silent stereo frames: only TRAILING_SILENT_FRAMES (4) should pass
      silent(), silent(), silent(), silent(), silent(), silent(), silent(), silent(),
      // Another right-channel-only burst must wake encoding immediately
      rightOnly(),
    ],
  });
  const run = h.dispatch({ op: 'start', target: 'tab-2', streamId: 'stream-2', sampleRate: 48_000, channels: 2, bitrate: 64_000 });
  await new Promise(resolve => setTimeout(resolve, 25));
  await h.dispatch({ op: 'stop', target: 'tab-2' });
  await run;

  const frames = h.posted.filter(m => m.op === 'frame');
  // 2 initial right-only + 4 trailing silent + 1 resumed right-only = 7 frames
  assert.equal(frames.length, 7, `expected 2 right-only + 4 trailing silent + 1 resumed right-only = 7 frames, got ${frames.length}`);
});

test('Row 1347 offscreen encoder configures from AudioData rate/channels, reconfigures mid-stream, and rejects >2 channels cleanly', async () => {
  const stereo44k = { sampleRate: 44_100, planes: [new Float32Array([0.2, -0.2]), new Float32Array([0.2, -0.2])] };
  const mono48k = { sampleRate: 48_000, planes: [new Float32Array([0.25, -0.25])] };
  const surround = { sampleRate: 48_000, planes: [new Float32Array([0.1]), new Float32Array([0.1]), new Float32Array([0.1])] };
  const h = await runOffscreenCaptureHarness({ audioFrames: [stereo44k, mono48k, surround] });
  const run = h.dispatch({ op: 'start', target: 'tab-3', streamId: 'stream-3', sampleRate: 48_000, channels: 2, bitrate: 64_000 });
  await run;

  assert.deepEqual(
    h.configured.map(c => [c.sampleRate, c.numberOfChannels]),
    [[44_100, 2], [48_000, 1]],
    'encoder must configure from actual AudioData sampleRate/channels rather than hardcoded 48000/2',
  );
  assert.equal(h.getFlushes(), 1, 'mid-stream format change must flush pending frames before reconfiguring');
  const frames = h.posted.filter(m => m.op === 'frame');
  assert.equal(frames.length, 2);
  assert.deepEqual(frames.map(f => [f.sample_rate_hz, f.channels]), [[48_000, 2], [48_000, 1]]);
  const ended = h.posted.filter(m => m.op === 'ended');
  assert.deepEqual(ended.map(e => e.reason), ['opus_unsupported']);
  assert.equal(h.getClosedFrames(), 3, 'every AudioData frame must be closed even on unsupported channel count');
});

test('Row 1347 worker ensureAudioOffscreen deduplicates concurrent createDocument, recovers orphaned document, and cleans up postMessage errors', async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), 'chariox-audio-sw-'));
  try {
    const source = await readFile(path.join(await writeTabGroupsExtension(root), 'sw.js'), 'utf8');
    let onConnect = null;
    let hasDoc = false;
    let createCalls = 0;
    let closeCalls = 0;
    let failNextPost = false;
    const posted = [];
    const connectPort = () => {
      const msgListeners = [];
      const discListeners = [];
      const port = {
        name: 'chariox-audio',
        onMessage: { addListener: fn => msgListeners.push(fn) },
        onDisconnect: { addListener: fn => discListeners.push(fn) },
        postMessage(msg) {
          if (failNextPost) { failNextPost = false; throw new Error('port disconnected'); }
          posted.push(msg);
        },
        disconnect() { for (const fn of [...discListeners]) fn(); },
      };
      onConnect?.(port);
      return port;
    };
    const chrome = {
      runtime: {
        getPlatformInfo() {},
        onConnect: { addListener: fn => { onConnect = fn; } },
      },
      debugger: { getTargets: async () => [{ id: 'target-a', tabId: 11 }, { id: 'target-b', tabId: 12 }] },
      tabCapture: {
        getMediaStreamId: ({ targetTabId }, cb) => queueMicrotask(() => cb(`stream-${targetTabId}`)),
      },
      offscreen: {
        hasDocument: async () => hasDoc,
        createDocument: async () => {
          createCalls++;
          if (hasDoc) throw new Error('Only a single offscreen document may be created.');
          await new Promise(r => setTimeout(r, 15));
          if (hasDoc) throw new Error('Only a single offscreen document may be created.');
          hasDoc = true;
          queueMicrotask(() => connectPort());
        },
        closeDocument: async () => {
          closeCalls++;
          hasDoc = false;
        },
      },
      windows: { onBoundsChanged: { addListener() {} }, onRemoved: { addListener() {} } },
      tabs: { onCreated: { addListener() {} }, onAttached: { addListener() {} }, onActivated: { addListener() {} }, onRemoved: { addListener() {} }, onUpdated: { addListener() {} }, onZoomChange: { addListener() {} } },
    };
    const worker = {};
    new Function('chrome', 'setInterval', 'setTimeout', 'clearTimeout', 'globalThis', source)(chrome, () => {}, setTimeout, clearTimeout, worker);

    // 1. Two concurrent startAudioCapture calls must coalesce into one createDocument().
    await Promise.all([
      worker.charioxTabs.startAudioCapture('target-a'),
      worker.charioxTabs.startAudioCapture('target-b'),
    ]);
    assert.equal(createCalls, 1, 'concurrent startAudioCapture calls must create only one offscreen document');
    assert.deepEqual(posted.map(m => m.target).sort(), ['target-a', 'target-b']);

    await worker.charioxTabs.stopAllAudioCaptures();
    assert.equal(hasDoc, false, 'idle offscreen document closes cleanly');

    // 2. Orphaned offscreen document (hasDocument() === true with no live port) is replaced instead of timing out 5s.
    hasDoc = true;
    const prevCloses = closeCalls;
    await worker.charioxTabs.startAudioCapture('target-a');
    assert.equal(closeCalls, prevCloses + 1, 'orphaned offscreen document must be closed before recreating');
    assert.equal(createCalls, 2, 'fresh offscreen document created after closing orphan');

    await worker.charioxTabs.stopAudioCapture('target-a');
    assert.equal(hasDoc, false);

    // 3. Throwing port.postMessage cleans up audioCaptures and closes idle offscreen document.
    failNextPost = true;
    await assert.rejects(worker.charioxTabs.startAudioCapture('target-a'), /port disconnected/);
    await new Promise(r => setTimeout(r, 10));
    assert.equal(hasDoc, false, 'failed postMessage must remove target from audioCaptures and close idle offscreen doc');
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('Row 1449: ChromeTabGroups close() stops in-flight ensureSession/worker polling and clears session', async () => {
  let targetCalls = 0;
  let attachCalls = 0;
  let releaseAttach;
  const attachGate = new Promise(r => { releaseAttach = r; });
  const connection = {
    subscribe: () => () => {},
    async send(method) {
      if (method === 'Target.getTargets') {
        targetCalls++;
        return { targetInfos: [{ type: 'service_worker', targetId: 'sw-1', url: `chrome-extension://${TAB_GROUPS_EXTENSION_ID}/sw.js` }] };
      }
      if (method === 'Target.attachToTarget') {
        attachCalls++;
        await attachGate;
        return { sessionId: 'sess-1' };
      }
      if (method === 'Runtime.evaluate') return { result: { value: true } };
      return {};
    },
  };
  const groups = new ChromeTabGroups(connection, () => {});
  const pending = groups.ensureSession();
  await new Promise(r => setImmediate(r));
  assert.equal(attachCalls, 1);
  // Close while Target.attachToTarget is in flight.
  groups.close();
  releaseAttach();
  await assert.rejects(pending, /closed/);
  assert.equal(groups.session, null, 'closed ChromeTabGroups must not retain session');

  // Also verify evaluate() does not retry twice once closed.
  let getTargetsBefore = targetCalls;
  await assert.rejects(groups.active(), /closed/);
  assert.equal(targetCalls, getTargetsBefore, 'closed evaluate() does not poll Target.getTargets');

  // Also verify worker() polling exits immediately when close() runs during empty Target.getTargets loop.
  let emptyPolls = 0;
  const conn2 = {
    subscribe: () => () => {},
    async send(method) {
      if (method === 'Target.getTargets') { emptyPolls++; return { targetInfos: [] }; }
      return {};
    },
  };
  const groups2 = new ChromeTabGroups(conn2, () => {});
  const started = performance.now();
  const pending2 = groups2.worker(40);
  await new Promise(r => setTimeout(r, 20));
  groups2.close();
  const res = await pending2;
  const elapsed = performance.now() - started;
  assert.equal(res, null);
  assert.ok(emptyPolls < 10, `worker polling stopped on close() (polls=${emptyPolls})`);
  assert.ok(elapsed < 400, `worker polling exited promptly (${elapsed.toFixed(1)} ms)`);
});

test('Row 1449: overlapping ChromeTabGroups.sync() calls do not overwrite newer signature with stale completion', async () => {
  let releaseFirst;
  const firstGate = new Promise(r => { releaseFirst = r; });
  let evals = 0;
  const connection = {
    subscribe: () => () => {},
    async send(method, params) {
      if (method === 'Target.getTargets') {
        return { targetInfos: [{ type: 'service_worker', targetId: 'sw-1', url: `chrome-extension://${TAB_GROUPS_EXTENSION_ID}/sw.js` }] };
      }
      if (method === 'Target.attachToTarget') return { sessionId: 'sess-1' };
      if (method === 'Runtime.evaluate') {
        if (params?.expression?.includes('revision')) return { result: { value: true } };
        evals++;
        if (evals === 1) await firstGate;
        return { result: { value: true } };
      }
      return {};
    },
  };
  const groups = new ChromeTabGroups(connection, () => {});
  const a = [{ target_ids: ['t1'], label: 'A' }];
  const b = [{ target_ids: ['t1'], label: 'B' }];
  const pA = groups.sync(a);
  await new Promise(r => setTimeout(r, 10));
  assert.equal(await groups.sync(b), true);
  releaseFirst();
  await pA;
  // Because B was the latest sync applied, syncing A again must NOT be skipped as a cached signature hit!
  const before = evals;
  assert.equal(await groups.sync(a), true, 're-syncing A after B must not be skipped by stale A signature');
  assert.equal(evals, before + 1);
  groups.close();
});

test('Row 2016: load() passes slow-disk startup timeout to Extensions.loadUnpacked and ensureSession() waits before uninstalling on cold start', async () => {
  const loadOptions = [];
  let getTargetsCalls = 0;
  let uninstallCalls = 0;
  const connection = {
    subscribe: () => () => {},
    async send(method, params, _session, options) {
      if (method === 'Extensions.loadUnpacked') {
        loadOptions.push(options);
        return { id: TAB_GROUPS_EXTENSION_ID };
      }
      if (method === 'Extensions.uninstall') {
        uninstallCalls++;
        return {};
      }
      if (method === 'Target.getTargets') {
        getTargetsCalls++;
        // Worker appears on poll 15 (> 500 ms after load on a slow disk).
        const targetInfos = getTargetsCalls >= 15
          ? [{ type: 'service_worker', targetId: 'sw-slow', url: `chrome-extension://${TAB_GROUPS_EXTENSION_ID}/sw.js` }]
          : [];
        return { targetInfos };
      }
      if (method === 'Target.attachToTarget') return { sessionId: 'sess-slow' };
      if (method === 'Runtime.evaluate') {
        if (params?.expression === TAB_GROUPS_REVISION_CHECK) return { result: { value: true } };
        if (params?.expression?.startsWith('charioxTabs.viewport(')) return { result: { value: { target_id: 'target-1', width: 1280, height: 800 } } };
        return { result: { value: true } };
      }
      return {};
    },
  };
  const groups = new ChromeTabGroups(connection, () => {});
  await groups.load('/k/tab-groups-extension');
  assert.ok(loadOptions.length === 1 && Number.isSafeInteger(loadOptions[0]?.timeoutMs) && loadOptions[0].timeoutMs >= 10_000,
    `Extensions.loadUnpacked must carry a slow-disk timeout >= 10s (got ${JSON.stringify(loadOptions[0])})`);
  const vp = await groups.viewport('target-1');
  assert.deepEqual(vp, { target_id: 'target-1', width: 1280, height: 800 });
  assert.equal(uninstallCalls, 0, 'cold service worker appearing after 15 polls must attach without uninstalling and reloading');
  groups.close();
});
