// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MD-2/MD-4: focused adapter tests, not native-browser acceptance.
import test from "node:test";
import assert from "node:assert/strict";
import { mkdtemp, mkdir, readFile, writeFile, rm } from "node:fs/promises";
import os from "node:os";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { PortableEncoder } from "./kernel-browser-display.mjs";
import { CompositorSource } from "./kernel-browser-compositor.mjs";
import { PassThrough } from "node:stream";
import readline from "node:readline";
import { BrowserInputCapture } from './browser-controller-input.mjs';
import { BrowserCdpClient, BrowserControllerError } from "./browser-controller-cdp.mjs";
import { BrowserMemory } from "./browser-memory.mjs";
import { BrowserControllerStdioServer } from "./browser-controller.mjs";
import path from "node:path";
import { encodePng, decodePng, maskPng } from "./kernel-browser-pixels.mjs";
import { BACKGROUND_FREEZE_MS, KernelBrowserHost, PHONE_BACKGROUND_FREEZE_MS, PHONE_SHOWN_IDLE_MS, PHONE_UNWATCHED_MEDIA_PAUSE_MS, SHOWN_IDLE_MS, UNWATCHED_MEDIA_PAUSE_MS, navigationUrl, scheduleHostRequest } from "./kernel-browser-host.mjs";
import { browserUserMessages } from './kernel-browser-error-label.mjs';
import { candidates as macCandidates, launchEnvironment as macEnvironment } from "./kernel-browser-macos.mjs";
import { launchEnvironment as linuxEnvironment } from "./kernel-browser-linux.mjs";
import { launchArguments, HostChromium, chromiumTemporaryEnvironment } from "./kernel-browser-process.mjs";
import { PointerOutsideViewport } from "./kernel-browser-refusal.mjs";
import { BrowserDialogDefaults } from "./browser-controller-dialogs.mjs";
import { assertNotCancelled } from "./browser-controller-actions.mjs";
// These fixtures exercise the host with the mirror and display kill-switched; tests that need them on set "1" themselves.
process.env.CHARIOX_KERNEL_BROWSER_MIRROR ??= '0'; process.env.CHARIOX_KERNEL_BROWSER_DISPLAY ??= '0';

test('MP-08 / MP-11: Chromium temporary sockets use the held private directory through a bounded path', () => {
  const environment = { TMPDIR: '/private/' + 'long/'.repeat(60), XAUTHORITY: '/private/authority' };
  const bounded = chromiumTemporaryEnvironment(environment, 5, 12345);
  assert.equal(bounded.TMPDIR, '/proc/12345/fd/5');
  assert.equal(bounded.XAUTHORITY, environment.XAUTHORITY);
  assert(!bounded.TMPDIR.includes(environment.TMPDIR));
  for (const pid of [0, 1, -1, NaN]) assert.throws(() => chromiumTemporaryEnvironment(environment, 5, pid));
});

function fixture(root, { realCdp = false, personIdleMs, backgroundIdleMs, shownIdleMs, unwatchedMediaPauseMs, backgroundFreezeMs, phoneShownIdleMs, phoneUnwatchedMediaPauseMs, phoneBackgroundFreezeMs, silentMediaMs } = {}) {
  fixture.popups = [];
  const pages = new Map();
  let next = 0;
  const handlers = new Set();
  const sent = [];
  const connection = {
    isOpen: () => true,
    close: async () => {},
    subscribe: handler => { handlers.add(handler); return () => handlers.delete(handler); },
    send: async (method, params, session) => {
      if (connection.beforeSend) await connection.beforeSend(method, params, session);
      sent.push({ method, params, session });
      if (method === "Target.getTargets") return { targetInfos: [...pages].map(([targetId, tab]) => ({ targetId, type: "page", ...tab })) };
      if (method === 'Target.getTargetInfo') return {targetInfo:pages.get(params.targetId)};
      if (method === "Target.createTarget") { const id = `target-${++next}`; pages.set(id, { url: params.url }); return { targetId: id }; }
      if (method === "Target.attachToTarget") return { sessionId: `session-${params.targetId}` };
      if (method === "Target.closeTarget") {
        pages.delete(params.targetId);
        if (pages.size === 0 && chromium.child) chromium.child.exitCode = 0;
        return {};
      }
      if (method === 'DOM.getDocument') return {root:{nodeId:1}};
      if (method === 'DOM.querySelectorAll') return {nodeIds:[]};
      if (method === "Page.captureScreenshot") return { data: encodePng(1280*(connection.density??1),800*(connection.density??1),Buffer.alloc(1280*800*4*(connection.density??1)**2,255)) };
      const target = session?.replace("session-", "");
      if (method === "Page.navigate" && pages.has(target)) { pages.set(target, { ...pages.get(target), url: params.url }); return { frameId: "frame" }; }
      if (method === "Page.getFrameTree") return { frameTree: { frame: { id: "frame", url: "about:blank", loaderId: pages.get(target)?.document_id ?? `doc-${target}` } } };
      if (method === "Page.createIsolatedWorld") return { executionContextId: 42 };
      if (method === "Runtime.evaluate" && params.expression.includes("'popup")) { const id = `target-${++next}`; pages.set(id, { url: "about:blank" }); fixture.popups.push(id); return { result: { value: true } }; }
      if (method === "Runtime.evaluate" && params.expression.includes("visibilityState")) return { result: { value: {visible:true,dpr:chromium.scale??1,width:1280,height:800} } };
      if (method === "Page.getLayoutMetrics") return { cssVisualViewport: { scale: 1, zoom: 1, pageX: 0, pageY: 0 } };
      if (method === "DOM.performSearch") return { searchId: "search", resultCount: fixture.protectedField && params.query.includes("password") ? 1 : 0 };
      if (method === "DOM.getSearchResults") return { nodeIds: [2] };
      if (method === "DOM.describeNode") return { node: { localName: "input", backendNodeId: 7 } };
      if (method === "Runtime.evaluate") return { result: { value: fixture.secretFocused ?? false } };
      return {};
    },
  };
  const chromium = { child: null, start: async () => { chromium.child = { exitCode: null, signalCode: null }; connection.exitInfo = null; return "http://127.0.0.1:1"; }, stop: async () => { chromium.child = null; } };
  const webBotAuth={byTab:new Map()};
  const browserFactory = () => ({ connection, webBotAuth, configureWebBotAuth:async(tabId,signer)=>{if(signer===null||signer?.disabled===true)webBotAuth.byTab.delete(tabId);else webBotAuth.byTab.set(tabId,signer);return{configured:true,kid:'fixture-kid'};}, attachWebBotAuth:async(_tabId,_targetId,session)=>{await connection.send('Fetch.enable',{patterns:[{urlPattern:'*',requestStage:'Request'}]},session);},clearWebBotAuth:async(tabId)=>webBotAuth.byTab.delete(tabId), ensureConnection: async () => connection,ensureTargetSession:async (_connection,target)=>`session-${target}`, close: async () => {},
    reconcile: async viewport => { connection.density=viewport.device_scale_factor; return { tabs: [...pages].map(([target_id, tab]) => ({ target_id, document_id: `doc-${target_id}`, title: "fixture", ...tab })) }; },
    manageTab: async ({ target_id }) => pages.delete(target_id),
    navigate: async ({ target_id, url }) => { pages.set(target_id, { url }); },
    snapshot: async () => ({ text: "fixture", accessibility_nodes: [], dom_nodes: [] }),
    resolvePageTarget: async target => ({ connection, sessionId: `session-${target}` }),
    clearViewport: async target => connection.send('Emulation.clearDeviceMetricsOverride', {}, `session-${target}`),
    inputCapture: { hold: async()=>async()=>{}, run: async (_connection, _session, operation) => operation() },
  });
  return { host: new KernelBrowserHost(root, { chromium, ...(personIdleMs ? { personIdleMs } : {}), ...(backgroundIdleMs ? { backgroundIdleMs } : {}), ...(shownIdleMs ? { shownIdleMs } : {}), ...(unwatchedMediaPauseMs ? { unwatchedMediaPauseMs } : {}), ...(backgroundFreezeMs ? { backgroundFreezeMs } : {}), ...(phoneShownIdleMs ? { phoneShownIdleMs } : {}), ...(phoneUnwatchedMediaPauseMs ? { phoneUnwatchedMediaPauseMs } : {}), ...(phoneBackgroundFreezeMs ? { phoneBackgroundFreezeMs } : {}), ...(silentMediaMs ? { silentMediaMs } : {}), browserFactory: realCdp
    ? () => new BrowserCdpClient({ connectionFactory: async () => connection }) : browserFactory }), chromium, handlers, sent, pages, connection };
}

async function using(callback, options) {
  const root = await mkdtemp(path.join(os.tmpdir(), "chariox-md2-test-"));
  const context = fixture(root, options);
  try { await callback(context, root); } finally { fixture.secretFocused = false; fixture.protectedField = false; await context.host.stop(); await rm(root, { recursive: true, force: true }); }
}

test("MP-08/MP-09/MP-10/MP-11 configures Web Bot Auth before a Tab's first navigation", () => using(async ({ host, sent }) => {
  const signer = { private_key: "private-seed-must-not-return", signature_agent: "https://agents.example.test", not_before: 1, expires_at: 2 };
  const reply = await host.handle({ id: 701, method: "host.browser", params: {
    op: "open", tab_id: "wba-tab", url: "https://example.test/", _web_bot_auth: signer,
  } });
  assert.equal(reply.ok, true);
  assert.equal(reply.result.tabs[0].tab_id, "wba-tab");
  assert.equal(JSON.stringify(reply).includes("private-seed-must-not-return"), false);
  const create = sent.findIndex(({ method, params }) => method === "Target.createTarget" && params.url === "about:blank");
  const enable = sent.findIndex(({ method }) => method === "Fetch.enable");
  const navigate = sent.findIndex(({ method, params }) => method === "Page.navigate" && params.url === "https://example.test/");
  assert.ok(create >= 0 && enable > create && navigate > enable);
}));

test("MP-08/MP-09/MP-10/MP-11 restores opted-in tabs only after the signer is attached", () => using(async ({ host, sent }, root) => {
  const tabId = "host-tab-wba-restore";
  await writeFile(path.join(root, "tabs.json"), JSON.stringify({
    generation: 4,
    tabs: [{ tab_id: tabId, url: "https://example.test/restored", web_bot_auth: true, web_bot_auth_project_id: "project-a" }],
  }));
  await host.start();
  assert.equal(sent.some(({ method, params }) => method === "Page.navigate" && params.url === "https://example.test/restored"), false,
    "opted-in restore URL stays pending until a signer is available");
  assert.equal(host.tabState().tabs.find(tab => tab.tab_id === tabId)?.title,
    "Web Bot Auth restore requires an agent to resume this tab");

  const configure = host.browser.configureWebBotAuth;
  host.browser.configureWebBotAuth = async (id, signer, targetId) => {
    const result = await configure(id, signer, targetId);
    if (signer && targetId) await host.browser.attachWebBotAuth(id, targetId, `session-${targetId}`);
    return result;
  };
  const now = Math.floor(Date.now() / 1000);
  const signer = { private_key: "A".repeat(43), signature_agent: "https://agents.example.test",
    not_before: now - 10, expires_at: now + 10, project_id: "project-a", policy_revision: 1 };
  const response = await host.handle({ id: 702, method: "host.browser", params: {
    op: "state", tab_id: tabId, generation: host.generation, _web_bot_auth: signer,
  } });
  assert.equal(response.ok, true, JSON.stringify(response));
  const fetchEnable = sent.findIndex(({ method }) => method === "Fetch.enable");
  const restoreNavigation = sent.findIndex(({ method, params }) => method === "Page.navigate" && params.url === "https://example.test/restored");
  assert.ok(fetchEnable >= 0 && restoreNavigation > fetchEnable, JSON.stringify(sent.map(({ method, params }) => [method, params])));
}));

test("MP-08/MP-09/MP-10/MP-11 project WBA policy acknowledges without signer data", () => using(async ({ host }) => {
  await host.request({ op: "open", url: "https://example.test/" });
  let applied;
  host.browser.webBotAuth.applyProjectPolicy = (projects, reset, revision) => { applied = { projects, reset, revision }; };
  const response = await host.handle({ id: "wba-policy", method: "host.web_bot_auth_policy", params: {
    projects: ["enabled-project"], reset: false, revision: 4,
  } });
  assert.deepEqual(applied, { projects: ["enabled-project"], reset: false, revision: 4 });
  assert.equal(response.ok, true);
  assert.deepEqual(response.result, { updated: true });
  assert.equal(JSON.stringify(response).includes("private_key"), false);
}));

test("MP-08/MP-09/MP-10/MP-11 a disabled signer marker reaches CDP and clears project bookkeeping", () => using(async ({ host }) => {
  const opened = await host.request({ op: "open", url: "https://example.test/" });
  const tabId = opened.tabs[0].tab_id;
  host.webBotAuthProjects.set(tabId, "project-a");
  host.browser.webBotAuth.byTab.set(tabId, { projectId: "project-a" });
  let received;
  const configure = host.browser.configureWebBotAuth;
  host.browser.configureWebBotAuth = async (id, marker, targetId) => {
    received = marker;
    return configure(id, marker, targetId);
  };
  const marker = { disabled: true, policy_revision: 9 };
  const response = await host.handle({ id: 703, method: "host.browser", params: {
    op: "state", tab_id: tabId, generation: host.generation, _web_bot_auth: marker,
  } });
  assert.equal(response.ok, true, JSON.stringify(response));
  assert.equal(received, marker, "the revision marker is forwarded intact to CDP");
  assert.equal(host.webBotAuthProjects.has(tabId), false);
  assert.equal(host.browser.webBotAuth.byTab.has(tabId), false);
}));

test("MP-08/MP-09/MP-10/MP-11 a dialog without Chrome chrome is shared and answerable while its renderer is blocked", () => using(async ({ host }) => {
  const opened = await host.request({ op: "open", url: "https://example.com" });
  const tab = host.tabs.get(opened.tabs[0].tab_id);
  host.browser.dialogDefaults = new BrowserDialogDefaults();
  host.browser.dialogDefaults.observe({ method: "Page.javascriptDialogOpening", params: {
    type: "alert", message: "Hello from the page", url: "https://example.com/path" } }, tab.target_id, tab.document_id);
  host.browser.reconcile = async () => { throw Error("blocked renderer must not be queried"); };
  const state = await host.handle({ id: 1, method: "host.browser", params: { op: "state", state_wait: true } });
  assert.equal(state.ok, true);
  assert.equal(state.result.chrome_window, null);
  assert.equal(state.result.dialogs.length, 1);
  const dialog = state.result.dialogs[0];
  assert.equal(dialog.message, "Hello from the page");
  assert.equal(dialog.origin, "https://example.com");
  assert.equal(dialog.tab_id, tab.tab_id);
  assert.equal(typeof state.result._state_signal, "number");
  const answer = { op: "dialog", ...dialog, action: "accept" };
  host.browser.handleDialog = async request => {
    assert.equal(request.target_id, tab.target_id);
    assert.equal(request.action, "accept");
    host.browser.dialogDefaults.delete(tab.target_id);
  };
  const answered = await host.handle({ id: 2, method: "host.browser", params: answer });
  assert.equal(answered.ok, true);
  assert.deepEqual(answered.result.dialogs, []);
  const stale = await host.handle({ id: 3, method: "host.browser", params: answer });
  assert.equal(stale.ok, false);
  assert.equal(stale.error.code, "browser_dialog_invalid");
  assert.deepEqual(scheduleHostRequest({ method: "host.browser", params: answer }), { kind: "bridge" });
}));

test("MP-08/MP-09/MP-10/MP-11 a dialog opening during a state read releases that read", () => using(async ({ host }) => {
  const opened = await host.request({ op: "open", url: "https://example.com" });
  const tab = host.tabs.get(opened.tabs[0].tab_id);
  host.browser.dialogDefaults = new BrowserDialogDefaults();
  host.browser.reconcile = async () => {
    host.browser.dialogDefaults.observe({ method: "Page.javascriptDialogOpening", params: {
      type: "confirm", message: "Continue?", url: "https://example.com" } }, tab.target_id, "new-document");
    host.stateSignal.notify();
    return new Promise(() => {});
  };
  const state = await host.request({ op: "state", state_wait: true });
  assert.equal(state.dialogs[0].document_id, "new-document");
  assert.equal(state.tabs[0].document_id, "new-document");
  assert.equal(host.stateSignal.waiters.size, 0);
}));

test('MP-08/MP-10/MP-11 agent wheel awaits Chromium even with an attached display',()=>using(async({host,connection})=>{
 const opened=await host.request({op:'open',url:'about:blank'}),tab=opened.tabs[0];
 host.displays.set('viewer',{tab_id:tab.tab_id,observed_by:'adapter',expires:Date.now()+60000,close:async()=>{}});
 const source={attested:true,wheel:()=>assert.fail('MP-11: agent input cannot use native wheel'),close:async()=>{}};
 host.compositors.set(tab.tab_id,{source,ready:Promise.resolve(source)});
 let release,dispatched;const ack=new Promise(r=>release=r),started=new Promise(r=>dispatched=r);
 const send=connection.send;
 connection.send=async(method,params,session)=>{if(method==='Input.dispatchMouseEvent'){dispatched();await ack;return {}}return send(method,params,session)};
 let settled=false;
 const operation=host.request({op:'input',_agent_input:true,tab_id:tab.tab_id,generation:opened.generation,document_id:tab.document_id,input:{kind:'scroll',x:10,y:20,delta_x:0,delta_y:120}}).then(()=>settled=true);
 try{await started;await new Promise(r=>setImmediate(r));assert.equal(settled,false,'agent snapshot ordering requires the wheel ack');}finally{release();await operation}
}));

test('MP-08/MP-10/MP-11 refused viewer wheel falls back without stopping Chromium',()=>using(async({host,chromium,sent})=>{
 const opened=await host.request({op:'open',url:'about:blank'}),tab=opened.tabs[0];
 const source={attested:true,valid:()=>true,wheel:()=>false,close:async()=>{}};
 host.compositors.set(tab.tab_id,{source,ready:Promise.resolve(source)});
 host.displays.set('viewer',{tab_id:tab.tab_id,observed_by:'adapter',expires:Date.now()+60000,close:async()=>{}});
 const result=await host.handle({id:1,method:'host.browser',params:{op:'input',_display_input:true,tab_id:tab.tab_id,generation:opened.generation,document_id:tab.document_id,input:{kind:'scroll',x:10,y:20,delta_x:0,delta_y:120}}});
 assert.equal(result.ok,true);assert.ok(chromium.child);assert.equal(host.generation,opened.generation);
 assert.equal(sent.filter(x=>x.method==='Input.dispatchMouseEvent').length,1);
}));

test('MP-08/MP-10/MP-11 an unchanged admitted native credit performs no CDP observation',()=>using(async({host,sent})=>{
 const old=process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;process.env.CHARIOX_KERNEL_BROWSER_DISPLAY='1';
 try{
  const {DisplayStream}=await import('./kernel-browser-display.mjs');
  const opened=await host.request({op:'open',url:'about:blank'}),tab=opened.tabs[0];
  const sample={serial:1,document_id:tab.document_id,tab_id:tab.tab_id,raw:{},motion:true};
  const source={attested:true,closed:false,policy:host.protection,changedAt:performance.now(),valid:()=>true,allowed:()=>true,sample:()=>sample,close:async()=>{}};
  let parked=0;const stream=new DisplayStream({subscription_id:'empty',tab_id:tab.tab_id,observed_by:'adapter',codec:'avc1.420033',device_scale_factor:1,bitrate:8000000},{encoder:{close:async()=>{}}});
  Object.assign(stream,{document_id:tab.document_id,previous:{signature:'base'},compositorSerial:1,creditEpoch:0,refinerDocument:tab.document_id,
   refiner:{quietMs:300,request:()=>null,invalidate(){},close:async()=>{}},producer:{source,frames:[],waitReady:async()=>{parked++;},take:()=>null,feedback(){},invalidate(){},close:async()=>{}}});
  host.compositors.set(tab.tab_id,{document:tab.document_id,source,ready:Promise.resolve(source)});host.displays.set(stream.subscription_id,stream);
  const before=sent.length;
  const result=await host.request({op:'screenshot',display_subscription_id:'empty',generation:opened.generation,after_sequence:0});
  assert.equal(parked,1,'unchanged native credit parks on source readiness');assert.equal(result.frame_sent,false);assert.equal(sent.length,before,'empty native credits cannot repeat CDP observation');
 }finally{if(old===undefined)delete process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;else process.env.CHARIOX_KERNEL_BROWSER_DISPLAY=old}
}));

// MP-08/MP-10: protocol 491 push credits wait on readiness and return a
// frame, or nothing after a bounded budget; reset retires the stream base.
test('MP-08/MP-10 push credit waits on encoder readiness and retires the base on reset',()=>using(async({host,sent})=>{
 const old=process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;process.env.CHARIOX_KERNEL_BROWSER_DISPLAY='1';
 try{
  const {DisplayStream}=await import('./kernel-browser-display.mjs');
  const opened=await host.request({op:'open',url:'about:blank'}),tab=opened.tabs[0];
  const sample={serial:1,document_id:tab.document_id,tab_id:tab.tab_id,raw:{},motion:true};
  const source={attested:true,closed:false,policy:host.protection,changedAt:-Infinity,valid:()=>true,allowed:()=>true,sample:()=>sample,close:async()=>{}};
  let waits=[],invalidated=0;const stream=new DisplayStream({subscription_id:'push',tab_id:tab.tab_id,observed_by:'adapter',codec:'avc1.420033',device_scale_factor:1,bitrate:8000000},{encoder:{close:async()=>{}}});
  const base=()=>Object.assign(stream,{document_id:tab.document_id,previous:{signature:'base'},exact:true,compositorSerial:1,compositorRegionRevision:undefined,creditEpoch:0,refinerDocument:tab.document_id,
   refiner:{quietNativeMs:50,request:()=>null,invalidate(){},close:async()=>{}},producer:{source,frames:[],waitReady:async ms=>{waits.push(ms);await new Promise(r=>setTimeout(r,Math.min(ms,5)))},take:()=>null,feedback(){},invalidate(){},retireUnsent(){},close:async()=>{}}});
  base();const invalidate=stream.invalidate.bind(stream);stream.invalidate=()=>{invalidated++;invalidate();base();};
  host.compositors.set(tab.tab_id,{document:tab.document_id,source,ready:Promise.resolve(source)});host.displays.set(stream.subscription_id,stream);
  const before=sent.length,started=performance.now();
  const credit={op:'screenshot',display_subscription_id:'push',generation:opened.generation,after_sequence:0,push:{reset:false,congested:false}};
  // Exercise an active stream. A settled stream with no recent push uses the idle budget.
  stream.pushedAt=started;
  const result=await host.request(credit);
  assert.equal(result.frame_sent,false);assert.ok(performance.now()-started>=90,'an empty push credit waits for its budget');
  assert.ok(waits.length>=1&&waits.every(ms=>ms>0&&ms<=100),'waits are bounded by the credit budget');
  assert.equal(sent.length,before,'unchanged push credits perform no CDP observation');assert.equal(invalidated,0);
  await host.request({...credit,push:{reset:true,congested:false}});assert.equal(invalidated,1,'reset retires the reference chain once');
 }finally{if(old===undefined)delete process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;else process.env.CHARIOX_KERNEL_BROWSER_DISPLAY=old}
}));

test("MP-11: retained input succeeds and leaves Chromium live", () => using(async ({ host, sent }) => {
  const opened = await host.request({ op:'open', url:'https://example.com' });
  const tab = opened.tabs[0];
  const reply = await host.handle({ id:'denied', method:'host.browser', params: {
    op:'input', tab_id:tab.tab_id, generation:opened.generation, document_id:tab.document_id,
    input:{kind:'click',x:1,y:2}, _retained_agent:true,
  } });
  assert.equal(reply.ok, true);
  assert.equal(sent.filter(({method}) => method.startsWith('Input.')).length, 2);
  assert.equal((await host.request({op:'state'})).generation, opened.generation);
}));

test("MD-3: the legacy user-side frame stream (subscribe, poll) no longer exists", () => using(async ({ host, sent }) => {
  const opened = await host.request({ op: "open", url: "https://example.com" });
  const command = { tab_id: opened.tab_id, generation: opened.generation };
  await assert.rejects(host.request({ op: "subscribe", ...command }));
  await assert.rejects(host.request({ op: "poll", subscription_id: "host-stream-any", generation: opened.generation }));
  assert.equal(sent.filter(call => call.method === "Page.startScreencast").length, 0, "a legacy subscribe must not start a CDP screencast");
  assert.equal(host.streams, undefined);
}));

test("MD-2: native launch keeps sandbox and a private inherited CDP pipe", () => {
  const args = launchArguments("/tmp/private-profile", true);
  assert(args.includes("--remote-debugging-pipe"));
  assert(!args.some(arg => /remote-debugging-(port|address)/.test(arg)));
  assert(args.includes("--user-data-dir=/tmp/private-profile"));
  assert(!args.some(arg => /no-sandbox|disable-setuid-sandbox/.test(arg)));
});
test('MP-08 / MP-11: owned Chromium never forces its renderer accessibility tree', () => {
  for (const [headless, display] of [[false, false], [false, true], [true, false]])
    assert(!launchArguments('/tmp/private-profile', headless, display).some(arg => arg.startsWith('--force-renderer-accessibility')));
});
test("MD-2: URL boundary rejects local files, script URLs and credentials", () => {
  for (const url of ["file:///tmp/a", "javascript:alert(1)", "chrome://settings", "https://alice:secret@example.com"]) assert.throws(() => navigationUrl(url));
  assert.equal(navigationUrl("https://example.com"), "https://example.com/");
  assert.equal(navigationUrl("about:blank"), "about:blank");
});
test("MD-4: stable tabs survive browser crash and kernel/controller recreation", () => using(async ({ host, chromium }, root) => {
  const opened = await host.request({ op: "open", url: "http://127.0.0.1/fixture" });
  const { tab_id, generation } = opened;
  assert.equal(opened.tabs.length, 1);
  await host.request({ op: "navigate", tab_id, generation, url: "http://127.0.0.1/second" });
  chromium.child.exitCode = 1;
  const recovered = await host.request({ op: "start" });
  assert.equal(recovered.generation, generation + 1);
  assert.equal(recovered.tabs[0].tab_id, tab_id);
  assert.equal(recovered.tabs[0].url, "http://127.0.0.1/second");
  await assert.rejects(host.request({ op: "screenshot", tab_id, generation }), error => ["user_domain_stale_epoch","user_domain_stale_reference"].includes(error.code));
  await host.stop();
  const restarted = fixture(root);
  try {
    const state = await restarted.host.request({ op: "start" });
    assert.equal(state.tabs[0].tab_id, tab_id);
    assert.equal(state.generation, generation + 2);
    await restarted.host.request({ op: "close", tab_id, generation: state.generation });
    assert.equal((await restarted.host.request({ op: "state" })).tabs.length, 0);
  } finally { await restarted.host.stop(); }
}));
test("MD-4: reconciliation retries a navigation race without recreating a tab", () => using(async ({ host, sent }) => {
  await host.request({ op: "open", url: "about:blank" });
  const reconcile = host.browser.reconcile;
  const creations = sent.filter(call => call.method === "Target.createTarget").length;
  let reads = 0;
  host.browser.reconcile = async (...args) => {
    if (++reads < 3) throw Object.assign(new Error("changed document"), { code: "stale_document_reference" });
    return reconcile(...args);
  };
  assert.equal((await host.request({ op: "state" })).tabs.length, 1);
  assert.equal(reads, 3);
  assert.equal(sent.filter(call => call.method === "Target.createTarget").length, creations);
  host.browser.reconcile = async () => { throw Object.assign(new Error("unavailable"), { code: "different_error" }); };
  await assert.rejects(host.request({ op: "state" }), /unavailable/);
}));
test("MD-2: text input reaches any focused field, secret or not (A-L23)", () => using(async ({ host, sent }) => {
  const opened = await host.request({ op: "open", url: "about:blank" });
  const binding = { tab_id: opened.tab_id, generation: opened.generation };
  fixture.secretFocused = true;
  await host.request({ op: "input", ...binding, input: { kind: "text", text: "fixture" } });
  assert(sent.some(call => call.method === "Input.insertText"));
  fixture.secretFocused = false;
  await assert.rejects(host.request({ op: "input", ...binding, input: { kind: "click", x: 1280, y: 0 } }), /viewport/);
  // Protocol 530: unresolved right button belongs to Chrome's band only; Row 661: middle-click reaches the page.
  await assert.rejects(host.request({ op: "input", ...binding, input: { kind: "click", x: 1, y: 1, button: "right" } }), /unsupported input/);
  await host.request({ op: "input", ...binding, input: { kind: "click", x: 1, y: 1, button: "middle" } });
  assert(sent.some(call => call.method === "Input.dispatchMouseEvent" && call.params.type === "mousePressed" && call.params.button === "middle" && call.params.buttons === 4));
  await host.request({ op: "input", ...binding, input: { kind: "drag", x: 1, y: 1, to_x: 5, to_y: 5 } });
  await assert.rejects(host.request({ op: "input", ...binding, input: { kind: "drag", x: 1, y: 1, to_x: 1280, to_y: 5 } }), /viewport/);
}));

test("MP-08 / MP-10 / MP-11: native navigation adopts the keepalive tab and reserves a background replacement", () => using(async ({ host, chromium, sent, pages }) => {
  const initial = await host.request({ op: "start" });
  const navigatedTarget = host.keepaliveTarget;
  const creations = sent.filter(call => call.method === "Target.createTarget").length;
  pages.set(navigatedTarget, { url: "https://www.libreoffice.org/", document_id: "native-navigation" });
  const state = await host.request({ op: "state" });
  assert.equal(state.tabs.length, 1);
  assert.equal(state.tabs[0].url, "https://www.libreoffice.org/");
  assert.notEqual(host.keepaliveTarget, navigatedTarget);
  const replacement = sent.filter(call => call.method === "Target.createTarget").slice(creations);
  assert.deepEqual(replacement.map(call => call.params), [{ url: "about:blank", background: true }]);
  assert.equal((await host.request({ op: "state" })).tabs[0].tab_id, state.tabs[0].tab_id);
  assert.equal(sent.filter(call => call.method === "Target.createTarget").length, creations + 1);
  await host.request({ op: "close", tab_id: state.tabs[0].tab_id, generation: state.generation });
  assert.equal((await host.request({ op: "state" })).tabs.length, 0);
  assert.equal(state.generation, initial.generation);
  assert.equal(chromium.child.exitCode, null);
  assert(pages.has(host.keepaliveTarget));
  assert(!pages.has(navigatedTarget));

}));

// MP-08/MP-10 (vidlat r23): a person's wheel cannot change the Tab list, so it does not pay a full reconcile per event;
// a click, an agent's scroll and every state read still do.
test('MP-08 a displayed wheel replies from the last observation, other input reconciles', () => using(async ({host}) => {
 const opened=await host.request({op:'open',url:'about:blank'}),tab=opened.tabs[0];
 const reconcile=host.browser.reconcile;let reconciles=0;
 host.browser.reconcile=async(...args)=>{reconciles++;return reconcile(...args)};
 const scroll=extra=>({op:'input',tab_id:tab.tab_id,generation:opened.generation,document_id:tab.document_id,...extra,input:{kind:'scroll',x:2,y:2,delta_x:0,delta_y:120}});
 const wheel=await host.request(scroll({_display_input:true}));
 assert.equal(reconciles,0,'a displayed wheel must not reconcile');
 assert.equal(wheel.tabs[0].tab_id,tab.tab_id);
 await host.request(scroll({_agent_input:true}));
 assert.equal(reconciles,1,'an agent scroll still reconciles');
 await host.request({...scroll({}),input:{kind:'click',x:2,y:2}});
 assert.equal(reconciles,2,'a click still reconciles');
}));

test('MD-DISPLAY-02 bound input checks its document before dispatch without a full preflight reconciliation', () => using(async ({host, sent, pages}) => {
 const opened=await host.request({op:'open',url:'about:blank'}),tab=opened.tabs[0];
 const reconcile=host.browser.reconcile;let reconciles=0;
 host.browser.reconcile=async(...args)=>{reconciles++;return reconcile(...args)};
 host.browser.connection.beforeSend=async method=>{
  if(method==='Input.dispatchMouseEvent')assert.equal(reconciles,0,'bound physical input must not await unrelated tab reconciliation');
 };
 const command={op:'input',tab_id:tab.tab_id,generation:opened.generation,document_id:tab.document_id,input:{kind:'click',x:2,y:2}};
 await host.request(command);assert.equal(reconciles,1,'post-input reconciliation still discovers popups/navigation');
 const before=sent.filter(x=>x.method==='Input.dispatchMouseEvent').length;
 pages.get(host.tabs.get(tab.tab_id).target_id).document_id='replacement';
 await assert.rejects(host.request(command),{code:'user_domain_stale_reference'});
 assert.equal(sent.filter(x=>x.method==='Input.dispatchMouseEvent').length,before);
}));

test('MP-08/MP-10 physical input preserves video references while retiring exact work by epoch',()=>using(async({host})=>{
 const opened=await host.request({op:'open',url:'about:blank'}),tab=opened.tabs[0];
 let retired=0,wakes=0;
 host.compositors.set(tab.tab_id,{document:tab.document_id,ready:Promise.resolve(),source:{wake:()=>wakes++,close:async()=>{}}});
 host.displays.set('test-display',{tab_id:tab.tab_id,expires:Infinity,producer:{retireUnsent:()=>retired++},close:async()=>{}});
 for(const input of [{kind:'click',x:2,y:2},{kind:'text',text:'a'},{kind:'key',key:'Tab'}])
  await host.request({op:'input',tab_id:tab.tab_id,generation:opened.generation,document_id:tab.document_id,input});
 assert.equal(host.inputEpochs.get(tab.tab_id),3,'every dispatched input must retire stale exact work');
 assert.equal(retired,0,'input cannot force row IDRs for already queued normal video');
 assert.equal(wakes,6,'wake owned source before and after every physical input');
}));

test("MD-2: closing the last user tab keeps a hidden browser target alive", () => using(async ({ host, chromium, sent }) => {
  const opened = await host.request({ op: "open", url: "about:blank" });
  await host.request({ op: "close", tab_id: opened.tab_id, generation: opened.generation });
  const state = await host.request({ op: "state" });
  assert.equal(state.tabs.length, 0);
  assert.equal(state.generation, opened.generation);
  assert.equal(chromium.child.exitCode, null);
  assert(!sent.some(call => call.method === "Target.closeTarget" && call.params.targetId === host.keepaliveTarget));
}));
test("MD-2: failed child spawn has no PID to kill or await", async () => {
  const chromium = new HostChromium("/unused");
  chromium.child = { pid: undefined, kill: () => assert.fail("no child process exists") };
  await chromium.stop();
  assert.equal(chromium.child, null);
});

test("MD-5: unavailable observation policy fences captures and leaves shutdown available", () => using(async ({ host }) => {
  const opened = await host.request({ op: "open", url: "about:blank" });
  await host.protect({ unknown: true, values: [], targets: [] });
  await assert.rejects(host.request({ op: "screenshot", tab_id: opened.tab_id, generation: opened.generation }), /registry/);
  assert.equal((await host.request({ op: "stop" })).state, "stopped");
}));

test('MP-11 a refused compositor attestation is cached per document with backoff',()=>using(async({host,connection,pages})=>{
 const opened=await host.request({op:'open',url:'about:blank'}),tab=host.tabs.get(opened.tab_id);
 let attempts=0;host.browser.inputCapture.hold=async()=>{attempts++;return async()=>{}};
 const send=connection.send;
 connection.send=async(method,params,session)=>{
  // Force compositor start refusal to verify per-document refusal caching and exponential backoff.
  if(method==='Page.startScreencast')throw Error('MD-DISPLAY: screencast refused');
  return send(method,params,session);
 };
 const stream={subscription_id:'host-display-a',codec:'avc1.420033',device_scale_factor:1};host.displays.set(stream.subscription_id,stream);
 for(let n=0;n<4;n++)assert.equal(await host.compositorFor(tab,stream),null);
 assert.equal(attempts,1,'credits cannot rebuild a refused source');
 host.compositors.get(tab.tab_id).retryAt=-Infinity;
 assert.equal(await host.compositorFor(tab,stream),null);assert.equal(attempts,2,'backoff expiry retries');
 assert(host.compositors.get(tab.tab_id).retryAt>performance.now()+1500,'consecutive refusals back off further');
 pages.get(tab.target_id).document_id='next';tab.document_id='next';
 assert.equal(await host.compositorFor(tab,stream),null);assert.equal(attempts,3,'a new document retries at once');
 host.displays.delete(stream.subscription_id);
}));
test('row 1218: unprotected animated page starts whole-page CompositorSource without PNG attestation and fences immediately on Vault protection',()=>using(async({host,connection,handlers})=>{
 const opened=await host.request({op:'open',url:'about:blank'}),tab=host.tabs.get(opened.tab_id);
 let screenshots=0;
 const send=connection.send;
 connection.send=async(method,params,session)=>{
  if(method==='Page.captureScreenshot'){screenshots++;throw Error('unprotected whole-page compositor must not call captureScreenshot');}
  return send(method,params,session);
 };
 const stream={subscription_id:'host-display-raw',whole_page:true,codec:'avc1.420033',device_scale_factor:1,invalidate(){}};host.displays.set(stream.subscription_id,stream);
 try{
  const source=await host.compositorFor(tab,stream);
  assert(source&&source.unprotectedRaw===true&&source.attested===true,'unprotected whole-page compositor starts immediately');
  assert.equal(screenshots,0);
  const jpeg=Buffer.from([255,216,255,192,0,11,8,3,32,5,0,3,1,17,0,2,17,1,3,17,1,255,218,1,255,217]).toString('base64');
  for(const handler of handlers)handler({method:'Page.screencastFrame',sessionId:`session-${tab.target_id}`,params:{data:jpeg,sessionId:1,metadata:{timestamp:Date.now()/1000+1}}});
  assert.equal(source.sample()?.serial,1);
  await host.protect({unknown:false,values:['vault-secret'],targets:[{tab_id:tab.tab_id}]});
  assert.equal(source.sample(),null,'Vault protection immediately fences raw whole-page compositor');
 }finally{
  host.displays.delete(stream.subscription_id);
 }
}));
// F-5 (b3, browserfix r5): a credit still in flight when its display was removed started a compositor that nobody
// stopped; its protected capture per screencast frame held the sample lane, and each typed key waited 30-50 ms.
test('MP-08/MP-10 a credit for a removed display starts no compositor',()=>using(async({host,sent})=>{
 const opened=await host.request({op:'open',url:'about:blank'}),tab=host.tabs.get(opened.tab_id);
 const stream={subscription_id:'host-display-gone',codec:'avc1.420033',device_scale_factor:1};host.displays.set(stream.subscription_id,stream);
 const resolve=host.browser.resolvePageTarget.bind(host.browser);
 host.browser.resolvePageTarget=async target=>{const page=await resolve(target);host.displays.delete(stream.subscription_id);return page};
 const screencasts=sent.filter(c=>c.method==='Page.startScreencast').length;
 assert.equal(await host.compositorFor(tab,stream),null);
 assert.equal(host.compositors.has(tab.tab_id),false,'no compositor is left for the removed display');
 assert.equal(sent.filter(c=>c.method==='Page.startScreencast').length,screencasts,'no screencast starts');
}));
test('MP-08/MP-10 removing the last display stops the compositor without waiting for the stream close',()=>using(async({host})=>{
 const opened=await host.request({op:'open',url:'about:blank'}),tab=host.tabs.get(opened.tab_id),order=[];
 let streamClosed;const source={close:async()=>{order.push('compositor')}};
 host.compositors.set(tab.tab_id,{source,ready:Promise.resolve(source)});
 // The stream's close is slow (encoder helpers): the compositor's captures must not wait behind it.
 const stream={subscription_id:'host-display-last',tab_id:tab.tab_id,close:()=>new Promise(resolve=>{streamClosed=resolve;})};host.displays.set(stream.subscription_id,stream);
 await host.removeDisplay(stream);assert.equal(host.compositors.has(tab.tab_id),false);
 await new Promise(resolve=>setTimeout(resolve,10));
 assert.deepEqual(order,['compositor']);
 streamClosed();await Promise.all(host.displayTeardowns);
}));
test('MP-11 overlapping saves serialize the shared tabs.json.new writer',()=>using(async({host},root)=>{
 await host.request({op:'open',url:'about:blank'});
 await Promise.all(Array.from({length:20},()=>{host.lastSaved=null;return host.save();}));
 assert.equal(JSON.parse(await readFile(path.join(root,'tabs.json'),'utf8')).tabs.length,1);
}));
test('MP-11 a compositor close rejected by a dead connection cannot abort stop',()=>using(async({host,chromium})=>{
 const opened=await host.request({op:'open',url:'about:blank'});
 host.compositors.set(opened.tab_id,{ready:Promise.resolve(null),source:{close:async()=>{throw Error('connection closed')}}});
 await assert.rejects(host.request({op:'stop'}),/owned display teardown failed/);assert.equal(chromium.child,null);
}));
test("MD-5: metadata scrubs echoes and never persists a secret-bearing restore URL", () => using(async ({ host }, root) => {
  const opened = await host.request({ op: "open", url: "https://example.com/?q=synthetic-protected-value" });
  await host.protect({ unknown: false, values: ["synthetic-protected-value"], targets: [] });
  const state = await host.request({ op: "state" });
  assert(!JSON.stringify(state).includes("synthetic-protected-value"));
  const saved = await readFile(path.join(root, "tabs.json"), "utf8");
  assert(!saved.includes("synthetic-protected-value"));
  assert.equal(JSON.parse(saved).tabs[0].url, "about:blank");
  assert.equal(JSON.parse(saved).tabs[0].tab_id, opened.tab_id);
}));

 test("MD-2: native Mac discovery and launch are independent of X11", () => {
  const candidates = macCandidates({ HOME: "/Users/md-test" });
  assert(candidates.includes("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"));
  assert(candidates.includes("/Users/md-test/Applications/Chromium.app/Contents/MacOS/Chromium"));
  const environment = { HOME: "/private/drill/home", DISPLAY: ":99", XAUTHORITY: "/unused", WAYLAND_DISPLAY: "wayland-0" };
  assert.deepEqual(macEnvironment(environment), { HOME: environment.HOME, CHARIOX_KERNEL_BROWSER_HEADLESS: "1" });
  const offscreen = macEnvironment({ ...environment, CHARIOX_KERNEL_BROWSER_HEADLESS: "0" });
  assert(launchArguments("/private/drill/profile", offscreen.CHARIOX_KERNEL_BROWSER_HEADLESS === "1", true).includes("--headless=new"), "Browser does not create native windows on the owner's Mac desktop");
  assert.equal(environment.DISPLAY, ":99");
  assert.deepEqual(linuxEnvironment({}, 0), {});
  assert.deepEqual(linuxEnvironment({ DISPLAY: ":99" }, 501), { DISPLAY: ":99" });
  const args = launchArguments("/private/drill/profile", false);
  assert(!args.some(arg => /headless|no-sandbox|password-store|mock-keychain/.test(arg)));
 });


test("MD-4 reviewer R2: native unsupported URLs restore as blank without poisoning other tabs", () => using(async ({ host, chromium, pages }, root) => {
  const opened = await host.request({ op: "open", url: "https://example.com/kept" });
  pages.set("native-settings", { url: "chrome://settings/" });
  const state = await host.request({ op: "state" });
  const native = state.tabs.find(tab => tab.url === "chrome://settings/");
  assert(native);
  const saved = JSON.parse(await readFile(path.join(root, "tabs.json"), "utf8"));
  assert.equal(saved.tabs.find(tab => tab.tab_id === native.tab_id).url, "about:blank");
  // Recover legacy registries too, before the normalization existed.
  saved.tabs.find(tab => tab.tab_id === native.tab_id).url = "chrome://settings/";
  await writeFile(path.join(root, "tabs.json"), JSON.stringify(saved));
  chromium.child.exitCode = 1;
  const recovered = await host.request({ op: "start" });
  assert.equal(recovered.tabs.find(tab => tab.tab_id === native.tab_id).url, "about:blank");
  assert.equal(recovered.tabs.find(tab => tab.tab_id === opened.tab_id).url, "https://example.com/kept");
  await host.request({ op: "close", tab_id: native.tab_id, generation: recovered.generation });
}));

test("MD-4 reviewer R3: discovery and legacy restoration stay within the durable tab limit", () => using(async ({ host, chromium, pages }, root) => {
  const opened = await host.request({ op: "open", url: "https://example.com/kept" });
  for (let i = 0; i < 130; i++) pages.set(`native-${i}`, { url: `https://example.com/${i}` });
  const state = await host.request({ op: "state" });
  assert.equal(state.tabs.length, 128);
  assert(state.tabs.some(tab => tab.tab_id === opened.tab_id));
  assert.equal(pages.size, 129); // includes the internal keepalive
  const saved = JSON.parse(await readFile(path.join(root, "tabs.json"), "utf8"));
  assert.equal(saved.tabs.length, 128);
  saved.tabs.push({ tab_id: "host-tab-legacy-excess", url: "https://example.com/excess" });
  await writeFile(path.join(root, "tabs.json"), JSON.stringify(saved));
  chromium.child.exitCode = 1;
  const recovered = await host.request({ op: "start" });
  assert.equal(recovered.tabs.length, 128);
  assert.equal(recovered.tabs[0].tab_id, opened.tab_id);
  await host.request({ op: "close", tab_id: opened.tab_id, generation: recovered.generation });
  assert.equal((await host.request({ op: "state" })).tabs.length, 127);
}));


test("F-5 a restarted browser opens at the size its last viewer gave the window, before any viewer attaches", () => using(async ({ host, chromium, connection }, root) => {
  const opened = await host.request({ op: "open", url: "https://example.com/kept" });
  const send = connection.send, bounds = { width: 1280, height: 888, windowState: "normal" }, keepaliveBounds = { width: 1280, height: 921, windowState: "normal" }, moves = [];
  connection.send = async (method, params, session) => {
    if (method === "Browser.getWindowForTarget") return fixture.popups.includes(params.targetId)
      ? { windowId: 8, bounds: { ...keepaliveBounds } }
      : { windowId: 7, bounds: { ...bounds } };
    if (method === "Browser.setWindowBounds") {
      if (params.windowId === 8) { Object.assign(keepaliveBounds, params.bounds); return {}; }
      moves.push(params.bounds); Object.assign(bounds, params.bounds); return {};
    }
    if (method === "Page.getLayoutMetrics") return { cssVisualViewport: { scale: 1, zoom: 1, pageX: 0, pageY: 0 }, cssLayoutViewport: { clientWidth: bounds.width, clientHeight: bounds.height - 88 } };
    return send(method, params, session);
  };
  const tab = opened.tabs.find(entry => entry.url === "https://example.com/kept");
  await host.request({ op: "resize", tab_id: tab.tab_id, generation: opened.generation, width: 900, height: 600 });
  assert.deepEqual(host.pageSize(tab.tab_id), { width: 900, height: 600 });
  assert.deepEqual(JSON.parse(await readFile(path.join(root, "tabs.json"), "utf8")).window_layout, { width: 900, height: 600 });
  // The restarted Chrome window opens at its default size.
  Object.assign(bounds, { width: 1280, height: 888 }); moves.length = 0;
  chromium.child.exitCode = 1;
  const recovered = await host.request({ op: "start" });
  assert.deepEqual(host.pageSize(recovered.tabs.find(entry => entry.url === "https://example.com/kept").tab_id), { width: 900, height: 600 }, "the page has the viewer's size before a viewer attaches");
  assert.deepEqual(moves, [{ width: 900, height: 688 }]);
  assert.equal(keepaliveBounds.windowState, "minimized");
}));

test("MD-3 b220: cancelled pending input never inserts text", () => using(async ({ host, sent, connection }) => {
  const opened = await host.request({ op: "open", url: "about:blank" });
  const entered = Promise.withResolvers(), release = Promise.withResolvers();
  const cancel = new AbortController();
  connection.beforeSend = async method => { if (method === "Page.getFrameTree") { entered.resolve(); await release.promise; } };
  const pending = host.request({ op: "input", tab_id: opened.tab_id, generation: opened.generation,
    document_id: opened.tabs[0].document_id, input: { kind: "text", text: "synthetic" } }, { signal: cancel.signal });
  await entered.promise;
  cancel.abort(); release.resolve();
  await assert.rejects(pending, error => error.code === "browser_action_cancelled");
  assert(!sent.some(call => call.method === "Input.insertText"));
}));

test("MP-08/MP-11: revocation after a key press permits only its non-text release", () => using(async ({ host, sent, connection }) => {
  const opened = await host.request({ op: "open", url: "about:blank" });
  const cancel = new AbortController();
  connection.beforeSend = async (method, params) => { if (method === "Input.dispatchKeyEvent" && params.type === "keyDown") cancel.abort(); };
  await assert.rejects(host.request({ op: "input", tab_id: opened.tab_id, generation: opened.generation,
    document_id: opened.tabs[0].document_id, input: { kind: "key", key: "Enter" } }, { signal: cancel.signal }), error => error.code === "browser_action_cancelled");
  const keys=sent.filter(call => call.method === "Input.dispatchKeyEvent");
  assert.deepEqual(keys.map(call=>call.params.type),["keyDown","keyUp"]);
  assert.equal(keys[1].params.text,undefined);
  assert.equal(keys[1].params.unmodifiedText,undefined);
}));

test("MD-3 b220: input rejects replacement documents and missing observation binding", () => using(async ({ host, sent, pages }) => {
  const opened = await host.request({ op: "open", url: "https://example.com/before" });
  const command = { op: "input", tab_id: opened.tab_id, generation: opened.generation,
    document_id: opened.tabs[0].document_id, input: { kind: "click", x: 50, y: 50 } };
  const target = host.tabs.get(opened.tab_id).target_id;
  pages.set(target, { url: "https://example.com/after", document_id: "replacement" });
  await assert.rejects(host.request(command), error => error.code === "user_domain_stale_reference");
  delete command.document_id;
  await assert.rejects(host.request(command), error => error.code === "user_domain_stale_reference");
  assert(!sent.some(call => call.method.startsWith("Input.")));
}));

test("MD-3 b220: navigation during text preparation rejects input before insert", () => using(async ({ host, sent, connection, pages }) => {
  const opened = await host.request({ op: "open", url: "about:blank" });
  const target = host.tabs.get(opened.tab_id).target_id;
  let reads = 0;
  connection.beforeSend = async method => { if (method === "Page.getFrameTree" && ++reads === 2) pages.set(target, { url: "about:blank", document_id: "replacement" }); };
  await assert.rejects(host.request({ op: "input", tab_id: opened.tab_id, generation: opened.generation,
    document_id: opened.tabs[0].document_id, input: { kind: "text", text: "synthetic" } }), error => error.code === "stale_document_reference");
  assert(!sent.some(call => call.method === "Input.insertText"));
}));


test("MD-3 b220: production stdio cancellation reaches held host input and settles before retry", { timeout: 5000 }, () => using(async ({ host, connection, sent }) => {
  const opened = await host.request({ op: "open", url: "about:blank" });
  const input = new PassThrough(), output = new PassThrough();
  const lines = readline.createInterface({ input: output }), waiters = new Map();
  lines.on("line", line => { const reply = JSON.parse(line); waiters.get(reply.id)?.resolve(reply); });
  const server = new BrowserControllerStdioServer({ input, output, handleRequest: (request, options) => host.handle(request, options) });
  const running = server.run();
  const rpc = (id, method, params) => {
    const result = Promise.withResolvers(); waiters.set(id, result);
    input.write(`${JSON.stringify({ id, method, params })}\n`);
    return result.promise;
  };
  const entered = Promise.withResolvers(), release = Promise.withResolvers();
  connection.beforeSend = async method => { if (method === "Page.getFrameTree") { entered.resolve(); await release.promise; } };
  try {
    const command = { op: "input", tab_id: opened.tab_id, generation: opened.generation,
      document_id: opened.tabs[0].document_id, input: { kind: "text", text: "synthetic" } };
    const pending = rpc(1, "host.browser", command);
    await entered.promise;
    assert.equal((await rpc(2, "browser.cancel", { request_id: 1 })).result.accepted, true);
    release.resolve();
    const settled = await pending;
    assert.equal(settled.ok, false);
    assert.equal(settled.error.code, "browser_action_cancelled");
    assert(!sent.some(call => call.method === "Input.insertText"));
    connection.beforeSend = null;
    const recovered = await host.request({ op: "start" });
    assert.equal(recovered.generation, opened.generation + 1);
    assert.equal((await rpc(3, "host.browser", { ...command, generation: recovered.generation, document_id: recovered.tabs[0].document_id })).ok, true);
    assert.equal(sent.filter(call => call.method === "Input.insertText").length, 1);
  } finally { release.resolve(); input.end(); await running; lines.close(); output.end(); }
}));


test("MD-3: one terminal/agent observation cannot rebind another terminal's stale input", () => using(async ({ host, pages, sent }) => {
  const opened = await host.request({ op: "open", url: "about:blank", observed_by: "terminal-a" });
  const target = host.tabs.get(opened.tab_id).target_id;
  pages.set(target, { url: "https://example.com/replacement", document_id: "replacement" });
  const current = await host.request({ op: "state", observed_by: "terminal-b" });
  await host.request({ op: "screenshot", focused_agent: true, tab_id: opened.tab_id, generation: opened.generation });
  const input = { op: "input", observed_by: "terminal-a", tab_id: opened.tab_id, generation: opened.generation, input: { kind: "click", x: 20, y: 20 } };
  await assert.rejects(host.request(input), error => error.code === "user_domain_stale_reference");
  await assert.rejects(host.request({ ...input, focused_agent: true }), error => error.code === "user_domain_stale_reference");
  assert(!sent.some(call => call.method.startsWith("Input.")));
  await host.request({ ...input, focused_agent: true, document_id: current.tabs[0].document_id });
  assert.equal(sent.filter(call => call.method === "Input.dispatchMouseEvent").length, 2);
}));

test("MD-3: bound capture carries the captured document and rejects a capture navigation race", () => using(async ({ host, connection, pages }) => {
  const opened = await host.request({ op: "open", url: "about:blank" });
  const binding = { tab_id: opened.tab_id, generation: opened.generation, bound_frames: true };
  const frame = await host.request({ op: "screenshot", ...binding });
  assert.equal(frame.document_id, opened.tabs[0].document_id);
  const tab = host.tabs.get(opened.tab_id);
  connection.beforeSend = async method => {
    if (method === "Page.captureScreenshot") pages.get(tab.target_id).document_id = "replacement-document";
  };
  await assert.rejects(host.request({ op: "screenshot", ...binding }), /moved away/);
}));

test("human Enter carries Chromium's native text event; key-up never retypes it", () => using(async ({ host, sent }) => {
  const tab = await host.request({ op: "open", url: "about:blank" });
  await host.request({ op: "input", tab_id: tab.tab_id, generation: tab.generation, input: { kind: "key", key: "Enter" } });
  assert.deepEqual(sent.filter(call => call.method === "Input.dispatchKeyEvent").map(call => call.params), [
    { type: "keyDown", key: "Enter", code: "Enter", windowsVirtualKeyCode: 13, text: "\r", unmodifiedText: "\r" },
    { type: "keyUp", key: "Enter", code: "Enter", windowsVirtualKeyCode: 13 },
  ]);
}));

for (const kind of ["key", "click"]) {
  test(`MD-3: ${kind} down followed by a CDP error fences uncertain physical input`, () => using(async ({ host, connection, sent, chromium }) => {
    const opened = await host.request({ op: "open", url: "about:blank" });
    let failed = false;
    connection.beforeSend = async (method, params) => {
      if (!failed && ((kind === "key" && method === "Input.dispatchKeyEvent" && params.type === "keyUp") ||
          (kind === "click" && method === "Input.dispatchMouseEvent" && params.type === "mouseReleased"))) {
        failed = true; throw new Error("fixture CDP socket error");
      }
    };
    await assert.rejects(host.request({ op: "input", ...opened,
      input: kind === "key" ? { kind, key: "Tab" } : { kind, x: 2, y: 2 } }), /CDP socket error/);
    assert(sent.some(entry => entry.params?.type === (kind === "key" ? "keyDown" : "mousePressed")));
    assert.equal(chromium.child, null, "MD-3: uncertain held input must end before another actor dispatches");
    connection.beforeSend = null;
    const recovered = await host.request({ op: "start" });
    assert.equal(recovered.generation, opened.generation + 1);
    await host.request({ op: "input", tab_id: opened.tab_id, generation: recovered.generation,
      observed_by: "terminal:next", input: { kind: "key", key: "Tab" } }).catch(async error => {
        // A new actor must observe its document before input.
        await host.request({ op: "state", observed_by: "terminal:next" });
        await host.request({ op: "input", tab_id: opened.tab_id, generation: recovered.generation,
          observed_by: "terminal:next", input: { kind: "key", key: "Tab" } });
      });
  }));
}

test("display subscription captures the current document after navigation", () => using(async ({host,connection,pages}) => {
  const original = process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;
  process.env.CHARIOX_KERNEL_BROWSER_DISPLAY = "1";
  const send = connection.send;
  connection.send = async (method,params,session) => {
    if(method === "Page.captureScreenshot") {
      const width=Math.round((params.clip?.width??1280)*(params.clip?.scale??1)*(connection.density??1));
      const height=Math.round((params.clip?.height??800)*(params.clip?.scale??1)*(connection.density??1));
      return {data:encodePng(width,height,Buffer.alloc(width*height*4,255))};
    }
    if(method === "Target.getTargetInfo") return {targetInfo:pages.get(params.targetId)};
    return send(method,params,session);
  };
  try {
    const opened=await host.request({op:"open",url:"about:blank"});
    const binding={tab_id:opened.tab_id,generation:opened.generation};
    const stream=await host.request({op:"display_subscribe",...binding,codecs:["png"],bitrate:8_000_000,device_scale_factor:1});
    const poll={op:"screenshot",generation:opened.generation,display_subscription_id:stream.subscription_id,after_sequence:0};
    const first=await host.request(poll);
    assert.equal(first.display_frame.document_id,opened.tabs[0].document_id);
    pages.get(host.tabs.get(opened.tab_id).target_id).document_id="next-document";
    const next=await host.request({...poll,after_sequence:first.display_frame.sequence});
    assert.equal(next.display_frame.document_id,"next-document");
    assert.ok(next.display_frame.sequence>first.display_frame.sequence);
  } finally {
    if(original===undefined)delete process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;
    else process.env.CHARIOX_KERNEL_BROWSER_DISPLAY=original;
  }
}));

// Fail-first coverage for each of the nine live hardening gaps.
const refusalCases = [
  ['foreign tab snapshot', 'snapshot', 'stale_reference', true],
  ['foreign tab screenshot', 'screenshot', 'stale_reference', true],
  ['foreign browser region capture', 'screenshot', 'stale_reference', true],
  ['foreign note-window observation', 'note_selection', 'stale_reference', true],
  ['forged resource references', 'snapshot', 'stale_reference', true],
  ['stale browser input document', 'input', 'stale_reference'],
  ['stale App input document', 'input', 'stale_reference'],
  ['cross-identity capture correlation replay', 'screenshot', 'stale_reference', true],
  ['stale capture generation', 'screenshot', 'stale_epoch'],
];
for (const [label, op, reason, missing] of refusalCases) test('MD434 explicit refusal: '+label, () => using(async ({host}) => {
  const opened=await host.handle({id:1,method:'host.browser',params:{op:'open',url:'https://fixture.invalid/'}});
  const generation=host.generation;
  const tab=[...host.tabs.values()][0];
  const params={op,generation,tab_id:missing?'foreign-or-forged-id':tab.tab_id,observed_by:'terminal:fixture'};
  if(op==='input'){params.document_id='old-document';params.input={kind:'key',key:'Tab'};}
  if(reason==='stale_epoch')params.generation++;
  const result=await host.handle({id:2,method:'host.browser',params});
  assert.equal(result.ok,false);
  assert.equal(result.error.code,'user_domain_'+reason);
  assert.equal(result.error.message,'User-domain request refused');
  assert.ok(!JSON.stringify(result.error).includes(params.tab_id));
}));

test('MD434 page/transport errors cannot forge host policy refusals', () => using(async ({host}) => {
 await host.request({op:'open',url:'https://fixture.invalid/'});
 const tab=[...host.tabs.values()][0];
 host.browser.snapshot=async()=>{throw Object.assign(new Error('User-domain request refused'),{code:'user_domain_not_granted'});};
 const result=await host.handle({id:1,method:'host.browser',params:{op:'snapshot',tab_id:tab.tab_id,generation:host.generation}});
 assert.equal(result.error.code,'kernel_browser_failed');
}));

test("MP-08/MP-10 state follows browser recovery but never starts an explicitly stopped browser", () => using(async ({host,chromium,sent}) => {
  for(const retained of [true,false])await assert.rejects(host.request({op:'state',_retained_agent:retained}),{code:'browser_unavailable'});
  assert.equal(chromium.child,null);assert.deepEqual(sent,[]);
  const opened=await host.request({op:'open',url:'https://example.com'});
  chromium.child.exitCode=1;
  const recovered=await host.request({op:'state'});
  assert.equal(recovered.generation,opened.generation+1);
  assert.equal(recovered.tabs[0].tab_id,opened.tab_id);
  await host.stop();const requests=sent.length;
  for(const retained of [true,false])await assert.rejects(host.request({op:'state',_retained_agent:retained}),{code:'browser_unavailable'});
  assert.equal(sent.length,requests);
}));

test("MP-08/MP-10 mirror reads and cleanup never start an explicitly stopped browser", () => using(async ({ host, chromium, sent }) => {
  const previous = process.env.CHARIOX_KERNEL_BROWSER_MIRROR;
  process.env.CHARIOX_KERNEL_BROWSER_MIRROR = "1";
  try {
    let launches = 0;
    const start = chromium.start;
    chromium.start = async () => { launches++; return start(); };
    const opened = await host.request({ op:'open', url:'https://example.com' });
    for (const stopped of [true]) {
      await host.stop();
      const generation = host.generation, requests = sent.length, before = launches;
      for (const op of ['mirror_subscribe', 'mirror_next', 'mirror_close']) {
        const reply = await host.handle({ id:op, method:'host.browser', params:{ op, tab_id:opened.tabs[0].tab_id, subscription_id:'s', generation } });
        assert.equal(reply.ok, false, op); assert.equal(reply.error.code, 'browser_unavailable', op);
        assert.equal(launches, before, op); assert.equal(host.generation, generation, op);
        assert.equal(sent.length, requests, `${op} must not restore tabs`);
      }
    }
  } finally {
    if (previous === undefined) delete process.env.CHARIOX_KERNEL_BROWSER_MIRROR; else process.env.CHARIOX_KERNEL_BROWSER_MIRROR = previous;
  }
}));

test('MP-11: only typed pre-dispatch refusals survive host error sanitization', () => using(async ({host,sent}) => {
  const opened=await host.request({op:'open',url:'about:blank'});
  const tab=host.tabs.get(opened.tab_id),scope='epoch-test';
  host.mirror.streams.set('epoch-test',{scope,tab_id:tab.tab_id,document_id:tab.document_id,expires:Date.now()+60000,policy:host.protection,epochs:[]});
  host.request=()=>host.mirror.resolveInput(tab,{subscription_id:'epoch-test',sequence:1,action:{kind:'key',key:'Enter'}},scope);
  const before=sent.length;
  const refused=await host.handle({id:'epoch',method:'host.browser',params:{op:'input'}});
  assert.equal(refused.ok,false);
  assert.equal(refused.error.code,'kernel_browser_failed');
  assert.equal(refused.error.message,'MP-11: stale mirror input epoch');
  assert.equal(sent.length,before,'admission must not focus or dispatch');
  for(const error of [new Error('MP-11: stale mirror input epoch'),new Error(new PointerOutsideViewport().message),Object.assign(new Error('page secret'),{code:'mirror_input_epoch_stale'})]) {
    host.request=async()=>{throw error};
    const rejected=await host.handle({id:'other',method:'host.browser',params:{op:'input'}});
    assert.match(rejected.error.message,/^MD-2: host browser operation failed; refresh state or check host browser readiness \(/);
    assert.notEqual(rejected.error.message,'MP-11: stale mirror input epoch');
    assert(!rejected.error.message.includes('page secret'));
  }
}));

test('MP-08/MP-10/MP-11 an agent click outside the viewport says so, in CSS pixels, without dispatch', () => using(async ({host, sent}) => {
 const opened=await host.request({op:'open',url:'about:blank'}),tab=opened.tabs[0],viewport=(await host.request({op:'state'})).viewport;
 const before=sent.filter(x=>x.method==='Input.dispatchMouseEvent').length;
 // A device-pixel guess from a DPR 2 screenshot lands beyond the CSS viewport.
 const refused=await host.handle({id:'outside',method:'host.browser',params:{op:'input',_agent_input:true,tab_id:tab.tab_id,generation:opened.generation,document_id:tab.document_id,input:{kind:'click',x:viewport.css_width+158,y:355}}});
 assert.equal(refused.ok,false);
 assert.equal(refused.error.code,'kernel_browser_failed');
 assert.equal(refused.error.message,`MD-2: pointer outside viewport; x/y are CSS pixels inside this tab's page ${viewport.css_width}x${viewport.css_height} (screenshot pixels / device_scale_factor)`);
 assert.equal(sent.filter(x=>x.method==='Input.dispatchMouseEvent').length,before,'nothing is dispatched');
 assert.equal(host.browser?.connection!==undefined,true,'a refused coordinate does not stop the browser');
}));

test('private CDP pipe loss retires the browser generation even while child is live', () => using(async ({host,chromium,connection}) => {
  let open=true;
  chromium.connection=connection;
  connection.isOpen=()=>open;
  const start=chromium.start;
  chromium.start=async()=>{open=true;return start()};
  const before=await host.request({op:'open',url:'https://example.com/'});
  open=false;
  const after=await host.request({op:'state'});
  assert.equal(after.generation,before.generation+1);
  assert.equal(after.tabs[0].tab_id,before.tab_id);
  await assert.rejects(host.request({op:'screenshot',tab_id:before.tab_id,generation:before.generation}),{code:'user_domain_stale_epoch'});
}));

// MP-08 / MP-10 / MP-11 A07: the code exception is an internal owner path.
test("MP-08/MP-10/MP-11 owner click keeps the kernel-bound full URL through host dispatch", () => using(async ({ host }) => {
  const url = "https://example.test/confirm?id=first#confirm";
  const opened = await host.request({ op: "open", url });
  const tab = opened.tabs[0];
  let captured;
  host.browser.performAction = async action => { captured = action; return {}; };
  const result = await host.handle({ id: "owner-click", method: "host.secret", params: {
    tab_id: tab.tab_id, generation: opened.generation, document_id: tab.document_id,
    node_ref: "backend:103", observed_by: "terminal:owner",
    action: { kind: "click", expected_document_url: url },
  } });
  assert.equal(result.ok, true);
  assert.equal(captured.action.kind, "click");
  assert.equal(captured.action.expected_document_url, url);
  assert.equal(captured.document_id, tab.document_id);
  assert.equal(captured.node_ref, "backend:103");
}));

test("MP-08/MP-10/MP-11 owner code flag reaches the bound controller action", () => using(async ({ host }) => {
  const opened = await host.request({ op: "open", url: "https://example.test/verification" });
  const tab = opened.tabs[0];
  let captured;
  host.browser.performAction = async action => { captured = action; return {}; };
  const params = { tab_id: tab.tab_id, generation: opened.generation, document_id: tab.document_id,
    node_ref: "backend:104", observed_by: "terminal:owner", mask_code_input: true,
    action: { kind: "fill", text: "am7-fixture-code", expected_document_url: "https://example.test/verification" } };
  const result = await host.handle({ id: "owner-code", method: "host.secret", params });
  assert.equal(result.ok, true);
  assert.equal(captured.action.mask_code_input, true);
  assert.equal(captured.document_id, tab.document_id);
  captured = null;
  const denied = await host.handle({ id: "agent-code", method: "host.secret", params: { ...params, observed_by: "agent:unadmitted" } });
  assert.equal(denied.ok, false);
  assert.equal(captured, null, "a non-terminal code exception cannot reach physical input");
}));

test("MP-08/MP-10/MP-11 kernel factor fill reaches the bound controller without owner masking", () => using(async ({ host }) => {
  const url = "https://example.test/verification";
  const opened = await host.request({ op: "open", url });
  const tab = opened.tabs[0];
  let captured;
  host.browser.performAction = async action => { captured = action; return {}; };
  const result = await host.handle({ id: "factor", method: "host.secret", params: {
    tab_id: tab.tab_id, generation: opened.generation, document_id: tab.document_id,
    node_ref: "backend:104", observed_by: "agent:factor-user", vault_factor_input: true,
    action: { kind: "fill", text: "fixture-only-code", expected_document_url: url },
  } });
  assert.equal(result.ok, true);
  assert.equal(captured.action.vault_factor_input, true);
  assert.notEqual(captured.action.mask_code_input, true);
}));

test("MP-08/MP-09/MP-10/MP-11 configures Web Bot Auth before an agent Vault fill", () => using(async ({ host }) => {
  const opened = await host.request({ op: "open", url: "https://example.test/account" });
  const tab = opened.tabs[0];
  const order = [];
  host.browser.configureWebBotAuth = async (tabId, signer, targetId) => {
    order.push(["configure", tabId, targetId]);
    signer.private_key = "";
    return { configured: true, kid: "fixture-kid" };
  };
  host.browser.performAction = async () => { order.push(["fill"]); return {}; };
  const signer = {
    private_key: "A".repeat(43), signature_agent: "https://agents.example.test",
    not_before: Math.floor(Date.now() / 1000) - 1, expires_at: Math.floor(Date.now() / 1000) + 3600,
  };
  const result = await host.handle({ id: "agent-vault-fill", method: "host.secret", params: {
    tab_id: tab.tab_id, generation: opened.generation, document_id: tab.document_id,
    node_ref: "backend:105", observed_by: "agent:agent-7", _web_bot_auth: signer,
    action: { kind: "fill", text: "fixture-secret", append: false, submit: false },
  } });
  assert.equal(result.ok, true);
  assert.deepEqual(order, [["configure", tab.tab_id, host.tabs.get(tab.tab_id).target_id], ["fill"]]);
  assert.equal(signer.private_key, "");
  assert.equal(JSON.stringify(result).includes("A".repeat(43)), false);
}));

test('MP-08/MP-11 protected full captures cannot interrupt an in-flight pointer operation',()=>using(async({host,connection})=>{
 const opened=await host.request({op:'open',url:'about:blank'}),tab=host.tabs.get(opened.tab_id);
 let release,enter,captured=false;
 const held=new Promise(r=>release=r),entered=new Promise(r=>enter=r);
 connection.beforeSend=async method=>{if(method==='Page.captureScreenshot')captured=true;};
 const input=host.sampleLane(tab).run('input',async()=>{enter();await held;});await entered;
 const screenshot=host.request({op:'screenshot',tab_id:tab.tab_id,generation:opened.generation});
 await new Promise(r=>setImmediate(r));assert.equal(captured,false,'capture waits for paired pointer completion');
 release();await Promise.all([input,screenshot]);assert.equal(captured,true);
}));

// MP-08/MP-10: run this bound admission check under both supported host geometries.
test('MP-08/MP-10 #893 unsupported DPR fails before emulation/subscription mutation',()=>using(async({host,sent})=>{
 const old=process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;process.env.CHARIOX_KERNEL_BROWSER_DISPLAY='1';
 try{
  const opened=await host.request({op:'open',url:'about:blank'});
  const before=sent.filter(x=>x.method==='Emulation.setDeviceMetricsOverride').length;
  const dpr=3;
  await assert.rejects(host.request({op:'display_subscribe',tab_id:opened.tab_id,generation:opened.generation,codecs:['png'],bitrate:8000000,device_scale_factor:dpr}),/negotiation/);
  assert.equal(host.displays.size,0);assert.equal(host.scales.size,0);
  assert.equal(sent.filter(x=>x.method==='Emulation.setDeviceMetricsOverride').length,before);
 }finally{if(old===undefined)delete process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;else process.env.CHARIOX_KERNEL_BROWSER_DISPLAY=old}
}));

test('MP-08/MP-10/MP-11 viewer wheel on the CDP capture fallback uses awaited input and keeps Chromium live',()=>using(async({host,chromium,sent})=>{
 const {CompositorSource}=await import('./kernel-browser-compositor.mjs');
 const opened=await host.request({op:'open',url:'about:blank'}),tab=opened.tabs[0];
 const source=new CompositorSource({tab,policy:host.protection,allowed:()=>true});source.attested=true;source.close=async()=>{};
 host.compositors.set(tab.tab_id,{source,ready:Promise.resolve(source)});
 host.displays.set('viewer',{tab_id:tab.tab_id,observed_by:'adapter',expires:Date.now()+60000,close:async()=>{}});
 const result=await host.handle({id:1,method:'host.browser',params:{op:'input',_display_input:true,tab_id:tab.tab_id,generation:opened.generation,document_id:tab.document_id,input:{kind:'scroll',x:10,y:20,delta_x:0,delta_y:120}}});
 assert.equal(result.ok,true);assert(chromium.child);assert.equal(host.generation,opened.generation);
 assert.equal(sent.filter(call=>call.method==='Input.dispatchMouseEvent').length,1);
}));

// MP-08/MP-10/MP-11 (review #893 P1): display_subscribe is an observation.
// It never stops or relaunches the browser (tab state, generation and agent
// references survive); the DSF-2 window serves both densities 1:1.
for(const dpr of [1,2])test(`MP-11 a DPR${dpr} viewer subscribe never relaunches the browser`,()=>using(async({host,sent,chromium})=>{
 const original=process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;process.env.CHARIOX_KERNEL_BROWSER_DISPLAY='1';
 try{chromium.scale=2;const tab=await host.request({op:'open',url:'about:blank'});
 const launched=chromium.child,stops=chromium.stop;let stopped=0;chromium.stop=async()=>{stopped++;return stops()};
 const subscribed=await host.request({op:'display_subscribe',tab_id:tab.tab_id,generation:tab.generation,codecs:['png'],bitrate:8000000,device_scale_factor:dpr});
 assert.equal(stopped,0,'no stop/relaunch from an observation');assert.equal(chromium.child,launched);
 assert.equal(subscribed.generation,tab.generation);assert.equal(host.generation,tab.generation);assert.equal(chromium.scale,2);
 assert.equal(subscribed.device_scale_factor,2);assert.equal(tab.viewport.device_scale_factor,2);assert.equal(sent.filter(c=>c.method==='Emulation.setDeviceMetricsOverride').length,0,'viewer subscription never changes the viewport');
 }finally{if(original===undefined)delete process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;else process.env.CHARIOX_KERNEL_BROWSER_DISPLAY=original;}
}));

// MP-08/MP-11: on the owned Computer desktop the Browser window is the real
// visible one; an emulated DPR outliving its viewer leaves it unbindable.
test('MP-08 a desktop tab drops the Browser panel DPR emulation with its last viewer',()=>using(async({host,sent})=>{
 const original=process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;process.env.CHARIOX_KERNEL_BROWSER_DISPLAY='1';
 try{const tab=await host.request({op:'open',url:'about:blank'});host.chromium.desktop={binding:()=>null};
 const subscribed=await host.request({op:'display_subscribe',tab_id:tab.tab_id,generation:tab.generation,codecs:['png'],bitrate:8000000,device_scale_factor:2});
 assert.equal(subscribed.generation,tab.generation,'the shared desktop never restarts Chromium');
 assert.equal(sent.filter(c=>c.method==='Emulation.setDeviceMetricsOverride').length,0,'a Browser viewer never emulates density on the desktop');
 await host.request({op:'unsubscribe',subscription_id:subscribed.subscription_id,generation:subscribed.generation});
 assert.equal(sent.filter(c=>c.method==='Emulation.clearDeviceMetricsOverride').length,1);assert.equal(host.scales.has(tab.tab_id),false);
 }finally{delete host.chromium.desktop;if(original===undefined)delete process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;else process.env.CHARIOX_KERNEL_BROWSER_DISPLAY=original;}
}));

// MP-08/MP-10: a viewer that cannot decode H.264 (no VideoDecoder, or only VP8/VP9) offers no `avc1.420033`. On the
// owned desktop it is served from the CDP display like a native start that cannot run; the visible-page adapter
// is for the offer that carries the attested video codec, and must not refuse the others as a retired reference.
test('MP-08/MP-10 a desktop viewer that offers no H.264 is served from the CDP display, not refused as stale',()=>using(async({host})=>{
 const original=process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;process.env.CHARIOX_KERNEL_BROWSER_DISPLAY='1';
 try{const tab=await host.request({op:'open',url:'about:blank'});host.chromium.desktop={binding:()=>({})};
 for(const codecs of [['png'],['vp8','png','chariox-video-dependencies-v1']]){
  const subscribed=await host.request({op:'display_subscribe',tab_id:tab.tab_id,generation:tab.generation,codecs,bitrate:8000000,device_scale_factor:1});
  assert.equal(subscribed.generation,tab.generation);assert.equal(subscribed.codec,codecs[0]);
  await host.request({op:'unsubscribe',subscription_id:subscribed.subscription_id,generation:subscribed.generation});
 }
 }finally{delete host.chromium.desktop;if(original===undefined)delete process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;else process.env.CHARIOX_KERNEL_BROWSER_DISPLAY=original;}
}));

// MP-08/MP-10: the unsubscribe no longer holds the controller lock, so it can finish after the viewer resized the window;
// its late clear must not wipe the viewport the resize set (the region screenshot then has the wrong size).
test('MP-08/MP-10 a late display unsubscribe does not clear the viewer-sized viewport',()=>using(async({host,sent})=>{
 const original=process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;process.env.CHARIOX_KERNEL_BROWSER_DISPLAY='1';
 try{const tab=await host.request({op:'open',url:'about:blank'});host.chromium.desktop={binding:()=>null};
 const subscribed=await host.request({op:'display_subscribe',tab_id:tab.tab_id,generation:tab.generation,codecs:['png'],bitrate:8000000,device_scale_factor:2});
 host.windowLayout={width:800,height:600};
 await host.request({op:'unsubscribe',subscription_id:subscribed.subscription_id,generation:subscribed.generation});
 assert.equal(sent.filter(c=>c.method==='Emulation.clearDeviceMetricsOverride').length,0,'the resized window keeps its viewport');assert.equal(host.scales.has(tab.tab_id),false);
 }finally{delete host.chromium.desktop;if(original===undefined)delete process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;else process.env.CHARIOX_KERNEL_BROWSER_DISPLAY=original;}
}));

// MP-08/MP-10: overlapping reconciles must not race one temporary tabs file.
test("MP-08/MP-10 concurrent tab saves are serialized", async () => {
  const { mkdtemp, readFile, rm } = await import("node:fs/promises");
  const { tmpdir } = await import("node:os");
  const root = await mkdtemp(path.join(tmpdir(), "tabs-save-"));
  try {
    const host = new KernelBrowserHost(root);
    host.tabs.set("a", { tab_id: "a", url: "https://example.com/" });
    const first = host.save();
    host.tabs.set("b", { tab_id: "b", url: "https://example.org/" });
    await Promise.all([first, host.save(), host.save()]);
    assert.equal(JSON.parse(await readFile(path.join(root, "tabs.json"), "utf8")).tabs.length, 2);
  } finally { await rm(root, { recursive: true, force: true }); }
});

test("MP-08/MP-10 a refused native start retries after one second, backing off to a minute", async () => {
  const { nativeRetryDelayMs } = await import("./kernel-browser-host.mjs");
  assert.deepEqual([1, 2, 3, 4, 5, 6, 7, 12].map(nativeRetryDelayMs), [1000, 2000, 4000, 8000, 16000, 32000, 60000, 60000]);
});

// MP-08/MP-10/MP-11: a human navigation must be visible on the owned desktop.
test('human navigation foregrounds the requested tab after retiring native claims',()=>using(async({host,pages})=>{
 const first=await host.request({op:'open',url:'https://en.wikipedia.org/wiki/Linux'});
 const firstTarget=host.tabs.get(first.tab_id).target_id;
 const second=await host.request({op:'open',url:'https://developer.mozilla.org/en-US/docs/Web/JavaScript'});
 host.chromium.desktop={};
 const old=host.foreground.claim(second.tab_id),events=[];
 host.compositors.set(second.tab_id,{ready:Promise.resolve(),source:{close:async()=>{events.push('retire')}}});
 host.browser.manageTab=async({target_id,action})=>{
  assert.equal(action,'activate');assert.equal(target_id,firstTarget);
  assert(!host.foreground.holds(second.tab_id,old),'old native source claim must be gone before physical focus');
  events.push('activate');
 };
 const navigate=host.browser.navigate;host.browser.navigate=async p=>{events.push('navigate');await navigate(p)};
 await host.request({op:'navigate',tab_id:first.tab_id,generation:second.generation,url:'https://www.wikipedia.org/'});
 assert.deepEqual(events,['retire','activate','navigate']);
 assert.equal(pages.get(firstTarget).url,'https://www.wikipedia.org/');
 host.chromium.desktop=null;
}));

// MP-08/MP-11: background agent navigation cannot acquire the human foreground.
for (const flags of [{_agent_input:true},{focused_agent:'agent-a'}]) test('MP-08/MP-11 agent navigation preserves physical focus '+Object.keys(flags)[0],()=>using(async({host})=>{
 const opened=await host.request({op:'open',url:'https://en.wikipedia.org/wiki/Linux'});
 host.chromium.desktop={};
 host.browser.manageTab=async()=>{throw new Error('agent navigation must not activate a desktop tab')};
 await host.request({op:'navigate',tab_id:opened.tab_id,generation:opened.generation,url:'https://www.wikipedia.org/',...flags});
 host.chromium.desktop=null;
}));

test("MP-08 popup origins stay internal and distinguish unrelated native tabs", () => using(async ({host,pages}) => {
  const opened = await host.request({op:"open",url:"https://en.wikipedia.org"})
  const opener = host.tabs.get(opened.tab_id).target_id
  pages.set("native-human", {url:"https://github.com"})
  pages.set("popup", {url:"https://www.wikipedia.org",opener_target_id:opener})
  const state = await host.request({op:"state"})
  const popup = state.tabs.find(tab => tab.url === "https://www.wikipedia.org")
  const native = state.tabs.find(tab => tab.url === "https://github.com")
  assert.equal(state._tab_creation_actions[popup.tab_id], undefined)
  assert.equal(state._tab_creation_actions[native.tab_id], undefined)
  assert(!JSON.stringify(state.tabs).includes("opener_target_id"))
  assert.equal(popup.opener_tab_id, opened.tab_id, "a popup names the Tab whose page opened it")
  assert(!Object.hasOwn(native, "opener_tab_id"), "a native tab no page opened has no opener")
  assert(!Object.hasOwn(state.tabs.find(tab => tab.tab_id === opened.tab_id), "opener_tab_id"))
}))

test("MP-08 completed agent input cannot attribute a later native popup on the same document", () => using(async ({host, pages, connection, handlers}) => {
  const opened = await host.request({op:"open", url:"https://www.wikipedia.org"});
  const source = host.tabs.get(opened.tab_id);
  const input = {op:"input", tab_id:source.tab_id, generation:opened.generation,
    document_id:source.document_id, _action_id:"action-agent", input:{kind:"click", x:10, y:10}};
  connection.beforeSend = async (method, params) => {
    if (method !== "Input.dispatchMouseEvent" || params.type !== "mouseReleased") return;
    // CDP creation arrives during the actual dispatch. Inventory is delayed.
    for (const handler of handlers) handler({method:"Target.targetCreated", params:{targetInfo:{type:"page", targetId:"agent-popup", openerId:source.target_id}}});
  };
  await host.request(input);
  connection.beforeSend = null;
  pages.set("agent-popup", {url:"https://en.wikipedia.org", opener_target_id:source.target_id});
  // Native click after completion bypasses kernel begin/takeover.
  for (const handler of handlers) handler({method:"Target.targetCreated", params:{targetInfo:{type:"page", targetId:"human-popup", openerId:source.target_id}}});
  pages.set("human-popup", {url:"https://github.com", opener_target_id:source.target_id});
  const state = await host.request({op:"state"});
  const agent = state.tabs.find(tab => tab.url === "https://en.wikipedia.org");
  const human = state.tabs.find(tab => tab.url === "https://github.com");
  assert.equal(state._tab_openers?.[human.tab_id], undefined, "opener alone carries no actor evidence");
  assert.equal(state._tab_creation_actions?.[agent.tab_id], "action-agent");
  assert.equal(state._tab_creation_actions?.[human.tab_id], undefined);
  assert.equal(handlers.size, 4, "activation, downloads, lockdown and recovery observers remain until host shutdown");
}));

// MP-08/MP-10/MP-11: shared viewers observe one canonical tab, never change
// its pixel density or disturb an already attached native capture.
for (const first of [1,2]) test(`MP-08 mixed-DPR viewers keep native geometry when DPR${first} subscribes first`,()=>using(async({host,sent,chromium})=>{
 const before=process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;process.env.CHARIOX_KERNEL_BROWSER_DISPLAY='1';
 try {
  chromium.scale=2;const tab=await host.request({op:'open',url:'about:blank'});
  const command={op:'display_subscribe',tab_id:tab.tab_id,generation:tab.generation,codecs:['png'],bitrate:8000000};
  const owner=await host.request({...command,device_scale_factor:first});
  const metrics=sent.filter(c=>c.method==='Emulation.setDeviceMetricsOverride');
  const watcher=await host.request({...command,device_scale_factor:3-first});
  assert.equal(watcher.device_scale_factor,2,'actual canonical density is returned to the second viewer');
  assert.equal(host.displays.get(watcher.subscription_id).device_scale_factor,2);
  assert.notEqual(owner.subscription_id,watcher.subscription_id,'credits stay independent');
  assert.equal(host.generation,tab.generation,'observation preserves the document generation');
  assert.deepEqual(sent.filter(c=>c.method==='Emulation.setDeviceMetricsOverride'),metrics,'a watcher never changes the live viewport');
 } finally {if(before===undefined)delete process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;else process.env.CHARIOX_KERNEL_BROWSER_DISPLAY=before;}
}));

// MP-08/MP-10/MP-11: requested viewer DPR never selects native capture geometry.
test('MP-08/MP-10/MP-11 canonical native display accepts a DPR2 viewer',()=>using(async({host,sent})=>{
 const previous=process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;process.env.CHARIOX_KERNEL_BROWSER_DISPLAY='1';
 try {
  const {hostViewport}=await import('./kernel-browser-geometry.mjs'),viewport=hostViewport();
  const opened=await host.request({op:'open',url:'about:blank'}),tab=opened.tabs[0];
  const subscribed=await host.request({op:'display_subscribe',tab_id:tab.tab_id,generation:opened.generation,codecs:['png'],bitrate:8000000,device_scale_factor:2});
  const stream=host.displays.get(subscribed.subscription_id);
  assert.equal(subscribed.device_scale_factor,viewport.device_scale_factor);assert.equal(stream.device_scale_factor,viewport.device_scale_factor);
  assert.equal(stream.css_width,viewport.css_width);assert.equal(stream.css_height,viewport.css_height);
  assert.equal(sent.filter(c=>c.method==='Emulation.setDeviceMetricsOverride').length,0);
 } finally {if(previous===undefined)delete process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;else process.env.CHARIOX_KERNEL_BROWSER_DISPLAY=previous}
}));
test('MP-08/MP-10/MP-11 canonical native 1920 display accepts a DPR2 viewer',async()=>{
 const {spawnSync}=await import('node:child_process');
 const run=spawnSync(process.execPath,['--test','--test-reporter=tap','--test-name-pattern=^MP-08/MP-10/MP-11 canonical native display accepts',import.meta.filename],{env:{...process.env,NODE_TEST_CONTEXT:undefined,CHARIOX_BROWSER_DISPLAY_GEOMETRY:'1920x1080'},encoding:'utf8'});
 assert.match(run.stdout,/ok 1 - MP-08\/MP-10\/MP-11 canonical native display accepts/);assert.equal(run.status,0,run.stdout+run.stderr);
});

// MP-08/MP-10/MP-11: a client's state poll waits for every page's reconcile
// (~40 ms on a busy page); a keystroke arriving meanwhile must not queue behind it.
test("MP-08/MP-10/MP-11 a state poll in flight does not hold input", { timeout: 5000 }, () => using(async ({ host, sent }) => {
  const opened = await host.request({ op: "open", url: "about:blank" });
  host.browser.canReconcileConcurrently = () => true;
  const input = new PassThrough(), output = new PassThrough();
  const lines = readline.createInterface({ input: output }), waiters = new Map();
  lines.on("line", line => { const reply = JSON.parse(line); waiters.get(reply.id)?.resolve(reply); });
  const server = new BrowserControllerStdioServer({ input, output, scheduleRequest: request => scheduleHostRequest(request, host.browser),
    handleRequest: (request, options) => host.handle(request, options) });
  const running = server.run();
  const rpc = (id, method, params) => {
    const result = Promise.withResolvers(); waiters.set(id, result);
    input.write(`${JSON.stringify({ id, method, params })}\n`);
    return result.promise;
  };
  const reconcile = host.browser.reconcile, entered = Promise.withResolvers(), release = Promise.withResolvers();
  let held = true;
  host.browser.reconcile = async (...args) => {
    const observed = await reconcile(...args);
    if (held) { held = false; entered.resolve(); await release.promise; }
    return observed;
  };
  try {
    const state = rpc(1, "host.browser", { op: "state" });
    await entered.promise;
    const typed = await Promise.race([
      rpc(2, "host.browser", { op: "input", tab_id: opened.tab_id, generation: opened.generation,
        document_id: opened.tabs[0].document_id, input: { kind: "text", text: "a" } }),
      new Promise(resolve => setTimeout(() => resolve(null), 1000)),
    ]);
    assert.ok(typed?.ok, "input waited behind the state poll");
    assert.equal(sent.filter(call => call.method === "Input.insertText").length, 1);
    release.resolve();
    const polled = await state;
    assert.equal(polled.ok, true);
    assert.ok(polled.result._observation <= typed.result._observation, "the later input observation stays the newest");
  } finally { release.resolve(); input.end(); await running; lines.close(); output.end(); }
}));

test("MP-11 an older tab observation never replaces a newer one", () => using(async ({ host, pages }) => {
  const opened = await host.request({ op: "open", url: "about:blank" });
  const reconcile = host.browser.reconcile, release = Promise.withResolvers();
  let first = true;
  host.browser.reconcile = async (...args) => {
    const observed = await reconcile(...args);
    if (first) { first = false; await release.promise; }
    return observed;
  };
  const older = host.reconcile();
  await new Promise(resolve => setImmediate(resolve));
  pages.set("target-new", { url: "about:blank" });
  const newer = await host.reconcile();
  release.resolve();
  const stale = await older;
  assert.equal(newer.tabs.length, 2);
  assert.equal(stale._observation, newer._observation, "a stale observation reports the current tabs");
  assert.equal(stale.tabs.length, 2);
  assert.equal(host.tabs.size, 2);
  assert.ok(host.tabs.has(opened.tab_id));
}));

test('MP-08/MP-10/MP-11 canonical mirror density does not depend on video', async()=>{
  const {hostViewport,displayGeometry}=await import('./kernel-browser-geometry.mjs');
  const beforeMirror=process.env.CHARIOX_KERNEL_BROWSER_MIRROR,beforeVideo=process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;
  try {
    process.env.CHARIOX_KERNEL_BROWSER_MIRROR='1';process.env.CHARIOX_KERNEL_BROWSER_DISPLAY='0';
    const mirrored=hostViewport();
    process.env.CHARIOX_KERNEL_BROWSER_DISPLAY='1';
    assert.deepEqual(mirrored,hostViewport(),'enabling video cannot change the shared browser density');
    assert.equal(mirrored.device_scale_factor,displayGeometry.dpr);
  } finally {
    if(beforeMirror===undefined)delete process.env.CHARIOX_KERNEL_BROWSER_MIRROR;else process.env.CHARIOX_KERNEL_BROWSER_MIRROR=beforeMirror;
    if(beforeVideo===undefined)delete process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;else process.env.CHARIOX_KERNEL_BROWSER_DISPLAY=beforeVideo;
  }
});

test('MP-08/MP-10/MP-11: protected still captures keep the hidden render widget active without OS focus',()=>using(async({host,connection})=>{
 const opened=await host.request({op:'open',url:'https://en.wikipedia.org/'});
 let rendering=false,holds=0;
 host.browser.inputCapture.run=async(_connection,_session,operation)=>{assert.equal(rendering,false);rendering=true;holds++;try{return await operation()}finally{rendering=false}};
 connection.beforeSend=async method=>{if(method==='Page.captureScreenshot')assert.equal(rendering,true,'a hidden widget cannot paint without its existing transient capture lease');assert.notEqual(method,'Page.bringToFront')};
 const captured=await host.request({op:'screenshot',_capture_protection:true,tab_id:opened.tab_id,generation:opened.generation});
 assert(captured.data_base64);assert.equal(holds,1);assert.equal(rendering,false);
}));

// MP-08/MP-10 (owner A/B 2026-10-14, findings 6/8): a typed URL waited for full all-tab reconciles before
// and after the navigation (up to 25 s on a loading page), holding the mutation lane for the next one.
test('MP-08/MP-10 navigate answers at commit without all-tab reconciles', () => using(async ({ host, pages }) => {
  const opened = await host.request({ op: 'open', url: 'about:blank' });
  const browser = host.browser, reconcile = browser.reconcile;
  let reconciles = 0;
  browser.reconcile = async (...args) => { reconciles++; return reconcile(...args); };
  browser.navigate = async ({ target_id, url }) => { pages.set(target_id, { url, document_id: 'doc-next' }); return { target_id, document_id: 'doc-next', url }; };
  const result = await host.request({ op: 'navigate', tab_id: opened.tab_id, generation: opened.generation, url: 'https://example.com/next' });
  assert.equal(reconciles, 0, 'no all-tab reconcile on the navigation path');
  const tab = result.tabs.find(entry => entry.tab_id === opened.tab_id);
  assert.equal(tab.document_id, 'doc-next'); assert.equal(tab.url, 'https://example.com/next');
}));

// The person types an address right after opening the Browser: the home page commits just before the address goes out.
test('MP-08/MP-10 an address typed while the home page opens is not refused when that page commits', () => using(async ({ host, pages, connection, sent }) => {
  const opened = await host.request({ op: 'open', url: 'about:blank' });
  const target = host.tabs.get(opened.tab_id).target_id, send = connection.send, displayTarget = host.displayTarget;
  connection.send = async (method, params, session) => {
    const reply = await send(method, params, session);
    if (method !== 'Page.navigate') return reply;
    pages.set(target, { url: params.url, document_id: 'doc-typed' });
    return { ...reply, loaderId: 'doc-typed' };
  };
  let commits = 0;
  host.displayTarget = async function (...args) {
    const tab = await displayTarget.apply(this, args);
    if (commits < 2) pages.set(target, { url: 'https://home.example/', document_id: `doc-home-${++commits}` });
    return tab;
  };
  const address = { op: 'navigate', tab_id: opened.tab_id, generation: opened.generation, url: 'https://example.com/typed' };
  // Whoever names the page it read is refused once another page is there.
  await assert.rejects(host.request({ ...address, document_id: host.tabs.get(opened.tab_id).document_id }), error => error.code === 'stale_document_reference');
  assert.ok(!sent.some(call => call.method === 'Page.navigate'));
  await host.request(address);
  assert.equal(pages.get(target).url, address.url);
}, { realCdp: true }));
test('MP-08/MP-10 an address typed while the home page commits during the page read is sent', () => using(async ({ host, pages }) => {
  const opened = await host.request({ op: 'open', url: 'about:blank' }), displayTarget = host.displayTarget;
  let reads = 0;
  host.displayTarget = async function (...args) { if (++reads === 1) throw Object.assign(new Error('retired'), { code: 'user_domain_stale_reference' }); return displayTarget.apply(this, args); };
  await host.request({ op: 'navigate', tab_id: opened.tab_id, generation: opened.generation, url: 'https://example.com/typed' });
  assert.equal(pages.get(host.tabs.get(opened.tab_id).target_id).url, 'https://example.com/typed');
}));

// Chrome answers an address once its server did. A server slower than the request limit is still loading.
for (const agent of [false, true]) test(`an address whose server answers late is still loading for ${agent ? 'an agent' : 'the person'}`, () => using(async ({ host, pages, connection, handlers }) => {
  const opened = await host.request({ op: 'open', url: 'about:blank' }), send = connection.send, target = host.tabs.get(opened.tab_id).target_id;
  let slow = ['Page.navigate'];
  connection.send = async (method, params, session) => {
    if (slow.length && method === 'Page.navigate') slow = ['Page.navigate', 'Page.getFrameTree', 'Runtime.evaluate'];
    if (slow.includes(method)) throw new BrowserControllerError('browser_cdp_timeout', `browser CDP method ${method} timed out after 5000ms`);
    return send(method, params, session);
  };
  const navigate = () => host.request({ op: 'navigate', tab_id: opened.tab_id, generation: opened.generation, url: 'https://slow.example/', ...(agent ? { focused_agent: true } : {}) });
  const reply = await navigate();
  assert.equal(reply.still_loading, true);
  assert.equal(reply.tabs[0].tab_id, opened.tab_id);
  slow = [];
  pages.set(target, { url: 'https://slow.example/', document_id: 'doc-slow' });
  for (const handler of [...handlers]) handler({ method: 'Page.frameNavigated', sessionId: `session-${target}`, params: { frame: { id: 'frame', url: 'https://slow.example/', loaderId: 'doc-slow' } } });
  assert.equal((await host.request({ op: 'state' })).tabs[0].url, 'https://slow.example/', 'the page appears by itself once its server answered');
  // Another request that timed out never reached the page: that stays a failure.
  host.browser.navigate = async () => { throw new BrowserControllerError('browser_cdp_timeout', 'browser CDP method Page.getFrameTree timed out after 5000ms'); };
  await assert.rejects(navigate(), { code: 'browser_cdp_timeout' });
}, { realCdp: true }));

test('Back to a slow page of a restored tab keeps the browser running', () => using(async ({ host, connection }) => {
  const other = await host.request({ op: 'open', url: 'https://example.com/other' });
  const opened = await host.request({ op: 'open', url: 'https://example.com/current' });
  const tab = host.tabs.get(opened.tab_id), generation = host.generation, send = connection.send;
  host.tabHistory.restoreTab(tab.tab_id, { history_back: ['https://slow.example/'], history_forward: [] });
  host.tabHistory.noteTabCreated(tab.tab_id, 'https://example.com/current');
  let asked = 0;
  connection.send = async (method, params, session) => {
    if (method === 'Page.getNavigationHistory') return { currentIndex: 0, entries: [{ id: 1, url: 'https://example.com/current' }] };
    if (method === 'Page.navigate') { asked++; throw new BrowserControllerError('browser_cdp_timeout', 'browser CDP method Page.navigate timed out after 5000ms'); }
    return send(method, params, session);
  };
  const reply = await host.request({ op: 'input', tab_id: tab.tab_id, generation, document_id: tab.document_id, input: { kind: 'key', key: 'BrowserBack' } });
  assert.equal(reply.still_loading, true);
  assert.equal(asked, 1);
  assert.equal(host.generation, generation, 'a slow server never restarts the browser');
  assert.ok(host.tabs.has(other.tab_id));
  assert.deepEqual(host.tabHistory.serialize(tab.tab_id, 'https://slow.example/').forward, ['https://example.com/current'], 'the step back counts');
}, { realCdp: true }));

// MP-08/MP-10 (review #1009 @ec754ee48 P2): a redirect commits another address; the navigation reply,
// the saved Tab and later tab-scoped reads report the committed URL, not the requested one.
test('MP-08/MP-10 navigate reports the committed URL after a redirect', () => using(async ({ host, pages }) => {
  const opened = await host.request({ op: 'open', url: 'about:blank' });
  const target = host.tabs.get(opened.tab_id).target_id;
  host.browser.navigate = async ({ target_id, url }) => { pages.set(target_id, { url: 'https://example.com/landed', document_id: 'doc-next' }); return { target_id, document_id: 'doc-next', url }; };
  const result = await host.request({ op: 'navigate', tab_id: opened.tab_id, generation: opened.generation, url: 'https://example.com/next' });
  assert.equal(result.tabs.find(entry => entry.tab_id === opened.tab_id).url, 'https://example.com/landed');
  assert.equal(host.tabs.get(opened.tab_id).url, 'https://example.com/landed');
  assert.equal((await host.displayTarget({ generation: opened.generation, tab_id: opened.tab_id })).url, 'https://example.com/landed');
  assert.equal(pages.get(target).document_id, 'doc-next');
}));

// r55: a selection note names its Tab and reads only that Tab live. The all-tab reconcile behind it waited for a
// parsing page's renderer (5 s CDP timeouts, 6-24 s per note) while the kernel held its backend for the request.
for (const op of ['note_selection']) test(`MP-08/MP-10/MP-11 ${op} reads only its own Tab`, () => using(async ({ host }) => {
  const opened = await host.request({ op: 'open', url: 'about:blank' });
  const browser = host.browser, reconcile = browser.reconcile;
  let reconciles = 0;
  browser.reconcile = async (...args) => { reconciles++; return reconcile(...args); };
  browser.observeNote = async () => ({ quote: 'q' });
  const result = await host.request({ op, tab_id: opened.tab_id, generation: opened.generation, observed_by: 'terminal:fixture' });
  assert.equal(reconciles, 0, 'no all-tab reconcile');
  assert.deepEqual(result.observation, { quote: 'q' });
}));

// MP-08/MP-10 (review #1009 P2): the kernel's navigate/subscribe preflight names its Tab and reads only that
// Tab live; an all-tab reconcile waits for every busy page and held the controller lock meanwhile.
test('MP-08/MP-10 a tab-scoped state preflight reads only its own Tab', () => using(async ({ host }) => {
  const opened = await host.request({ op: 'open', url: 'about:blank' });
  const browser = host.browser, reconcile = browser.reconcile;
  let reconciles = 0;
  browser.reconcile = async (...args) => { reconciles++; return reconcile(...args); };
  const state = await host.request({ op: 'state', tab_id: opened.tab_id, generation: opened.generation });
  assert.equal(reconciles, 0, 'no all-tab reconcile');
  assert.ok(state._observation > opened._observation, 'a newer observation for the kernel ledger');
  assert.ok(state.tabs.some(tab => tab.tab_id === opened.tab_id));
  await assert.rejects(host.request({ op: 'state', tab_id: 'host-tab-unknown', generation: opened.generation }), error => error.code === 'user_domain_stale_reference');
  await host.request({ op: 'state' }); assert.equal(reconciles, 1, 'a client state read keeps its reconcile');
}));

// MP-08/MP-10 (BROWSER-UX-14, native tab strip): the internal keepalive lives in a strip-less popup window, so
// Chrome's own tab strip shows only the person's Tabs; the launch tab is closed and new Tabs open in a tabbed window.
test('MP-08/MP-10 the keepalive is a popup window outside the native tab strip', () => using(async ({ host, connection, sent }) => {
  const opened = await host.request({ op: 'open', url: 'about:blank' });
  assert.equal(fixture.popups.length, 1, 'one keepalive popup');
  assert.equal(host.keepaliveTarget, fixture.popups[0]);
  assert.equal(sent.find(call => call.method === 'Runtime.evaluate' && call.params.expression.includes("'popup")).params.userGesture, true);
  const { targetInfos } = await connection.send('Target.getTargets');
  assert.deepEqual(targetInfos.map(t => t.targetId).sort(), [fixture.popups[0], host.tabs.get(opened.tab_id).target_id].sort(), 'the launch tab is closed');
  assert.ok(!opened.tabs.some(tab => tab.target_id === fixture.popups[0]));
}));

// r54 (first video 8-13 s after native_admitted): any host browser op that takes over a second is named in the timing log.
test('MP-08/MP-10 opt-in timing names a slow host browser op and only a slow one', () => using(async ({ host }, root) => {
  const before = process.env.CHARIOX_BROWSER_DISPLAY_TIMING; process.env.CHARIOX_BROWSER_DISPLAY_TIMING = '1';
  try {
    const request = host.request.bind(host);
    host.request = async params => params.op === 'display_credit' ? new Promise(resolve => setTimeout(resolve, 1100, {})) : request(params);
    await host.handle({ id: 1, method: 'host.browser', params: { op: 'display_credit' } });
    await host.handle({ id: 2, method: 'host.browser', params: { op: 'screenshot', format: 'png' } }).catch(() => {});
    host.timing.flush();
    const stages = (await readFile(path.join(root, 'display-timing.jsonl'), 'utf8')).trim().split('\n').map(line => JSON.parse(line).stage);
    assert.deepEqual(stages.filter(stage => stage.startsWith('host_op_slow')), ['host_op_slow display_credit']);
  } finally { if (before === undefined) delete process.env.CHARIOX_BROWSER_DISPLAY_TIMING; else process.env.CHARIOX_BROWSER_DISPLAY_TIMING = before; }
}));

// MP-08/MP-10: opt-in timing names Tab lifecycle ops with fixed labels (New tab / typed URL attribution).
test('MP-08/MP-10 opt-in timing labels Tab lifecycle ops', () => using(async ({ host }, root) => {
  const before = process.env.CHARIOX_BROWSER_DISPLAY_TIMING; process.env.CHARIOX_BROWSER_DISPLAY_TIMING = '1';
  try {
    const opened = (await host.handle({ id: 1, method: 'host.browser', params: { op: 'open', url: 'about:blank' } })).result;
    await host.handle({ id: 2, method: 'host.browser', params: { op: 'state', tab_id: opened.tab_id, generation: opened.generation } });
    host.timing.flush();
    const stages = (await readFile(path.join(root, 'display-timing.jsonl'), 'utf8')).trim().split('\n').map(line => JSON.parse(line).stage);
    assert.ok(stages.includes('host_op open')); assert.ok(stages.includes('host_op state tab'));
  } finally { if (before === undefined) delete process.env.CHARIOX_BROWSER_DISPLAY_TIMING; else process.env.CHARIOX_BROWSER_DISPLAY_TIMING = before; }
}));

// MP-08/MP-10 (real site html.spec.whatwg.org): a viewer's mirror credit on a huge page was cancelled by its
// caller and the host stopped the whole browser (every Tab) as if input had been cut mid-dispatch. A cancelled
// read-only observation leaves the browser running; cancelled input still stops it (b220 tests above).
test('MP-08/MP-10 a cancelled read-only observation does not stop the browser', () => using(async ({ host, chromium }) => {
  const mirror = process.env.CHARIOX_KERNEL_BROWSER_MIRROR; process.env.CHARIOX_KERNEL_BROWSER_MIRROR = '1';
  try {
  const opened = await host.request({ op: 'open', url: 'about:blank' });
  for (const params of [{ op: 'state' }, { op: 'mirror_next', subscription_id: 'gone', generation: opened.generation, after_sequence: 0, wait_ms: 2000 }, { op: 'snapshot', tab_id: opened.tab_id, generation: opened.generation }]) {
    const cancel = new AbortController();
    const pending = host.handle({ id: 7, method: 'host.browser', params }, { signal: cancel.signal });
    cancel.abort(); // the caller goes away while the read is in flight
    const reply = await pending;
    assert.equal(reply.error?.code, 'browser_action_cancelled', params.op);
    assert.ok(chromium.child && host.browser, `${params.op}: the browser keeps running`);
  }
  assert.equal((await host.request({ op: 'state' })).tabs.length, 1);
  } finally { if (mirror === undefined) delete process.env.CHARIOX_KERNEL_BROWSER_MIRROR; else process.env.CHARIOX_KERNEL_BROWSER_MIRROR = mirror; }
}));

// Row 745 review: Settings' site list and Sign out never dispatch page input. A cancelled one (the Settings connection
// retired) must not reset the browser and close every Tab, whether it was cancelled while queued or while it ran.
test('Row 745 a cancelled signed_in_sites or sign_out_site never stops the browser', () => using(async ({ host, chromium, connection, sent }) => {
  const opened = await host.request({ op: 'open', url: 'https://a.example/' });
  for (const params of [{ op: 'signed_in_sites' }, { op: 'sign_out_site', site: 'github.com' }]) {
    const cancel = new AbortController();
    connection.beforeSend = async method => {
      if (method === 'Storage.getCookies') { cancel.abort(); assertNotCancelled(cancel.signal); }
    };
    const reply = await host.handle({ id: 9, method: 'host.browser', params }, { signal: cancel.signal });
    connection.beforeSend = null;
    assert.equal(reply.error?.code, 'browser_action_cancelled', params.op);
    assert.ok(chromium.child && host.browser, `${params.op}: the browser keeps running`);
    assert.equal(host.generation, opened.generation, `${params.op}: the browser was not reset`);
  }

  // Queued behind a person's input: Sign out is cancelled before it runs and never reaches the browser.
  const input = new PassThrough(), output = new PassThrough();
  const lines = readline.createInterface({ input: output }), waiters = new Map();
  lines.on('line', line => { const reply = JSON.parse(line); waiters.get(reply.id)?.resolve(reply); });
  const server = new BrowserControllerStdioServer({ input, output, scheduleRequest: scheduleHostRequest, handleRequest: (request, options) => host.handle(request, options) });
  const running = server.run();
  const rpc = (id, method, params) => {
    const result = Promise.withResolvers(); waiters.set(id, result);
    input.write(`${JSON.stringify({ id, method, params })}\n`);
    return result.promise;
  };
  const entered = Promise.withResolvers(), release = Promise.withResolvers();
  connection.beforeSend = async method => { if (method === 'Page.getFrameTree') { entered.resolve(); await release.promise; } };
  try {
    const typing = rpc(1, 'host.browser', { op: 'input', tab_id: opened.tab_id, generation: opened.generation,
      document_id: opened.tabs[0].document_id, input: { kind: 'text', text: 'synthetic' } });
    await entered.promise;
    const signOut = rpc(2, 'host.browser', { op: 'sign_out_site', site: 'github.com' });
    assert.equal((await rpc(3, 'browser.cancel', { request_id: 2 })).result.accepted, true);
    release.resolve();
    await typing;
    assert.equal((await signOut).error?.code, 'browser_action_cancelled');
    assert.equal(sent.filter(call => call.method === 'Network.deleteCookies').length, 0);
    assert.ok(chromium.child && host.browser, 'the browser keeps running');
    assert.equal(host.generation, opened.generation);
    assert.equal((await host.request({ op: 'state' })).tabs.length, 1);
  } finally { release.resolve(); connection.beforeSend = null; input.end(); await running; lines.close(); output.end(); }
}));

// MP-08/MP-10 (live overflow drill): Chrome lists targets most-recently-active first, so the strip reordered
// on every activation and a New tab could land before existing Tabs. Tabs keep their order; new ones append.
test('MP-08/MP-10 Tabs keep their order and new Tabs are appended', () => using(async ({ host }) => {
  const a = await host.request({ op: 'open', url: 'https://a.example/' });
  const b = await host.request({ op: 'open', url: 'https://b.example/' });
  const browser = host.browser, reconcile = browser.reconcile;
  browser.reconcile = async (...args) => { const state = await reconcile(...args); return { ...state, tabs: [...state.tabs].reverse() }; };
  const c = await host.request({ op: 'open', url: 'https://c.example/' });
  const order = (await host.request({ op: 'state' })).tabs.map(tab => tab.tab_id);
  assert.deepEqual(order, [a.tab_id, b.tab_id, c.tab_id]);
}));

// MP-11 (BROWSER-UX-14 lockdown): behind the kernel's managed policies, the host closes a Tab
// that reaches a blocked scheme without the policy's refusal page.
test('MP-11 the host allows downloads and closes Tabs on blocked schemes only', () => using(async ({ host, handlers, sent, connection, pages }) => {
  await host.request({ op: 'open', url: 'about:blank' });
  // Miguel 2026-10-15: no CDP download deny (r8 live drill: it also cancelled the Web Store package
  // of an extension the person adds); Chrome's settings/internal pages and DevTools stay open.
  assert(!sent.some(call => call.method === 'Browser.setDownloadBehavior' && call.params.behavior === 'deny'), 'downloads stay allowed in the managed spool');
  const send = connection.send;
  connection.send = async (method, params, session) => method === 'DOM.getDocument'
    ? { root: { nodeId: 1, documentURL: session === 'refused' ? 'chrome-error://chromewebdata/' : params.url } }
    : method === 'Target.attachToTarget' ? { sessionId: params.targetId === 'policy-refused' ? 'refused' : 'live' } : send(method, params, session);
  const emit = async (method, targetInfo) => { for (const handler of [...handlers]) handler({ method, params: { targetInfo } }); await new Promise(resolve => setTimeout(resolve, 10)); };
  const before = sent.length, closed = () => sent.slice(before).filter(call => call.method === 'Target.closeTarget').map(call => call.params.targetId);
  await emit('Target.targetInfoChanged', { targetId: 'settings', type: 'page', url: 'chrome://settings/' });
  await emit('Target.targetCreated', { targetId: 'devtools', type: 'page', url: 'devtools://devtools/bundled/devtools_app.html' });
  await emit('Target.targetInfoChanged', { targetId: 'file', type: 'page', url: 'file:///etc/hostname' });
  await emit('Target.targetInfoChanged', { targetId: 'policy-refused', type: 'page', url: 'chrome://extensions/' });
  await emit('Target.targetCreated', { targetId: 'ntp', type: 'page', url: 'chrome://newtab/' });
  await emit('Target.targetCreated', { targetId: 'omnibox', type: 'browser_ui', url: 'chrome://omnibox-popup.top-chrome/' });
  await emit('Target.targetInfoChanged', { targetId: 'site', type: 'page', url: 'https://example.com/' });
  assert.deepEqual(closed(), ['file']);
  assert(pages.size > 0);
}));

// MP-08/MP-11 (Miguel 19:54Z): the kernel's opener ledger names agent Tabs; the host groups them by target.
test('MP-08 agent Tabs named by the kernel are grouped by target; the rest stay ungrouped', () => using(async ({ host }) => {
  const a = await host.request({ op: 'open', url: 'https://example.com/' });
  const b = await host.request({ op: 'open', url: 'https://example.org/' });
  const synced = [];
  host.tabGroups = { sync: async groups => synced.push(groups) };
  const reply = await host.handle({ id: 1, method: 'host.browser', params: { op: 'state', _tab_groups: [{ tab_id: b.tab_id, label: 'Mara' }, { tab_id: 'gone', label: 'Ghost' }] } });
  assert.equal(reply.ok, true);
  await new Promise(resolve => setTimeout(resolve, 0));
  assert.deepEqual(synced, [[{ label: 'Mara', target_ids: [host.tabs.get(b.tab_id).target_id], mark: '●' }]]);
  assert.notEqual(host.tabs.get(a.tab_id).target_id, host.tabs.get(b.tab_id).target_id);
}));

// MP-08/MP-10/MP-11 (BROWSER-UX-14): a viewer learns the band's window epoch and the
// natively active Tab from state; it never names a window itself.
test('MP-08 state projects the bound Chrome window epoch and its natively active Tab', () => using(async ({ host }) => {
  const display = process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;
  process.env.CHARIOX_KERNEL_BROWSER_DISPLAY = '1';
  try {
  await host.request({ op: 'open', url: 'https://example.com/' });
  const b = await host.request({ op: 'open', url: 'https://example.org/' });
  host.chromeWindows.bound = null;
  assert.equal((await host.request({ op: 'state' })).chrome_window, null, 'no binding, no band');
  let current = true;
  host.chromeWindows.bound = { tabbed: { window_generation: 7, isCurrent: () => current }, auxiliary: [] };
  host.tabGroups = { active: async () => host.tabs.get(b.tab_id).target_id };
  // MP-11: without the managed lockdown a page can enter same-size fullscreen and its pixels reach the band crop.
  host.chromium.policy = 'unavailable';
  assert.equal((await host.request({ op: 'state' })).chrome_window, null, 'no band without the managed lockdown');
  host.chromium.policy = 'managed';
  assert.deepEqual((await host.request({ op: 'state' })).chrome_window, { window_generation: 7, active_tab_id: b.tab_id, auxiliary: [] });
  host.chromeWindows.auxiliaryState = () => [{ auxiliary_id: 4, x: 1000, y: 70, width: 248, height: 400 }];
  assert.deepEqual((await host.request({ op: 'state' })).chrome_window.auxiliary, [{ auxiliary_id: 4, x: 1000, y: 70, width: 248, height: 400 }], 'protocol 530: the band window\'s popups');
  delete host.chromeWindows.auxiliaryState;
  process.env.CHARIOX_KERNEL_BROWSER_DISPLAY = '0';
  assert.equal((await host.request({ op: 'state' })).chrome_window, null, 'no band is offered when display is disabled');
  process.env.CHARIOX_KERNEL_BROWSER_DISPLAY = '1';
  current = false;
  assert.equal((await host.request({ op: 'state' })).chrome_window, null, 'a retired window is not offered');
  } finally { if (display === undefined) delete process.env.CHARIOX_KERNEL_BROWSER_DISPLAY; else process.env.CHARIOX_KERNEL_BROWSER_DISPLAY = display; }
}));

// MP-08/MP-10/MP-11 (review #1016 P1): Chrome's own strip, wheel or shortcuts (or any actor) can show another
// existing Tab in the one window. A whole-page native source of the previous Tab must stop publishing and
// accepting input before then, or Tab B's pixels (e.g. a Vault-filled field outside A's masks) go out as A's.
test('MP-11 an existing-Tab switch retires the previous Tab\'s whole-page native capture', () => using(async ({ host }) => {
  const { LinuxCapture } = await import('./kernel-browser-native.mjs');
  const a = await host.request({ op: 'open', url: 'https://example.com/' });
  const b = await host.request({ op: 'open', url: 'https://example.org/' });
  const target = id => host.tabs.get(id).target_id;
  let active = target(a.tab_id);
  host.tabGroups = { active: async () => active };
  await host.request({ op: 'state' });
  const stream = () => {
    const claim = host.foreground.claim(a.tab_id), events = [];
    const source = Object.assign(Object.create(LinuxCapture.prototype), { closed: false, allowed: () => host.foreground.holds(a.tab_id, claim), close: async () => { events.push('retired'); } });
    host.compositors.set(a.tab_id, { ready: Promise.resolve(source), source, document: host.tabs.get(a.tab_id).document_id });
    return { source, events };
  };
  // 1. The person clicks Tab B in the band: retired before the click reaches Chrome.
  let { source, events } = stream();
  const band = { surface: 'browser_chrome', isCurrent: () => true, click: async () => { events.push(source.allowed() ? 'click while A publishes' : 'click'); active = target(b.tab_id); return true; } };
  await host.arbiter.input({ stream: { regionSource: band }, command: { tab_id: a.tab_id, document_id: host.tabs.get(a.tab_id).document_id, generation: host.generation, input: { kind: 'click', x: 300, y: 20 } } });
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(events, ['click', 'retired']);
  assert.equal(host.compositors.has(a.tab_id), false);
  // 2. Another actor activates B (Ctrl+Tab in Chrome, a page's window.focus): the next observation retires A's source.
  active = target(a.tab_id); await host.request({ op: 'state' });
  ({ source, events } = stream());
  active = target(b.tab_id);
  await host.request({ op: 'state' });
  assert.equal(source.allowed(), false, 'A\'s claim is gone once B is the active Tab');
  assert.deepEqual(events, ['retired']);
}));

// Review #1016 @f0ccdb5c2 P1: a switch outside the browser's own paths (the Computer surface's Ctrl+Tab)
// does not reconcile. Before any state poll, A's whole-page readback and native input must already stop.
test('MP-11 an out-of-band Tab switch stops whole-page native readback and input before any state poll', () => using(async ({ host }) => {
  const { LinuxCapture } = await import('./kernel-browser-native.mjs');
  const a = await host.request({ op: 'open', url: 'https://example.com/' });
  const b = await host.request({ op: 'open', url: 'https://example.org/' });
  const tabA = host.tabs.get(a.tab_id);
  let active = tabA.target_id;
  host.tabGroups = { active: async () => active };
  await host.request({ op: 'state' });
  assert.equal(await host.nativeFront(tabA), true);
  active = host.tabs.get(b.tab_id).target_id; // Ctrl+Tab through the Computer surface: no reconcile
  assert.equal(await host.nativeFront(tabA), false, 'live authority, not the last observation');
  host.tabGroups = null;
  assert.equal(await host.nativeFront(tabA), false, 'no live answer: fail closed');
  host.tabGroups = { active: async () => active };
  // The real publish loop refuses the readback before masks, encoder offers or delivery.
  const published = [];
  const source = Object.assign(Object.create(LinuxCapture.prototype), { closed: false, attested: true, listeners: new Set([frame => published.push(frame)]),
    connection:{},timing:()=>{},regionRevision:0,regions:{guard:{},beforeAt:0,regions:async()=>[],retire(){}},
    pending: { captured_ms:1,get pixels(){assert.fail('inactive Tab pixels must not be read');},release() {} }, valid: () => !source.closed, validateCurrent: () => host.nativeFront(tabA), fence() { this.closed = true; this.pending = null; } });
  await source.publish();
  assert.equal(source.closed, true); assert.deepEqual(published, []);
  // Native input of the retired foreground falls back instead of clicking into Tab B.
  const clicks = [];
  const owned = Object.assign(Object.create(LinuxCapture.prototype), { attested: true, closed: false, valid: () => true, click: (x, y) => (clicks.push([x, y]), true) });
  host.compositors.set(a.tab_id, { ready: Promise.resolve(owned), source: owned, document: tabA.document_id });
  host.displays.set('whole-a', { subscription_id: 'whole-a', tab_id: a.tab_id, observed_by: 'terminal:test', expires: Date.now() + 60_000, close: async () => {} });
  await host.handle({ id: 9, method: 'host.browser', params: { op: 'input', tab_id: a.tab_id, generation: a.generation, document_id: tabA.document_id, input: { kind: 'click', x: 5, y: 5 }, _display_input: true, observed_by: 'terminal:test' } });
  assert.deepEqual(clicks, [], 'no native click while Tab B is in front');
  host.displays.delete('whole-a'); host.compositors.delete(a.tab_id);
}));

// MP-08/MP-10/MP-11: authorised input is not model-visible data. A DOM mirror does not need a video lease to drag.
test('MP-08/MP-10/MP-11 authorised page drags work for agents and mirror-only viewers', () => using(async ({ host, sent }) => {
  const opened = await host.request({ op: 'open', url: 'https://example.com/' }), tab = host.tabs.get(opened.tab_id);
  const drag = extra => host.request({ op: 'input', tab_id: opened.tab_id, generation: host.generation, document_id: tab.document_id, input: { kind: 'drag', x: 10, y: 10, to_x: 200, to_y: 12 }, ...extra });
  const presses = () => sent.filter(x => x.method === 'Input.dispatchMouseEvent' && x.params?.type === 'mousePressed').length;
  await drag({ _agent_input: true });
  await drag({ focused_agent: 'agent-a', _display_input: true, observed_by: 'terminal:test' });
  await drag({ _display_input: true, observed_by: 'terminal:test' });
  assert.equal(presses(), 3, 'the existing input grant and document fence admit every authorised caller');
  await assert.rejects(host.request({op:'input',tab_id:opened.tab_id,generation:host.generation,document_id:'retired',input:{kind:'drag',x:10,y:10,to_x:200,to_y:12}}), error=>error.code==='user_domain_stale_reference');
  assert.equal(presses(), 3, 'retired document coordinates are still refused before dispatch');
}));

// MP-11 (Miguel 2026-10-15): the person manages extensions as in any Chrome; an agent cannot open the
// Web Store or chrome://extensions, nor act on such a Tab (installs come later through /sudo).
test('MP-11 agents cannot reach extension management; the person can', () => using(async ({ host }) => {
  const refused = { message: /extension_management_not_granted/ };
  for (const flags of [{ _agent_input: true }, { focused_agent: 'agent-a' }]) {
    await assert.rejects(host.handle({ id: 1, method: 'host.browser', params: { op: 'open', url: 'https://chromewebstore.google.com/detail/x/abc', ...flags } }).then(r => { if (!r.ok) throw new Error(r.error?.message ?? r.error); return r; }), refused);
    await assert.rejects(host.handle({ id: 2, method: 'host.browser', params: { op: 'open', url: 'chrome://extensions/', ...flags } }).then(r => { if (!r.ok) throw new Error(r.error?.message ?? r.error); return r; }), refused);
  }
  const mine = await host.request({ op: 'open', url: 'https://example.com/' });
  const agent = { _agent_input: true };
  await assert.rejects(host.handle({ id: 3, method: 'host.browser', params: { op: 'navigate', tab_id: mine.tab_id, generation: mine.generation, url: 'chromewebstore.google.com', ...agent } }).then(r => { if (!r.ok) throw new Error(r.error?.message ?? r.error); return r; }), refused);
  await host.request({ op: 'navigate', tab_id: mine.tab_id, generation: mine.generation, url: 'https://chromewebstore.google.com/' });
  const tab = host.tabs.get(mine.tab_id);
  await assert.rejects(host.handle({ id: 4, method: 'host.browser', params: { op: 'input', tab_id: mine.tab_id, generation: host.generation, document_id: tab.document_id, input: { kind: 'click', x: 10, y: 10 }, ...agent } }).then(r => { if (!r.ok) throw new Error(r.error?.message ?? r.error); return r; }), refused, 'an agent cannot click Add to Chrome');
}));

// MP-08/MP-10/MP-11 (protocol 530/138): the public Browser state keys are the hashed
// Rust fixture's; a new key needs a protocol bump and a new fixture.
test('MP-08 public Browser state keys match the protocol 937 fixture', () => using(async ({ host }) => {
  const fixture = JSON.parse(await readFile(new URL('../../src/local/api/tests/protocol_shapes/browser-header-937.json', import.meta.url), 'utf8'));
  const display = process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;
  process.env.CHARIOX_KERNEL_BROWSER_DISPLAY = '1';
  try {
    const tab = await host.request({ op: 'open', url: 'https://example.com/' });
    host.chromeWindows.bound = { tabbed: { window_generation: 3, isCurrent: () => true }, auxiliary: [] };
    host.tabGroups = { active: async () => host.tabs.get(tab.tab_id).target_id };
    host.chromium.policy = 'managed';
    const state = await host.request({ op: 'state' });
    assert.deepEqual(Object.keys(state).filter(key => !key.startsWith('_')).sort(), fixture.state_keys);
    assert.deepEqual(Object.keys(state.chrome_window).sort(), fixture.chrome_window_keys);
    host.chromeWindows.auxiliaryState = () => [{ auxiliary_id: 1, x: 0, y: 0, width: 2, height: 2 }];
    assert.deepEqual(Object.keys((await host.request({ op: 'state' })).chrome_window.auxiliary[0]).sort(), fixture.auxiliary_keys);
    delete host.chromeWindows.auxiliaryState;
    assert(fixture.browser_lockdown.includes(state.browser_lockdown));
  } finally { if (display === undefined) delete process.env.CHARIOX_KERNEL_BROWSER_DISPLAY; else process.env.CHARIOX_KERNEL_BROWSER_DISPLAY = display; }
}));

// MP-11 (Ubuntu >= 23.10 without the Setup's AppArmor profile): a browser without its
// managed policies says so to every viewer, not only in the kernel log.
test('MP-11 state reports whether the managed browser policies apply', () => using(async ({ host }) => {
  await host.request({ op: 'open', url: 'https://example.com/' });
  host.chromium.policy = 'managed';
  assert.equal((await host.request({ op: 'state' })).browser_lockdown, 'managed');
  host.chromium.policy = 'unavailable';
  assert.equal((await host.request({ op: 'state' })).browser_lockdown, 'unavailable');
}));

// MP-08/MP-10/MP-11: native display density never applies to the owned 1x Computer desktop.
test('MP-08 Browser display keeps the owned Computer desktop page at desktop density', () => {
  const before = process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;
  process.env.CHARIOX_KERNEL_BROWSER_DISPLAY = '1';
  try {
    const host = chromium => new KernelBrowserHost('/nonexistent', { chromium, browserFactory: () => null });
    assert.equal(host({}).viewport().device_scale_factor, 2);
    assert.equal(host({ desktop: { binding() {} } }).viewport().device_scale_factor, 1);
  } finally {
    if (before === undefined) delete process.env.CHARIOX_KERNEL_BROWSER_DISPLAY; else process.env.CHARIOX_KERNEL_BROWSER_DISPLAY = before;
  }
});

// MP-08/MP-10/MP-11: projected state and capture use one canonical desktop.
test('MP-08 owned desktop state reports the viewport used by the actual controller',()=>{
 const before=process.env.CHARIOX_KERNEL_BROWSER_MIRROR;process.env.CHARIOX_KERNEL_BROWSER_MIRROR='1';
 const host=new KernelBrowserHost('/nonexistent',{chromium:{desktop:{binding(){}}},browserFactory:()=>null});
 try{assert.deepEqual(host.tabState().viewport,host.viewport())}
 finally{host.mirror.clear();if(before===undefined)delete process.env.CHARIOX_KERNEL_BROWSER_MIRROR;else process.env.CHARIOX_KERNEL_BROWSER_MIRROR=before}
});

// MP-08/MP-10: a mirror-only private renderer keeps its native density.
test('MP-08 private mirrored controller viewport does not depend on video',()=>{
 const mirror=process.env.CHARIOX_KERNEL_BROWSER_MIRROR,video=process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;
 process.env.CHARIOX_KERNEL_BROWSER_MIRROR='1';process.env.CHARIOX_KERNEL_BROWSER_DISPLAY='0';
 const host=new KernelBrowserHost('/nonexistent',{chromium:{},browserFactory:()=>null});
 try{
  const viewport=host.viewport();assert.equal(viewport.device_scale_factor,2);
  process.env.CHARIOX_KERNEL_BROWSER_DISPLAY='1';assert.deepEqual(host.viewport(),viewport);
 }finally{host.mirror.clear();if(mirror===undefined)delete process.env.CHARIOX_KERNEL_BROWSER_MIRROR;else process.env.CHARIOX_KERNEL_BROWSER_MIRROR=mirror;if(video===undefined)delete process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;else process.env.CHARIOX_KERNEL_BROWSER_DISPLAY=video}
});

test('MP-08/MP-11 native band lifetime survives closing its original page Tab',()=>using(async({host})=>{
 const a=await host.request({op:'open',url:'about:blank'});await host.request({op:'open',url:'about:blank'});
 let closed=0;
 host.displays.set('window-band',{subscription_id:'window-band',tab_id:a.tab_id,expires:Date.now()+60_000,regionTarget:{kind:'browser_chrome'},invalidate(){},close:async()=>{closed++;}});
 await host.request({op:'close',tab_id:a.tab_id,generation:a.generation});
 assert.equal(closed,0,'only the owner window retirement closes the band');assert(host.displays.has('window-band'));
}));

// MP-08/MP-10/MP-11 step4: real credit/DisplayStream path, not empty-credit shortcut.
test('MP-10 delivered native frames perform zero CDP calls after document admission',()=>using(async({host,sent})=>{
 const {displayCredit}=await import('./kernel-browser-display-credit.mjs');
 const {DisplayStream}=await import('./kernel-browser-display.mjs');
 const opened=await host.request({op:'open',url:'about:blank'}),tab=opened.tabs[0];
 await host.displayTarget({tab_id:tab.tab_id,generation:opened.generation},true);
 const source={native:true,attested:true,regionRevision:0,policy:host.protection,closed:false,allowed:()=>true,sample:()=>sample,valid:()=>true,close:async()=>{}};
 let sample={serial:1,document_id:tab.document_id,tab_id:tab.tab_id,raw:{},width:1280,height:800,motion:true,data_base64:'signature',encoded:{key:true,data_base64:'YWJj'}};
 const stream=new DisplayStream({subscription_id:'delivered',tab_id:tab.tab_id,codec:'avc1.420033',device_scale_factor:1,bitrate:8_000_000,dependencies:true},{encoder:{close:async()=>{}},wait:async()=>{}});
 const refiner={request:()=>null,invalidate(){},close:async()=>{}};
 const producer={source,frames:[sample],take:()=>producer.frames.shift(),feedback(){},retireUnsent(){},invalidate(){},close:async()=>{}};
 Object.assign(stream,{compositorRegionRevision:0,refiner,refinerDocument:tab.document_id,producer});
 host.compositors.set(tab.tab_id,{document:tab.document_id,source,ready:Promise.resolve(source)});
 // The first frame has no base: its recovery invalidation must keep this pre-encoded key available.
 stream.invalidate=()=>{stream.previous=null;stream.exact=false;stream.document_id=null;};
 try{
  const before=sent.length;
  for(let serial=1;serial<=3;serial++){
   sample={...sample,serial,data_base64:`signature${serial}`};producer.frames=[sample];
   const reply=await displayCredit(host,stream,{generation:opened.generation,after_sequence:stream.sequence,push:{congested:false}});
   assert.equal(reply.frame_sent,true);assert.equal(reply.display_frame.kind,'video');
  }
  assert.deepEqual(sent.slice(before).map(r=>r.method),[],'MP-10: zero calls per delivered frame');
 }finally{await stream.close();}
}));

for(const change of ['navigation','protection'])test(`MP-11 ${change} between native readback and commit discards the frame`,()=>using(async({host,handlers,pages})=>{
 const {displayCredit}=await import('./kernel-browser-display-credit.mjs');
 const {DisplayStream}=await import('./kernel-browser-display.mjs');
 const opened=await host.request({op:'open',url:'about:blank'}),tab=host.tabs.get(opened.tab_id);
 await host.displayTarget({tab_id:tab.tab_id,generation:opened.generation},true);
 const sample={serial:1,document_id:tab.document_id,tab_id:tab.tab_id,raw:{},width:1280,height:800,motion:true,data_base64:'signature',encoded:{key:true,data_base64:'YWJj'}};
 const source={native:true,attested:true,regionRevision:0,policy:host.protection,closed:false,allowed:()=>true,sample:()=>sample,valid:()=>true,close:async()=>{}};
 const producer={source,frames:[sample],feedback(){},retireUnsent(){},invalidate(){},close:async()=>{},take:()=>{
  if(change==='navigation'){
   pages.get(tab.target_id).document_id='next';
   for(const handler of handlers)handler({method:'Page.frameNavigated',sessionId:`session-${tab.target_id}`,params:{frame:{id:'frame',loaderId:'next'}}});
  }else source.regionRevision++;
  return sample;
 }};
 const stream=new DisplayStream({subscription_id:'retired',tab_id:tab.tab_id,codec:'avc1.420033',device_scale_factor:1,bitrate:8_000_000,dependencies:true},{encoder:{close:async()=>{}},wait:async()=>{}});
 Object.assign(stream,{compositorRegionRevision:0,refinerDocument:tab.document_id,refiner:{request:()=>null,invalidate(){},close:async()=>{}},producer});
 stream.invalidate=()=>{stream.previous=null;stream.exact=false;stream.document_id=null;};
 host.compositors.set(tab.tab_id,{document:tab.document_id,source,ready:Promise.resolve(source)});
 try{const reply=await displayCredit(host,stream,{generation:opened.generation,after_sequence:0,push:{congested:false}});assert.equal(reply.frame_sent,false);assert.equal(stream.sequence,0,'no stale frame committed');}finally{await stream.close();}
}));

for(const completion of ['Page.frameStoppedLoading','Page.frameNavigated'])test(`MP-10 pending native load is transient and resumes after ${completion}`,()=>using(async({host,sent,handlers})=>{
 const {displayCredit}=await import('./kernel-browser-display-credit.mjs');
 const {DisplayStream}=await import('./kernel-browser-display.mjs');
 const opened=await host.request({op:'open',url:'about:blank'}),tab=host.tabs.get(opened.tab_id);
 await host.displayTarget({tab_id:tab.tab_id,generation:opened.generation},true);
 const source={native:true,attested:true,regionRevision:0,policy:host.protection,closed:false,allowed:()=>true,sample:()=>sample,valid:()=>true,close:async()=>{}};
 let sample={serial:1,document_id:tab.document_id,tab_id:tab.tab_id,raw:{},width:1280,height:800,motion:true,data_base64:'signature',encoded:{key:true,data_base64:'YWJj'}};
 const stream=new DisplayStream({subscription_id:'delivered',tab_id:tab.tab_id,codec:'avc1.420033',device_scale_factor:1,bitrate:8_000_000,dependencies:true},{encoder:{close:async()=>{}},wait:async()=>{}});
 const refiner={request:()=>null,invalidate(){},close:async()=>{}};
 const producer={source,frames:[sample],take:()=>producer.frames.shift(),feedback(){},retireUnsent(){},invalidate(){},close:async()=>{}};
 Object.assign(stream,{compositorRegionRevision:0,refiner,refinerDocument:tab.document_id,producer});
 host.compositors.set(tab.tab_id,{document:tab.document_id,source,ready:Promise.resolve(source)});
 // The first frame has no base: its recovery invalidation must keep this pre-encoded key available.
 stream.invalidate=()=>{stream.previous=null;stream.exact=false;stream.document_id=null;};
 try{
  const emit=(method,params)=>{for(const handler of handlers)handler({method,params,sessionId:`session-${tab.target_id}`});};
  emit('Page.frameStartedLoading',{frameId:'frame'});
  for(let credit=0;credit<8;credit++){
   const reply=await displayCredit(host,stream,{generation:opened.generation,after_sequence:stream.sequence,push:{congested:false}});
   assert.equal(reply.frame_sent,false);assert.equal(stream.sequence,0);
  }
  emit(completion,completion==='Page.frameNavigated'?{frame:{id:'frame',loaderId:tab.document_id}}:{frameId:'frame'});
  await new Promise(resolve=>setImmediate(resolve));
  const before=sent.length;
  for(let serial=1;serial<=3;serial++){
   sample={...sample,serial,data_base64:`signature${serial}`};producer.frames=[sample];
   const reply=await displayCredit(host,stream,{generation:opened.generation,after_sequence:stream.sequence,push:{congested:false}});
   assert.equal(reply.frame_sent,true);assert.equal(reply.display_frame.kind,'video');
  }
  assert.deepEqual(sent.slice(before).map(r=>r.method),[],'MP-10: zero calls per delivered frame');
 }finally{await stream.close();}
}));

// MP-11 (BROWSER-UX-14 lockdown): behind the kernel's managed policies, the host closes a Tab
// that reaches a blocked scheme without the policy's refusal page.
test('MP-11 the host allows downloads and closes Tabs on blocked schemes only', () => using(async ({ host, handlers, sent, connection, pages }) => {
  await host.request({ op: 'open', url: 'about:blank' });
  // Miguel 2026-10-15: no CDP download deny (r8 live drill: it also cancelled the Web Store package
  // of an extension the person adds); Chrome's settings/internal pages and DevTools stay open.
  assert(!sent.some(call => call.method === 'Browser.setDownloadBehavior' && call.params.behavior === 'deny'), 'downloads stay allowed in the managed spool');
  const send = connection.send;
  connection.send = async (method, params, session) => method === 'DOM.getDocument'
    ? { root: { nodeId: 1, documentURL: session === 'refused' ? 'chrome-error://chromewebdata/' : params.url } }
    : method === 'Target.attachToTarget' ? { sessionId: params.targetId === 'policy-refused' ? 'refused' : 'live' } : send(method, params, session);
  const emit = async (method, targetInfo) => { for (const handler of [...handlers]) handler({ method, params: { targetInfo } }); await new Promise(resolve => setTimeout(resolve, 10)); };
  const before = sent.length, closed = () => sent.slice(before).filter(call => call.method === 'Target.closeTarget').map(call => call.params.targetId);
  await emit('Target.targetInfoChanged', { targetId: 'settings', type: 'page', url: 'chrome://settings/' });
  await emit('Target.targetCreated', { targetId: 'devtools', type: 'page', url: 'devtools://devtools/bundled/devtools_app.html' });
  await emit('Target.targetInfoChanged', { targetId: 'file', type: 'page', url: 'file:///etc/hostname' });
  await emit('Target.targetInfoChanged', { targetId: 'policy-refused', type: 'page', url: 'chrome://extensions/' });
  await emit('Target.targetCreated', { targetId: 'ntp', type: 'page', url: 'chrome://newtab/' });
  await emit('Target.targetCreated', { targetId: 'omnibox', type: 'browser_ui', url: 'chrome://omnibox-popup.top-chrome/' });
  await emit('Target.targetInfoChanged', { targetId: 'site', type: 'page', url: 'https://example.com/' });
  assert.deepEqual(closed(), ['file']);
  assert(pages.size > 0);
}));

// MP-08/MP-11 (Miguel 19:54Z): the kernel's opener ledger names agent Tabs; the host groups them by target.
test('MP-08 agent Tabs named by the kernel are grouped by target; the rest stay ungrouped', () => using(async ({ host }) => {
  const a = await host.request({ op: 'open', url: 'https://example.com/' });
  const b = await host.request({ op: 'open', url: 'https://example.org/' });
  const synced = [];
  host.tabGroups = { sync: async groups => synced.push(groups) };
  const reply = await host.handle({ id: 1, method: 'host.browser', params: { op: 'state', _tab_groups: [{ tab_id: b.tab_id, label: 'Mara' }, { tab_id: 'gone', label: 'Ghost' }] } });
  assert.equal(reply.ok, true);
  await new Promise(resolve => setTimeout(resolve, 0));
  assert.deepEqual(synced, [[{ label: 'Mara', target_ids: [host.tabs.get(b.tab_id).target_id], mark: '●' }]]);
  assert.notEqual(host.tabs.get(a.tab_id).target_id, host.tabs.get(b.tab_id).target_id);
}));

// MP-08/MP-10/MP-11: error strings must retain a specific safe cause to the Rust/client boundary.
test('Browser replies distinguish observation timeout from a retired subscription without exposing page data', () => using(async ({host}) => {
  const failures=[
    [Object.assign(new Error('browser CDP method Page.captureScreenshot timed out after 5000ms'),{code:'browser_cdp_timeout'}), /browser_cdp_timeout Page.captureScreenshot/],
    [new Error('MP-11: stale or foreign mirror'), /mirror_subscription_retired/],
    [Object.assign(new Error('private-page-canary'),{mirrorReason:'occluded_node'}), /occluded_node/],
  ];
  for(const [error,reason] of failures){
    host.request=async()=>{throw error};
    const reply=await host.handle({id:'cause',method:'host.browser',params:{op:'mirror_next'}});
    assert.equal(reply.error.code,'kernel_browser_failed');assert.match(reply.error.message,reason);
    assert(!reply.error.message.includes('private-page-canary'));
  }
}));

test("MP-08/MP-10/MP-11 native subscription readiness does not hold input", { timeout: 5000 }, () => using(async ({ host, sent }) => {
  const opened = await host.request({ op: "open", url: "about:blank" });
  host.browser.canReconcileConcurrently = () => true;
  const input = new PassThrough(), output = new PassThrough();
  const lines = readline.createInterface({ input: output }), waiters = new Map();
  lines.on("line", line => { const reply = JSON.parse(line); waiters.get(reply.id)?.resolve(reply); });
  const server = new BrowserControllerStdioServer({ input, output, scheduleRequest: request => scheduleHostRequest(request, host.browser),
    handleRequest: (request, options) => host.handle(request, options) });
  const running = server.run();
  const rpc = (id, method, params) => {
    const result = Promise.withResolvers(); waiters.set(id, result);
    input.write(`${JSON.stringify({ id, method, params })}\n`);
    return result.promise;
  };
  const entered = Promise.withResolvers(), release = Promise.withResolvers();
  const handle = host.handle.bind(host);
  host.handle = async (request,options) => {
    if(request.method==='host.browser'&&request.params?.op==='display_subscribe'){
      entered.resolve();await release.promise;return {id:request.id,ok:true,result:{}};
    }
    return handle(request,options);
  };
  try {
    const state = rpc(1, "host.browser", { op: "display_subscribe", target:{kind:"browser_auxiliary"} });
    await entered.promise;
    const typed = await Promise.race([
      rpc(2, "host.browser", { op: "input", tab_id: opened.tab_id, generation: opened.generation,
        document_id: opened.tabs[0].document_id, input: { kind: "text", text: "a" } }),
      new Promise(resolve => setTimeout(() => resolve(null), 1000)),
    ]);
    assert.ok(typed?.ok, "input waited behind native subscription readiness");
    assert.equal(sent.filter(call => call.method === "Input.insertText").length, 1);
    release.resolve();
    const polled = await state;
    assert.equal(polled.ok, true);
  } finally { release.resolve(); input.end(); await running; lines.close(); output.end(); }
}));

// MP-08/MP-10/MP-11 review #1001 P1: no App, Vault or clipboard denial can stand in
// for extension authority on the native Computer path. Inspect live, including unregistered Tabs.
test('MP-11 native Computer mutations cannot operate owner-only extension surfaces', () => using(async ({ host, chromium, pages }) => {
  const opened = await host.request({ op: 'open', url: 'https://example.com/' });
  const tab = host.tabs.get(opened.tab_id);
  const binding = { surface_id: 'desktop', generation: 'native-1', width: 1280, height: 800, environment: {}, ownedProcesses: async () => [] };
  chromium.desktop = { binding: () => binding };
  let native = 0, accessible = 0, launched = 0;
  host.nativeComputer.channel = null; // Exercise owner admission through the same injected physical helper.
  host.nativeComputer.execute = async () => { native++; return { applied: true }; };
  host.nativeAccessibility.action = async () => { accessible++; return { applied: true }; };
  chromium.desktop.launchApplication = async () => { launched++; return {}; };
  const params = { surface_id: binding.surface_id, generation: binding.generation, _agent_input: true, observed_by: 'agent:a' };
  const send = (op, extra = {}) => host.handle({ id: 'native-extension', method: 'host.computer', params: { ...params, op, ...extra } });
  const click = { input: { kind: 'click', x: 600, y: 300 } };
  assert.equal((await send('input', click)).ok, true, 'ordinary native input still works');
  for (const url of ['https://chromewebstore.google.com/detail/x/abc', 'chrome://extensions/', 'chrome-extension://abc/popup.html']) {
    pages.set(tab.target_id, { url }); // Native navigation has not yet reconciled the host's cached URL.
    assert.equal(tab.url, 'https://example.com/');
    for (const [op, extra] of [['input', click], ['input', { input: { kind: 'key', key: 'Enter' } }], ['target_action', {}], ['launch_application', { application_id: 'chrome' }]]) {
      const before = [native, accessible, launched];
      const reply = await send(op, extra);
      assert.equal(reply.ok, false, `${url}: ${op} must refuse Add to Chrome/confirmation`);
      assert.match(reply.error.message, /extension_management_not_granted/);
      assert.deepEqual([native, accessible, launched], before, 'no effect before refusal');
    }
  }
  assert.equal((await send('input', { ...click, _agent_input: false, observed_by: 'terminal:owner' })).ok, true, 'the person still manages extensions');
  pages.set(tab.target_id, { url: 'https://example.com/' });
  pages.set('unreconciled-popup', { url: 'https://chrome.google.com/webstore/detail/x/abc' });
  assert.equal((await send('input', click)).ok, false, 'a newly opened extension surface is already fenced');
  pages.delete('unreconciled-popup');
  pages.set('extension-side-panel', { type: 'other', url: 'chrome-extension://abc/side-panel.html' });
  assert.equal((await send('input', click)).ok, false, 'non-page interactive extension surfaces are also owner-only');
  pages.delete('extension-side-panel');
  pages.set('tab-group-worker', { type: 'service_worker', url: 'chrome-extension://kernel/background.js' });
  assert.equal((await send('input', click)).ok, true, 'closing extension management restores ordinary input');
}));

test('MP-11 native agent mutations fail closed when browser destinations cannot be proved', () => using(async ({ host, chromium, connection }) => {
  await host.request({ op: 'open', url: 'https://example.com/' });
  const binding = { surface_id: 'desktop', generation: 'native-1', width: 1280, height: 800, environment: {}, ownedProcesses: async () => [] };
  chromium.desktop = { binding: () => binding };
  let calls = 0;
  host.nativeComputer.execute = async () => { calls++; return { applied: true }; };
  connection.beforeSend = async method => { if (method === 'Target.getTargets') throw new Error('private CDP detail'); };
  try {
    const reply = await host.handle({ id: 'native-unknown', method: 'host.computer', params: { op: 'input', surface_id: binding.surface_id, generation: binding.generation, _agent_input: true, observed_by: 'agent:a', input: { kind: 'click', x: 600, y: 300 } } });
    assert.equal(reply.ok, false);
    assert.match(reply.error.message, /extension_management_not_granted/);
    assert.equal(calls, 0);
  } finally { connection.beforeSend = null; }
}));

// r13 b3 union (1920x1080@1, browserux-r13union1-mvai225e): a whole-page native start fits Chrome's window
// to the page (1288x891) even when it then refuses (attestation mismatch); the band's capture retired on that
// resize and no live band was left to read the inventory, so the stale window binding refused every band
// resubscribe for 20 min. Every native start attempt re-resolves the window binding from the owner's inventory.
test('MP-08/MP-11 a native page start re-resolves the band window it may have resized', { timeout: 20000 }, (t) => using(async ({ host }) => {
  const { LinuxCapture } = await import('./kernel-browser-native.mjs');
  const { OwnedDisplay } = await import('./kernel-browser-owned-display.mjs');
  const real = new OwnedDisplay(os.tmpdir());
  try { await real.start(); } catch { return t.skip('no Xvfb'); }
  const start = LinuxCapture.prototype.start;
  try {
    const opened = await host.request({ op: 'open', url: 'https://example.com/' });
    const tab = host.tabs.get(opened.tab_id);
    host.chromium.display = real;
    let resolves = 0;
    host.chromeWindows.resolve = async () => { resolves++; };
    LinuxCapture.prototype.start = async function () { throw Error('MD-DISPLAY: native attestation RGB differed'); };
    const source = await host.compositorFor(tab, { codec: 'avc1.420033', device_scale_factor: 1 });
    assert.equal(source instanceof LinuxCapture, false, 'the refused native start falls back');
    assert.equal(resolves, 1, 'the window binding is re-resolved after the start');
  } finally { LinuxCapture.prototype.start = start; await host.closeCompositors(); await real.close(); }
}));


// MP-08/MP-10/MP-11:536's cropped page uses the ordinary admitted input path,
// and the crop's native wheel instead of an instant CDP scroll fallback.
test('MP-08/MP-10/MP-11 visible-page wheel reaches its admitted native source',()=>using(async({host,sent})=>{
 const {inputVisiblePage}=await import('./kernel-browser-page-display.mjs');
 const opened=await host.request({op:'open',url:'https://example.com/'}),tab=host.tabs.get(opened.tab_id),wheels=[];
 const source={attested:true,valid:()=>true,wheel:async(...args)=>{wheels.push(args);return true},wake(){}};
 const stream={close:async()=>{},subscription_id:'page-crop',regionTarget:{kind:'visible_page'},tab_id:tab.tab_id,generation:host.generation,observed_by:'terminal:a',expires:Date.now()+60000,
  regionLease:{document_id:tab.document_id},regionWindow:{isCurrent:()=>true},regionSource:source,regionCurrent:async()=>true,css_width:1280,css_height:712};
 host.displays.set(stream.subscription_id,stream);let fronts=0;host.nativeFront=async()=>{fronts++;return true};
 await inputVisiblePage(host,stream,{op:'input',tab_id:tab.tab_id,generation:host.generation,document_id:tab.document_id,_display_input:true,input:{kind:'scroll',x:10,y:20,delta_x:0,delta_y:120}},'terminal:a');
 assert.deepEqual(wheels,[[10,20,0,1]]);assert(fronts>0,'fresh active Tab remains required');
 assert.equal(sent.filter(c=>c.method==='Input.dispatchMouseEvent'&&c.params.type==='mouseWheel').length,0);
 host.displays.delete(stream.subscription_id);
}));

// MP-08/MP-10/MP-11: the real host wiring reuses event-bound loader state.
test('MP-08/MP-10/MP-11 warm visible-page keys avoid duplicate loader queries in host and input helper',()=>using(async({host,sent,connection})=>{
 const {inputVisiblePage}=await import('./kernel-browser-page-display.mjs');
 const opened=await host.request({op:'open',url:'https://example.com/'}),tab=host.tabs.get(opened.tab_id),keys=[];
 host.browser.chariox_window_keys=new Set([tab.target_id]);
 const source={native:true,attested:true,valid:()=>true,key:(...args)=>{keys.push(args);return true},wake(){}};
 const stream={close:async()=>{},subscription_id:'key-crop',regionTarget:{kind:'visible_page'},tab_id:tab.tab_id,generation:host.generation,observed_by:'terminal:a',expires:Date.now()+60000,
  regionLease:{document_id:tab.document_id},regionWindow:{isCurrent:()=>true},regionSource:source,regionCurrent:async()=>true,css_width:1280,css_height:712};
 host.displays.set(stream.subscription_id,stream);host.nativeFront=async()=>true;
 const original=connection.send;connection.send=async(method,params,session)=>{
  if(method==='Runtime.evaluate'&&params.expression==='document.hasFocus()'){sent.push({method,params,session});return {result:{value:true}}}
  return original(method,params,session);
 };
 const command={op:'input',tab_id:tab.tab_id,generation:host.generation,document_id:tab.document_id,_display_input:true,input:{kind:'key',key:'a'}};
 try{
  await inputVisiblePage(host,stream,command,'terminal:a');sent.length=0;keys.length=0;
  await inputVisiblePage(host,stream,command,'terminal:a');
  assert.deepEqual(keys,[[97,false]]);assert.equal(sent.filter(call=>call.method==='Page.getFrameTree').length,0);
 }finally{host.displays.delete(stream.subscription_id);connection.send=original;}
}));

// vidlat r34: a warm native key admits from the event-bound owner snapshot; coordinate input still reads its region live.
function keyAdmission(host,tab,connection,{cachedActive}={}){
 const keys=[],reads={fresh:0,key:0,active:0};
 host.browser.chariox_window_keys=new Set([tab.target_id]);
 const source={native:true,attested:true,valid:()=>true,key:(...args)=>{keys.push(args);return true},click:(...args)=>{keys.push(['click',...args]);return true},wheel:(...args)=>{keys.push(['wheel',...args]);return true},wake(){}};
 const stream={close:async()=>{},subscription_id:'key-admit',regionTarget:{kind:'visible_page'},tab_id:tab.tab_id,generation:host.generation,observed_by:'terminal:a',expires:Date.now()+60000,
  regionLease:{document_id:tab.document_id},regionWindow:{isCurrent:()=>true},regionSource:source,css_width:1280,css_height:712,
  regionCurrent:async()=>{reads.fresh++;return true},regionInputCurrent:async input=>{if(['key','scroll'].includes(input?.kind)){reads.key++;return true}reads.fresh++;return true}};
 host.displays.set(stream.subscription_id,stream);
 host.tabGroups={active:async()=>{reads.active++;return tab.target_id},cachedActive:()=>cachedActive===undefined?tab.target_id:cachedActive};
 const original=connection.send;connection.send=async(method,params,session)=>method==='Runtime.evaluate'&&params.expression==='document.hasFocus()'?{result:{value:true}}:original(method,params,session);
 return {keys,reads,stream,restore:()=>{host.displays.delete(stream.subscription_id);connection.send=original;}};
}
const keyCommand=(host,tab,kind='key')=>({op:'input',tab_id:tab.tab_id,generation:host.generation,document_id:tab.document_id,_display_input:true,input:kind==='key'?{kind:'key',key:'a'}:kind==='scroll'?{kind:'scroll',x:10,y:20,delta_x:0,delta_y:120}:{kind:'click',x:10,y:20}});
test('MP-08/MP-10/MP-11 a warm native key makes no live active-Tab or geometry read',()=>using(async({host,connection})=>{
 const {inputVisiblePage}=await import('./kernel-browser-page-display.mjs');
 const opened=await host.request({op:'open',url:'https://example.com/'}),tab=host.tabs.get(opened.tab_id),f=keyAdmission(host,tab,connection);
 try{
  await inputVisiblePage(host,f.stream,keyCommand(host,tab),'terminal:a');
  assert.deepEqual(f.keys,[[97,false]]);assert.equal(f.reads.fresh,0,'no fresh geometry/layout read');assert.equal(f.reads.active,0,'no live active-Tab read');assert(f.reads.key>0);
 }finally{f.restore();}
}));
test('MP-08/MP-10/MP-11 a warm native wheel notch makes no live active-Tab, geometry or loader read',()=>using(async({host,connection,sent})=>{
 const {inputVisiblePage}=await import('./kernel-browser-page-display.mjs');
 const opened=await host.request({op:'open',url:'https://example.com/'}),tab=host.tabs.get(opened.tab_id),f=keyAdmission(host,tab,connection);
 try{
  await inputVisiblePage(host,f.stream,keyCommand(host,tab,'scroll'),'terminal:a');Object.assign(f.reads,{fresh:0,key:0,active:0});sent.length=0;f.keys.length=0;
  await inputVisiblePage(host,f.stream,keyCommand(host,tab,'scroll'),'terminal:a');
  assert.deepEqual(f.keys,[['wheel',10,20,0,1]]);assert.equal(f.reads.fresh,0,'no fresh geometry/layout read');assert.equal(f.reads.active,0,'no live active-Tab read');
  assert.equal(sent.filter(call=>call.method==='Page.getFrameTree').length,0,'no live loader read');assert(f.reads.key>0);
 }finally{f.restore();}
}));
test('MP-08/MP-10/MP-11 a native key still refuses when the snapshot says another Tab is in front or the admission fails',()=>using(async({host,connection})=>{
 const {inputVisiblePage}=await import('./kernel-browser-page-display.mjs');
 const opened=await host.request({op:'open',url:'https://example.com/'}),tab=host.tabs.get(opened.tab_id),f=keyAdmission(host,tab,connection,{cachedActive:'another-target'});
 try{
  await inputVisiblePage(host,f.stream,keyCommand(host,tab),'terminal:a').catch(()=>{});
  assert.deepEqual(f.keys,[],'no native key for a Tab that is not in front');assert.equal(f.reads.active,0);
  f.stream.regionInputCurrent=async()=>false;host.tabGroups.cachedActive=()=>tab.target_id;
  await assert.rejects(inputVisiblePage(host,f.stream,keyCommand(host,tab),'terminal:a'),{code:'user_domain_stale_reference'});
  assert.deepEqual(f.keys,[]);
 }finally{f.restore();}
}));
test('MP-08/MP-10/MP-11 a native wheel notch is not native when the snapshot says another Tab is in front or its admission fails',()=>using(async({host,connection})=>{
 const {inputVisiblePage}=await import('./kernel-browser-page-display.mjs');
 const opened=await host.request({op:'open',url:'https://example.com/'}),tab=host.tabs.get(opened.tab_id),f=keyAdmission(host,tab,connection,{cachedActive:'another-target'});
 try{
  await inputVisiblePage(host,f.stream,keyCommand(host,tab,'scroll'),'terminal:a').catch(()=>{});
  assert.deepEqual(f.keys,[],'no native wheel for a Tab that is not in front');assert.equal(f.reads.active,0);
  f.stream.regionInputCurrent=async()=>false;host.tabGroups.cachedActive=()=>tab.target_id;
  await assert.rejects(inputVisiblePage(host,f.stream,keyCommand(host,tab,'scroll'),'terminal:a'),{code:'user_domain_stale_reference'});
  assert.deepEqual(f.keys,[]);
 }finally{f.restore();}
}));
test('MP-08/MP-10/MP-11 a native key or click reads the active Tab live only on a snapshot miss; a click still reads its region live',()=>using(async({host,connection})=>{
 const {inputVisiblePage}=await import('./kernel-browser-page-display.mjs');
 const opened=await host.request({op:'open',url:'https://example.com/'}),tab=host.tabs.get(opened.tab_id),f=keyAdmission(host,tab,connection,{cachedActive:null});
 try{
  await inputVisiblePage(host,f.stream,keyCommand(host,tab),'terminal:a');
  assert.equal(f.reads.active,1,'a miss reads live');assert.equal(f.keys.length,1);
  f.reads.active=0;host.tabGroups.cachedActive=()=>tab.target_id;
  let readsAtClick=null;const click=f.stream.regionSource.click;f.stream.regionSource.click=(...args)=>{readsAtClick=f.reads.active;return click(...args);};
  await inputVisiblePage(host,f.stream,keyCommand(host,tab,'click'),'terminal:a');
  assert.deepEqual(f.keys.at(-1),['click',10,20],'the click is native');
  assert.equal(readsAtClick,0,'a warm click takes the same owner snapshot as a key');assert(f.reads.fresh>0,'a click reads its region live');
 }finally{f.restore();}
}));
// Review #1016 P1: the snapshot replaces only the live front read; every other guard still refuses a native click.
test('MP-08/MP-10/MP-11 a warm native click still refuses another Tab in front, a failed region read, a retired source, an agent and another viewer',()=>using(async({host,connection})=>{
 const {inputVisiblePage}=await import('./kernel-browser-page-display.mjs');
 const opened=await host.request({op:'open',url:'https://example.com/'}),tab=host.tabs.get(opened.tab_id),f=keyAdmission(host,tab,connection,{cachedActive:'another-target'});
 const clicks=()=>f.keys.filter(k=>k[0]==='click');
 try{
  await inputVisiblePage(host,f.stream,keyCommand(host,tab,'click'),'terminal:a').catch(()=>{});
  assert.deepEqual(clicks(),[],'no native click while the snapshot says another Tab is in front');
  host.tabGroups.cachedActive=()=>tab.target_id;
  f.stream.regionInputCurrent=async()=>false;
  await assert.rejects(inputVisiblePage(host,f.stream,keyCommand(host,tab,'click'),'terminal:a'),{code:'user_domain_stale_reference'});
  f.stream.regionInputCurrent=async()=>true;f.stream.regionSource.valid=()=>false;
  await assert.rejects(inputVisiblePage(host,f.stream,keyCommand(host,tab,'click'),'terminal:a'),{code:'user_domain_stale_reference'},'a protection change retires the source');
  f.stream.regionSource.valid=()=>true;
  await host.handle({id:'agent-click',method:'host.browser',params:{...keyCommand(host,tab,'click'),_display_input:false,_agent_input:true,observed_by:'agent:a'}});
  await host.handle({id:'other-click',method:'host.browser',params:{...keyCommand(host,tab,'click'),observed_by:'terminal:b'}});
  assert.deepEqual(clicks(),[],'agents and viewers without this display lease never click natively');
 }finally{f.restore();}
}));
test('MP-08/MP-10 a viewer input names its path: native, or the gate that left it to CDP',()=>using(async({host,connection})=>{
 const {inputVisiblePage}=await import('./kernel-browser-page-display.mjs');
 const opened=await host.request({op:'open',url:'https://example.com/'}),tab=host.tabs.get(opened.tab_id),f=keyAdmission(host,tab,connection);
 const marks=[],timing=host.timing;host.timing=Object.assign(name=>{if(name.startsWith('input_path'))marks.push(name);},{event(){}});
 try{
  await inputVisiblePage(host,f.stream,keyCommand(host,tab,'click'),'terminal:a');
  await inputVisiblePage(host,f.stream,keyCommand(host,tab),'terminal:a');
  host.tabGroups.cachedActive=()=>'another-target';
  await inputVisiblePage(host,f.stream,keyCommand(host,tab,'click'),'terminal:a').catch(()=>{});
  host.tabGroups.cachedActive=()=>tab.target_id;f.stream.regionSource.click=()=>false;
  await inputVisiblePage(host,f.stream,keyCommand(host,tab,'click'),'terminal:a').catch(()=>{});
  f.stream.regionSource.click=()=>{throw Object.assign(Error('MP-11: native input reply lost'),{code:'native_input_uncertain'});};
  await inputVisiblePage(host,f.stream,keyCommand(host,tab,'click'),'terminal:a');
  assert.deepEqual(marks,['input_path native','input_path native','input_path cdp front','input_path cdp refused','input_path uncertain']);
 }finally{host.timing=timing;f.restore();}
}));

// MP-08/MP-10/MP-11: failed extension startup and browser recovery release observers.
test('MP-08/MP-10/MP-11 native owner observers retire on recovery and shutdown',()=>using(async({host,chromium,handlers,connection})=>{
 const {ChromeTabGroups}=await import('./kernel-browser-tab-groups.mjs');
 await host.request({op:'open',url:'about:blank'});assert.equal(host.tabGroups,null);assert.equal(handlers.size,3,'failed extension load leaves downloads, lockdown and recovery');
 const groups=new ChromeTabGroups(connection);await groups.nativeState.attach('worker-session');host.tabGroups=groups;assert.equal(handlers.size,4);
 chromium.child.exitCode=1;await host.request({op:'start'});
 assert.equal(groups.nativeState.closed,true);assert.equal(groups.nativeState.off,null);assert.equal(host.tabGroups,null);
 assert.equal(handlers.size,3,'downloads, lockdown and recovery remain; the retired native observer is gone');
 await host.request({op:'stop'});assert.equal(handlers.size,0);
}));

// PERF_AUDIT 4.2.3 (protocol 540): a viewer that holds frames pushed before its registration response
// asks for its first frame at registration (the relay pump then starts without waiting for its first ACK).
test('MP-08/MP-10 a display attach reports the viewer\'s initial push request',()=>using(async({host})=>{
 const original=process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;process.env.CHARIOX_KERNEL_BROWSER_DISPLAY='1';
 try{const tab=await host.request({op:'open',url:'about:blank'});
  const subscribe=extra=>host.request({op:'display_subscribe',tab_id:tab.tab_id,generation:tab.generation,codecs:['png'],bitrate:8000000,device_scale_factor:1,...extra});
  const pushed=await subscribe({initial_push:true}),plain=await subscribe({});
  assert.deepEqual(await host.request({op:'display_attach',subscription_id:pushed.subscription_id,generation:tab.generation}),{attached:true,generation:tab.generation,initial_push:true});
  assert.deepEqual(await host.request({op:'display_attach',subscription_id:plain.subscription_id,generation:tab.generation}),{attached:true,generation:tab.generation});
 }finally{if(original===undefined)delete process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;else process.env.CHARIOX_KERNEL_BROWSER_DISPLAY=original;}
}));

// PERF_AUDIT 4.2.2/4.2.6: the window a Chrome UI input left is read concurrently with later input
// (never in the host's serial barrier lane, where it queued every following key) and never starts the browser.
test('MP-08/MP-10 the Chrome window follow-up is a concurrent observation',()=>using(async({host})=>{
 assert.equal(scheduleHostRequest({method:'host.browser',params:{op:'chrome_window_follow',tab_id:'t',switches:false}}).kind,'bridge');
 assert.equal(scheduleHostRequest({method:'host.browser',params:{op:'input'}}).kind,'barrier');
 // r54 RED 2: a selection note waits for the page renderer (8 s on a parsing page); it must not hold every key behind it.
 for(const op of ['note_selection','pointer_cursor'])assert.equal(scheduleHostRequest({method:'host.browser',params:{op,tab_id:'t'}}).kind,'bridge');
 await assert.rejects(host.request({op:'chrome_window_follow',tab_id:'t',switches:false}),/MP-11: user browser is stopped/);
}));

// MP-08/MP-10 (BROWSER-UX-05): a Tab that just opened has a busy renderer; its own-Tab read (the subscribe
// preflight) is answered from the page session's navigation events, and asks the renderer only when none named it.
test("MP-08/MP-10 a Tab's own read uses the document the page session named and asks the renderer otherwise", async () => {
  const calls = [], saved = [];
  const connection = { send: async method => { calls.push(method);
    if (method === "Page.getFrameTree") return { frameTree: { frame: { loaderId: "LIVE" } } };
    if (method === "Target.getTargetInfo") return { targetInfo: { url: "https://home.example/", title: "Home" } };
    throw new Error("unexpected " + method); } };
  const read = cached => {
    const stored = { tab_id: "t", target_id: "T", document_id: "NTP", url: "chrome://newtab/", title: "" };
    const host = { generation: 1, tabs: new Map([["t", stored]]), save: async () => { saved.push(stored.document_id); },
      browser: { documentIdsByTarget: new Map(cached ? [["T", cached]] : []), resolvePageTarget: async () => ({ connection, sessionId: "S" }) } };
    return KernelBrowserHost.prototype.displayTarget.call(host, { tab_id: "t", generation: 1 });
  };
  calls.length = 0;
  const named = await read("HOME");
  assert.deepEqual([named.document_id, named.url, named.title, calls], ["HOME", "https://home.example/", "Home", ["Target.getTargetInfo"]]);
  calls.length = 0;
  const live = await read(undefined);
  assert.deepEqual([live.document_id, calls], ["LIVE", ["Page.getFrameTree", "Target.getTargetInfo"]]);
  assert.deepEqual(saved, ["HOME", "LIVE"]);
});

test('MP-08/MP-10/MP-11 viewer input waits in order while the busy renderer cannot answer the fences',()=>using(async({host,connection,sent})=>{
 const opened=await host.request({op:'open',url:'about:blank'}),tab=opened.tabs[0];
 host.busyInputs.retryMs=5;
 let busy=true;const before=connection.beforeSend;
 connection.beforeSend=async(method)=>{if(busy&&method==='Page.getFrameTree')throw Object.assign(Error(`browser CDP method ${method} timed out after 5000ms`),{code:'browser_cdp_timeout'})};
 const text=input=>({op:'input',tab_id:tab.tab_id,generation:opened.generation,document_id:tab.document_id,input});
 const first=await host.request(text({kind:'text',text:'a'}));
 const second=await host.request(text({kind:'text',text:'b'}));
 assert.ok(first&&second,'a busy renderer is not an error for the person');
 assert.equal(sent.filter(x=>x.method==='Input.insertText').length,0,'nothing reaches the page before the fences pass');
 busy=false;
 for(let n=0;n<200&&sent.filter(x=>x.method==='Input.insertText').length<2;n++)await new Promise(r=>setTimeout(r,5));
 assert.deepEqual(sent.filter(x=>x.method==='Input.insertText').map(x=>x.params.text),['a','b']);
 connection.beforeSend=before;
}));

test('MP-08/MP-10/MP-11 viewer input that may have been dispatched is never parked or replayed',()=>using(async({host,connection,sent})=>{
 const opened=await host.request({op:'open',url:'about:blank'}),tab=opened.tabs[0];
 let attempts=0;connection.beforeSend=async(method)=>{if(method==='Input.insertText'){attempts++;throw Object.assign(Error(`browser CDP method ${method} timed out after 5000ms`),{code:'browser_cdp_timeout'})}};
 await assert.rejects(host.request({op:'input',tab_id:tab.tab_id,generation:opened.generation,document_id:tab.document_id,input:{kind:'text',text:'a'}}),error=>error.code==='browser_cdp_timeout');
 await new Promise(r=>setTimeout(r,50));
 assert.equal(attempts,1);
}));

test('MP-08/MP-10/MP-11 a parked wheel burst replays as one scroll',()=>using(async({host,connection,sent})=>{
 const opened=await host.request({op:'open',url:'about:blank'}),tab=opened.tabs[0];
 host.busyInputs.retryMs=5;let busy=true;
 connection.beforeSend=async(method)=>{if(busy&&method==='Page.getFrameTree')throw Object.assign(Error(`browser CDP method ${method} timed out after 5000ms`),{code:'browser_cdp_timeout'})};
 for(let n=0;n<5;n++)await host.request({op:'input',tab_id:tab.tab_id,generation:opened.generation,document_id:tab.document_id,input:{kind:'scroll',x:10,y:20,delta_x:0,delta_y:120}});
 busy=false;
 for(let n=0;n<200&&!sent.some(x=>x.method==='Input.dispatchMouseEvent');n++)await new Promise(r=>setTimeout(r,5));
 await new Promise(r=>setTimeout(r,30));
 const wheels=sent.filter(x=>x.method==='Input.dispatchMouseEvent'&&x.params.type==='mouseWheel');
 assert.equal(wheels.length,1);assert.equal(wheels[0].params.deltaY,600);
}));

test('MP-08/MP-10/MP-11 typing that lost a parked key is dropped whole, never delivered mangled',()=>using(async({host,connection,sent,pages})=>{
 const opened=await host.request({op:'open',url:'about:blank'}),tab=opened.tabs[0],target=host.tabs.get(opened.tab_id).target_id;
 host.busyInputs.retryMs=5;let busy=true,refuseFirst=true;
 connection.beforeSend=async(method,params)=>{
  if(busy&&method==='Page.getFrameTree')throw Object.assign(Error(`browser CDP method ${method} timed out after 5000ms`),{code:'browser_cdp_timeout'});
  if(!busy&&refuseFirst&&method==='Page.getFrameTree'){refuseFirst=false;pages.set(target,{url:'about:blank',document_id:'replacement'})}
 };
 for(const text of ['h','t','t','p'])await host.request({op:'input',tab_id:tab.tab_id,generation:opened.generation,document_id:tab.document_id,input:{kind:'text',text}});
 busy=false;
 for(let n=0;n<100&&!host.busyInputs.queues.size&&n<5;n++)await new Promise(r=>setTimeout(r,5));
 for(let n=0;n<200&&host.busyInputs.queues.size;n++)await new Promise(r=>setTimeout(r,5));
 assert.equal(sent.filter(x=>x.method==='Input.insertText').length,0,'no letter of a word that lost its first letter is typed');
}));

// r55: the page acknowledged the input, so a busy renderer that cannot answer the observation after it must not turn the
// person's accepted input into an error (r54/r55: "input refused" notices); the Tab state is the last observed one.
test('MP-08/MP-10/MP-11 input acknowledged by the page is accepted and never replayed when only the post-input observation times out',()=>using(async({host,sent})=>{
 const opened=await host.request({op:'open',url:'about:blank'}),tab=opened.tabs[0];
 host.busyInputs.retryMs=5;
 const reconcile=host.browser.reconcile.bind(host.browser);
 host.browser.reconcile=async(...args)=>{if(sent.some(x=>x.method==='Input.insertText'))throw Object.assign(Error('browser CDP method Target.getTargets timed out after 5000ms'),{code:'browser_cdp_timeout'});return reconcile(...args)};
 const reply=await host.request({op:'input',tab_id:tab.tab_id,generation:opened.generation,document_id:tab.document_id,input:{kind:'text',text:'a'}});
 assert.ok(Array.isArray(reply.tabs),'the reply carries the last observed Tab state');
 await new Promise(r=>setTimeout(r,50));
 assert.equal(sent.filter(x=>x.method==='Input.insertText').length,1);
 assert.equal(host.busyInputs.queues.size,0);
}));

test('MP-08/MP-10/MP-11 a scroll arriving while a parked scroll is being admitted is not lost',()=>using(async({host,connection,sent})=>{
 const opened=await host.request({op:'open',url:'about:blank'}),tab=opened.tabs[0];
 host.busyInputs.retryMs=5;let busy=true,release,gate=null;
 connection.beforeSend=async(method)=>{
  if(busy&&method==='Page.getFrameTree')throw Object.assign(Error(`browser CDP method ${method} timed out after 5000ms`),{code:'browser_cdp_timeout'});
  if(gate&&method==='Page.getFrameTree')await gate;
 };
 const scroll=()=>host.request({op:'input',tab_id:tab.tab_id,generation:opened.generation,document_id:tab.document_id,input:{kind:'scroll',x:10,y:20,delta_x:0,delta_y:120}});
 await scroll();
 gate=new Promise(r=>{release=r});busy=false;
 for(let n=0;n<200&&!host.busyInputs.queues.get('adapter')?.active;n++)await new Promise(r=>setTimeout(r,5));
 await scroll();
 release();
 for(let n=0;n<200&&host.busyInputs.queues.size;n++)await new Promise(r=>setTimeout(r,5));
 const wheels=sent.filter(x=>x.method==='Input.dispatchMouseEvent'&&x.params.type==='mouseWheel');
 assert.equal(wheels.reduce((sum,x)=>sum+x.params.deltaY,0),240);
}));

test('MP-08/MP-10/MP-11 parked input dies with its terminal and with a takeover of its tab',()=>using(async({host,connection,sent})=>{
 const opened=await host.request({op:'open',url:'about:blank'}),tab=opened.tabs[0];
 host.busyInputs.retryMs=5;let busy=true;
 connection.beforeSend=async(method)=>{if(busy&&method==='Page.getFrameTree')throw Object.assign(Error(`browser CDP method ${method} timed out after 5000ms`),{code:'browser_cdp_timeout'})};
 const type=(observed_by,text)=>host.request({op:'input',observed_by,tab_id:tab.tab_id,generation:opened.generation,document_id:tab.document_id,input:{kind:'text',text}});
 await type('terminal:a','a');await type('terminal:b','b');await type('terminal:c','c');
 assert.equal(host.busyInputs.queues.size,3);
 await host.handle({id:1,method:'host.computer.retire',params:{observer:'terminal:a'}});
 await host.handle({id:2,method:'host.browser.retire_input',params:{tab_id:tab.tab_id,except:'terminal:c'}});
 assert.deepEqual([...host.busyInputs.queues.values()].filter(queue=>queue.entries.length).map(queue=>queue.key),['terminal:c']);
 busy=false;
 for(let n=0;n<200&&host.busyInputs.queues.size;n++)await new Promise(r=>setTimeout(r,5));
 assert.deepEqual(sent.filter(x=>x.method==='Input.insertText').map(x=>x.params.text),['c']);
}));

test('MP-08/MP-10/MP-11 stopping the browser ends a parked input and a later retry cannot relaunch it',()=>using(async({host,chromium,connection,sent})=>{
 const opened=await host.request({op:'open',url:'about:blank'}),tab=opened.tabs[0];
 host.busyInputs.retryMs=30;let busy=true;
 connection.beforeSend=async(method)=>{if(busy&&method==='Page.getFrameTree')throw Object.assign(Error(`browser CDP method ${method} timed out after 5000ms`),{code:'browser_cdp_timeout'})};
 await host.request({op:'input',observed_by:'terminal:a',tab_id:tab.tab_id,generation:opened.generation,document_id:tab.document_id,input:{kind:'text',text:'a'}});
 assert.equal(host.busyInputs.queues.size,1);
 let starts=0;const start=chromium.start;chromium.start=async(...args)=>{starts++;return start(...args)};
 await host.request({op:'stop'});busy=false;
 await new Promise(r=>setTimeout(r,120));
 assert.equal(starts,0,'a stopped browser is not relaunched by a parked input');
 assert.equal(chromium.child,null);assert.equal(host.busyInputs.queues.size,0);
 assert.equal(sent.filter(x=>x.method==='Input.insertText').length,0);
}));

test('MP-08/MP-10/MP-11 the parking reply and the observer\'s state report its parked input (protocol 552), nobody else\'s',()=>using(async({host,connection,sent})=>{
 const opened=await host.request({op:'open',url:'about:blank'}),tab=opened.tabs[0];
 host.busyInputs.retryMs=5;let busy=true;
 connection.beforeSend=async(method)=>{if(busy&&method==='Page.getFrameTree')throw Object.assign(Error(`browser CDP method ${method} timed out after 5000ms`),{code:'browser_cdp_timeout'})};
 const type=(observed_by,text)=>host.request({op:'input',observed_by,tab_id:tab.tab_id,generation:opened.generation,document_id:tab.document_id,input:{kind:'text',text}});
 assert.equal((await type('terminal:a','a')).parked_input,1);
 assert.equal((await type('terminal:a','b')).parked_input,2);
 assert.equal((await host.request({op:'state',observed_by:'terminal:a'})).parked_input,2,'a state read answers without waiting for the busy renderer');
 assert.equal((await host.request({op:'state',observed_by:'terminal:b'})).parked_input,undefined);
 busy=false;
 for(let n=0;n<200&&host.busyInputs.queues.size;n++)await new Promise(r=>setTimeout(r,5));
 assert.equal((await host.request({op:'state',observed_by:'terminal:a'})).parked_input,undefined,'cleared once the input is admitted');
 assert.deepEqual(sent.filter(x=>x.method==='Input.insertText').map(x=>x.params.text),['a','b']);
}));

test('MP-08/MP-10/MP-11 a retirement from an older ownership change cannot retire the newer owner\'s parked input',()=>using(async({host,connection,sent})=>{
 const opened=await host.request({op:'open',url:'about:blank'}),tab=opened.tabs[0];
 host.busyInputs.retryMs=5;let busy=true;
 connection.beforeSend=async(method)=>{if(busy&&method==='Page.getFrameTree')throw Object.assign(Error(`browser CDP method ${method} timed out after 5000ms`),{code:'browser_cdp_timeout'})};
 const type=(observed_by,text)=>host.request({op:'input',observed_by,tab_id:tab.tab_id,generation:opened.generation,document_id:tab.document_id,input:{kind:'text',text}});
 await type('terminal:b','b');await type('terminal:c','c');
 await host.handle({id:1,method:'host.browser.retire_input',params:{tab_id:tab.tab_id,except:'terminal:c',epoch:2}});
 await host.handle({id:2,method:'host.browser.retire_input',params:{tab_id:tab.tab_id,except:'terminal:b',epoch:1}});
 busy=false;
 for(let n=0;n<200&&host.busyInputs.queues.size;n++)await new Promise(r=>setTimeout(r,5));
 assert.deepEqual(sent.filter(x=>x.method==='Input.insertText').map(x=>x.params.text),['c']);
}));

test('MP-08/MP-10/MP-11 a retirement for one tab is not suppressed by a newer ownership change of another tab',()=>using(async({host,connection,sent})=>{
 const opened=await host.request({op:'open',url:'about:blank'}),tab=opened.tabs[0];
 const other=await host.request({op:'open',url:'about:blank'});
 host.busyInputs.retryMs=5;let busy=true;
 connection.beforeSend=async(method)=>{if(busy&&method==='Page.getFrameTree')throw Object.assign(Error(`browser CDP method ${method} timed out after 5000ms`),{code:'browser_cdp_timeout'})};
 await host.request({op:'input',observed_by:'terminal:a',tab_id:tab.tab_id,generation:opened.generation,document_id:tab.document_id,input:{kind:'text',text:'a'}});
 await host.handle({id:1,method:'host.browser.retire_input',params:{tab_id:other.tab_id,except:'terminal:c',epoch:2}});
 await host.handle({id:2,method:'host.browser.retire_input',params:{tab_id:tab.tab_id,except:'terminal:b',epoch:1}});
 busy=false;
 for(let n=0;n<200&&host.busyInputs.queues.size;n++)await new Promise(r=>setTimeout(r,5));
 assert.deepEqual(sent.filter(x=>x.method==='Input.insertText'),[],'the older takeover of tab X still retires the previous owner\'s input');
}));

test('MP-08/MP-10/MP-11 a parked input refused as stale on an unchanged document is admitted again; a changed document drops it',()=>using(async({host,connection,sent})=>{
 const {UserDomainRefusal}=await import('./kernel-browser-refusal.mjs');
 const opened=await host.request({op:'open',url:'about:blank'}),tab=opened.tabs[0];
 host.busyInputs.retryMs=5;let busy=true,refusals=2;
 connection.beforeSend=async(method)=>{if(busy&&method==='Page.getFrameTree')throw Object.assign(Error(`browser CDP method ${method} timed out after 5000ms`),{code:'browser_cdp_timeout'})};
 const inputGuard=async()=>{if(refusals-->0)throw new UserDomainRefusal('stale_reference')};
 const type=text=>host.request({op:'input',observed_by:'terminal:a',tab_id:tab.tab_id,generation:opened.generation,document_id:tab.document_id,input:{kind:'text',text}},{inputGuard});
 await type('a');busy=false;
 for(let n=0;n<200&&host.busyInputs.queues.size;n++)await new Promise(r=>setTimeout(r,5));
 assert.deepEqual(sent.filter(x=>x.method==='Input.insertText').map(x=>x.params.text),['a'],'the geometry moved under the busy renderer, the document did not');
 busy=true;refusals=1000;await type('b');host.tabs.get(tab.tab_id).document_id='another';busy=false;
 for(let n=0;n<200&&host.busyInputs.queues.size;n++)await new Promise(r=>setTimeout(r,5));
 assert.deepEqual(sent.filter(x=>x.method==='Input.insertText').map(x=>x.params.text),['a'],'a changed document drops the input');
}));

test('MP-08/MP-10/MP-11 a disconnected terminal\'s observer retirement drops its parked input and keeps the others\'',()=>using(async({host,connection,sent})=>{
 const opened=await host.request({op:'open',url:'about:blank'}),tab=opened.tabs[0];
 host.busyInputs.retryMs=5;let busy=true;
 connection.beforeSend=async(method)=>{if(busy&&method==='Page.getFrameTree')throw Object.assign(Error(`browser CDP method ${method} timed out after 5000ms`),{code:'browser_cdp_timeout'})};
 const type=(observed_by,text)=>host.request({op:'input',observed_by,tab_id:tab.tab_id,generation:opened.generation,document_id:tab.document_id,input:{kind:'text',text}});
 await type('terminal:a','a');await type('terminal:b','b');
 await host.handle({id:1,method:'host.browser.retire_observer',params:{observer:'terminal:a'}});
 busy=false;
 for(let n=0;n<200&&host.busyInputs.queues.size;n++)await new Promise(r=>setTimeout(r,5));
 assert.deepEqual(sent.filter(x=>x.method==='Input.insertText').map(x=>x.params.text),['b']);
}));

test('MP-08/MP-10/MP-11 a parked retry retired inside its final input guard dispatches nothing',()=>using(async({host,connection,sent})=>{
 const opened=await host.request({op:'open',url:'about:blank'}),tab=opened.tabs[0];
 host.busyInputs.retryMs=5;let busy=true,reached,release;
 const inGuard=new Promise(r=>{reached=r}),gate=new Promise(r=>{release=r});
 connection.beforeSend=async(method)=>{if(busy&&method==='Page.getFrameTree')throw Object.assign(Error(`browser CDP method ${method} timed out after 5000ms`),{code:'browser_cdp_timeout'})};
 const inputGuard=async()=>{reached();await gate};
 await host.request({op:'input',observed_by:'terminal:a',tab_id:tab.tab_id,generation:opened.generation,document_id:tab.document_id,input:{kind:'text',text:'a'}},{inputGuard});
 busy=false;await inGuard;
 await host.handle({id:1,method:'host.browser.retire_input',params:{tab_id:tab.tab_id,except:'terminal:b'}});
 release();
 for(let n=0;n<200&&host.busyInputs.queues.size;n++)await new Promise(r=>setTimeout(r,5));
 assert.deepEqual(sent.filter(x=>x.method==='Input.insertText'),[]);
}));

test('MP-08/MP-10/MP-11 viewer input parks on the first fence read that times out, not after the last',()=>using(async({host,connection})=>{
 const opened=await host.request({op:'open',url:'about:blank'}),tab=opened.tabs[0];
 host.busyInputs.retryMs=60_000;let timedOut=0;
 connection.beforeSend=async(method)=>{if(!method.startsWith('Input.')){timedOut++;throw Object.assign(Error(`browser CDP method ${method} timed out after 5000ms`),{code:'browser_cdp_timeout'})}};
 await host.request({op:'input',tab_id:tab.tab_id,generation:opened.generation,document_id:tab.document_id,input:{kind:'text',text:'a'}});
 assert.equal(timedOut,1,'every further read would cost another 5 s of the 30 s the viewer waits');
 assert.equal(host.busyInputs.queues.size,1);
}));

test('MP-08/MP-10/MP-11 a busy renderer that is late to acknowledge a click never stops the browser',()=>using(async({host,connection,sent})=>{
 const opened=await host.request({op:'open',url:'about:blank'}),tab=opened.tabs[0];
 let stops=0;const stop=host.stop.bind(host);host.stop=async()=>{stops++;return stop()};
 connection.beforeSend=async(method,params)=>{if(method==='Input.dispatchMouseEvent'&&params.type==='mousePressed')throw Object.assign(Error(`browser CDP method ${method} timed out after 5000ms`),{code:'browser_cdp_timeout'})};
 await assert.rejects(host.request({op:'input',tab_id:tab.tab_id,generation:opened.generation,document_id:tab.document_id,input:{kind:'click',x:10,y:10}}),error=>error.code==='browser_cdp_timeout'&&error.afterDispatch===true);
 assert.equal(stops,0,'the press and its release were both sent in order: nothing is stuck, and the page is only busy');
 assert.ok(sent.some(x=>x.method==='Input.dispatchMouseEvent'&&x.params.type==='mouseReleased'),'the release was queued with the press');
 connection.beforeSend=null;
 assert.ok((await host.request({op:'state'})).tabs.length,'the browser is still there');
}));

// 2026-11-03: a click that lost its target (a solved challenge frame closing) reset the browser as if the owner had
// stopped it: every Tab left the Browser view and nothing brought them back until an agent asked for the browser.
test('MP-08/MP-10/MP-11 a dispatched input that fails resets the browser through recovery, keeping its Tabs',()=>using(async({host,connection})=>{
 const opened=await host.request({op:'open',url:'https://www.wikipedia.org/'}),tab=opened.tabs[0];
 connection.beforeSend=async(method,params)=>{if(method==='Input.dispatchMouseEvent'&&params.type==='mousePressed')throw Object.assign(Error('browser target is gone'),{code:'browser_target_not_found'})};
 const logged=[],write=process.stderr.write;process.stderr.write=(chunk,...rest)=>{logged.push(String(chunk));return true};
 try{await assert.rejects(host.request({op:'input',tab_id:tab.tab_id,generation:opened.generation,document_id:tab.document_id,input:{kind:'click',x:10,y:10}}),error=>error.code==='browser_target_not_found')}finally{process.stderr.write=write}
 connection.beforeSend=null;
 assert.ok(logged.some(line=>/^CHARIOX-LOG browser_reset after /.test(line)),`the reset names its reason in the controller log: ${logged}`);
 assert.equal(host.recovery.enabled,true,'the reset is a loss the browser recovers from, not a stop');
 await new Promise(r=>setTimeout(r,300));
 const state=await host.request({op:'state'});
 assert.equal(state.tabs.length,1,'the Tab comes back on the next request');
 assert.equal(state.tabs[0].tab_id,tab.tab_id);
}));

// r55: Chrome's band input has its own busy lane; page input and unbound input share the page lane.
test('MP-08/MP-10/MP-11 inputLane separates Chrome band input from page input', () => using(async ({ host }) => {
  host.displays.set('band', { binding_id: 'b1', regionTarget: { kind: 'browser_chrome' } });
  host.displays.set('popup', { binding_id: 'b2', regionTarget: { kind: 'browser_auxiliary' } });
  host.displays.set('page', { binding_id: 'b3', regionTarget: { kind: 'visible_page' } });
  assert.deepEqual(['b1', 'b2', 'b3', 'unknown', undefined].map(binding_id => host.inputLane({ op: 'input', binding_id })), ['band', 'band', 'page', 'page', 'page']);
  assert.equal(host.inputLane({ op: 'input', binding_id: 'b3', input: { kind: 'scroll' } }), 'wheel', 'r67: a parked wheel does not hold the keys behind it');
  assert.equal(host.inputLane({ op: 'input', binding_id: 'b3', input: { kind: 'key' } }), 'page');
  assert.equal(host.inputLane({ op: 'input', binding_id: 'b1', input: { kind: 'scroll' } }), 'band');
  // Row 1835: a page copy scrolls in the scroll queue, and one Tab never waits for another.
  const lane = (tab_id, kind) => host.inputLane({ op: 'input', tab_id, input: { kind: 'mirror', action: { kind } } });
  assert.equal(lane('a', 'scroll'), lane('a', 'scroll_to')); assert.notEqual(lane('a', 'scroll_to'), lane('a', 'click')); assert.equal(lane('a', 'set'), lane('a', 'click'));
  assert.notEqual(lane('a', 'click'), lane('b', 'click')); assert.notEqual(lane('a', 'scroll_to'), lane('b', 'scroll_to'));
  host.displays.clear();
}));

// r55: a person's first wheel on a busy page waited 5 s for the popup-evidence observer's renderer round trips (a wheel
// opens no window) and held the input lane; now it installs no observer.
test('MP-08/MP-10/MP-11 a scroll installs no popup-evidence observer in the page, a click does', () => using(async ({ host, sent }) => {
  const opened = await host.request({ op: 'open', url: 'about:blank' }), tab = opened.tabs[0];
  const input = (kind, extra) => host.request({ op: 'input', tab_id: tab.tab_id, generation: opened.generation, document_id: tab.document_id, _action_id: `action-${kind}`, input: { kind, x: 10, y: 20, ...extra } });
  sent.length = 0; await input('scroll', { delta_x: 0, delta_y: 120 });
  assert.equal(sent.some(x => x.method === 'Page.addScriptToEvaluateOnNewDocument'), false, 'no observer for a wheel');
  sent.length = 0; await input('click');
  assert.equal(sent.some(x => x.method === 'Page.addScriptToEvaluateOnNewDocument'), true, 'a click keeps its popup evidence');
}));

// r55: during a navigation preview a person's wheel goes by CDP (the handover flush must follow CDP acks). A busy
// renderer never acks it: awaiting the ack held the input lane 5-9 s and ended in an error. The dispatch order is
// CDP's own, so the wheel is sent without awaiting the ack, as for the native path.
test('MP-08/MP-10/MP-11 a person\'s wheel during a navigation preview does not wait for the renderer\'s ack', () => using(async ({ host, connection }) => {
  const opened = await host.request({ op: 'open', url: 'about:blank' }), tab = opened.tabs[0];
  host.displays.set('viewer', { tab_id: tab.tab_id, observed_by: 'terminal:a', expires: Date.now() + 60_000, close: async () => {} });
  host.mirror.streams.set('m', { tab_id: tab.tab_id, scope: 'terminal:a', navigationPreview: true });
  let released; const neverAcked = new Promise(resolve => { released = resolve; });
  connection.beforeSend = async method => { if (method === 'Input.dispatchMouseEvent') await neverAcked; };
  const started = performance.now();
  try { await Promise.race([
    host.request({ op: 'input', observed_by: 'terminal:a', _display_input: true, tab_id: tab.tab_id, generation: opened.generation, document_id: tab.document_id, input: { kind: 'scroll', x: 10, y: 20, delta_x: 0, delta_y: 120 } }),
    new Promise((_, reject) => setTimeout(() => reject(new Error('the wheel waited for the renderer ack')), 1500)),
  ]); assert.ok(performance.now() - started < 1500); }
  finally { released(); host.displays.clear(); host.mirror.streams.clear(); }
}));

// r55: the observation after a page-acknowledged input does not hold the person's reply (and with it the whole input
// lane) while a busy renderer takes its 5 s CDP timeouts; the reply carries the last observed Tab state.
test('MP-08/MP-10/MP-11 the post-input observation is bounded, the input reply does not wait for a busy page', () => using(async ({ host, sent }) => {
  const opened = await host.request({ op: 'open', url: 'about:blank' }), tab = opened.tabs[0];
  const reconcile = host.browser.reconcile.bind(host.browser);
  host.browser.reconcile = (...args) => sent.some(x => x.method === 'Input.insertText') ? new Promise(() => {}) : reconcile(...args);
  const started = performance.now();
  const reply = await host.request({ op: 'input', tab_id: tab.tab_id, generation: opened.generation, document_id: tab.document_id, input: { kind: 'text', text: 'a' } });
  assert.ok(performance.now() - started < 1500, `the reply waited for the observation: ${Math.round(performance.now() - started)} ms`);
  assert.ok(Array.isArray(reply.tabs));
}));

// Protocol 556: the viewer's 250 ms state poll becomes one parked wait per change plus one read.
const parkSignal=(host,after,wait_ms)=>host.handle({id:'p',method:'host.browser',params:{op:'state_signal',after,wait_ms}}).then(reply=>reply.result.signal);
test('MP-08/MP-10 a state read reports the signal taken before it and a parked wait ends on a Tab change',()=>using(async({host,handlers})=>{
 await host.request({op:'open',url:'https://example.com/a'});
 const first=await host.request({op:'state',state_wait:true});
 assert.equal(typeof first._state_signal,'number');
 assert.equal('_state_signal' in await host.request({op:'state'}),false,'a plain state read is unchanged');
 let answered;const parked=parkSignal(host,first._state_signal,5000).then(signal=>answered=signal);
 await new Promise(r=>setTimeout(r,60));assert.equal(answered,undefined,'parked');
 for(const method of ['Network.requestWillBeSent','Page.screencastFrame','DOM.childNodeInserted'])for(const handler of handlers)handler({method,params:{}});
 await new Promise(r=>setTimeout(r,30));assert.equal(answered,undefined,'unrelated events leave it parked');
 for(const handler of handlers)handler({method:'Target.targetInfoChanged',params:{targetInfo:{targetId:'target-1',type:'page'}}});
 assert.equal(await parked,first._state_signal+1);
 assert.equal(await parkSignal(host,first._state_signal,5000),first._state_signal+1,'a change before the wait arrived is not lost');
}));
test('MP-08/MP-10 a parked wait is answered at its deadline and by Tab or agent requests, not by a person\'s input',()=>using(async({host})=>{
 const opened=await host.request({op:'open',url:'https://example.com/a'});
 const signal=(await host.request({op:'state',state_wait:true}))._state_signal;
 const started=performance.now();assert.equal(await parkSignal(host,signal,80),signal);assert(performance.now()-started>=70,'an idle wait lasts its deadline');
 assert.equal(await parkSignal(host,null,5000),signal,'no baseline: answers at once');
 const tab=opened.tabs[0];
 const input=(extra={})=>host.handle({id:'i',method:'host.browser',params:{op:'input',tab_id:tab.tab_id,generation:opened.generation,document_id:tab.document_id,input:{kind:'text',text:'x'},...extra}});
 let woke=false;const parked=parkSignal(host,signal,400).then(()=>woke=true);
 await input();await new Promise(r=>setTimeout(r,60));assert.equal(woke,false,'a person\'s input leaves it parked');
 await input({_agent_input:true,observed_by:'agent:a'}).catch(()=>{});await parked;assert.equal(woke,true,'an agent acting wakes it');
 const second=(await host.request({op:'state',state_wait:true}))._state_signal;
 const waiting=parkSignal(host,second,5000);
 await host.handle({id:'n',method:'host.browser',params:{op:'navigate',tab_id:tab.tab_id,generation:opened.generation,document_id:tab.document_id,url:'https://example.com/b'}});
 assert((await waiting)>second,'a navigation wakes it');
}));
test('MP-08/MP-10 a parked wait starts no browser and never queues behind the host barrier lane',()=>using(async({host,chromium})=>{
 assert.equal(chromium.child,null);
 assert.equal(await parkSignal(host,0,20),0);assert.equal(chromium.child,null,'waiting never launches Chromium');
 const parked={method:'host.browser',params:{op:'state_signal',after:3,wait_ms:2000}};
 for(const reconcilable of [true,false,undefined])assert.deepEqual(scheduleHostRequest(parked,{canReconcileConcurrently:()=>reconcilable}),{kind:'bridge'});
 assert.deepEqual(scheduleHostRequest({method:'host.browser',params:{op:'state'}},{canReconcileConcurrently:()=>false}),{kind:'barrier'},'a plain state read keeps its viewport barrier');
}));


test('MP-08/MP-10 the first read after browser death restores stable tabs, active tab and groups', {timeout: 10000}, () => using(async ({host,chromium,handlers,sent,connection}) => {
  const a=await host.request({op:'open',url:'https://www.wikipedia.org/'});
  const b=await host.request({op:'open',url:'https://github.com/charioxai/chariox'});
  host.activeTarget=host.tabs.get(a.tab_id).target_id;
  await host.syncTabGroups([{tab_id:b.tab_id,label:'Mara'}]);
  await host.save();
  const generation=host.generation;
  chromium.child.signalCode='SIGSEGV';
  for(const handler of [...handlers])handler({method:'Chariox.browserDisconnected',params:{code:'browser_cdp_disconnected'}});
  await new Promise(r=>setTimeout(r,300));await host.start({allowStart:false}); // what the first read after the short wait does
  assert.equal(host.generation,generation+1,'the first read after the short wait restarts it');
  assert.deepEqual([...host.tabs.keys()],[a.tab_id,b.tab_id]);
  assert.equal(host.activeTarget,host.tabs.get(a.tab_id).target_id);
  assert.deepEqual(host.savedGroups,[{tab_id:b.tab_id,label:'Mara'}]);
  assert(sent.some(call=>call.method==='Target.activateTarget'&&call.params.targetId===host.activeTarget));
  const saved=JSON.parse(await readFile(path.join(host.root,'tabs.json'),'utf8'));
  assert.equal(saved.active_tab_id,a.tab_id);
}));

test('MP-08/MP-10 a retired display is a navigation race; a foreign display remains denied', () => using(async ({host}) => {
  const opened=await host.request({op:'open',url:'about:blank'});
  await assert.rejects(host.request({op:'screenshot',display_subscription_id:'retired',generation:opened.generation}), error=>error.code==='user_domain_stale_reference'&&error.race==='display_retired');
  host.displays.set('foreign',{observed_by:'terminal:other',expires:Date.now()+60000,close:async()=>{}});
  await assert.rejects(host.request({op:'screenshot',display_subscription_id:'foreign',generation:opened.generation}),{code:'user_domain_not_granted'});
}));

test('MP-08/MP-10 interrupted old-browser actions settle without replay or stopping the recovered browser', {timeout:10000}, () => using(async ({host,chromium,handlers}) => {
  const opened=await host.request({op:'open',url:'https://www.wikipedia.org/'});
  const began=Promise.withResolvers(),ended=Promise.withResolvers();
  host.browser.navigate=async()=>{began.resolve();await ended.promise;throw Object.assign(Error('cancelled'),{code:'browser_action_cancelled'});};
  const action=host.handle({id:'interrupted',method:'host.browser',params:{op:'navigate',tab_id:opened.tab_id,generation:opened.generation,url:'https://github.com/charioxai/chariox'}});
  await began.promise;
  chromium.child.signalCode='SIGSEGV';
  for(const handler of [...handlers])handler({method:'Chariox.browserDisconnected',params:{code:'browser_cdp_disconnected'}});
  await askAfterBackoff(host);ended.resolve();
  const reply=await action;
  assert.equal(reply.ok,false);assert.equal(reply.error.code,'browser_unavailable');assert.match(reply.error.message,/disconnected.*not replayed/);
  assert.match(reply.error.message,/cause=browser_crashed_sigsegv: Chrome crashed with SIGSEGV/);
  assert.equal(host.generation,opened.generation+1);assert(host.browser);assert.equal(chromium.child.signalCode,null);
  assert.equal(host.tabs.get(opened.tab_id).url,'https://www.wikipedia.org/');
}));

test('Row 1101: retired browser preserves its crash exit info across restart even after lastExit clears and a new browser launches', {timeout:10000}, () => using(async ({host,chromium,handlers}) => {
  const opened=await host.request({op:'open',url:'https://www.wikipedia.org/'});
  const firstBrowser=host.browser;
  const began=Promise.withResolvers(),ended=Promise.withResolvers();
  firstBrowser.navigate=async()=>{began.resolve();await ended.promise;throw Object.assign(Error('cancelled'),{code:'browser_action_cancelled'});};
  const origStart=chromium.start;
  chromium.lastExit=null;
  chromium.awaitExitInfo=async(_timeoutMs,conn)=>conn?.exitInfo??(conn&&conn!==chromium.connection?null:chromium.lastExit);
  chromium.start=async()=>{const res=await origStart();chromium.connection=host.browser?.connection??null;chromium.lastExit=null;return res;};
  const action=host.handle({id:'r1101-interrupted',method:'host.browser',params:{op:'navigate',tab_id:opened.tab_id,generation:opened.generation,url:'https://github.com/charioxai/chariox'}});
  await began.promise;
  // Simulate disconnect arriving before child exit was recorded on connection.exitInfo;
  // only chromium.lastExit / child.signalCode carries SIGSEGV when startNow() retires firstBrowser.
  chromium.child.signalCode='SIGSEGV';
  for(const handler of [...handlers])handler({method:'Chariox.browserDisconnected',params:{code:'browser_cdp_disconnected'}});
  firstBrowser.connection.exitInfo=null;
  await askAfterBackoff(host);
  // Replacement browser is live (lastExit cleared, child clean) and later suffers a different exit;
  // the interrupted action from firstBrowser must still report firstBrowser's SIGSEGV cause.
  chromium.lastExit={cause:'browser_crashed_sigabrt',summary:'browser_crashed_sigabrt: Chrome crashed with SIGABRT'};
  ended.resolve();
  const reply=await action;
  assert.equal(reply.ok,false);
  assert.equal(reply.error.code,'browser_unavailable');
  assert.match(reply.error.message,/cause=browser_crashed_sigsegv: Chrome crashed with SIGSEGV/);
  assert.doesNotMatch(reply.error.message,/SIGABRT/);
}));

test('MP-08/MP-10 concurrent recovery reads launch one browser and explicit stop stays stopped', () => using(async ({host,chromium}) => {
  let starts=0;const start=chromium.start;chromium.start=async()=>{starts++;return start();};
  const opened=await host.request({op:'open',url:'about:blank'});chromium.child.exitCode=139;
  const states=await Promise.all(Array.from({length:8},()=>host.request({op:'state'})));
  assert.equal(starts,2);assert(states.every(state=>state.generation===opened.generation+1));
  assert(states.every(state=>state.tabs.length===1&&state.tabs[0].tab_id===opened.tab_id));
  await host.stop();await new Promise(r=>setTimeout(r,300));assert.equal(starts,2);assert.equal(host.recovery.enabled,false);
  await assert.rejects(host.request({op:'state'}),{code:'browser_unavailable'});
}));

// A lost browser comes back when a request asks for it, after the short wait the recovery sets; a read inside the wait is refused.
async function askAfterBackoff(host){
  await new Promise(r=>setTimeout(r,300));
  return host.request({op:'state'});
}
// 2026-10-31: closing the kernel browser's window brought it back at once, with nobody looking.
test('MP-08/MP-10 a lost browser is not relaunched while nothing asks for it; the next request starts it', {timeout:10000}, () => using(async ({host,chromium,handlers}) => {
  const opened=await host.request({op:'open',url:'https://www.wikipedia.org/'});
  let starts=0;const start=chromium.start;chromium.start=async()=>{starts++;return start();};
  chromium.child.signalCode='SIGSEGV';
  for(const handler of [...handlers])handler({method:'Chariox.browserDisconnected',params:{code:'browser_cdp_disconnected'}});
  await assert.rejects(host.request({op:'state'}),e=>e.code==='browser_unavailable'&&/cause=browser_crashed_sigsegv: Chrome crashed with SIGSEGV/.test(e.message),'a read inside the wait is refused with the real crash cause');
  await new Promise(r=>setTimeout(r,700));
  assert.equal(starts,0,'nobody is asking: no relaunch');
  assert.equal(host.recovery.enabled,true);
  const state=await host.request({op:'state'});
  assert.equal(starts,1,'a request is demand');
  assert.equal(state.generation,opened.generation+1);assert(state.tabs.some(tab=>tab.tab_id===opened.tab_id),'its tabs come back');
}));

test('Row 954: rapid crash loop quarantines tabs while preserving their URLs in tabs.json and allowing reload resume after stability', {timeout:10000}, () => using(async ({host,chromium,handlers}) => {
  const safe=await host.request({op:'open',url:'https://example.com/'});
  const bad=await host.request({op:'open',url:'https://console.cloud.google.com/auth/clients'});
  const logged=[];
  const origWrite=process.stderr.write.bind(process.stderr);
  process.stderr.write=(chunk,...rest)=>{const text=String(chunk);if(text.includes('CHARIOX-LOG '))logged.push(text.trim());return origWrite(chunk,...rest);};
  try {
    // 1st rapid crash -> restores both URLs once (transient crash keeps tabs intact).
    chromium.child.signalCode='SIGSEGV';
    for(const handler of [...handlers])handler({method:'Chariox.browserDisconnected',params:{code:'browser_cdp_disconnected'}});
    await new Promise(r=>setTimeout(r,300));
    const after1=await host.request({op:'state'});
    assert.equal(after1.tabs.find(t=>t.tab_id===safe.tab_id)?.url,'https://example.com/');
    assert.equal(after1.tabs.find(t=>t.tab_id===bad.tab_id)?.url,'https://console.cloud.google.com/auth/clients');

    // 2nd consecutive rapid crash (<60s) -> quarantines the active crashing tab to about:blank while keeping other tabs AND preserving its real URL in tabs.json.
    chromium.child.signalCode='SIGSEGV';
    for(const handler of [...handlers])handler({method:'Chariox.browserDisconnected',params:{code:'browser_cdp_disconnected'}});
    await new Promise(r=>setTimeout(r,550));
    const after2=await host.request({op:'state'});
    assert.equal(after2.tabs.find(t=>t.tab_id===safe.tab_id)?.url,'https://example.com/','other tab still restored');
    const quarantined=after2.tabs.find(t=>t.tab_id===bad.tab_id);
    assert.equal(quarantined?.url,'about:blank','crashing active tab is not re-opened on crash loop');
    assert.match(quarantined?.title??'',/held back after browser crash/i);
    assert.ok(logged.some(l=>l.includes('browser_restore_quarantined scope=active count=1 rapid_crashes=2')),`expected quarantine log, got ${JSON.stringify(logged)}`);
    const saved2=JSON.parse(await readFile(path.join(host.root,'tabs.json'),'utf8'));
    assert.equal(saved2.tabs.find(t=>t.tab_id===bad.tab_id)?.url,'https://console.cloud.google.com/auth/clients','tabs.json preserves quarantined tab URL');
    assert.equal(saved2.rapid_crashes,2);

    // 3rd consecutive rapid crash (<60s) -> quarantines all tabs while preserving every real URL in tabs.json.
    chromium.child.signalCode='SIGSEGV';
    for(const handler of [...handlers])handler({method:'Chariox.browserDisconnected',params:{code:'browser_cdp_disconnected'}});
    await new Promise(r=>setTimeout(r,1050));
    const after3=await host.request({op:'state'});
    assert.equal(after3.tabs.find(t=>t.tab_id===safe.tab_id)?.url,'about:blank','remaining tab quarantined on 3rd rapid crash');
    assert.equal(after3.tabs.find(t=>t.tab_id===bad.tab_id)?.url,'about:blank','active tab remains quarantined on 3rd rapid crash');
    assert.ok(logged.some(l=>l.includes('browser_restore_quarantined scope=all count=2 rapid_crashes=3')),`expected all-tabs quarantine log, got ${JSON.stringify(logged)}`);
    const saved3=JSON.parse(await readFile(path.join(host.root,'tabs.json'),'utf8'));
    assert.equal(saved3.tabs.find(t=>t.tab_id===safe.tab_id)?.url,'https://example.com/','tabs.json preserves safe tab URL on 3rd crash');
    assert.equal(saved3.tabs.find(t=>t.tab_id===bad.tab_id)?.url,'https://console.cloud.google.com/auth/clients','tabs.json preserves active tab URL on 3rd crash');

    // Stable reset clears rapid_crashes in tabs.json while preserving real URLs; reloading a held-back tab resumes its saved URL.
    host.noteBrowserStable();
    await host.saving;
    const savedStable=JSON.parse(await readFile(path.join(host.root,'tabs.json'),'utf8'));
    assert.equal(savedStable.rapid_crashes,undefined,'stable reset clears rapid_crashes');
    assert.equal(savedStable.last_crash_at_ms,undefined,'stable reset clears last_crash_at_ms');
    assert.equal(savedStable.tabs.find(t=>t.tab_id===safe.tab_id)?.url,'https://example.com/','tabs.json keeps safe URL after stable reset');
    assert.equal(savedStable.tabs.find(t=>t.tab_id===bad.tab_id)?.url,'https://console.cloud.google.com/auth/clients','tabs.json keeps held-back URL after stable reset');

    // Reloading via Ctrl+R (CDP bitmask modifiers: 2) resumes the held-back safe tab.
    const safeTab=after3.tabs.find(t=>t.tab_id===safe.tab_id);
    const resumed=await host.request({op:'input',tab_id:safe.tab_id,generation:after3.generation,document_id:safeTab.document_id,input:{kind:'key',key:'r',modifiers:2}});
    assert.equal(resumed.tabs.find(t=>t.tab_id===safe.tab_id)?.url,'https://example.com/','Ctrl+R (modifiers bitmask 2) resumes a held-back tab');
    assert.equal(host.quarantinedRestoreUrls.has(safe.tab_id),false,'resumed tab leaves quarantine');

    // Web client Reload button sends navigate with the tab's current url (about:blank), which must also resume the held-back active tab instead of dropping its URL.
    const resumedByNav=await host.request({op:'navigate',tab_id:bad.tab_id,generation:resumed.generation,url:'about:blank'});
    assert.equal(resumedByNav.tabs.find(t=>t.tab_id===bad.tab_id)?.url,'https://console.cloud.google.com/auth/clients','navigate(about:blank) reload resumes held-back tab');
    assert.equal(host.quarantinedRestoreUrls.has(bad.tab_id),false,'reload-resumed tab leaves quarantine');
  } finally {
    process.stderr.write=origWrite;
  }
}));

test('Row 954: persisted rapid_crashes survives a controller restart without quarantining on clean start, and preserves Web Bot Auth binding on quarantine', {timeout:10000}, () => using(async ({host,chromium,handlers}, root) => {
  await writeFile(path.join(root,'tabs.json'),JSON.stringify({
    generation:4,
    active_tab_id:'host-tab-wba',
    last_crash_at_ms:Date.now()-5000,
    rapid_crashes:1,
    tabs:[{tab_id:'host-tab-wba',url:'https://console.cloud.google.com/auth/clients',web_bot_auth:true,web_bot_auth_project_id:'proj-wba'}],
  }));
  // Clean controller start carries persisted rapid_crashes=1 without quarantining yet.
  await host.request({op:'start'});
  assert.equal(host.rapidCrashes,1,'controller restart carries persisted rapid crash count');
  assert.equal(host.quarantinedRestoreUrls.size,0,'controller restart itself must not quarantine');
  // One real crash within 60s raises the carried count to 2 -> quarantines while keeping web_bot_auth metadata in tabs.json.
  chromium.child.signalCode='SIGSEGV';
  for(const handler of [...handlers])handler({method:'Chariox.browserDisconnected',params:{code:'browser_cdp_disconnected'}});
  await new Promise(r=>setTimeout(r,300));
  const afterCrash=await host.request({op:'state'});
  assert.equal(afterCrash.tabs.find(t=>t.tab_id==='host-tab-wba')?.url,'about:blank','2nd crash across controller restart quarantines active tab');
  const saved=JSON.parse(await readFile(path.join(root,'tabs.json'),'utf8'));
  const savedTab=saved.tabs.find(t=>t.tab_id==='host-tab-wba');
  assert.equal(savedTab?.url,'https://console.cloud.google.com/auth/clients');
  assert.equal(savedTab?.web_bot_auth,true,'quarantined tab preserves web_bot_auth flag in tabs.json');
  assert.equal(savedTab?.web_bot_auth_project_id,'proj-wba','quarantined tab preserves web_bot_auth_project_id in tabs.json');
}));

test('Row 954: clean window closes, launch failures and normal restarts never quarantine tabs', {timeout:10000}, () => using(async ({host,chromium,handlers}) => {
  const safe=await host.request({op:'open',url:'https://example.com/'});
  const active=await host.request({op:'open',url:'https://www.wikipedia.org/'});
  // Two consecutive clean exits (code=0, e.g. person closing the Chrome window) within 60s must never quarantine.
  for(const waitMs of [300, 550]){
    chromium.child.exitCode=0;
    chromium.child.signalCode=null;
    for(const handler of [...handlers])handler({method:'Chariox.browserDisconnected',params:{code:'browser_cdp_disconnected'}});
    await new Promise(r=>setTimeout(r,waitMs));
    const state=await host.request({op:'state'});
    assert.equal(state.tabs.find(t=>t.tab_id===safe.tab_id)?.url,'https://example.com/');
    assert.equal(state.tabs.find(t=>t.tab_id===active.tab_id)?.url,'https://www.wikipedia.org/','clean close must not quarantine active tab');
    assert.equal(host.rapidCrashes,0);
  }
  // One real crash followed by a transient launch failure still counts as only 1 crash (not 2).
  chromium.child.signalCode='SIGSEGV';
  for(const handler of [...handlers])handler({method:'Chariox.browserDisconnected',params:{code:'browser_cdp_disconnected'}});
  await new Promise(r=>setTimeout(r,1050));
  const origStart=chromium.start;
  let failedOnce=false;
  chromium.start=async(...args)=>{if(!failedOnce){failedOnce=true;throw Object.assign(new Error('MD-2: host Chromium launch failed'),{code:'browser_startup_timeout'});}return origStart(...args);};
  await assert.rejects(host.request({op:'state'}),{code:'browser_startup_timeout'});
  await new Promise(r=>setTimeout(r,2100));
  const afterLaunchFail=await host.request({op:'state'});
  assert.equal(host.rapidCrashes,1,'launch failure must not increment crash quarantine count');
  assert.equal(afterLaunchFail.tabs.find(t=>t.tab_id===active.tab_id)?.url,'https://www.wikipedia.org/','1 crash + 1 launch failure must not quarantine');
}));

test('Row 1322: mid-restore browser crash preserves crash count across stopNow(recovering) and quarantines the crashing tab instead of looping', {timeout:10000}, () => using(async ({host,chromium,handlers}) => {
  const safe=await host.request({op:'open',url:'https://example.com/'});
  const bad=await host.request({op:'open',url:'https://console.cloud.google.com/auth/clients'});
  const logged=[];
  const origWrite=process.stderr.write.bind(process.stderr);
  process.stderr.write=(chunk,...rest)=>{const text=String(chunk);if(text.includes('CHARIOX-LOG '))logged.push(text.trim());return origWrite(chunk,...rest);};
  try {
    // 1st crash -> recovery starts restoring tabs, and Chrome crashes AGAIN mid-restore while opening console.cloud.google.com
    // BEFORE save() completes, forcing startNow() into catch -> stopNow({ recovering: true }).
    chromium.child.signalCode='SIGSEGV';
    for(const handler of [...handlers])handler({method:'Chariox.browserDisconnected',params:{code:'browser_cdp_disconnected'}});
    await new Promise(r=>setTimeout(r,300));
    const origCreateTab=host.createTab.bind(host);
    let crashedMidRestore=false;
    host.createTab=async(url,tabId,opts)=>{
      if(!crashedMidRestore && url==='https://console.cloud.google.com/auth/clients'){
        crashedMidRestore=true;
        chromium.child.signalCode='SIGSEGV';
        chromium.connection.closeReason='cdp_pipe_eof';
        chromium.connection.open=false;
        throw new Error('MD-2: private CDP pipe closed');
      }
      return origCreateTab(url,tabId,opts);
    };
    await assert.rejects(host.request({op:'state'}));
    // Next recovery must NOT reset rapidCrashes to 0; it must recognize the mid-restore crash (count=2) and quarantine console.cloud.google.com.
    await new Promise(r=>setTimeout(r,550));
    const afterMidRestoreCrash=await host.request({op:'state'});
    assert.equal(afterMidRestoreCrash.tabs.find(t=>t.tab_id===safe.tab_id)?.url,'https://example.com/','safe tab still restored');
    assert.equal(afterMidRestoreCrash.tabs.find(t=>t.tab_id===bad.tab_id)?.url,'about:blank','mid-restore crashing tab must be quarantined on 2nd crash');
    assert.equal(host.rapidCrashes,2,'rapid crash count must increment across mid-restore crash');
    assert.ok(logged.some(l=>l.includes('browser_restore_quarantined scope=active count=1 rapid_crashes=2')),`expected quarantine log, got ${JSON.stringify(logged)}`);
  } finally {
    process.stderr.write=origWrite;
  }
}));

test('Row 1322: renderer-quarantined tab reports clear title and recovers via toolbar BrowserReload', {timeout:10000}, () => using(async ({host,connection,pages,handlers}) => {
  const origSend=connection.send.bind(connection);
  connection.send=async(method,params,session)=>{
    if(method==='Page.reload'){
      const target=session?.replace('session-','');
      if(pages.has(target))pages.set(target,{...pages.get(target),document_id:'loader-reloaded'});
      return {};
    }
    if(method==='Page.navigate'){
      const target=session?.replace('session-','');
      if(pages.has(target))pages.set(target,{...pages.get(target),url:params.url,document_id:'loader-navigated'});
      return {frameId:'frame',loaderId:'loader-navigated'};
    }
    return origSend(method,params,session);
  };
  const opened=await host.request({op:'open',url:'https://console.cloud.google.com/'});
  const tab=opened.tabs.find(t=>t.tab_id===opened.tab_id);
  const targetId=host.tabs.get(tab.tab_id).target_id;
  const sessionId=host.browser.sessionsByTarget.get(targetId);
  const emit=msg=>{for(const h of [...handlers])h(msg);};
  // 3 rapid renderer crashes enter renderer quarantine.
  emit({method:'Inspector.targetCrashed',sessionId,params:{}});
  emit({method:'Page.frameNavigated',sessionId,params:{frame:{loaderId:'loader-r1'}}});
  emit({method:'Inspector.targetCrashed',sessionId,params:{}});
  emit({method:'Page.frameNavigated',sessionId,params:{frame:{loaderId:'loader-r2'}}});
  emit({method:'Inspector.targetCrashed',sessionId,params:{}});
  assert.equal(host.browser.rendererRecovery.isQuarantined(targetId),true);
  const quarantinedState=await host.request({op:'state'});
  const qTab=quarantinedState.tabs.find(t=>t.tab_id===tab.tab_id);
  assert.equal(qTab.title,'Tab crashed repeatedly (reload or navigate to restore)');
  // Human toolbar BrowserReload clears quarantine and reloads the tab cleanly.
  const reloaded=await host.request({
    op:'input',
    tab_id:tab.tab_id,
    generation:quarantinedState.generation,
    document_id:qTab.document_id,
    input:{kind:'key',key:'BrowserReload'},
  });
  assert.equal(host.browser.rendererRecovery.isQuarantined(targetId),false);
  assert.notEqual(reloaded.tabs.find(t=>t.tab_id===tab.tab_id)?.title,'Tab crashed repeatedly (reload or navigate to restore)');

  // Re-quarantine and verify address-bar navigate also escapes renderer quarantine cleanly.
  emit({method:'Inspector.targetCrashed',sessionId,params:{}});
  emit({method:'Page.frameNavigated',sessionId,params:{frame:{loaderId:'loader-n1'}}});
  emit({method:'Inspector.targetCrashed',sessionId,params:{}});
  emit({method:'Page.frameNavigated',sessionId,params:{frame:{loaderId:'loader-n2'}}});
  emit({method:'Inspector.targetCrashed',sessionId,params:{}});
  assert.equal(host.browser.rendererRecovery.isQuarantined(targetId),true);
  const q2=await host.request({op:'state'});
  const q2Tab=q2.tabs.find(t=>t.tab_id===tab.tab_id);
  const navigated=await host.request({
    op:'navigate',
    tab_id:tab.tab_id,
    generation:q2.generation,
    document_id:q2Tab.document_id,
    url:'https://example.com/',
  });
  assert.equal(host.browser.rendererRecovery.isQuarantined(targetId),false);
  assert.equal(navigated.tabs.find(t=>t.tab_id===tab.tab_id)?.url,'https://example.com/');
}, { realCdp: true }));

test('MP-08/MP-10 a cancelled viewer does not cancel shared browser recovery', () => using(async ({host,chromium}) => {
  const opened=await host.request({op:'open',url:'about:blank'});chromium.child.exitCode=139;
  const start=chromium.start,began=Promise.withResolvers(),gate=Promise.withResolvers();
  chromium.start=async()=>{began.resolve();await gate.promise;return start();};
  const controller=new AbortController();
  const cancelled=host.request({op:'state'},{signal:controller.signal});
  const rejected=assert.rejects(cancelled,{code:'browser_action_cancelled'});
  await began.promise;const other=host.request({op:'state'});controller.abort();gate.resolve();
  await rejected;const state=await other;
  assert.equal(state.generation,opened.generation+1);assert.equal(state.tabs[0].tab_id,opened.tab_id);
  assert(host.browser);assert.equal(host.recovery.enabled,true);
}));

test('MP-08/MP-10 recovery restores every tab before one inventory read', () => using(async ({host},root) => {
  const tabs=Array.from({length:8},(_,i)=>({tab_id:`host-tab-restored-${i}`,url:`https://en.wikipedia.org/wiki/Web_browser#${i}`}));
  await writeFile(path.join(root,'tabs.json'),JSON.stringify({generation:7,tabs,active_tab_id:tabs[2].tab_id}));
  let reads=0;const factory=host.browserFactory;
  host.browserFactory=connection=>{const browser=factory(connection),read=browser.reconcile;browser.reconcile=async(...args)=>{reads++;return read(...args)};return browser;};
  await host.start();
  assert.equal(reads,1,'restoring N tabs must not wait for N all-page renderer inventories');
  assert.deepEqual([...host.tabs.keys()],tabs.map(tab=>tab.tab_id));
  assert.equal(host.activeTarget,host.tabs.get(tabs[2].tab_id).target_id);
}));

for(const late of [false,true])test(`MP-08/MP-10 a disconnected page input never cancels browser recovery (late=${late})`,{timeout:10000},()=>using(async({host,chromium,connection,handlers})=>{
 let live=true;chromium.connection=connection;connection.isOpen=()=>live;
 const start=chromium.start;chromium.start=async()=>{live=true;return start();};
 const opened=await host.request({op:'open',url:'https://www.wikipedia.org/'}),tab=opened.tabs[0];
 const began=Promise.withResolvers(),gate=Promise.withResolvers();let presses=0;
 connection.beforeSend=async method=>{if(method==='Input.dispatchMouseEvent'){presses++;began.resolve();await gate.promise;throw Object.assign(Error('pipe closed'),{code:'browser_cdp_disconnected'});}};
 const action=host.handle({id:'page-input',method:'host.browser',params:{op:'input',_agent_input:true,tab_id:opened.tab_id,generation:opened.generation,document_id:tab.document_id,input:{kind:'scroll',x:20,y:20,delta_x:0,delta_y:120}}});
 await began.promise;chromium.child.signalCode='SIGSEGV';live=false;
 for(const handler of [...handlers])handler({method:'Chariox.browserDisconnected',params:{code:'browser_cdp_disconnected'}});
 if(late)await askAfterBackoff(host);
 gate.resolve();const reply=await action;
 assert.equal(reply.ok,false);assert.equal(reply.error.code,'browser_unavailable');assert.match(reply.error.message,/not replayed/);
 await askAfterBackoff(host);
 assert.equal(host.generation,opened.generation+1);assert(host.browser);assert.equal(host.recovery.enabled,true);assert(host.tabs.has(opened.tab_id));assert.equal(presses,1,'the old input is never replayed');
}));

// MP-08/MP-10: an opaque absent Tab is obsolete, not evidence of a lost grant.
test('retired tab reads do not revoke an owner grant',async()=>{
 const {resolveDisplayTarget}=await import('./kernel-browser-display-document.mjs');
 const host=Object.assign(Object.create(KernelBrowserHost.prototype),{generation:1,tabs:new Map(),reconcile:async()=>{},timing:()=>{}});
 const command={generation:1,tab_id:'retired-tab'};
 for(const read of [()=>host.target(command),()=>host.mirrorTarget(command),()=>resolveDisplayTarget(host,command)])await assert.rejects(read(),e=>e.code==='user_domain_stale_reference'&&e.race==='display_retired');
});

// MP-08/MP-10: a state request carries agent groups while teardown has no live
// targets. That attribution update must not replace the last durable inventory.
test('group synchronization during recovery cannot save an empty registry',()=>using(async({host,chromium})=>{
 const first=await host.request({op:'open',url:'https://www.wikipedia.org/'});
 const second=await host.request({op:'open',url:'https://github.com/charioxai/chariox'});
 const groups=[{tab_id:second.tab_id,label:'Agent'}];await host.syncTabGroups(groups);
 const ids=[...host.tabs.keys()],old=host.browser;
 old.close=async()=>{host.tabs.clear();await host.syncTabGroups(groups)};
 chromium.child.signalCode='SIGSEGV';await host.request({op:'start'});
 assert.deepEqual([...host.tabs.keys()],ids);
 assert.deepEqual(host.savedGroups,groups);assert.equal(host.restoring,false);
}));

test('group updates during restoration do not apply a partial native inventory',()=>using(async({host})=>{
 const opened=await host.request({op:'open',url:'https://www.wikipedia.org/'});let applied=0;
 host.tabGroups={sync:async()=>{applied++}};host.restoring=true;
 const groups=[{tab_id:opened.tab_id,label:'Agent'}];await host.syncTabGroups(groups);
 assert.equal(applied,0);assert.deepEqual(host.savedGroups,groups);
 await host.syncTabGroups(groups,{restore:true});assert.equal(applied,1);host.restoring=false;
}));

// MP-08/MP-10: restoring the registry must retain selection.
test('restart retains the active regular Tab', () => using(async ({host}, root) => {
  const first = await host.request({op:'open',url:'https://example.com/first'});
  await host.request({op:'open',url:'https://example.com/second'});
  host.activeTarget = host.tabs.get(first.tab_id).target_id;
  await host.save();
  const saved = JSON.parse(await readFile(path.join(root,'tabs.json'),'utf8'));
  assert.equal(saved.active_tab_id, first.tab_id);
}));

test('MP-08/MP-10: active first Tab is selected after every saved Tab reopens', () => using(async ({host}, root) => {
  const first = await host.request({op:'open',url:'https://example.com/first'});
  await host.request({op:'open',url:'https://example.com/second'});
  host.activeTarget = host.tabs.get(first.tab_id).target_id;
  await host.save();await host.stop();await host.start();
  assert.equal(host.activeTarget, host.tabs.get(first.tab_id).target_id);
}));

// MP-08/MP-10/MP-11: mirrored input can target a page in a background Chrome window.
// Its admitted human intent must supersede a pending native-window restoration.
for (const actor of ['human','mirror-human','agent','denied']) test(`MP-08/MP-10/MP-11: ${actor} input preserves the correct pending selection`, () => using(async ({host,connection},root) => {
  const todo=await host.request({op:'open',url:'https://example.com/todo'});
  const docs=await host.request({op:'open',url:'https://example.com/documents'});
  const target=id=>host.tabs.get(id).target_id;let active=target(docs.tab_id);
  host.tabGroups={active:async()=>active};host.activeTarget=active;
  const send=connection.send.bind(connection);connection.send=async(method,params,session)=>{if(method==='Target.activateTarget')active=params.targetId;return send(method,params,session)};
  const pending={tab_id:docs.tab_id,app_origin:null,apps:[],until:Date.now()+30000};host.pendingActive=pending;
  fixture.secretFocused=false;
  if(actor==='mirror-human')host.mirror.resolveInput=async()=>({perform:async()=>{},fenced:false});
  const input=host.request({op:'input',tab_id:todo.tab_id,generation:todo.generation,document_id:host.tabs.get(todo.tab_id).document_id,...(actor==='agent'?{_agent_input:true}:{}),input:actor==='denied'?{kind:'click',x:-1,y:0}:actor==='mirror-human'?{kind:'mirror',action:{kind:'set',node_id:'n1',value:'unsent draft'}}:{kind:'text',text:'unsent draft'}});
  if(actor==='denied'){await assert.rejects(input,PointerOutsideViewport);assert.equal(host.pendingActive,pending)}
  else {await input;const saved=JSON.parse(await readFile(path.join(root,'tabs.json'),'utf8'));assert.equal(saved.active_tab_id,actor==='human'||actor==='mirror-human'?todo.tab_id:docs.tab_id)}
}));

// MP-08/MP-10/MP-11: a saved selection that can never return must not hide the live native selection.
test('MP-08/MP-10: an expired selection intent for an App that never binds yields to the native selection', () => using(async ({host,connection},root) => {
 const plain=await host.request({op:'open',url:'https://example.com/plain'});
 const target=host.tabs.get(plain.tab_id).target_id;
 host.tabGroups={active:async()=>target};host.activeTarget=target;
 host.pendingActive={tab_id:null,app_origin:'https://app.gone.invalid',apps:['https://app.gone.invalid'],until:Date.now()-1};
 await host.reconcile();
 assert.equal(host.pendingActive,null);
 assert.equal(host.activeTarget,target);
 assert.equal(JSON.parse(await readFile(path.join(root,'tabs.json'),'utf8')).active_tab_id,plain.tab_id);
}));

test('MP-08/MP-10: closing the selected Tab cancels its pending selection intent', () => using(async ({host}) => {
 const first=await host.request({op:'open',url:'https://example.com/first'});
 const second=await host.request({op:'open',url:'https://example.com/second'});
 // An origin that has not rebound keeps the restore unsettled, so only Close can cancel the intent.
 host.pendingActive={tab_id:first.tab_id,app_origin:null,apps:['https://app.unready.invalid'],until:Date.now()+30000};
 await host.request({op:'close',tab_id:first.tab_id,generation:first.generation,document_id:host.tabs.get(first.tab_id).document_id});
 assert.equal(host.pendingActive,null);
 assert(host.tabs.has(second.tab_id));
}));

test('MP-08/MP-11: restoring a selection retires native capture before activating its window', () => using(async ({host,connection}) => {
 const first=await host.request({op:'open',url:'https://example.com/first'});
 await host.request({op:'open',url:'https://example.com/second'});
 host.pendingActive={tab_id:first.tab_id,app_origin:null,apps:[],until:Date.now()};
 let retired=false;host.retireNativeForeground=async()=>{retired=true};
 const send=connection.send.bind(connection);connection.send=async(method,params,session)=>{if(method==='Target.activateTarget')assert(retired,'old native capture must retire before focus moves');return send(method,params,session)};
 await host.reconcile();
}));

for (const mirrored of [false,true]) test(`MP-08/MP-10/MP-11: ${mirrored?'DOM':'physical'} human input rechecks a stale matching selection`, () => using(async ({host,connection},root) => {
 const todo=await host.request({op:'open',url:'https://example.com/todo'});
 const docs=await host.request({op:'open',url:'https://example.com/documents'});
 const target=id=>host.tabs.get(id).target_id;let active=target(docs.tab_id),activations=0;
 host.tabGroups={active:async()=>active};host.activeTarget=target(todo.tab_id);
 const send=connection.send.bind(connection);connection.send=async(method,params,session)=>{if(method==='Target.activateTarget'){active=params.targetId;activations++}return send(method,params,session)};
 if(mirrored)host.mirror.resolveInput=async()=>({perform:async()=>{},fenced:false});
 const input={op:'input',tab_id:todo.tab_id,generation:todo.generation,document_id:host.tabs.get(todo.tab_id).document_id,input:mirrored?{kind:'mirror',action:{kind:'set',node_id:'n1',value:'draft'}}:{kind:'text',text:'draft'}};
 await host.request(input);
 assert.equal(host.activeTarget,target(todo.tab_id),'a delayed native change cannot replace the admitted human selection');
 assert.equal(active,target(todo.tab_id));assert.equal(activations,1);
 await host.request(input);assert.equal(activations,1,'already selected native tab requires no activation');
 const saved=JSON.parse(await readFile(path.join(root,'tabs.json'),'utf8'));assert.equal(saved.active_tab_id,todo.tab_id);
}));

// MP-08/MP-10: a click whose page opens a Tab (window.open, target=_blank) leaves Chromium showing that Tab; the opener's admitted selection must not pull focus back.
test('MP-08/MP-10 a Tab opened by the clicked page keeps the foreground over the opener selection', () => using(async ({host,connection}) => {
 const opener=await host.request({op:'open',url:'https://example.com/opener'});
 const target=id=>host.tabs.get(id).target_id;let active=target(opener.tab_id),activations=0,popup;
 host.tabGroups={active:async()=>active};host.activeTarget=target(opener.tab_id);
 const send=connection.send.bind(connection);
 connection.send=async(method,params,session)=>{
  if(method==='Target.activateTarget'){active=params.targetId;activations++}
  if(method.startsWith('Input.')&&!popup){popup=(await send('Target.createTarget',{url:'https://example.com/popup'})).targetId;active=popup}
  return send(method,params,session)};
 await host.request({op:'input',tab_id:opener.tab_id,generation:opener.generation,document_id:host.tabs.get(opener.tab_id).document_id,input:{kind:'text',text:'x'}});
 assert(popup,'the click opened a Tab');
 assert.equal(activations,0,'the opener selection must not re-activate over the new Tab');
 await host.reconcile();
 assert.equal(host.activeTarget,popup,'the new Tab is the active Tab');
 assert.equal(host.pendingActive,null);
}));

// Review #1072 P2: a state read that adopts the popup while the input acknowledgement is pending must not let the ack rebuild the opener intent.
test('MP-08/MP-10 a popup adopted before the input acknowledgement keeps the foreground', () => using(async ({host,connection}) => {
 const opener=await host.request({op:'open',url:'https://example.com/opener'});
 const target=id=>host.tabs.get(id).target_id;let active=target(opener.tab_id),activations=0,popup;
 host.tabGroups={active:async()=>active};host.activeTarget=target(opener.tab_id);
 const send=connection.send.bind(connection);
 connection.send=async(method,params,session)=>{
  if(method==='Target.activateTarget'){active=params.targetId;activations++}
  if(method.startsWith('Input.')&&!popup){popup=(await send('Target.createTarget',{url:'https://example.com/popup'})).targetId;active=popup;await host.reconcile()}
  return send(method,params,session)};
 await host.request({op:'input',tab_id:opener.tab_id,generation:opener.generation,document_id:host.tabs.get(opener.tab_id).document_id,input:{kind:'text',text:'x'}});
 assert(popup,'the click opened a Tab');
 assert.equal(host.pendingActive,null,'the acknowledgement must not rebuild the opener selection');
 await host.reconcile();
 assert.equal(activations,0,'the opener selection must not re-activate over the new Tab');
 assert.equal(host.activeTarget,popup,'the new Tab is the active Tab');
}));

// MP-08/MP-10/MP-11: pending restore selection keeps native selection unknown until it settles.
test('native selection stays unknown while the saved App selection is pending', () => using(async ({host}) => {
 const previous=process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;process.env.CHARIOX_KERNEL_BROWSER_DISPLAY='1';
 try {
  const todo=await host.request({op:'open',url:'https://app.todo.invalid/'});
  const docs=await host.request({op:'open',url:'https://app.documents.invalid/'});
  host.chromium.policy='managed';
  host.chromeWindows={bound:{tabbed:{isCurrent:()=>true,window_generation:1}},auxiliaryState:()=>[]};
  host.activeTarget=host.tabs.get(docs.tab_id).target_id;
  host.pendingActive={tab_id:todo.tab_id,app_origin:'https://app.todo.invalid',apps:['https://app.todo.invalid','https://app.documents.invalid'],until:Date.now()+30000};
  assert.equal(host.chromeWindow().active_tab_id,null,'a rebinding window is not a settled native selection');
  assert.equal(host.activeTarget,host.tabs.get(docs.tab_id).target_id,'physical input retains the actual native target');
  host.activeTarget=host.tabs.get(todo.tab_id).target_id;host.pendingActive=null;
  assert.equal(host.chromeWindow().active_tab_id,todo.tab_id);
  host.activeTarget=host.tabs.get(docs.tab_id).target_id;
  assert.equal(host.chromeWindow().active_tab_id,docs.tab_id,'later native changes remain visible');
 } finally {host.chromeWindows={retire(){}};if(previous===undefined)delete process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;else process.env.CHARIOX_KERNEL_BROWSER_DISPLAY=previous}
}));

// Review #1073 P1: an ordinary state read reconciles every Tab; a surviving Tab keeps its committed resize.
test('MP-08/MP-10 tab reconciliation keeps a surviving Tab layout and drops a retired one', () => using(async ({host}) => {
 const opened=await host.request({op:'open',url:'about:blank'}),tab=opened.tabs[0];
 host.browser.setLayout=async()=>{};
 await host.setLayout(host.tabs.get(tab.tab_id),'resize',{width:900,height:600});
 const revision=host.layoutRevision(tab.tab_id);
 await host.request({op:'state'});
 assert.deepEqual(host.pageSize(tab.tab_id),{width:900,height:600},'a state read must not restore the canonical size under a resized page');
 assert.equal(host.layoutRevision(tab.tab_id),revision);
 host.layouts.set('host-tab-retired',{width:700,height:500,subscriptionId:'resize'});host.layoutRevisions.set('host-tab-retired',3);
 await host.request({op:'state'});
 assert.equal(host.layouts.has('host-tab-retired'),false);assert.equal(host.layoutRevisions.has('host-tab-retired'),false);
}));

// #1073 P2: a Tab left at an older size by a resize that failed part-way is not skipped because its owner is already 'resize'.
test('MP-08/MP-10 reconciliation re-lays out a Tab whose resize layout is older than the window', () => using(async ({host}) => {
 const opened=await host.request({op:'open',url:'about:blank'}),tab=opened.tabs[0];
 const applied=[];host.browser.setLayout=async(target,layout)=>{applied.push(layout)};
 await host.setLayout(host.tabs.get(tab.tab_id),'resize',{width:900,height:600});
 host.windowLayout={width:1000,height:700};applied.length=0;
 await host.request({op:'state'});
 assert.deepEqual(host.pageSize(tab.tab_id),{width:1000,height:700});assert.deepEqual(applied,[{width:1000,height:700}]);
 applied.length=0;await host.request({op:'state'});assert.deepEqual(applied,[],'an up-to-date Tab is not laid out again');
}));

// browserperf r2: the URL typed right after opening a Tab was lost because the new Tab reported the canonical size and the
// view resized the shared window again, retiring the band under the person's click.
test('MP-08/MP-10 a Tab opened in a resized window inherits the window layout', () => using(async ({host}) => {
 const opened=await host.request({op:'open',url:'about:blank'});
 const applied=[];host.browser.setLayout=async(target,layout)=>{applied.push([target,layout])};
 host.windowLayout={width:900,height:600};
 const next=await host.request({op:'open',url:'about:blank'});
 for(const tab of next.tabs)assert.deepEqual(host.pageSize(tab.tab_id),{width:900,height:600});
 assert(applied.length>=1&&applied.every(([,layout])=>layout.width===900&&layout.height===600));
 assert.equal(opened.tabs.length+1,next.tabs.length);
}));


test('MP-08/MP-10/MP-11: crashed tabs remain in host state and close under sustained memory pressure', () => using(async ({ host, connection, handlers, sent }) => {
  const opened = await host.request({ op: 'open', url: 'https://example.test/crashed' });
  await host.request({ op: 'open', url: 'https://example.test/healthy' });
  const send = connection.send.bind(connection);
  connection.close = async () => {};
  connection.send = async (method, params, session) => {
    const result = await send(method, params, session);
    if (method === 'Target.attachToTarget') return { sessionId: `session-${params.targetId}` };
    if (method === 'Target.closeTarget') return { success: true };
    return result;
  };
  const browser = new BrowserCdpClient({ connectionFactory: async () => connection,
    memory: new BrowserMemory({ availableMemory: () => 128 * 1024 * 1024 }) });
  host.browser = browser;
  const before = await host.request({ op: 'state' });
  const crashed = before.tabs.find(tab => tab.url.includes('/crashed'));
  const healthy = before.tabs.find(tab => tab.url.includes('/healthy'));
  const crashedTarget = host.tabs.get(crashed.tab_id).target_id;
  for (const handler of handlers) handler({ method: 'Inspector.targetCrashed', sessionId: `session-${crashedTarget}`, params: {} });
  assert.equal(browser.rendererRecovery.crashed.has(crashedTarget), true);
  await assert.rejects(browser.memory.requireHeadroom(), error => error.code === 'browser_memory_pressure');
  const start = sent.length;
  const state = await host.request({ op: 'state' });
  assert.equal(state.tabs.length, before.tabs.length);
  assert.equal(state.tabs.find(tab => tab.tab_id === crashed.tab_id).document_id, crashed.document_id);
  assert.ok(!sent.slice(start).some(call => call.session === `session-${crashedTarget}`), 'inventory must not query a dead renderer');
  const closedHealthy = await host.request({ op: 'close', generation: state.generation, tab_id: healthy.tab_id });
  assert.ok(!closedHealthy.tabs.some(tab => tab.tab_id === healthy.tab_id));
  const closedCrashed = await host.request({ op: 'close', generation: closedHealthy.generation, tab_id: crashed.tab_id });
  assert.ok(!closedCrashed.tabs.some(tab => tab.tab_id === crashed.tab_id));
  assert.equal(browser.rendererRecovery.crashed.size, 0);
  assert.equal(sent.filter(call => call.method === 'Page.reload').length, 0, 'pressure must hold recovery while close stays usable');
}));

test('MP-08/MP-10/MP-11: a crash arriving during inventory does not cancel recovery', () => using(async ({ host, connection, handlers, sent }) => {
  const opened = await host.request({ op: 'open', url: 'https://example.test/crashed' });
  await host.request({ op: 'open', url: 'https://example.test/healthy' });
  const send = connection.send.bind(connection);
  connection.close = async () => {};
  connection.send = async (method, params, session) => {
    const result = await send(method, params, session);
    if (method === 'Target.attachToTarget') return { sessionId: `session-${params.targetId}` };
    if (method === 'Target.closeTarget') return { success: true };
    return result;
  };
  const browser = new BrowserCdpClient({ connectionFactory: async () => connection,
    memory: new BrowserMemory({ availableMemory: () => 128 * 1024 * 1024 }) });
  host.browser = browser;
  const before = await host.request({ op: 'state' });
  const crashed = before.tabs.find(tab => tab.url.includes('/crashed'));
  const healthy = before.tabs.find(tab => tab.url.includes('/healthy'));
  const crashedTarget = host.tabs.get(crashed.tab_id).target_id;
  const inspect = browser.inspectPage.bind(browser); let injected = false;
  browser.inspectPage = async (c, target, ...args) => {
    if (target.targetId === crashedTarget && !injected) {
      injected = true;
      for (const handler of handlers) handler({ method: 'Inspector.targetCrashed', sessionId: `session-${crashedTarget}`, params: {} });
      const error = new Error('Page.getFrameTree: Target closed'); error.code = 'browser_cdp_command_failed'; throw error;
    }
    return inspect(c, target, ...args);
  };
  const start = sent.length;
  const state = await host.request({ op: 'state' });
  assert.equal(state.tabs.length, before.tabs.length);
  assert.equal(state.tabs.find(tab => tab.tab_id === crashed.tab_id).document_id, crashed.document_id);
  assert.equal(browser.rendererRecovery.crashed.has(crashedTarget), true, 'in-flight renderer failure must retain the scheduled recovery');
  const closedHealthy = await host.request({ op: 'close', generation: state.generation, tab_id: healthy.tab_id });
  assert.ok(!closedHealthy.tabs.some(tab => tab.tab_id === healthy.tab_id));
  const closedCrashed = await host.request({ op: 'close', generation: closedHealthy.generation, tab_id: crashed.tab_id });
  assert.ok(!closedCrashed.tabs.some(tab => tab.tab_id === crashed.tab_id));
  assert.equal(browser.rendererRecovery.crashed.size, 0);
  assert.equal(sent.filter(call => call.method === 'Page.reload').length, 0, 'pressure must hold recovery while close stays usable');
}));

test('MP-08 / MP-10 a mirror stays inside the owned native page viewport', () => using(async ({host,chromium}) => {
  const previous=process.env.CHARIOX_KERNEL_BROWSER_MIRROR;
  process.env.CHARIOX_KERNEL_BROWSER_MIRROR='1';
  try {
    const opened=await host.request({op:'open',url:'about:blank'}),tab=host.tabs.get(opened.tab_id),applied=[];
    chromium.desktop={};
    host.browser.nativeViewport=async target=>({target_id:target,width:1272,height:709});
    host.browser.setLayout=async(target,layout)=>{applied.push({target,layout})};
    host.mirror.v2.begin=()=>{};
    const subscribe=options=>host.request({op:'mirror_subscribe',tab_id:tab.tab_id,generation:host.generation,device_scale_factor:1,wire:2,...options});
    await subscribe({layout_width:1920,layout_height:1080});
    assert.deepEqual(host.pageSize(tab.tab_id),{width:1272,height:708},'the native viewport, rounded inward for the codec, bounds the canonical page');
    assert.deepEqual(applied.at(-1),{target:tab.target_id,layout:{width:1272,height:708}});
    await subscribe({layout_width:900,layout_height:500});
    assert.deepEqual(host.pageSize(tab.tab_id),{width:900,height:500},'a smaller viewer keeps its requested layout');
    host.browser.nativeViewport=async()=>null;
    await assert.rejects(subscribe({}),{code:'user_domain_stale_reference'});
    assert.deepEqual(host.pageSize(tab.tab_id),{width:900,height:500},'an unavailable native query does not publish a partial layout');
  } finally {
    delete chromium.desktop;
    if(previous===undefined)delete process.env.CHARIOX_KERNEL_BROWSER_MIRROR;else process.env.CHARIOX_KERNEL_BROWSER_MIRROR=previous;
  }
}));

test('MP-08/MP-10 protocol933 portable header follows Chromium without a native band', () => using(async ({host,connection}) => {
 const first=await host.request({op:'open',url:'https://example.com/first'}),second=await host.request({op:'open',url:'https://example.com/second'});
 const png=encodePng(16,16,Buffer.alloc(16*16*4,255));
 const send=connection.send;connection.send=async(method,params,session)=>method==='Page.getNavigationHistory'?{currentIndex:1,entries:[{id:1},{id:2}]}:send(method,params,session);
 host.tabGroups={active:async()=>host.tabs.get(second.tab_id).target_id,favicon:async()=>png};
 await host.request({op:'state'});await new Promise(r=>setTimeout(r,300));await host.request({op:'state'});await new Promise(r=>setTimeout(r,10));const state=await host.request({op:'state'});
 assert.equal(state.chrome_window,null);assert.equal(state.active_tab_id,second.tab_id);
 const tab=state.tabs.find(t=>t.tab_id===second.tab_id);assert.equal(tab.can_go_back,true);assert.equal(tab.can_go_forward,false);assert.equal(tab.favicon_png_base64,png);
 assert(state.tabs.some(t=>t.tab_id===first.tab_id));
}));
test("MP-11: the kernel's policy with its own key order is the same policy and keeps bound mirror streams current", async () => {
  const host = new KernelBrowserHost("/unused-policy-order", { chromium: { start: async () => { throw new Error("must not launch"); } } });
  const bound = host.protection;
  let invalidated = 0;
  host.mirror.invalidate = () => { invalidated++; };
  // The kernel serializes its policy with sorted keys.
  await host.protect(JSON.parse('{"targets":[],"unknown":false,"values":[]}'));
  assert.equal(invalidated, 0);
  assert.ok(host.protection === bound, "a mirror stream bound to the first policy must stay current");
  await host.protect(JSON.parse('{"targets":[],"unknown":false,"values":["synthetic-protected-value"]}'));
  assert.equal(invalidated, 1);
});
test("MD-2: the host process exits after its shutdown reply even when a handle is left open", async () => {
  const { spawn } = await import("node:child_process");
  const root = await mkdtemp(path.join(os.tmpdir(), "host-shutdown-"));
  try {
    // A leftover handle (a helper socket, a timer) must not keep the process alive: the kernel waits for its exit.
    const child = spawn(process.execPath, ["--import", "data:text/javascript,setInterval(()=>{},1000)", path.join(import.meta.dirname, "kernel-browser-host.mjs"), "stdio", root], { stdio: ["pipe", "pipe", "inherit"] });
    const reply = new Promise(resolve => readline.createInterface({ input: child.stdout }).once("line", resolve));
    const exited = new Promise(resolve => child.once("exit", resolve));
    child.stdin.write(JSON.stringify({ id: 1, method: "shutdown", params: {} }) + "\n");
    assert.equal(JSON.parse(await reply).ok, true);
    const outcome = await Promise.race([exited.then(() => "exited"), new Promise(resolve => setTimeout(resolve, 3000, "still running"))]);
    if (outcome !== "exited") child.kill("SIGKILL");
    assert.equal(outcome, "exited");
  } finally { await rm(root, { recursive: true, force: true }); }
});


test('MP-08/MP-09/MP-10/MP-11 unsubscribe answers before slow helpers exit and stop reaps them', {timeout:10000}, () => using(async ({host, connection}) => {
  const previous=process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;
  process.env.CHARIOX_KERNEL_BROWSER_DISPLAY='1';
  const children=[];
  try {
    const tab=await host.request({op:'open',url:'about:blank'});
    const opened=await host.request({op:'display_subscribe',tab_id:tab.tab_id,generation:tab.generation,codecs:['png'],bitrate:8000000,device_scale_factor:1});
    const stream=host.displays.get(opened.subscription_id);
    const encoders=[];
    for(let i=0;i<2;i++){
      const child=spawn(process.execPath,['-e',"process.on('SIGTERM',()=>{});process.stdin.resume();process.stdin.on('end',()=>{});setInterval(()=>{},1000);console.log('ready')"],{stdio:['pipe','pipe','ignore']});
      children.push(child);await once(child.stdout,'data');
      const encoder=new PortableEncoder();encoder.child=child;encoders.push(encoder);
    }
    stream.encoder=encoders[0];
    const source=new CompositorSource({connection,sessionId:'fixture',tab,scale:1,policy:{},hasher:encoders[1],allowed:()=>true});
    host.compositors.set(tab.tab_id,{source,ready:Promise.resolve(source)});
    const started=performance.now();
    const reply=await host.request({op:'unsubscribe',subscription_id:opened.subscription_id,generation:tab.generation});
    assert.equal(reply.unsubscribed,true);
    assert.ok(performance.now()-started<250,'unsubscribe must answer within 250ms while slow helpers still run');
    assert.equal(host.displays.has(opened.subscription_id),false);
    assert.equal(host.compositors.has(tab.tab_id),false,'detach the old compositor before a replacement viewer attaches');
    assert.equal(source.closed,true,'a detached compositor cannot capture more frames');
    assert.ok(children.every(child=>child.exitCode===null&&child.signalCode===null),'answer does not wait for helper exit');
    const stopped=host.stop();
    await new Promise(resolve=>setTimeout(resolve,30));
    assert.ok(children.some(child=>child.exitCode===null&&child.signalCode===null),'teardown remains owned while stop waits');
    await stopped;
    assert.ok(children.every(child=>child.signalCode==='SIGKILL'),'stop waits for every stubborn helper to be reaped');
    assert.ok(performance.now()-started<1800,'helper grace periods run concurrently');
  } finally {
    if(previous===undefined)delete process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;else process.env.CHARIOX_KERNEL_BROWSER_DISPLAY=previous;
    for(const child of children)if(child.exitCode===null&&child.signalCode===null){assert.ok(Number.isSafeInteger(child.pid)&&child.pid>1);child.kill('SIGKILL');await once(child,'exit');}
  }
}));


test('MP-08/MP-10/MP-11 a background display failure is reported after stopping Chromium', () => using(async ({host,chromium}) => {
  const previous=process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;process.env.CHARIOX_KERNEL_BROWSER_DISPLAY='1';
  try {
    const tab=await host.request({op:'open',url:'about:blank'});
    const sub=await host.request({op:'display_subscribe',tab_id:tab.tab_id,generation:tab.generation,codecs:['png'],bitrate:8000000,device_scale_factor:1});
    host.displays.get(sub.subscription_id).encoder={close:async()=>{throw Error('owned helper did not exit')}};
    assert.equal((await host.request({op:'unsubscribe',subscription_id:sub.subscription_id,generation:sub.generation})).unsubscribed,true);
    await assert.rejects(host.stop(),/owned display teardown failed/);
    assert.equal(chromium.child,null,'a teardown failure cannot skip Chromium shutdown');
    assert.equal(host.displayTeardowns.size,0);
  } finally {if(previous===undefined)delete process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;else process.env.CHARIOX_KERNEL_BROWSER_DISPLAY=previous;}
}));

test('MP-08/MP-09/MP-10/MP-11 host state, cancellation and Room cleanup use the shared download registry', () => using(async ({host,handlers}) => {
  const opened=await host.request({op:'open',url:'about:blank',_download_session:'room-a'});
  const tab=host.tabs.get(opened.tab_id); host.browser.targetsByFrame=new Map([['download-frame',tab.target_id]]);
  const emit=(method,params)=>{for(const handler of handlers)handler({method,params});};
  emit('Browser.downloadWillBegin',{guid:'download-a',frameId:'download-frame',suggestedFilename:'test.txt'});
  let state=await host.request({op:'state'}); assert.equal(state.downloads[0].state,'in_progress');
  await assert.rejects(host.request({op:'cancel_download',generation:opened.generation+1,tab_id:tab.tab_id,download_id:'download-a'}));
  state=await host.request({op:'cancel_download',generation:opened.generation,tab_id:tab.tab_id,download_id:'download-a'});
  assert.equal(state.downloads[0].state,'in_progress');
  emit('Browser.downloadProgress',{guid:'download-a',state:'canceled',receivedBytes:0}); await host.downloads.settle();
  assert.equal((await host.request({op:'state'})).downloads[0].state,'cancelled');
  const reply=await host.handle({id:1,method:'host.downloads.cleanup',params:{session_id:'room-a'}});
  assert.equal(reply.ok,true); assert.deepEqual((await host.request({op:'state'})).downloads,[]);
  const directory=host.downloads.root; await host.stop();
  const {access}=await import('node:fs/promises'); await assert.rejects(access(directory));
}));

test("MP-08/MP-09/MP-10/MP-11 signed Vault fills retain factor and plain target admission", () => using(async ({ host }) => {
  const url = "https://example.test/verification";
  const opened = await host.request({ op: "open", url });
  const tab = opened.tabs[0];
  const order = [];
  host.browser.configureWebBotAuth = async () => { order.push("sign"); };
  host.browser.performAction = async ({ action }) => { order.push(action); return {}; };
  for (const flag of ["vault_factor_input", "plain_target"]) {
    const result = await host.handle({ id: flag, method: "host.secret", params: {
      tab_id: tab.tab_id, generation: opened.generation, document_id: tab.document_id,
      node_ref: "backend:104", observed_by: "agent:factor-user", [flag]: true,
      _web_bot_auth: { project_id: "project-fixture" },
      action: { kind: "fill", text: "fixture-only-value", expected_document_url: url },
    } });
    assert.equal(result.ok, true);
    assert.equal(order.at(-2), "sign");
    assert.equal(order.at(-1)[flag], true);
    assert.equal(order.at(-1).mask_code_input, false);
  }
}));

test('MP-08/MP-11 a same-size window resize retires an in-flight native fit', {timeout:20000}, t=>using(async({host})=>{
 const {LinuxCapture}=await import('./kernel-browser-native.mjs');
 const {OwnedDisplay}=await import('./kernel-browser-owned-display.mjs');
 const display=new OwnedDisplay(os.tmpdir());await display.start();
 const start=LinuxCapture.prototype.start,close=LinuxCapture.prototype.close;
 try{
  const opened=await host.request({op:'open',url:'about:blank'}),tab=host.tabs.get(opened.tab_id);
  host.chromium.display=display;host.chromeWindows.resolve=async()=>{};
  LinuxCapture.prototype.start=async function(){return this};LinuxCapture.prototype.close=async function(){this.closed=true};
  const stream={subscription_id:'native-fit',codec:'avc1.420033',device_scale_factor:1,tab_id:tab.tab_id,close:async()=>{}};host.displays.set(stream.subscription_id,stream);
  const source=await host.compositorFor(tab,stream);assert(source instanceof LinuxCapture);assert(source.allowed(host.protection));
  const revision=host.layoutRevision(tab.tab_id);
  host.windowLayout={...host.pageSize(tab.tab_id)};
  assert.equal(host.layoutRevision(tab.tab_id),revision,'same CSS size retains its page revision');
  assert.equal(source.allowed(host.protection),false,'the resize owns the shared window even without a CSS-size change');
 }finally{await host.closeCompositors();LinuxCapture.prototype.start=start;LinuxCapture.prototype.close=close;await display.close()}
}));

// Miguel 11-04: parallel agents never change the Tab the person sees, run their Tabs at full speed, and wait for the person's input.
for (const agent of [false, true]) test(`BTAB-01 popup opening actor is announced before page input (agent=${agent})`, () => using(async ({host, connection}) => {
  const opened = await host.request({op:'open', url:'https://example.com/'}), tab = host.tabs.get(opened.tab_id), evidence = [];
  host.tabGroups = { openingInput: async (target, actor) => { evidence.push([target, actor]); }, close() {} };
  connection.beforeSend = async method => { if (method.startsWith('Input.')) assert.deepEqual(evidence, [[tab.target_id, agent]], 'the extension must know the actor before Chrome can create a popup'); };
  await host.request({op:'input', tab_id:tab.tab_id, generation:opened.generation, document_id:tab.document_id, _agent_input:agent, input:{kind:'click',x:20,y:20}});
  assert.deepEqual(evidence, [[tab.target_id, agent]]);
}));

test('an agent opens its Tab behind the shown one; the person opens theirs in front', () => using(async ({ host, sent }) => {
  await host.request({ op: 'open', url: 'https://example.com/person' });
  await host.request({ op: 'open', url: 'https://example.com/agent', focused_agent: true });
  await host.request({ op: 'open', url: 'https://example.com/agent2', _agent_input: true });
  // A Tab is created blank and then navigated, so each URL goes to the target created just before it.
  let background;
  const created = sent.flatMap(call => {
    if (call.method === 'Target.createTarget') background = call.params.background === true;
    return call.method === 'Page.navigate' ? [[call.params.url, background]] : [];
  });
  assert.deepEqual(created, [['https://example.com/person', false], ['https://example.com/agent', true], ['https://example.com/agent2', true]]);
}));

test('a Tab an agent works in behind the shown one is kept at full speed, and left alone once it closes', { timeout: 8000 }, () => using(async ({ host, sent }) => {
  const emulation = () => sent.filter(call => call.method === 'Emulation.setFocusEmulationEnabled' && call.params.enabled === true).map(call => call.session);
  await host.request({ op: 'open', url: 'https://example.com/shown' });
  host.browser.inputCapture = new BrowserInputCapture();
  const opened = await host.request({ op: 'open', url: 'https://example.com/agent', focused_agent: true });
  const tab = opened.tabs.find(t => t.url.endsWith('/agent')), session = `session-${host.tabs.get(tab.tab_id).target_id}`;
  host.activeTarget = host.tabs.get(opened.tabs.find(t => t.url.endsWith('/shown')).tab_id).target_id;
  const command = { op: 'input', focused_agent: true, tab_id: tab.tab_id, generation: opened.generation, document_id: tab.document_id, input: { kind: 'key', key: 'Tab' } };
  await host.request(command);
  assert.ok(emulation().includes(session), 'the first agent action turns focus emulation on for its Tab');
  const before = emulation().length;
  await new Promise(resolve => setTimeout(resolve, 1700));
  assert.equal(emulation().length, before, 'the background lease stays active without toggling emulation');
  assert.equal(sent.filter(call => call.method === 'Emulation.setFocusEmulationEnabled' && call.session === session).at(-1).params.enabled, true);
  assert.ok(!emulation().includes(`session-${host.activeTarget}`), 'the shown Tab is left as Chrome has it');
  await host.request({ op: 'close', tab_id: tab.tab_id, generation: opened.generation });
  const after = emulation().filter(s => s === session).length;
  await new Promise(resolve => setTimeout(resolve, 1700));
  assert.equal(emulation().filter(s => s === session).length, after, 'a closed Tab is not touched again');
}));

test('an agent action on a Tab the person is typing in waits for the person to be idle, and the person never waits', { timeout: 5000 }, t => using(async ({ host, sent }) => {
  const opened = await host.request({ op: 'open', url: 'https://example.com/' });
  const tab = opened.tabs[0], base = { tab_id: tab.tab_id, generation: opened.generation, document_id: tab.document_id };
  const keys = () => sent.filter(call => call.method === 'Input.dispatchKeyEvent').length;
  // Event-loop load must not consume the idle window before the assertion runs.
  let now = Date.now();
  t.mock.method(Date, 'now', () => now);
  await host.request({ op: 'input', ...base, input: { kind: 'key', key: 'a' } });
  const afterPerson = keys();
  assert.ok(afterPerson > 0, 'the person\'s key is dispatched at once');
  const startedAt = Date.now();
  const agent = host.request({ op: 'input', focused_agent: true, ...base, input: { kind: 'key', key: 'b' } });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(keys(), afterPerson, 'the agent waits while the person has just typed');
  now += 60;
  await host.request({ op: 'input', ...base, input: { kind: 'key', key: 'c' } });
  assert.ok(keys() > afterPerson, 'the person is not held back by the waiting agent');
  now += 150;
  await agent;
  assert.ok(Date.now() - startedAt >= 210, 'the agent resumed only after the person had been idle');
  assert.ok(keys() > afterPerson + 1);
}, { personIdleMs: 150 }));

// B3e: a hover is not the person acting. It never holds an agent back, and an agent acting in the Tab keeps the pointer.
test('B3e: a person\'s hover move does not make an agent wait, and is dropped while an agent acts in the Tab', { timeout: 5000 }, () => using(async ({ host }) => {
  const opened = await host.request({ op: 'open', url: 'https://example.com/' });
  const tab = opened.tabs[0], base = { tab_id: tab.tab_id, generation: opened.generation, document_id: tab.document_id };
  let resolved = 0; host.mirror.resolveInput = async () => { resolved++; return { perform: async () => {}, fenced: false }; };
  const move = x => host.request({ op: 'input', ...base, input: { kind: 'mirror', action: { kind: 'move', node_id: 'n1', x, y: 1 } } });
  await move(1);
  assert.equal(resolved, 1, 'a quiet Tab hovers');
  const startedAt = Date.now();
  await host.request({ op: 'input', focused_agent: true, ...base, input: { kind: 'key', key: 'b' } });
  assert.ok(Date.now() - startedAt < 1000, 'the agent did not wait for a hovering person');
  await move(2);
  assert.equal(resolved, 1, 'a hover while the agent acts in the Tab is dropped');
}, { personIdleMs: 5000 }));
// B3-perf: a viewer sends up to one move per frame; a move answers without the full post-input Tab observation (as a viewer's key).
test('B3-perf: a hover move answers without a post-input Tab observation', { timeout: 5000 }, () => using(async ({ host }) => {
  const opened = await host.request({ op: 'open', url: 'https://example.com/' });
  const tab = opened.tabs[0], base = { tab_id: tab.tab_id, generation: opened.generation, document_id: tab.document_id };
  host.mirror.resolveInput = async () => ({ perform: async () => {}, fenced: false });
  const reconcile = host.reconcile.bind(host); let observations = 0;
  host.reconcile = (...args) => { observations++; return reconcile(...args); };
  const reads = () => observations;
  for (const [action, observed] of [[{ kind: 'click', node_id: 'n1', x: 1, y: 1 }, true], [{ kind: 'move', node_id: 'n1', x: 1, y: 1 }, false]]) {
    const before = reads();
    await host.request({ op: 'input', ...base, input: { kind: 'mirror', action } });
    assert.equal(reads() > before, observed, `${action.kind}: post-input observation`);
  }
}));
test('an agent action on another Tab does not wait for the person', { timeout: 5000 }, () => using(async ({ host }) => {
  const first = await host.request({ op: 'open', url: 'https://example.com/a' });
  const second = await host.request({ op: 'open', url: 'https://example.com/b' });
  const [a, b] = [first.tabs[0], second.tabs.find(tab => tab.tab_id !== first.tabs[0].tab_id)];
  await host.request({ op: 'input', tab_id: a.tab_id, generation: first.generation, document_id: a.document_id, input: { kind: 'key', key: 'a' } });
  const startedAt = Date.now();
  await host.request({ op: 'input', focused_agent: true, tab_id: b.tab_id, generation: second.generation, document_id: b.document_id, input: { kind: 'key', key: 'b' } });
  assert.ok(Date.now() - startedAt < 1000);
}, { personIdleMs: 5000 }));

test('an agent group carries its status dot, and a spinner while the agent acts in one of its Tabs', { timeout: 8000 }, () => using(async ({ host }) => {
  const sent = [];
  const opened = await host.request({ op: 'open', url: 'https://example.com/', focused_agent: true });
  const tab = opened.tabs[0];
  host.tabGroups = { sync: async groups => { sent.push(groups.map(({ label, mark }) => `${mark} ${label}`)); return true; }, close() {}, keepalive: async () => {} };
  await host.syncTabGroups([{ tab_id: tab.tab_id, label: 'Mara' }]);
  assert.deepEqual(sent.at(-1), ['● Mara'], 'idle: the status dot');
  const acting = host.request({ op: 'snapshot', focused_agent: true, tab_id: tab.tab_id, generation: opened.generation });
  await new Promise(resolve => setTimeout(resolve, 900));
  assert.ok(sent.some(groups => /^[◐◓◑◒] Mara$/.test(groups[0])), 'acting: a spinner frame ' + JSON.stringify(sent));
  await acting;
  await new Promise(resolve => setTimeout(resolve, 2300));
  assert.deepEqual(sent.at(-1), ['● Mara'], 'done: the dot again');
}));

// Protocol 986: only a person makes Chrome show a Tab.
test('show_tab makes Chrome activate exactly that Tab for a person, and an agent is refused', () => using(async ({ host, sent }) => {
  const first = await host.request({ op: 'open', url: 'https://example.com/a' });
  const second = await host.request({ op: 'open', url: 'https://example.com/b' });
  const tab = first.tabs[0];
  const activations = () => sent.filter(call => call.method === 'Target.activateTarget').map(call => call.params.targetId);
  const refused = await host.handle({ id: 'agent-show', method: 'host.browser', params: { op: 'show_tab', focused_agent: true, tab_id: tab.tab_id, generation: second.generation } });
  assert.equal(refused.ok, false);
  assert.deepEqual(activations(), [], 'an agent never activates a Tab');
  let personSelections = 0;
  host.tabGroups = { personSelection: async () => { personSelections++; assert.deepEqual(activations(), [], 'person selection is announced before activation'); }, close() {} };
  const shown = await host.handle({ id: 'person-show', method: 'host.browser', params: { op: 'show_tab', tab_id: tab.tab_id, generation: second.generation } });
  assert.equal(shown.ok, true);
  assert.equal(personSelections, 1, 'explicit show retires creation-time activation guards');
  assert.deepEqual(activations(), [host.tabs.get(tab.tab_id).target_id]);
}));

// Review #1264: Show tab names a Tab the host already owns; a renderer that does not answer elsewhere never delays it.
test('show_tab activates through the scheduled host path while another Tab\'s renderer does not answer, and input follows', { timeout: 8000 }, () => using(async ({ host, sent }) => {
  const first = await host.request({ op: 'open', url: 'https://example.com/a' });
  const second = await host.request({ op: 'open', url: 'https://example.com/b' });
  const tab = first.tabs[0], previous = second.tabs.find(other => other.tab_id !== tab.tab_id);
  host.tabGroups = { personSelection: async () => {}, active: async () => host.tabs.get(tab.tab_id).target_id, close() {} };
  host.activeTarget = host.tabs.get(previous.tab_id).target_id;
  const input = new PassThrough(), output = new PassThrough();
  const lines = readline.createInterface({ input: output }), waiters = new Map();
  lines.on("line", line => { const reply = JSON.parse(line); waiters.get(reply.id)?.resolve(reply); });
  const server = new BrowserControllerStdioServer({ input, output, scheduleRequest: request => scheduleHostRequest(request, host.browser),
    handleRequest: (request, options) => host.handle(request, options) });
  const running = server.run();
  const rpc = (id, params) => {
    const result = Promise.withResolvers(); waiters.set(id, result);
    input.write(`${JSON.stringify({ id, method: "host.browser", params })}\n`);
    return result.promise;
  };
  // Reading every page waits on the unrelated renderer for good.
  host.browser.reconcile = () => new Promise(() => {});
  const limit = promise => Promise.race([promise, new Promise(resolve => setTimeout(() => resolve(null), 3000))]);
  try {
    const shown = await limit(rpc(1, { op: 'show_tab', tab_id: tab.tab_id, generation: second.generation }));
    assert.ok(shown?.ok, 'Show tab waited for the renderer that does not answer: ' + JSON.stringify(shown));
    assert.equal(shown.result.active_tab_id, tab.tab_id, 'the answer names the Tab Chrome confirmed, not the previous one');
    assert.deepEqual(sent.filter(call => call.method === 'Target.activateTarget').map(call => call.params.targetId), [host.tabs.get(tab.tab_id).target_id]);
    const typed = await limit(rpc(2, { op: 'input', tab_id: tab.tab_id, generation: second.generation, document_id: tab.document_id, input: { kind: 'text', text: 'a' } }));
    assert.ok(typed?.ok, 'input queued behind the Show tab refresh: ' + JSON.stringify(typed));
  } finally { input.end(); await running; lines.close(); output.end(); }
}));

// Review #1264: a reconciliation whose native active read began before Show tab confirmed the Tab must not publish the older identity.
test('an older reconciliation still reading Chrome\'s active Tab cannot undo a confirmed Show tab', { timeout: 8000 }, () => using(async ({ host }) => {
  const first = await host.request({ op: 'open', url: 'https://example.com/a' });
  const second = await host.request({ op: 'open', url: 'https://example.com/b' });
  const tab = first.tabs[0], previous = second.tabs.find(other => other.tab_id !== tab.tab_id);
  const previousTarget = host.tabs.get(previous.tab_id).target_id, shownTarget = host.tabs.get(tab.tab_id).target_id;
  const held = Promise.withResolvers();
  let reads = 0;
  host.tabGroups = { personSelection: async () => {}, close() {}, active: () => (reads++ === 0 ? held.promise : Promise.resolve(shownTarget)) };
  host.activeTarget = previousTarget;
  const older = host.reconcile();
  while (reads === 0) await new Promise(resolve => setTimeout(resolve, 5));
  const shown = await host.request({ op: 'show_tab', tab_id: tab.tab_id, generation: second.generation });
  assert.equal(shown.active_tab_id, tab.tab_id);
  held.resolve(previousTarget);
  const late = await older;
  assert.equal(late.active_tab_id, tab.tab_id, 'the older reconciliation answers with the confirmed Tab');
  assert.equal(host.activeTarget, shownTarget, 'the confirmed Tab stays the retained active identity');
  assert.equal(host.tabState().active_tab_id, tab.tab_id);
}));

test('a group whose Tab a card asks the person to act in says so, over the dot and the spinner', () => using(async ({ host }) => {
  const sent = [];
  const opened = await host.request({ op: 'open', url: 'https://example.com/', focused_agent: true });
  host.tabGroups = { sync: async groups => { sent.push(groups.map(({ label, mark }) => `${mark} ${label}`)); return true; }, close() {}, keepalive: async () => {} };
  await host.syncTabGroups([{ tab_id: opened.tabs[0].tab_id, label: 'Mara', needs_person: true }]);
  assert.deepEqual(sent.at(-1), ['▲ Mara']);
  await host.syncTabGroups([{ tab_id: opened.tabs[0].tab_id, label: 'Mara', needs_person: false }]);
  assert.deepEqual(sent.at(-1), ['● Mara']);
}));

test('a hidden renderer that answers late does not end the hold of its Tab', { timeout: 8000 }, () => using(async ({ host, sent, connection }) => {
  const emulation = () => sent.filter(call => call.method === 'Emulation.setFocusEmulationEnabled' && call.params.enabled === true).length;
  await host.request({ op: 'open', url: 'https://example.com/shown' });
  host.browser.inputCapture = new BrowserInputCapture();
  const opened = await host.request({ op: 'open', url: 'https://example.com/agent', focused_agent: true });
  const tab = opened.tabs.find(t => t.url.endsWith('/agent'));
  host.activeTarget = host.tabs.get(opened.tabs.find(t => t.url.endsWith('/shown')).tab_id).target_id;
  let late = 2;
  connection.beforeSend = async method => { if (method === 'Emulation.setFocusEmulationEnabled' && late-- > 0) throw Object.assign(new Error('browser CDP method Emulation.setFocusEmulationEnabled timed out after 1500ms'), { code: 'browser_cdp_timeout' }); };
  await host.request({ op: 'input', focused_agent: true, tab_id: tab.tab_id, generation: opened.generation, document_id: tab.document_id, input: { kind: 'key', key: 'Tab' } });
  await new Promise(resolve => setTimeout(resolve, 4000));
  assert.ok(emulation() >= 1, `the background lease was acquired after the late answers (${emulation()})`);
}));

// MP-08/MP-09/MP-10/MP-11: display teardown must not turn off an agent's background renderer.
test('releasing a display capture preserves the background agent wake-up', () => using(async ({host,connection,sent}) => {
  await host.request({op:'open',url:'https://example.com/person'});
  host.browser.inputCapture=new BrowserInputCapture();
  const opened=await host.request({op:'open',url:'https://example.com/agent',focused_agent:true});
  const tab=[...host.tabs.values()].find(t=>t.url.endsWith('/agent'));
  host.activeTarget=[...host.tabs.values()].find(t=>t.url.endsWith('/person')).target_id;
  await host.holdBackground(tab);
  const session=`session-${tab.target_id}`;
  const release=await host.browser.inputCapture.hold(connection,session);
  await release();
  assert.equal(sent.filter(c=>c.method==='Emulation.setFocusEmulationEnabled'&&c.session===session).at(-1)?.params.enabled,true,'display release must leave the background lease active');
}));

test('a background lease follows session replacement and releases while the person shows its Tab', () => using(async ({host,connection,sent}) => {
  await host.request({op:'open',url:'https://example.com/person'});
  host.browser.inputCapture=new BrowserInputCapture();
  await host.request({op:'open',url:'https://example.com/agent',focused_agent:true});
  const tab=[...host.tabs.values()].find(t=>t.url.endsWith('/agent'));
  host.activeTarget=[...host.tabs.values()].find(t=>t.url.endsWith('/person')).target_id;
  let sessionId='first-agent-session';
  host.browser.resolvePageTarget=async()=>({connection,sessionId});
  await host.holdBackground(tab);
  assert.ok(host.browser.inputCapture.displayLeases.has(sessionId));
  sessionId='replacement-agent-session';await host.assertBackground();
  assert.ok(!host.browser.inputCapture.displayLeases.has('first-agent-session'));
  assert.ok(host.browser.inputCapture.displayLeases.has(sessionId));
  host.activeTarget=tab.target_id;await host.assertBackground();
  assert.ok(!host.browser.inputCapture.displayLeases.has(sessionId));
  assert.equal(sent.filter(c=>c.method==='Emulation.setFocusEmulationEnabled'&&c.session===sessionId).at(-1).params.enabled,false);
  host.activeTarget=null;await host.assertBackground();
  assert.ok(host.browser.inputCapture.displayLeases.has(sessionId));
  await host.releaseBackground(tab.target_id);
  assert.equal(host.backgroundHolds.size,0);assert.equal(host.browser.inputCapture.displayLeases.size,0);
}));

test('a background renderer has its own tiny acknowledged capture until the person shows it', () => using(async ({host,connection,sent,handlers}) => {
  await host.request({op:'open',url:'https://example.com/person'});
  const send=connection.send;
  connection.send=(method,params,session)=>method==='Target.attachToTarget' ? Promise.resolve({sessionId:'background-capture'}) : send(method,params,session);
  await host.request({op:'open',url:'https://example.com/agent',focused_agent:true});
  const tab=[...host.tabs.values()].find(t=>t.url.endsWith('/agent'));
  host.activeTarget=[...host.tabs.values()].find(t=>t.url.endsWith('/person')).target_id;
  await host.holdBackground(tab);
  const start=sent.find(c=>c.method==='Page.startScreencast');
  assert.ok(start,'focus emulation alone does not schedule hidden RenderWidgets at full speed');
  assert.equal(start.session,'background-capture');
  assert.ok(start.params.maxWidth<=16&&start.params.maxHeight<=16);
  for(const handler of handlers)handler({method:'Page.screencastFrame',sessionId:'background-capture',params:{sessionId:7,data:'UNPROTECTED_PIXELS_MUST_BE_DISCARDED'}});
  await Promise.resolve();
  assert.ok(sent.some(c=>c.method==='Page.screencastFrameAck'&&c.session==='background-capture'&&c.params.sessionId===7));
  assert.ok(!JSON.stringify(sent).includes('UNPROTECTED_PIXELS_MUST_BE_DISCARDED'));
  host.activeTarget=tab.target_id;await host.assertBackground();
  assert.ok(sent.some(c=>c.method==='Page.stopScreencast'&&c.session==='background-capture'));
  assert.ok(sent.some(c=>c.method==='Target.detachFromTarget'&&c.params.sessionId==='background-capture'));
  assert.ok(!sent.some(c=>c.method==='Target.activateTarget'));
}));

test('kernel-admitted agent input does not repeat the idle wait while Rust holds its mutation reservation', { timeout: 5000 }, () => using(async ({ host }) => {
  const opened = await host.request({ op: 'open', url: 'https://example.com/' });
  const tab = opened.tabs[0], base = { tab_id: tab.tab_id, generation: opened.generation, document_id: tab.document_id };
  await host.request({ op: 'input', ...base, input: { kind: 'key', key: 'a' } });
  const startedAt = Date.now();
  await host.request({ op: 'input', focused_agent: true, _person_idle_checked: true, ...base, input: { kind: 'key', key: 'b' } });
  assert.ok(Date.now() - startedAt < 100, 'the kernel already waited outside its mutation reservation');
}, { personIdleMs: 150 }));

test('an agent opening a background Tab starts its renderer before any later agent action', () => using(async ({ host, sent }) => {
  const shown = await host.request({ op: 'open', url: 'https://example.com/person' });
  const front = host.tabs.get(shown.tab_id).target_id;
  host.tabGroups = { active: async () => front, sync: async () => true, close() {}, keepalive: async () => {}, viewport: () => null };
  host.browser.inputCapture = new BrowserInputCapture();
  const opened = await host.request({ op: 'open', url: 'https://example.com/agent', focused_agent: true });
  const target = host.tabs.get(opened.tab_id).target_id;
  assert.ok(host.backgroundHolds.has(target), 'open itself holds the background renderer');
  assert.ok(sent.some(call => call.method === 'Page.startScreencast'), 'the new renderer is already scheduling frames');
}));

// brperf: the shown Tab renders into the owned window at full rate even with the window closed in every client.
test('the shown Tab freezes while nobody watches or acts, and the next request wakes it before anything else', () => using(async ({ host, sent }) => {
  const shown = await host.request({ op: 'open', url: 'https://example.com/person' });
  host.activeTarget = host.tabs.get(shown.tab_id).target_id;
  const states = () => sent.filter(call => call.method === 'Page.setWebLifecycleState').map(call => call.params.state);
  host.mirror.streams.set('viewer', { tab_id: shown.tab_id });
  await new Promise(resolve => setTimeout(resolve, 80));
  await host.freezeIdleShown();
  assert.deepEqual(states(), [], 'a viewer keeps the shown Tab rendering');
  host.mirror.streams.delete('viewer');
  await host.freezeIdleShown();
  assert.deepEqual(states(), ['frozen'], 'nobody watches and nobody acted for the linger');
  await host.handle({ id: 7, method: 'host.browser', params: { op: 'state_signal', after: null, wait_ms: 0 } });
  assert.deepEqual(states(), ['frozen'], 'a parked state read is not a use');
  await host.handle({ id: 8, method: 'host.browser', params: { op: 'state' } });
  assert.deepEqual(states(), ['frozen', 'active'], 'a request wakes the Tab before it is read');
  await host.freezeIdleShown();
  assert.deepEqual(states(), ['frozen', 'active'], 'a request starts the linger again');
  let finish;
  host.activeTarget = host.tabs.get(shown.tab_id).target_id;
  host.request = () => new Promise(resolve => { finish = resolve; });
  const waiting = host.handle({ id: 9, method: 'host.browser', params: { op: 'wait' } });
  await new Promise(resolve => setTimeout(resolve, 80));
  await host.freezeIdleShown();
  assert.deepEqual(states(), ['frozen', 'active'], 'a request still running keeps the Tab awake past the linger');
  finish({}); await waiting;
}, { shownIdleMs: 50 }));

for (const position of ['shown', 'background']) {
  const grace = 120_000;
  test(`an unwatched ${position} agent Tab schedules one check before its freeze deadline`, () => using(async ({ host }) => {
    const opened = await host.request({ op: 'open', url: 'https://example.com/counter' });
    const tab = host.tabs.get(opened.tab_id);
    const other = await host.request({ op: 'open', url: 'https://example.com/other' });
    host.activeTarget = position === 'shown' ? tab.target_id : host.tabs.get(other.tab_id).target_id;
    host.noteMirrorViewer(tab.tab_id, true);
    host.mirror.streams.set('viewer', { tab_id: other.tab_id });
    const now = Date.now();
    host.noteAgentTabActivity(tab, now - 40_000);
    host.usedAt = now - 40_000;
    host.tabUnwatchedAt.set(tab.tab_id, now - 10_000);
    let checks = 0;
    const check = host.freezeIdleShown.bind(host);
    host.freezeIdleShown = () => { checks++; return check(); };
    host.scheduleUnwatchedCheck();
    await new Promise(resolve => setTimeout(resolve, 150));
    assert.equal(checks, 1, 'check for media once without polling for the freeze');
    assert.equal(host.unwatchedTimerAt, now - 40_000 + grace);
  }));

  test(`an unwatched ${position} agent Tab runs between reads for ${grace} ms without a capture lease`, () => using(async ({ host }) => {
    const opened = await host.request({ op: 'open', url: 'https://example.com/counter' });
    const tab = host.tabs.get(opened.tab_id);
    const other = await host.request({ op: 'open', url: 'https://example.com/other' });
    host.activeTarget = position === 'shown' ? tab.target_id : host.tabs.get(other.tab_id).target_id;
    host.noteMirrorViewer(tab.tab_id, true);
    const age = ms => {
      host.noteAgentTabActivity(tab, Date.now() - ms);
      host.usedAt = Date.now() - ms;
      host.tabUnwatchedAt.set(tab.tab_id, Date.now() - 10_000);
    };
    age(grace - 1_000);
    assert.equal(host.isTabActiveOrProtected(tab), false, 'the full-speed hold has ended');
    await host.freezeIdleShown();
    assert.equal(host.frozenTargets.has(tab.target_id), false, 'page timers can still run');
    assert.equal(host.backgroundHolds.has(tab.target_id), false);
    age(grace + 1_000);
    await host.freezeIdleShown();
    assert.equal(host.frozenTargets.has(tab.target_id), true, 'the agent grace ends');
    const reply = await host.handle({ id: 1, method: 'host.browser', params: {
      op: 'snapshot', tab_id: tab.tab_id, generation: host.generation, focused_agent: true,
    } });
    assert.equal(reply.ok, true);
    assert.equal(host.frozenTargets.has(tab.target_id), false, 'an agent read wakes the page');
    assert.ok(host.agentActivity.get(tab.tab_id) > Date.now() - grace, 'the read renews the grace');
    await host.request({ op: 'close', tab_id: tab.tab_id, generation: host.generation });
    await host.freezeIdleShown();
    assert.equal(host.agentActivity.has(tab.tab_id), false, 'the idle sweep forgets closed Tabs');
  }));

  test(`row 2704: a live turn keeps a ${position} video awake until its last user lets go`, () => using(async ({ host, connection }) => {
    const other = await host.request({ op: 'open', url: 'https://example.com/other' });
    const act = async (turn, command) => host.handle({ id: 1, method: 'host.browser',
      params: { ...command, _agent_input: true, _agent_turn: turn } });
    const end = turn => host.handle({ id: 2, method: 'host.revoke_subscriptions',
      params: { subscription_owners: [turn] } });
    const opened = await act('a', { op: 'open', url: 'https://example.com/movie' });
    assert.equal(opened.ok, true);
    const tab = host.tabs.get(opened.result.tab_id);
    const ref = { tab_id: tab.tab_id, generation: host.generation };
    host.activeTarget = position === 'shown' ? tab.target_id : host.tabs.get(other.tab_id).target_id;
    host.mirror.streams.set('viewer', { tab_id: other.tab_id });
    const send = connection.send.bind(connection);
    let pauses = 0;
    connection.send = async (method, params = {}, sessionId) => {
      if (method === 'Runtime.evaluate' && params.expression?.includes("querySelectorAll('video")) {
        pauses++;
        return { result: { value: { paused: 1, pausedAudible: 0, audioPlaying: 0, liveStreamPlaying: 0 } } };
      }
      return send(method, params, sessionId);
    };
    const idle = async () => {
      // Remove the independent capture and spinner protections and age every idle clock.
      await host.releaseBackground(tab.target_id);
      host.agentBusy.delete(tab.tab_id);
      const old = Date.now() - grace - 60_000;
      host.usedAt = old;
      host.agentActivity.set(tab.tab_id, old);
      host.tabUnwatchedAt.set(tab.tab_id, old);
      await host.freezeIdleShown();
    };
    await idle();
    assert.equal(pauses, 0, 'a long turn must not pause even muted video');
    assert.equal(host.frozenTargets.has(tab.target_id), false);
    assert.equal(host.shouldAutoReloadCrashedTarget(tab.target_id), true, 'a live turn auto-reloads a crashed tab even after agentBusy clears');
    assert.equal((await act('b', { op: 'snapshot', ...ref })).ok, true);
    assert.equal((await act('b', { op: 'rest', ...ref, generation: host.generation + 1 })).ok, false);
    assert.equal((await end('a')).ok, true);
    await idle();
    assert.equal(pauses, 0, 'the second user still needs the tab');
    assert.equal((await act('b', { op: 'rest', ...ref })).ok, true);
    await idle();
    assert.equal(host.frozenTargets.has(tab.target_id), true);
    assert.ok(pauses > 0);
    assert.equal((await act('b', { op: 'snapshot', ...ref })).ok, true);
    await idle();
    assert.equal(host.frozenTargets.has(tab.target_id), false, 'using the tab reacquires it');
    await end('b');
    await idle();
    assert.equal(host.frozenTargets.has(tab.target_id), true, 'the kernel ends the final turn');
  }));

  test(`row 2704: ending a turn or calling rest inside the 1.5 s agentBusy linger releases background hold and arms unwatched timer on ${position} Tab without manual cleanup`, () => using(async ({ host }) => {
    const other = await host.request({ op: 'open', url: 'https://example.com/other' });
    const act = async (turn, command) => host.handle({ id: 1, method: 'host.browser',
      params: { ...command, _agent_input: true, _agent_turn: turn } });
    const end = turn => host.handle({ id: 2, method: 'host.revoke_subscriptions',
      params: { subscription_owners: [turn] } });
    for (const releaseMode of ['rest', 'revoke']) {
      const opened = await act('turn-linger', { op: 'open', url: `https://example.com/${releaseMode}` });
      assert.equal(opened.ok, true);
      const tab = host.tabs.get(opened.result.tab_id);
      const ref = { tab_id: tab.tab_id, generation: host.generation };
      host.activeTarget = position === 'shown' ? tab.target_id : host.tabs.get(other.tab_id).target_id;
      host.mirror.streams.set('viewer', { tab_id: other.tab_id });

      assert.equal((await act('turn-linger', { op: 'snapshot', ...ref })).ok, true);
      assert.equal(host.agentBusy.has(tab.tab_id), true, 'snapshot leaves agentBusy set during the 1.5 s linger');
      assert.equal(host.backgroundHolds.has(tab.target_id), true, 'snapshot acquires a background hold');
      if (position === 'background') {
        assert.equal(host.shouldAutoReloadCrashedTarget(tab.target_id), true, 'active turn auto-reloads crashed background tab');
      }

      if (releaseMode === 'rest') {
        assert.equal((await act('turn-linger', { op: 'rest', ...ref })).ok, true);
      } else {
        assert.equal((await end('turn-linger')).ok, true);
      }
      assert.equal(host.turnUsesTab(tab.tab_id), false, 'turn no longer holds the tab');
      assert.equal(host.agentBusy.has(tab.tab_id), true, 'agentBusy is still lingering immediately after release');

      // Wait for the real SPINNER_LINGER_MS (1.5 s) timer to clear agentBusy without touching host state by hand.
      const deadline = Date.now() + 3_000;
      while ((host.agentBusy.has(tab.tab_id) || host.backgroundHolds.has(tab.target_id) || !host.tabUnwatchedAt.has(tab.tab_id)) && Date.now() < deadline) {
        await new Promise(resolve => setTimeout(resolve, 40));
      }
      assert.equal(host.agentBusy.has(tab.tab_id), false, `${releaseMode}: agentBusy cleared naturally after linger`);
      assert.equal(host.backgroundHolds.has(tab.target_id), false, `${releaseMode}: background hold released once linger cleared`);
      assert.equal(host.tabUnwatchedAt.has(tab.tab_id), true, `${releaseMode}: tabUnwatchedAt set once linger cleared`);
      assert.ok(host.unwatchedTimer !== null && Number.isFinite(host.unwatchedTimerAt), `${releaseMode}: unwatched timer armed once linger cleared`);

      if (releaseMode === 'rest') assert.equal((await end('turn-linger')).ok, true);
    }
  }));

  test(`row 2704: unwatched ${position} agent Tab with muted video stays unfrozen at 35 s until 120 s grace while a truly idle control freezes`, () => using(async ({ host, connection }) => {
    const agentOpen = await host.request({ op: 'open', url: 'https://example.com/agent-muted-video' });
    const idleOpen = await host.request({ op: 'open', url: 'https://example.com/idle-muted-video' });
    const otherOpen = await host.request({ op: 'open', url: 'https://example.com/other' });
    const agentTab = host.tabs.get(agentOpen.tab_id);
    const idleTab = host.tabs.get(idleOpen.tab_id);
    const otherTab = host.tabs.get(otherOpen.tab_id);
    host.activeTarget = position === 'shown' ? agentTab.target_id : otherTab.target_id;
    host.mirror.streams.set('viewer', { tab_id: otherTab.tab_id });

    const origSend = connection.send.bind(connection);
    let mediaPauseCalls = 0;
    connection.send = async (method, params = {}, sessionId) => {
      if (method === 'Runtime.evaluate' && typeof params.expression === 'string' && params.expression.includes("querySelectorAll('video")) {
        mediaPauseCalls++;
        return { result: { value: { paused: 1, pausedAudible: 0, audioPlaying: 0, liveStreamPlaying: 0, remembered: 1 } } };
      }
      return origSend(method, params, sessionId);
    };

    const now = Date.now();
    // Agent tab: 35 s after last agent action (> 30 s backgroundIdleMs, < 120 s AGENT_FREEZE_IDLE_MS), unwatched since then (past 5 s pause grace).
    host.noteAgentTabActivity(agentTab, now - 35_000);
    host.usedAt = now - 35_000;
    host.tabUnwatchedAt.set(agentTab.tab_id, now - 35_000);
    // Truly idle control: no agent activity, unwatched past 5 s pause grace.
    host.tabUnwatchedAt.set(idleTab.tab_id, now - 6_000);

    assert.equal(host.isTabActiveOrProtected(agentTab, now), false, 'full-speed 30 s agent hold has ended at 35 s');
    await host.pauseUnwatchedMedia();

    assert.ok(mediaPauseCalls >= 2, 'both tabs ran pauseMedia with a muted video');
    assert.equal(host.frozenTargets.has(idleTab.target_id), true, 'truly idle control with muted video still freezes immediately after pauseMedia');
    assert.equal(host.frozenTargets.has(agentTab.target_id), false, 'row 2704: agent Tab with muted video must not freeze at 35 s inside the 120 s agent grace');

    // Scheduling: next unwatched sweep for the agent Tab must land at the 120 s agent freeze deadline, not poll early.
    const expectedDeadline = now - 35_000 + grace;
    host.scheduleUnwatchedCheck(undefined, now);
    assert.equal(host.unwatchedTimerAt, expectedDeadline, 'row 2704: agent Tab schedules its freeze at the 120 s deadline');

    // Once the 120 s agent grace ends, the agent Tab freezes cleanly.
    const expiredNow = Date.now();
    host.noteAgentTabActivity(agentTab, expiredNow - (grace + 1_000));
    host.usedAt = expiredNow - (grace + 1_000);
    host.tabUnwatchedAt.set(agentTab.tab_id, expiredNow - (grace + 1_000));
    await host.freezeIdleShown();
    assert.equal(host.frozenTargets.has(agentTab.target_id), true, 'agent Tab freezes once the 120 s grace ends');
  }));

  const caseLabel = position === 'background'
    ? 'ending an agent turn releases background capture hold and keeps background Tab unfrozen for 120 s after last use'
    : 'ending an agent turn keeps shown Tab with muted video unfrozen for 120 s after last use';
  test(caseLabel, (t) => using(async ({ host, connection }) => {
    const startNow = 1_800_000_000_000;
    t.mock.timers.enable({ apis: ['Date', 'setTimeout'], now: startNow });
    try {
      const origSend = connection.send.bind(connection);
      connection.send = async (method, params = {}, sessionId) => {
        if (method === 'Runtime.evaluate' && typeof params.expression === 'string' && params.expression.includes("querySelectorAll('video")) {
          // On a shown Tab, a muted video triggers pauseUnwatchedMedia's immediate-freeze branch unless agentFreezeDeadline protects it.
          const paused = position === 'shown' ? 1 : 0;
          return { result: { value: { paused, pausedAudible: 0, audioPlaying: 0, liveStreamPlaying: 0, remembered: paused } } };
        }
        return origSend(method, params, sessionId);
      };

      const act = async (turn, command) => host.handle({ id: 1, method: 'host.browser',
        params: { ...command, _agent_input: true, _agent_turn: turn } });
      const end = turn => host.handle({ id: 2, method: 'host.revoke_subscriptions',
        params: { subscription_owners: [turn] } });
      let otherTab = null;
      if (position === 'background') {
        const other = await host.request({ op: 'open', url: 'https://example.com/other' });
        otherTab = host.tabs.get(other.tab_id);
        host.mirror.streams.set('viewer', { tab_id: otherTab.tab_id });
        host.tabUnwatchedAt.delete(otherTab.tab_id);
        clearTimeout(host.unwatchedTimer);
        host.unwatchedTimer = null;
        host.unwatchedTimerAt = Infinity;
      }

      const opened = await act('turn-120s', { op: 'open', url: 'https://example.com/long-work' });
      assert.equal(opened.ok, true);
      const tab = host.tabs.get(opened.result.tab_id);
      const ref = { tab_id: tab.tab_id, generation: host.generation };
      host.activeTarget = position === 'shown' ? tab.target_id : otherTab.target_id;
      if (position === 'background') {
        await host.holdBackground(tab.target_id, tab.tab_id);
        assert.equal(host.backgroundHolds.has(tab.target_id), true, 'background capture hold starts active during the turn');
      }

      const lastUseAt = Date.now();
      assert.equal((await act('turn-120s', { op: 'snapshot', ...ref })).ok, true);
      assert.equal((await end('turn-120s')).ok, true);
      assert.equal(host.turnUsesTab(tab.tab_id), false, 'turn released the tab');

      // Let the 1.5 s agentBusy linger fire on its own; end-of-turn release must drop the background hold promptly (row 2704).
      t.mock.timers.tick(1_500);
      await Promise.resolve();
      await Promise.resolve();
      assert.equal(host.agentBusy.has(tab.tab_id), false, 'agentBusy cleared by its own linger timer');
      assert.equal(host.backgroundHolds.has(tab.target_id), false, 'row 2704: turn end released background capture hold promptly');
      assert.equal(host.tabUnwatchedAt.has(tab.tab_id), true, 'tab became unwatched once busy linger ended');
      const unwatchedSince = host.tabUnwatchedAt.get(tab.tab_id);
      assert.ok(
        host.unwatchedTimer !== null && host.unwatchedTimerAt <= unwatchedSince + host.unwatchedMediaPauseMsFor(tab.tab_id),
        'unwatched timer is armed for the media check once busy linger ends',
      );

      // Move the clock past the 5 s media check; next sweep must land at lastUseAt + 120 s (not 30 s, and muted video must not freeze early).
      t.mock.timers.tick(unwatchedSince + host.unwatchedMediaPauseMsFor(tab.tab_id) - Date.now());
      await host.pauseUnwatchedMedia();
      assert.equal(host.frozenTargets.has(tab.target_id), false, 'agent Tab stays unfrozen after the 5 s media check');
      clearTimeout(host.unwatchedTimer);
      host.unwatchedTimer = null;
      host.unwatchedTimerAt = Infinity;
      host.scheduleUnwatchedCheck();
      const expectedFreezeAt = position === 'shown' ? unwatchedSince + grace : lastUseAt + grace;
      assert.equal(
        host.unwatchedTimerAt,
        expectedFreezeAt,
        'next unwatched sweep is planned at the 120 s post-use freeze deadline',
      );

      // Move the clock forward to 35 s and 90 s after last use: Tab must remain unfrozen.
      for (const targetElapsedMs of [35_000, 90_000]) {
        t.mock.timers.tick(lastUseAt + targetElapsedMs - Date.now());
        await host.freezeIdleShown();
        assert.equal(
          host.frozenTargets.has(tab.target_id),
          false,
          `agent Tab must stay unfrozen ${targetElapsedMs / 1000} s after last use once its turn ends (inside 120 s grace)`,
        );
      }

      assert.equal(host.agentActivity.has(tab.tab_id), true, 'turn-scoped agent action keeps agentActivity');
      assert.equal(host.unscopedAgentActivity.has(tab.tab_id), false, 'turn-scoped agent action does not record unscopedAgentActivity');

      // Move the clock past the planned 120 s freeze deadline: Tab freezes cleanly.
      t.mock.timers.tick(expectedFreezeAt + 1_000 - Date.now());
      await host.freezeIdleShown();
      assert.equal(host.frozenTargets.has(tab.target_id), true, 'agent Tab freezes once 120 s after last use elapses');
    } finally {
      t.mock.timers.reset();
    }
  }));
}

// brperf: an agent Tab nobody acts in stops rendering; the agent's next action wakes it before it acts.
test('an idle agent Tab releases its background capture and its next agent action takes it again', () => using(async ({ host, sent }) => {
  const shown = await host.request({ op: 'open', url: 'https://example.com/person' });
  const front = host.tabs.get(shown.tab_id).target_id;
  host.tabGroups = { active: async () => front, sync: async () => true, close() {}, keepalive: async () => {}, viewport: () => null };
  host.browser.inputCapture = new BrowserInputCapture();
  const opened = await host.request({ op: 'open', url: 'https://example.com/agent', focused_agent: true });
  const target = host.tabs.get(opened.tab_id).target_id;
  const starts = () => sent.filter(call => call.method === 'Page.startScreencast').length;
  assert.equal(starts(), 1, 'open holds the background renderer');
  await new Promise(resolve => setTimeout(resolve, 2500));
  await host.keepBackground();
  assert.ok(!host.backgroundHolds.has(target), 'an agent Tab idle past the linger keeps no capture');
  assert.ok(sent.some(call => call.method === 'Page.stopScreencast'), 'the idle capture stopped');
  assert.equal(host.keepTimer, null, 'no keep timer runs without a background hold');
  const tab = host.tabs.get(opened.tab_id);
  await host.request({ op: 'input', focused_agent: true, _person_idle_checked: true, tab_id: tab.tab_id, generation: host.generation, document_id: tab.document_id, input: { kind: 'key', key: 'a' } });
  assert.equal(starts(), 2, 'the agent action woke the renderer again');
  assert.ok(host.backgroundHolds.has(target));
}, { backgroundIdleMs: 2000 }));

test("MP-08/MP-10/MP-11 the host snapshot boundary preserves schema words and identifiers", () => using(async ({host}) => {
  const tab = await host.request({op: "open", url: "https://example.com"});
  await host.protect({unknown: false, values: ["name", "backend:7", "textbox"], targets: []});
  host.browser.snapshot = async () => ({browser_generation: 1, target_id: "name", document_id: "backend:7", snapshot_revision: 1,
    accessibility_nodes: [{node_ref: "backend:7", role: "textbox", name: "Account name", description: "name", value: "name"}],
    dom_nodes: [{node_ref: "backend:7", node_name: "INPUT", text: "name", attributes: {"aria-label": "name"}}]});
  const reply = await host.handle({id: 1, method: "host.browser", params: {op: "snapshot", tab_id: tab.tab_id, generation: host.generation}});
  assert.equal(reply.ok, true);
  const snapshot = reply.result.snapshot;
  assert.equal(snapshot.target_id, "name");
  assert.equal(snapshot.document_id, "backend:7");
  assert.equal(snapshot.accessibility_nodes[0].node_ref, "backend:7");
  assert.equal(snapshot.accessibility_nodes[0].role, "textbox");
  assert.equal(snapshot.accessibility_nodes[0].name, "Account [redacted]");
  assert.equal(snapshot.dom_nodes[0].attributes["aria-label"], "[redacted]");
}));

// MP-08 / MP-09 / MP-10 / MP-11: capture-label collisions must not rewrite browser protocol.
for (const word of ['Tabs', 'generation', 'ready', 'host-tab-protocol']) {
  test(`MP-11 review: captured ${word} preserves state/open/navigate/input schema`, () => using(async ({ host, pages }) => {
    const opened = await host.request({ op: 'open', tab_id: 'host-tab-protocol', url: 'https://example.com/' });
    await host.protect({ unknown: false, values: [word], targets: [] });
    for (const command of [
      { op: 'state' },
      { op: 'open', url: 'https://example.com/?label=' + word },
      { op: 'navigate', tab_id: opened.tab_id, generation: opened.generation, url: 'https://example.com/?label=' + word },
      { op: 'input', tab_id: opened.tab_id, generation: opened.generation, document_id: 'doc-target-1', input: { kind: 'key', key: 'ArrowDown' } },
    ]) {
      for (const page of pages.values()) page.title = 'Page ' + word;
      if (command.op === 'input') command.document_id = host.tabs.get(opened.tab_id).document_id;
      const reply = await host.handle({ id: 888, method: 'host.browser', params: command });
      assert.equal(reply.ok, true, command.op + ': ' + JSON.stringify(reply.error));
      assert.equal(reply.result.state, 'ready', command.op + ' keeps state enum');
      assert.equal(reply.result.generation, opened.generation, command.op + ' keeps generation');
      assert(Array.isArray(reply.result.tabs), command.op + ' keeps tabs');
      assert(reply.result.tabs.some(tab => tab.tab_id === opened.tab_id), command.op + ' keeps opaque tab identities');
      assert(reply.result.tabs.every(tab => !tab.title.includes(word)), command.op + ' scrubs page titles');
    }
  }));
}

for (const word of ['state', 'present', 'region', 'accepted', 'rejected', 'challenge_id', 'backend:42']) {
  test(`MP-11 r10 popup_region keeps fixed schema when Vault contains ${word}`, () => using(async ({host}) => {
    const region = {state:'present',region:{tab_id:'host-tab-1',ref:'backend:42',generation:1,document_id:'doc',origin:'https://example.com',rect:{x:1,y:2,width:30,height:40},viewport_width:800,viewport_height:600,verification:{challenge_id:'challenge_id',url:'https://example.com/verify',accepted_json_pointer:'/accepted'},verification_result:{challenge_id:'challenge_id',request_id:'r1',input_delivered:true,http_status:422,result:'rejected'}}};
    await host.protect({unknown:false,values:[word],targets:[]});
    host.request = async () => region;
    const reply = await host.handle({id:1,method:'host.browser',params:{op:'popup_region'}});
    assert.equal(reply.ok,true);
    assert.deepEqual(reply.result,region);
  }));
}


// MP-08 / MP-09 / MP-10 / MP-11: cursor keywords and viewport sizes are fixed protocol.
for (const word of ['generation', 'cursor', 'pointer', 'width', 'height']) {
  test(`MP-11 captured ${word} preserves pointer_cursor and resize schema`, () => using(async ({ host, connection }) => {
    const opened = await host.request({ op: 'open', url: 'https://example.com/' });
    host.browser.pointerCursor = async () => 'pointer';
    const send = connection.send;
    connection.send = async (method, params, session) => method === 'Browser.getWindowForTarget'
      ? {windowId: 1, bounds: {windowState: 'normal', width: 1280, height: 800}}
      : send(method, params, session);
    await host.protect({ unknown: false, values: [word], targets: [] });
    for (const [command, expected] of [
      [{op:'pointer_cursor',tab_id:opened.tab_id,generation:opened.generation,x:10,y:10}, {generation:opened.generation,cursor:'pointer'}],
      [{op:'resize',tab_id:opened.tab_id,generation:opened.generation,width:1280,height:800}, {width:1280,height:800}],
    ]) {
      const reply = await host.handle({ id: 889, method: 'host.browser', params: command });
      assert.equal(reply.ok, true, command.op + ': ' + JSON.stringify(reply.error));
      assert.deepEqual(reply.result, expected, command.op + ' keeps fixed metadata');
    }
  }));
}

// MP-08/MP-09/MP-10/MP-11: browsertools r1 op 1. An agent's screenshot of an element, a viewport region or the whole page.
const pngSize = data => { const header = Buffer.from(data.slice(0, 44), 'base64'); return { width: header.readUInt32BE(16), height: header.readUInt32BE(20) }; };
const agentShot = (opened, extra) => ({ op: 'screenshot', focused_agent: true, tab_id: opened.tab_id, generation: opened.generation, ...extra });
const withCdp = (connection, answer) => { const send = connection.send; connection.send = async (method, params, session) => answer(method, params, session) ?? send(method, params, session); };

test('browsertools: a clip is cut from the masked viewport capture and echoed in CSS pixels', () => using(async ({ host, sent }) => {
  const opened = await host.request({ op: 'open', url: 'about:blank' });
  const shot = await host.request(agentShot(opened, { clip: { x: 10, y: 20, width: 100, height: 50 } }));
  assert.deepEqual(pngSize(shot.data_base64), { width: 100, height: 50 });
  assert.deepEqual(shot.clip, { x: 10, y: 20, width: 100, height: 50 });
  const captures = sent.filter(call => call.method === 'Page.captureScreenshot');
  assert.equal(captures.length, 1);
  assert.equal(captures[0].params.clip, undefined, 'the whole viewport is captured and masked first, then cut');
}));

test('browsertools: a clip outside the viewport, several region keys or a non-agent are refused before any capture', () => using(async ({ host, sent }) => {
  const opened = await host.request({ op: 'open', url: 'about:blank' });
  for (const clip of [{ x: 1200, y: 0, width: 100, height: 10 }, { x: 0, y: 0, width: 0, height: 10 }, { x: 1.5, y: 0, width: 10, height: 10 }, { x: 0, y: 0, width: 10 }])
    await assert.rejects(host.request(agentShot(opened, { clip })), { reason: 'clip_invalid' });
  await assert.rejects(host.request(agentShot(opened, { clip: { x: 0, y: 0, width: 5, height: 5 }, full_page: true })), { reason: 'region_conflict' });
  await assert.rejects(host.request({ ...agentShot(opened, { clip: { x: 0, y: 0, width: 5, height: 5 } }), focused_agent: undefined }), { code: 'user_domain_not_granted' });
  assert.equal(sent.filter(call => call.method === 'Page.captureScreenshot').length, 0);
}));

// Review r1 P2: an element screenshot is an observation, so it never moves the page. Scrolling is the admitted input op.
test('browsertools: a node_ref inside the viewport is measured and cut out without scrolling', () => using(async ({ host, connection, sent }) => {
  const opened = await host.request({ op: 'open', url: 'about:blank' });
  withCdp(connection, method => method === 'DOM.getBoxModel' ? { model: { border: [100, 200.4, 300, 200.4, 300, 260.2, 100, 260.2] } } : undefined);
  const shot = await host.request(agentShot(opened, { node_ref: 'backend:7' }));
  assert.deepEqual(shot.clip, { x: 100, y: 200, width: 200, height: 61 });
  assert.deepEqual(pngSize(shot.data_base64), { width: 200, height: 61 });
  assert.equal(sent.filter(call => call.method === 'DOM.scrollIntoViewIfNeeded').length, 0);
}));

test('browsertools: an element screenshot of an off-screen node never scrolls, even right after the person typed, and says to scroll first', () => using(async ({ host, connection, sent }) => {
  const opened = await host.request({ op: 'open', url: 'about:blank' });
  host.notePersonInput({ op: 'input', tab_id: opened.tab_id, input: { kind: 'key', key: 'a' } });
  withCdp(connection, method => method === 'DOM.getBoxModel' ? { model: { border: [100, 2000, 300, 2000, 300, 2080, 100, 2080] } } : undefined);
  await assert.rejects(host.request(agentShot(opened, { node_ref: 'backend:7' })), error => error.reason === 'node_off_screen' && /scroll/.test(error.message));
  assert.equal(sent.filter(call => call.method === 'DOM.scrollIntoViewIfNeeded').length, 0, 'the page did not move');
  assert.equal(sent.filter(call => call.method === 'Page.captureScreenshot').length, 0);
}));

test('browsertools: a node_ref that is not a top-level snapshot ref, is gone or is off screen fails plainly', () => using(async ({ host, connection, sent }) => {
  const opened = await host.request({ op: 'open', url: 'about:blank' });
  for (const node_ref of ['frame:a:b:backend:7', 'backend:0', '7', 'backend:1e3'])
    await assert.rejects(host.request(agentShot(opened, { node_ref })), { reason: 'node_ref_invalid' });
  assert.equal(sent.filter(call => call.method === 'DOM.scrollIntoViewIfNeeded').length, 0);
  withCdp(connection, method => { if (method === 'DOM.getBoxModel') throw Object.assign(new Error('Could not compute box model'), { code: 'browser_cdp_command_failed' }); });
  await assert.rejects(host.request(agentShot(opened, { node_ref: 'backend:7' })), { reason: 'node_unavailable' });
  withCdp(connection, method => method === 'DOM.getBoxModel' ? { model: { border: [0, 0, 0, 0, 0, 0, 0, 0] } } : undefined);
  await assert.rejects(host.request(agentShot(opened, { node_ref: 'backend:8' })), { reason: 'node_off_screen' });
}));

test('browsertools: full_page captures beyond the viewport at one pixel per CSS pixel and reports a cut page', () => using(async ({ host, connection, sent }) => {
  const opened = await host.request({ op: 'open', url: 'about:blank' });
  let height = 3000;
  withCdp(connection, method => method === 'Page.getLayoutMetrics' ? { cssVisualViewport: { pageX: 0, pageY: 0 }, cssContentSize: { width: 1280, height } } : undefined);
  const page = await host.request(agentShot(opened, { full_page: true }));
  const capture = sent.filter(call => call.method === 'Page.captureScreenshot').at(-1).params;
  assert.equal(capture.captureBeyondViewport, true);
  assert.deepEqual(capture.clip, { x: 0, y: 0, width: 1280, height: 3000, scale: 1 });
  assert.deepEqual([page.width, page.height, page.page_height, page.mime_type, page.truncated], [1280, 3000, 3000, 'image/png', undefined]);
  height = 40000;
  const tall = await host.request(agentShot(opened, { full_page: true }));
  assert.deepEqual([tall.height, tall.page_height, tall.truncated], [16000, 40000, true]);
}));

test('browsertools: an unprotected page that fits retains native full-page encoding', () => using(async ({ host, connection, sent }) => {
  const opened = await host.request({ op: 'open', url: 'about:blank' });
  withCdp(connection, method => method === 'Page.getLayoutMetrics' ? { cssContentSize: { width: 1280, height: 800 }, cssVisualViewport: { pageX: 0, pageY: 0 } } : undefined);
  await host.request(agentShot(opened, { full_page: true }));
  assert.equal(sent.filter(call => call.method === 'Page.captureScreenshot').at(-1).params.captureBeyondViewport, true);
}));

test('browsertools: full_page falls back to JPEG for a page whose PNG is too large, and refuses a protected page', () => using(async ({ host, connection, sent }) => {
  const opened = await host.request({ op: 'open', url: 'about:blank' });
  withCdp(connection, (method, params) => method === 'Page.getLayoutMetrics' ? { cssContentSize: { width: 1280, height: 5000 } }
    : method === 'Page.captureScreenshot' ? { data: params.format === 'png' ? 'A'.repeat(4 * 1024 * 1024 + 4) : 'QUJD' } : undefined);
  const page = await host.request(agentShot(opened, { full_page: true }));
  assert.deepEqual([page.mime_type, page.data_base64], ['image/jpeg', 'QUJD']);
  // A page too big even as a JPEG is encoded smaller, and says so.
  withCdp(connection, (method, params) => method === 'Page.captureScreenshot' && (params.format === 'png' || params.clip.scale === 1) ? { data: 'A'.repeat(4 * 1024 * 1024 + 4) } : undefined);
  const small = await host.request(agentShot(opened, { full_page: true }));
  assert.deepEqual([small.mime_type, small.scale, small.width, small.height], ['image/jpeg', 0.6, 768, 3000]);
  const before = sent.length;
  host.protection.targets = [{ kind: 'browser', target_id: host.tabs.get(opened.tab_id).target_id, document_id: host.tabs.get(opened.tab_id).document_id, value_hash: 'unbound' }];
  withCdp(connection, (method, params) => { if (method === 'Runtime.evaluate' && params.expression.includes('visibilityState')) throw Error('fill geometry unavailable'); });
  await assert.rejects(host.request(agentShot(opened, { full_page: true })), error => error.code === 'kernel_browser_failed' && /viewport screenshot.*omit full_page.*access is still held/i.test(error.message));
  assert.ok((await host.request({op:'state',focused_agent:true})).tabs.length, 'a protected full-page refusal retains browser access');
  assert.equal(sent.slice(before).filter(call => call.method === 'Page.captureScreenshot').length, 0, 'no unmasked pixels are captured');
}));

test('Row 1449: full_page refuses unknown protection flipped mid-metrics on a viewport-sized protected page and rejects non-finite content width', () => using(async ({ host, connection, sent }) => {
  const opened = await host.request({ op: 'open', url: 'about:blank' });
  const tab = host.tabs.get(opened.tab_id);
  host.protection = { values: [], targets: [{ kind: 'browser', target_id: tab.target_id, document_id: tab.document_id, value_hash: 'unbound' }], unknown: false };
  withCdp(connection, method => {
    if (method === 'Page.getLayoutMetrics') {
      host.protection = { ...host.protection, unknown: true };
      return { cssContentSize: { width: 1280, height: 800 }, cssVisualViewport: { pageX: 0, pageY: 0 } };
    }
    return undefined;
  });
  const before = sent.length;
  await assert.rejects(host.request(agentShot(opened, { full_page: true })), error => error.reason === 'full_page_protected');
  assert.equal(sent.slice(before).filter(call => call.method === 'Page.captureScreenshot').length, 0);

  host.protection = { values: [], targets: [], unknown: false };
  withCdp(connection, method => method === 'Page.getLayoutMetrics' ? { cssContentSize: { width: Infinity, height: 800 }, cssVisualViewport: { pageX: 0, pageY: 0 } } : undefined);
  await assert.rejects(host.request(agentShot(opened, { full_page: true })), error => error.reason === 'image_too_large');
}));

// MP-08/MP-09/MP-10/MP-11: browsertools r1 op 2 through the host: agents save, nobody else does.
test('browsertools: save writes into the workspace for an agent and is refused for anyone else', () => using(async ({ host }, root) => {
  const opened = await host.request({ op: 'open', url: 'about:blank' });
  const workspace = path.join(root, 'room');
  await mkdir(workspace);
  const save = extra => ({ op: 'save', tab_id: opened.tab_id, generation: opened.generation, url: 'data:text/plain;base64,aGk=', path: 'notes/hi.txt', _save_roots: [workspace], ...extra });
  const saved = await host.request(save({ focused_agent: true }));
  assert.deepEqual([saved.path, saved.bytes, saved.mime_type], ['notes/hi.txt', 2, 'text/plain']);
  assert.equal(await readFile(path.join(workspace, 'notes/hi.txt'), 'utf8'), 'hi');
  await assert.rejects(host.request(save({ path: 'other.txt' })), { code: 'user_domain_not_granted' });
}));

// Review r1 P2: a slow save fetch holds no shared barrier; input and state reads of other Tabs finish meanwhile.
test('browsertools: a held save fetch lets input and a state read finish through the scheduled host path', { timeout: 8000 }, () => using(async ({ host, connection }, root) => {
  const opened = await host.request({ op: 'open', url: 'https://example.com/a' });
  const other = (await host.request({ op: 'open', url: 'https://example.com/b' })).tabs.find(tab => tab.tab_id !== opened.tab_id);
  const workspace = path.join(root, 'room');
  await mkdir(workspace);
  const fetching = Promise.withResolvers(), release = Promise.withResolvers();
  withCdp(connection, method => method === 'Network.loadNetworkResource' ? (fetching.resolve(), release.promise) : undefined);
  const input = new PassThrough(), output = new PassThrough();
  const lines = readline.createInterface({ input: output }), waiters = new Map();
  lines.on("line", line => { const reply = JSON.parse(line); waiters.get(reply.id)?.resolve(reply); });
  const server = new BrowserControllerStdioServer({ input, output, scheduleRequest: request => scheduleHostRequest(request, host.browser),
    handleRequest: (request, options) => host.handle(request, options) });
  const running = server.run();
  const rpc = (id, params) => {
    const result = Promise.withResolvers(); waiters.set(id, result);
    input.write(`${JSON.stringify({ id, method: "host.browser", params })}\n`);
    return result.promise;
  };
  const limit = promise => Promise.race([promise, new Promise(resolve => setTimeout(() => resolve(null), 3000))]);
  try {
    const saving = rpc(1, { op: 'save', focused_agent: true, tab_id: opened.tab_id, generation: opened.generation, url: 'https://img.example/a.png', path: 'a.png', _save_roots: [workspace] });
    await limit(fetching.promise);
    const typed = await limit(rpc(2, { op: 'input', tab_id: other.tab_id, generation: opened.generation, document_id: other.document_id, input: { kind: 'text', text: 'a' } }));
    assert.ok(typed?.ok, 'input queued behind the held save: ' + JSON.stringify(typed));
    const state = await limit(rpc(3, { op: 'state' }));
    assert.ok(state?.ok, 'a state read queued behind the held save: ' + JSON.stringify(state));
    release.resolve({ resource: { success: false } });
    const saved = await limit(saving);
    assert.equal(saved?.ok, false, 'the save still ends with its own answer');
  } finally { release.resolve({ resource: { success: false } }); input.end(); await running; lines.close(); output.end(); }
}));

// MP-08/MP-09/MP-10/MP-11: browsertools r1 op 3. Scroll a snapshot node into view.
test('browsertools: scroll with a target node_ref scrolls that node into view and moves no pointer', () => using(async ({ host, connection, sent }) => {
  const opened = await host.request({ op: 'open', url: 'about:blank' });
  const scroll = input => ({ op: 'input', focused_agent: true, tab_id: opened.tab_id, generation: opened.generation, document_id: opened.tabs[0].document_id, input: { kind: 'scroll', ...input } });
  await host.request(scroll({ target: 'backend:7' }));
  const scrolled = sent.filter(call => call.method === 'DOM.scrollIntoViewIfNeeded');
  assert.equal(scrolled.length, 1);
  assert.equal(scrolled[0].params.backendNodeId, 7);
  assert(!sent.some(call => call.method.startsWith('Input.')), 'no wheel or pointer event');
  for (const bad of [{ target: 'frame:a:backend:7' }, { target: 'backend:7', x: 1, y: 1, delta_x: 0, delta_y: 50 }, { target: 'backend:7', delta_y: 50 }])
    await assert.rejects(host.request(scroll(bad)), error => ['node_ref_invalid', 'scroll_target_conflict'].includes(error.reason), JSON.stringify(bad));
  assert.equal(sent.filter(call => call.method === 'DOM.scrollIntoViewIfNeeded').length, 1);
  withCdp(connection, method => { if (method === 'DOM.scrollIntoViewIfNeeded') throw Object.assign(new Error('Could not find node with given id'), { code: 'browser_cdp_command_failed' }); });
  await assert.rejects(host.request(scroll({ target: 'backend:9' })), { reason: 'node_unavailable' });
  // The coordinate wheel keeps working beside it.
  await host.request(scroll({ x: 10, y: 10, delta_x: 0, delta_y: 120 }));
  assert(sent.some(call => call.method === 'Input.dispatchMouseEvent' && call.params.type === 'mouseWheel'));
}));

// MP-08/MP-09/MP-10/MP-11: browsertools r1 op 4. Wait for text, a node or a URL part, compared on the host.
const waitFor = (opened, extra) => ({ op: 'wait', focused_agent: true, tab_id: opened.tab_id, generation: opened.generation, ...extra });
const pageWith = (...texts) => ({ accessibility_nodes: texts.map((name, index) => ({ node_ref: `backend:${10 + index}`, role: 'text', name })), dom_nodes: texts.map((text, index) => ({ node_ref: `backend:${10 + index}`, node_name: 'P', text, attributes: {} })) });

test('browsertools: wait returns matched as soon as the text shows, without the agent polling', () => using(async ({ host }) => {
  const opened = await host.request({ op: 'open', url: 'about:blank' });
  let reads = 0;
  host.browser.snapshot = async () => pageWith(++reads < 3 ? 'Loading' : 'Order confirmed');
  const done = await host.request(waitFor(opened, { text: 'order CONFIRMED', timeout_ms: 5000 }));
  assert.equal(done.matched, true);
  assert.equal(reads, 3);
  assert.equal(done.generation, opened.generation);
  assert(Array.isArray(done.tabs), 'the final state comes with the answer');
  assert(done.waited_ms >= 0 && done.waited_ms < 5000);
}));

test('browsertools: wait that never matches ends at its timeout with matched false and the final state', () => using(async ({ host }) => {
  const opened = await host.request({ op: 'open', url: 'about:blank' });
  host.browser.snapshot = async () => pageWith('Loading');
  const started = Date.now();
  const done = await host.request(waitFor(opened, { text: 'Never shown', timeout_ms: 600 }));
  assert.equal(done.matched, false);
  assert(Date.now() - started >= 550 && Date.now() - started < 3000);
  assert(Array.isArray(done.tabs));
}));

test('browsertools: wait on a node_ref matches while that node is on the page', () => using(async ({ host }) => {
  const opened = await host.request({ op: 'open', url: 'about:blank' });
  host.browser.snapshot = async () => pageWith('a', 'b');
  assert.equal((await host.request(waitFor(opened, { node_ref: 'backend:11', timeout_ms: 300 }))).matched, true);
  assert.equal((await host.request(waitFor(opened, { node_ref: 'backend:99', timeout_ms: 300 }))).matched, false);
}));

test('browsertools: wait on url_contains follows the tab to its new address without a snapshot', () => using(async ({ host, pages }) => {
  const opened = await host.request({ op: 'open', url: 'https://example.com/cart' });
  let snapshots = 0;
  host.browser.snapshot = async () => { snapshots++; return pageWith('x'); };
  const target = host.tabs.get(opened.tab_id).target_id;
  setTimeout(() => pages.set(target, { url: 'https://example.com/checkout/done', document_id: 'doc-next' }), 150);
  const done = await host.request(waitFor(opened, { url_contains: '/checkout/', timeout_ms: 3000 }));
  assert.equal(done.matched, true);
  assert.equal(snapshots, 0);
}));

test('browsertools: wait compares what the model would see, so a protected value is no oracle', () => using(async ({ host }) => {
  const opened = await host.request({ op: 'open', url: 'about:blank' });
  await host.protect({ unknown: false, values: ['hunter2-secret'], targets: [] });
  host.browser.snapshot = async () => pageWith('Your password is hunter2-secret');
  const done = await host.request(waitFor(opened, { text: 'hunter2-secret', timeout_ms: 300 }));
  assert.equal(done.matched, false, 'the protected value is redacted before the comparison');
}));

test('browsertools: wait refuses several conditions, none, a bad timeout and a non-agent before reading the page', () => using(async ({ host }) => {
  const opened = await host.request({ op: 'open', url: 'about:blank' });
  let reads = 0;
  host.browser.snapshot = async () => { reads++; return pageWith('x'); };
  for (const bad of [{}, { text: 'a', node_ref: 'backend:1' }, { text: '' }, { text: 'a', timeout_ms: 30001 }, { text: 'a', timeout_ms: -1 }, { text: 'a', timeout_ms: 1.5 }, { url_contains: 'a'.repeat(513), timeout_ms: 10 }, { node_ref: 'frame:a:backend:1' }])
    await assert.rejects(host.request(waitFor(opened, bad)), error => ['wait_condition_invalid', 'node_ref_invalid'].includes(error.reason), JSON.stringify(bad));
  await assert.rejects(host.request({ ...waitFor(opened, { text: 'a', timeout_ms: 10 }), focused_agent: undefined }), { code: 'user_domain_not_granted' });
  assert.equal(reads, 0);
}));

// Review r1 P2: a navigation that replaces the document while a wait reads it is one unmatched look, not the end of the wait.
test('browsertools: a wait whose first snapshot sees the document replaced keeps looking until the text shows', () => using(async ({ host }) => {
  const opened = await host.request({ op: 'open', url: 'about:blank' });
  let reads = 0;
  host.browser.snapshot = async () => {
    if (++reads === 1) throw Object.assign(new Error('the frame navigated while it was captured'), { code: 'stale_document_reference' });
    return pageWith('Order confirmed');
  };
  const done = await host.request(waitFor(opened, { text: 'Order confirmed', timeout_ms: 5000 }));
  assert.equal(done.matched, true);
  assert.equal(reads, 2);
}));

test('browsertools: a wait still ends with an error when its Tab is closed, the browser restarts or the agent cancels', () => using(async ({ host }) => {
  const opened = await host.request({ op: 'open', url: 'about:blank' });
  host.browser.snapshot = async () => { host.tabs.delete(opened.tab_id); throw Object.assign(new Error('gone'), { code: 'stale_document_reference' }); };
  await assert.rejects(host.request(waitFor(opened, { text: 'x', timeout_ms: 2000 })), { code: 'user_domain_stale_reference' });
  const again = await host.request({ op: 'open', url: 'about:blank' });
  host.browser.snapshot = async () => { host.generation++; throw Object.assign(new Error('moved'), { code: 'stale_document_reference' }); };
  await assert.rejects(host.request(waitFor(again, { text: 'x', timeout_ms: 2000 })), { code: 'user_domain_stale_epoch' });
  const third = await host.request({ op: 'open', url: 'about:blank' });
  const authority = new AbortController();
  host.browser.snapshot = async () => { authority.abort(); throw Object.assign(new Error('moved'), { code: 'stale_document_reference' }); };
  await assert.rejects(host.request(waitFor(third, { text: 'x', timeout_ms: 2000 }), { signal: authority.signal }), { code: 'browser_action_cancelled' });
}));

// Review r2 P2: target acquisition (loader read, Target.getTargetInfo, host.save) sits inside the same transient-document retry.
// A frame owner stands in for the live CDP frame; replacing it is what a navigation does to the one displayTarget captured.
function replaceableFrame(host, opened) {
  const state = { number: 0, frame: null };
  const make = () => ({ connection: host.browser.connection, sessionId: `session-${host.tabs.get(opened.tab_id).target_id}`, frame: { id: 'frame', loaderId: `doc-nav-${++state.number}` } });
  state.frame = make();
  host.browser.currentPageFrame = () => state.frame;
  state.navigate = () => { state.frame = make(); };
  return state;
}

for (const seam of ['Target.getTargetInfo', 'host.save']) {
  test(`browsertools: a wait whose target is replaced during ${seam} keeps looking until the text shows`, () => using(async ({ host }) => {
    const opened = await host.request({ op: 'open', url: 'about:blank' });
    const live = replaceableFrame(host, opened);
    let replaced = false;
    const once = () => { if (!replaced) { replaced = true; live.navigate(); } };
    if (seam === 'host.save') { const save = host.save.bind(host); host.save = async () => { once(); return save(); }; }
    else host.browser.connection.beforeSend = async method => { if (method === 'Target.getTargetInfo') once(); };
    host.browser.snapshot = async () => pageWith('Order confirmed');
    const done = await host.request(waitFor(opened, { text: 'Order confirmed', timeout_ms: 5000 }));
    assert.equal(replaced, true);
    assert.equal(done.matched, true);
  }));
}

test('browsertools: a wait whose target acquisition meets a retired Tab, a restarted browser or a cancel still ends with an error', () => using(async ({ host }) => {
  const opened = await host.request({ op: 'open', url: 'about:blank' });
  const live = replaceableFrame(host, opened);
  host.browser.snapshot = async () => pageWith('x');
  host.browser.connection.beforeSend = async method => { if (method === 'Target.getTargetInfo') { live.navigate(); host.tabs.delete(opened.tab_id); } };
  await assert.rejects(host.request(waitFor(opened, { text: 'never', timeout_ms: 2000 })), { code: 'user_domain_stale_reference' });
  const again = await host.request({ op: 'open', url: 'about:blank' });
  const live2 = replaceableFrame(host, again);
  host.browser.connection.beforeSend = async method => { if (method === 'Target.getTargetInfo') { live2.navigate(); host.generation++; } };
  await assert.rejects(host.request(waitFor(again, { text: 'never', timeout_ms: 2000 })), { code: 'user_domain_stale_reference' });
  const third = await host.request({ op: 'open', url: 'about:blank' });
  const live3 = replaceableFrame(host, third);
  const authority = new AbortController();
  host.browser.connection.beforeSend = async method => { if (method === 'Target.getTargetInfo') { live3.navigate(); authority.abort(); } };
  await assert.rejects(host.request(waitFor(third, { text: 'never', timeout_ms: 2000 }), { signal: authority.signal }), { code: 'browser_action_cancelled' });
}));

test('browsertools: a wait past its deadline still reports once the target can be read, and gives up on a target that never settles', () => using(async ({ host }) => {
  const opened = await host.request({ op: 'open', url: 'about:blank' });
  const live = replaceableFrame(host, opened);
  host.browser.snapshot = async () => pageWith('Loading');
  let replacements = 0;
  host.browser.connection.beforeSend = async method => { if (method === 'Target.getTargetInfo' && ++replacements <= 2) live.navigate(); };
  const done = await host.request(waitFor(opened, { text: 'never', timeout_ms: 0 }));
  assert.equal(done.matched, false);
  assert.equal(replacements, 3);
  live.navigate();
  host.browser.connection.beforeSend = async method => { if (method === 'Target.getTargetInfo') live.navigate(); };
  await assert.rejects(host.request(waitFor(opened, { text: 'never', timeout_ms: 0 })), { code: 'stale_document_reference' });
}));

test('browsertools: wait does not hold the host mutation lane', () => {
  assert.equal(scheduleHostRequest({ method: 'host.browser', params: { op: 'wait', text: 'a' } }, null, { device_scale_factor: 1 }).kind, 'bridge');
});

for (const authority of [[], [{ id: 'other-payment', origin: 'https://shop.test' }]]) {
  test('MP-08 saved-card Pay click needs the same live owner approval', () => using(async ({host,sent}) => {
    const opened=await host.request({op:'open',url:'https://shop.test/checkout'}),tab=opened.tabs[0];
    host.browser.performAction=async()=>({});
    host.browser.paymentInputTarget=async()=>({payment:true,origin:'https://shop.test',document_id:tab.document_id});
    const filled=await host.handle({id:'fill',method:'host.secret',params:{tab_id:tab.tab_id,generation:opened.generation,document_id:tab.document_id,node_ref:'backend:7',observed_by:'agent:buyer',_vault_payment:{id:'approved-payment',origin:'https://shop.test',expires_at_ms:Date.now()+900000},action:{kind:'fill',text:'test-only',expected_document_url:tab.url}}});
    assert.equal(filled.ok,true);
    const before=sent.filter(r=>r.method==='Input.dispatchMouseEvent').length;
    const click=await host.handle({id:'pay',method:'host.browser',params:{op:'input',tab_id:tab.tab_id,generation:opened.generation,document_id:tab.document_id,observed_by:'agent:buyer',_agent_input:true,_vault_payment_approvals:authority,input:{kind:'click',x:20,y:20}}});
    assert.equal(click.ok,false,'an expired, ended or different approval cannot pay');
    assert.match(JSON.stringify(click),/payment.*approval/i);
    assert.equal(sent.filter(r=>r.method==='Input.dispatchMouseEvent').length,before,'no physical click');
  }));
}

test('MP-08 a payment commit is single use even after a lost acknowledgement',()=>using(async({host,sent},root)=>{
  const opened=await host.request({op:'open',url:'https://shop.test/checkout'}),tab=opened.tabs[0];
  host.browser.performAction=async()=>({});
  host.browser.paymentInputTarget=async()=>({payment:true,origin:'https://shop.test',document_id:tab.document_id});
  await host.handle({id:'fill',method:'host.secret',params:{tab_id:tab.tab_id,generation:opened.generation,document_id:tab.document_id,node_ref:'backend:7',observed_by:'agent:buyer',_vault_payment:{id:'approved-payment',origin:'https://shop.test',expires_at_ms:Date.now()+900000},action:{kind:'fill',text:'test-only',expected_document_url:tab.url}}});
  const params={op:'input',tab_id:tab.tab_id,generation:opened.generation,document_id:tab.document_id,observed_by:'agent:buyer',_agent_input:true,_vault_payment_approvals:[{id:'approved-payment',origin:'https://shop.test'}],input:{kind:'click',x:20,y:20}};
  const first=await host.handle({id:'pay-1',method:'host.browser',params});
  assert.equal(first.ok,true);
  const before=sent.filter(r=>r.method==='Input.dispatchMouseEvent').length;
  host.paymentActions=new host.paymentActions.constructor(root);
  host.paymentActions.register(tab,{id:'approved-payment',origin:'https://shop.test',expires_at_ms:Date.now()+900000});
  const again=await host.handle({id:'pay-2',method:'host.browser',params});
  assert.equal(again.ok,false,'do not pay again when the first result is uncertain');
  assert.match(JSON.stringify(again),/already.*sent|receipt/i);
  assert.equal(sent.filter(r=>r.method==='Input.dispatchMouseEvent').length,before);
}));

test("row 559/553 review P2: a snapshot reply names the tab's own page size, resized or not", () => using(async ({host}) => {
  const tab = await host.request({op: "open", url: "https://example.com"});
  const read = async () => (await host.handle({id: 1, method: "host.browser", params: {op: "snapshot", tab_id: tab.tab_id, generation: host.generation}})).result;
  assert.deepEqual((await read()).page_size, {css_width: 1280, css_height: 800});
  host.layouts.set(tab.tab_id, {width: 1280, height: 1324, subscriptionId: 'resize'});
  assert.deepEqual((await read()).page_size, {css_width: 1280, css_height: 1324});
}));

test("row 552: a snapshot reply names the acted tab_id", () => using(async ({host}) => {
  const tab = await host.request({op: "open", url: "https://example.com"});
  const result = (await host.handle({id: 1, method: "host.browser", params: {op: "snapshot", tab_id: tab.tab_id, generation: host.generation}})).result;
  assert.equal(result.tab_id, tab.tab_id);
}));

// Row 548 (2026-11-24): an OAuth popup that redirects while a person or agent clicks in it retired its document under the
// input. The refusal reset the whole browser (every Tab, the Chrome process, its X server) as if the input had left a key held.
test('row 548: a stale document at input is a refusal for that Tab, never a browser reset', () => using(async ({ host, connection, pages }) => {
  const opened = await host.request({ op: 'open', url: 'about:blank' });
  const target = host.tabs.get(opened.tab_id).target_id;
  let reads = 0;
  connection.beforeSend = async method => { if (method === 'Page.getFrameTree' && ++reads === 2) pages.set(target, { url: 'about:blank', document_id: 'replacement' }); };
  let stops = 0; const stop = host.chromium.stop.bind(host.chromium); host.chromium.stop = async (...args) => { stops++; return stop(...args); };
  const logged = [], write = process.stderr.write; process.stderr.write = chunk => { logged.push(String(chunk)); return true; };
  try {
    await assert.rejects(host.request({ op: 'input', tab_id: opened.tab_id, generation: opened.generation,
      document_id: opened.tabs[0].document_id, input: { kind: 'text', text: 'synthetic' } }), error => error.code === 'stale_document_reference');
  } finally { process.stderr.write = write; }
  connection.beforeSend = null;
  assert.equal(stops, 0, 'the Chrome process was stopped for a document that merely changed');
  assert.ok(!logged.some(line => /browser_reset|browser_stop/.test(line)), `no reset in the controller log: ${logged}`);
  assert.equal((await host.request({ op: 'state' })).tabs.length, opened.tabs.length, 'the Tabs are still there');
}));

test('row 548: a reset keeps the opener link of a popup Tab', () => using(async ({ host, pages }) => {
  const opened = await host.request({ op: 'open', url: 'https://en.wikipedia.org' });
  const opener = host.tabs.get(opened.tab_id).target_id;
  pages.set('popup', { url: 'https://www.wikipedia.org', opener_target_id: opener });
  const before = await host.request({ op: 'state' });
  const popup = before.tabs.find(tab => tab.url === 'https://www.wikipedia.org');
  assert.equal(popup.opener_tab_id, opened.tab_id);
  await host.save();
  pages.delete('popup');
  await host.stop({ recovering: true });
  for (let n = 0; n < 100; n++) { try { await host.request({ op: 'state' }); break; } catch { await new Promise(r => setTimeout(r, 50)); } }
  const after = await host.request({ op: 'state' });
  const restored = after.tabs.find(tab => tab.tab_id === popup.tab_id);
  assert.ok(restored, 'the popup Tab came back');
  assert.equal(restored.opener_tab_id, opened.tab_id, 'it still names the Tab whose page opened it');
}));

test('row 548: a stop and a start never overlap, so a reset cannot take the new browser down', () => using(async ({ host, chromium }) => {
  await host.request({ op: 'open', url: 'about:blank' });
  const events = []; const stop = chromium.stop, start = chromium.start;
  // The old browser's pipe closes at the start of the stop: from then on a request sees a browser that is not live and starts one.
  chromium.stop = async (...args) => { events.push('stop:begin'); chromium.child = null; await new Promise(r => setTimeout(r, 120)); try { return await stop(...args); } finally { events.push('stop:end'); } };
  chromium.start = async (...args) => { events.push('start:begin'); try { return await start(...args); } finally { events.push('start:end'); } };
  const reset = host.stop({ recovering: true });
  await new Promise(r => setTimeout(r, 20));
  let state; for (let n = 0; n < 200 && !state; n++) { try { state = await host.request({ op: 'state' }); } catch { await new Promise(r => setTimeout(r, 20)); } }
  await reset;
  assert.ok(state, 'the browser came back');
  assert.ok(events.indexOf('start:begin') > events.indexOf('stop:end'), `the new browser starts after the old one is gone: ${events}`);
}));

// Row 548 (2026-11-24): a Google sign-in popup whose page answered `Page.getFrameTree` with an error made every state read fail for 21 minutes.
test('row 548: a popup whose page keeps erroring never fails the state of the other Tabs, and is closed after five reads', () => using(async ({ host, pages, connection }) => {
  const opened = await host.request({ op: 'open', url: 'https://claude.ai/login' });
  const opener = host.tabs.get(opened.tab_id).target_id;
  pages.set('popup', { url: 'https://accounts.google.com/v3/signin/challenge/dp', openerId: opener });
  await host.request({ op: 'state' });
  connection.beforeSend = async (method, params, session) => { if (method === 'Page.getFrameTree' && session === 'session-popup') throw Object.assign(new Error('Page.getFrameTree: Internal error'), { code: 'browser_cdp_command_failed' }); };
  for (let read = 1; read <= 4; read++) {
    const state = await host.request({ op: 'state' });
    assert.ok(state.tabs.some(tab => tab.tab_id === opened.tab_id), `read ${read}: the opener Tab is still listed`);
    assert.ok(pages.has('popup'), `read ${read}: the popup is kept while it may recover`);
  }
  const last = await host.request({ op: 'state' });
  assert.ok(last.tabs.some(tab => tab.tab_id === opened.tab_id));
  assert.equal(pages.has('popup'), false, 'the fifth failed read closes that popup, and only it');
  assert.equal(pages.has(opener), true);
}, { realCdp: true }));

test('row 548: three launches in a row that fail continue on a new Chromium object, and a launch that works starts the count again', () => using(async ({ host, chromium }) => {
  const start = chromium.start;
  const replacement = { child: null, start: async () => { replacement.child = { exitCode: null, signalCode: null }; return 'http://127.0.0.1:1'; }, stop: async () => { replacement.child = null; } };
  host.chromiumFactory = () => replacement;
  chromium.start = async () => { throw Object.assign(new Error('MD-2: host Chromium launch failed'), { code: 'browser_display_unavailable' }); };
  for (let n = 0; n < 2; n++) await assert.rejects(host.start());
  assert.equal(host.chromium, chromium, 'two failures are retried by the same browser object');
  await assert.rejects(host.start());
  await host.lifecycle;
  assert.equal(host.chromium, replacement, 'the third failure builds a new Chromium object, as a restarted controller would have');
  await host.start(); assert.equal(host.launchFailures, 0);
  chromium.start = start;
}));

test('row 2089: while the machine cannot start its browser every screen reads the reason, not that the browser was lost', () => using(async ({ host, chromium }) => {
  const start = chromium.start;
  const lasting = [
    ...Object.values(browserUserMessages).map(message => Object.assign(new Error(message), { code: 'browser_user_unavailable' })),
    new Error('MD-2: install native Chromium or set CHARIOX_KERNEL_BROWSER_EXECUTABLE'),
    Object.assign(new Error('MD-2: host Chromium launch failed'), { code: 'browser_sandbox_unavailable' }),
  ];
  for (const failure of lasting) {
    host.launchFailures = 0;
    chromium.start = async () => { throw failure; };
    await assert.rejects(host.start(), error => error === failure);
    assert.equal(host.recovery.waiting(), true);
    await assert.rejects(host.start({ allowStart: false }), error => error === failure, 'the read of another screen');
  }
  chromium.start = async () => { throw new Error('MD-2: host Chromium launch failed'); };
  await assert.rejects(host.start());
  await assert.rejects(host.start({ allowStart: false }), /was lost and restarts/, 'another failure does not keep the old reason');
  chromium.start = start;
  await host.start();
  assert.equal(host.startRefusal, null);
}));

test("row 74: stop is idempotent when already stopped and still stops after preserveDesktop or restart", () => using(async ({ host, chromium }) => {
  let chromiumStops = 0;
  const originalStop = chromium.stop;
  chromium.stop = async (...args) => { chromiumStops++; return originalStop(...args); };
  await host.request({ op: "open", url: "about:blank" });
  chromiumStops = 0;
  const logged = [], write = process.stderr.write;
  process.stderr.write = chunk => { logged.push(String(chunk)); return true; };
  try {
    const first = await host.stop();
    const second = await host.stop();
    assert.equal(first.state, "stopped");
    assert.equal(second.state, "stopped");
    assert.equal(chromiumStops, 1, "second stop after clean teardown must not run chromium.stop again");
    assert.equal(logged.filter(line => line.includes("browser_stop")).length, 1, `expected one browser_stop log, got: ${logged.join("")}`);

    // After starting again, stop must run teardown again.
    await host.start();
    chromiumStops = 0;
    await host.stop({ recovering: true, preserveDesktop: true });
    assert.equal(chromiumStops, 1, "preserveDesktop stop after restart must run teardown");
    // A full stop after a preserveDesktop stop must still run full teardown.
    await host.stop();
    assert.equal(chromiumStops, 2, "full stop after preserveDesktop stop must tear down the preserved desktop");
    // A further stop is now idempotent again.
    await host.stop();
    assert.equal(chromiumStops, 2, "repeat full stop must remain idempotent");
  } finally {
    process.stderr.write = write;
    chromium.stop = originalStop;
  }
}));

test("row 74: stdio shutdown logs browser_stop once instead of stopping a second time in finally", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "host-shutdown-once-"));
  try {
    const child = spawn(
      process.execPath,
      [path.join(import.meta.dirname, "kernel-browser-host.mjs"), "stdio", root],
      { stdio: ["pipe", "pipe", "pipe"] },
    );
    let stderr = "";
    child.stderr.on("data", chunk => { stderr += String(chunk); });
    const reply = new Promise(resolve => readline.createInterface({ input: child.stdout }).once("line", resolve));
    const exited = new Promise(resolve => child.once("exit", resolve));
    child.stdin.write(JSON.stringify({ id: 1, method: "shutdown", params: {} }) + "\n");
    assert.equal(JSON.parse(await reply).ok, true);
    const outcome = await Promise.race([exited.then(() => "exited"), new Promise(resolve => setTimeout(resolve, 5000, "still running"))]);
    if (outcome !== "exited") child.kill("SIGKILL");
    assert.equal(outcome, "exited");
    const stopLogs = stderr.split("\n").filter(line => line.includes("browser_stop"));
    assert.equal(stopLogs.length, 1, `expected exactly one browser_stop log on shutdown, got ${stopLogs.length}: ${stderr}`);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('native tab close at TAB_LIMIT reconciles stale inventory before refusing open', () => using(async ({ host, pages }) => {
  await host.start();
  const base = host.tabs.size;
  for (let i = 1; i <= 128 - base; i++) {
    const targetId = `target-cap-${i}`;
    pages.set(targetId, { url: `https://example.com/${i}`, title: `t${i}` });
    host.tabs.set(`tab-cap-${i}`, { tab_id: `tab-cap-${i}`, target_id: targetId, url: `https://example.com/${i}`, title: `t${i}`, document_id: `doc-${i}` });
  }
  assert.equal(host.tabs.size, 128);
  // Simulate a native close removing one browser target without a prior state reconcile.
  const closedIdx = 128 - base;
  pages.delete(`target-cap-${closedIdx}`);
  const opened = await host.request({ op: 'open', url: 'https://example.com/fresh' });
  assert.ok(opened.tab_id, 'open must reconcile stale inventory and succeed when a native close freed a slot');
  assert.equal(host.tabs.has(`tab-cap-${closedIdx}`), false, 'stale closed tab was pruned during reconcile');
  assert.equal(host.tabs.size, 128);
}));

test('toolbar BrowserBack/BrowserForward succeed across distinct loaders without a state poll while preserving stale-document and agent guards', () => using(async ({ host, connection, pages }) => {
  const scope = 'terminal:toolbar-history';
  const opened = await host.request({ op: 'open', url: 'https://example.com/page-1', observed_by: scope });
  const tabId = opened.tab_id;
  const target = host.tabs.get(tabId).target_id;
  let currentEntry = 1;
  const entries = [
    { id: 10, url: 'https://example.com/page-1' },
    { id: 20, url: 'https://example.com/page-2' },
    { id: 30, url: 'https://example.com/page-3' },
  ];
  const navigatedEntries = [];
  const origSend = connection.send.bind(connection);
  connection.send = async (method, params, session) => {
    if (method === 'Page.getNavigationHistory') return { currentIndex: currentEntry, entries };
    if (method === 'Page.navigateToHistoryEntry') {
      navigatedEntries.push(params.entryId);
      currentEntry = entries.findIndex(e => e.id === params.entryId);
      // Simulate the new document committing a distinct loader immediately after history dispatch.
      pages.get(target).url = entries[currentEntry].url;
      pages.get(target).document_id = `loader-after-${params.entryId}`;
      return {};
    }
    return origSend(method, params, session);
  };
  // Page-driven navigation commits a new loader before any state poll refreshes this viewer's observedDocuments.
  pages.get(target).url = 'https://example.com/page-2';
  pages.get(target).document_id = 'loader-navigated-2';

  // Consecutive toolbar Back -> Forward without document_id or intervening state polls both dispatch against the live loader.
  await host.request({ op: 'input', observed_by: scope, tab_id: tabId, generation: opened.generation, input: { kind: 'key', key: 'BrowserBack' } });
  assert.deepEqual(navigatedEntries, [10]);
  await host.request({ op: 'input', observed_by: scope, tab_id: tabId, generation: opened.generation, input: { kind: 'key', key: 'BrowserForward' } });
  assert.deepEqual(navigatedEntries, [10, 20]);

  // Explicit stale document_id is still refused, even for human toolbar history keys.
  await assert.rejects(
    host.request({ op: 'input', observed_by: scope, tab_id: tabId, generation: opened.generation, document_id: 'loader-stale', input: { kind: 'key', key: 'BrowserBack' } }),
    error => error.code === 'user_domain_stale_reference',
  );
  // Agent requests without an observed/current document_id are still refused after a loader change.
  pages.get(target).document_id = 'loader-navigated-3';
  await assert.rejects(
    host.request({ op: 'input', observed_by: 'agent:a1', _agent_input: true, focused_agent: true, tab_id: tabId, generation: opened.generation, input: { kind: 'key', key: 'BrowserBack' } }),
    error => error.code === 'user_domain_stale_reference',
  );
  assert.deepEqual(navigatedEntries, [10, 20], 'refused history calls must not dispatch');
}));

test('foreground open clears stale pendingActive and takes the fast path without full reconcile while preserving background and rejected opens', () => using(async ({ host }) => {
  const first = await host.request({ op: 'open', url: 'https://example.com/one' });
  // Rejected foreground open must not cancel pendingActive.
  const pending = { tab_id: 'host-tab-pending-restore', until: Date.now() + 30000 };
  host.pendingActive = pending;
  await assert.rejects(host.request({ op: 'open', url: 'javascript:alert(1)' }));
  assert.equal(host.pendingActive, pending, 'failed open must leave pendingActive untouched');
  // Background (agent) open must also leave pendingActive intact.
  await host.request({ op: 'open', url: 'https://example.com/bg', observed_by: 'agent:a1', _agent_input: true });
  assert.equal(host.pendingActive, pending, 'background open must leave pendingActive untouched');
  // Stale human-input pendingActive is superseded after admitted foreground open succeeds.
  host.pendingActive = { tab_id: first.tab_id, until: Date.now() + 5000, known: new Set() };
  let reconciles = 0;
  const origReconcile = host.reconcile.bind(host);
  host.reconcile = async (...args) => { reconciles++; return origReconcile(...args); };
  const second = await host.request({ op: 'open', url: 'https://example.com/two' });
  assert.equal(host.pendingActive, null, 'admitted foreground open supersedes stale pendingActive');
  assert.equal(reconciles, 0, 'foreground open must take the fast path without full reconcile');
  assert.equal(second.active_tab_id, second.tab_id);
}, { realCdp: true }));

test('BrowserHeaderState caches history entry URLs so cached BrowserBack returns history_url without a second history query', () => using(async ({ host, connection }) => {
  const opened = await host.request({ op: 'open', url: 'https://example.com/page-2' });
  const tabId = opened.tab_id;
  const tab = host.tabs.get(tabId);
  let historyCalls = 0;
  const navigated = [];
  const origSend = connection.send.bind(connection);
  connection.send = async (method, params, session) => {
    if (method === 'Page.getNavigationHistory') {
      historyCalls++;
      return {
        currentIndex: 1,
        entries: [
          { id: 101, url: 'https://example.com/page-1' },
          { id: 102, url: 'https://example.com/page-2' },
        ],
      };
    }
    if (method === 'Page.navigateToHistoryEntry') {
      navigated.push(params.entryId);
      return {};
    }
    return origSend(method, params, session);
  };
  host.browser.historyEntryDocumentsByTarget = new Map([[tab.target_id, new Map([[101, 'doc-page-1'], [102, tab.document_id]])]]);
  host.header.update([tab], tabId, host.browser, host.tabGroups);
  await host.header.history(tabId);
  assert.equal(historyCalls, 1);
  const res = await host.request({ op: 'input', tab_id: tabId, generation: opened.generation, document_id: tab.document_id, input: { kind: 'key', key: 'BrowserBack' } });
  assert.equal(historyCalls, 1, 'cached history entry must avoid a second Page.getNavigationHistory call');
  assert.deepEqual(navigated, [101]);
  assert.equal(res.history_url, 'https://example.com/page-1', 'cached history navigation must return target history_url for BFCache preview');
}, { realCdp: true }));

test('foreground open detaches parked compositors asynchronously and tracks them in displayTeardowns for stop()', () => using(async ({ host }) => {
  const first = await host.request({ op: 'open', url: 'https://example.com/one' });
  const closeGate = Promise.withResolvers();
  let closeStarted = false, closeFinished = false;
  host.compositors.set(first.tab_id, {
    ready: Promise.resolve(),
    source: {
      async close() {
        closeStarted = true;
        await closeGate.promise;
        closeFinished = true;
      },
    },
  });
  const second = await host.request({ op: 'open', url: 'https://example.com/two' });
  assert.ok(second.tab_id);
  assert.equal(closeStarted, true, 'open must initiate compositor teardown');
  assert.equal(closeFinished, false, 'open must return without awaiting slow compositor close');
  assert.equal(host.compositors.size, 0, 'parked compositor must be detached synchronously');
  assert.ok(host.displayTeardowns.size >= 1, 'detached teardown must be tracked in displayTeardowns');
  const stopping = host.stop();
  await new Promise(resolve => setTimeout(resolve, 20));
  closeGate.resolve();
  await stopping;
  assert.equal(closeFinished, true, 'stop() must await tracked detached compositor teardown');
}, { realCdp: true }));

test('closing the active tab activates an adjacent remaining user tab before Target.closeTarget', () => using(async ({ host, sent }) => {
  const first = await host.request({ op: 'open', url: 'https://example.com/one' });
  const second = await host.request({ op: 'open', url: 'https://example.com/two' });
  const firstTarget = host.tabs.get(first.tab_id).target_id;
  const secondTarget = host.tabs.get(second.tab_id).target_id;
  const order = [];
  const origManageTab = host.browser.manageTab.bind(host.browser);
  host.browser.manageTab = async (args, opts) => {
    const start = sent.length;
    order.push(['manageTab', args.action, args.target_id, sent.some(c => c.method === 'Target.activateTarget' && c.params?.targetId === firstTarget)]);
    return origManageTab(args, opts);
  };
  await host.request({ op: 'close', tab_id: second.tab_id, generation: second.generation });
  assert.deepEqual(order, [['manageTab', 'close', secondTarget, true]], 'Target.activateTarget(firstTarget) must precede manageTab(close, secondTarget)');
}));

test('history moveWatch dispatches history traversal and keeps the repair of the Tab due on displayTarget failure before reconcile runs', () => using(async ({ host, connection, handlers, pages }) => {
  const opened = await host.request({ op: 'open', url: 'https://example.com/page-a' });
  const tab = host.tabs.get(opened.tab_id);
  const origDoc = tab.document_id;
  const navigatedEntries = [];
  const origSend = connection.send.bind(connection);
  connection.send = async (method, params, session) => {
    if (method === 'Page.getNavigationHistory') {
      return {
        currentIndex: 1,
        entries: [
          { id: 10, url: 'https://example.com/page-prev', title: 'Previous Page' },
          { id: 11, url: 'https://example.com/page-a', title: 'Page A' },
        ],
      };
    }
    if (method === 'Page.navigateToHistoryEntry') {
      navigatedEntries.push(params?.entryId);
      return {};
    }
    return origSend(method, params, session);
  };
  // Hold reconcile() behind a gate so we assert stored metadata BEFORE reconcile can repair it.
  const reconcileGate = Promise.withResolvers();
  const origReconcile = host.reconcile.bind(host);
  host.reconcile = async opts => { await reconcileGate.promise; return origReconcile(opts); };
  // Dispatch BrowserBack through input path (historyKey branch).
  await host.request({ op: 'input', tab_id: tab.tab_id, generation: opened.generation, document_id: origDoc, input: { kind: 'key', key: 'BrowserBack' } });
  assert.deepEqual(navigatedEntries, [10], 'BrowserBack must dispatch Page.navigateToHistoryEntry for previous entry');
  let lookupCalls = 0;
  const origDisplayTarget = host.displayTarget.bind(host);
  host.displayTarget = async (cmd, native, wait) => {
    lookupCalls++;
    if (lookupCalls <= 2) throw Error('transient CDP lookup failure');
    return origDisplayTarget(cmd, native, wait);
  };
  // Simulate CDP Page.frameNavigated committing a new document.
  pages.set(tab.target_id, { url: 'https://example.com/page-prev', title: 'Previous Page', document_id: 'doc-prev' });
  for (const h of [...handlers]) h({ method: 'Page.frameNavigated', sessionId: `session-${tab.target_id}`, params: { frame: { id: 'frame', url: 'https://example.com/page-prev', loaderId: 'doc-prev' } } });
  await new Promise(resolve => setTimeout(resolve, 120));
  // BEFORE reconcile runs, failed displayTarget lookups must leave stored document_id untouched.
  assert.equal(lookupCalls, 2, 'watcher must attempt displayTarget and retry once');
  // Row 2701: the commit itself stores the id; failed lookups must leave the title and the saving due, so repair is not skipped.
  assert.equal(host.tabs.get(tab.tab_id).document_id, 'doc-prev', 'the stored Tab names the page that is shown');
  assert.notEqual(host.tabs.get(tab.tab_id).title, 'Previous Page', 'failed lookups cannot have read the title');
  assert.equal(host.commitsToRead.has(tab.target_id), true, 'failed lookups must keep the repair due');
  // Subsequent healthy displayTarget call sees the mismatch and updates document_id, url, and title together.
  const repaired = await host.displayTarget({ tab_id: tab.tab_id, generation: opened.generation });
  assert.equal(repaired.document_id, 'doc-prev');
  assert.equal(host.tabs.get(tab.tab_id).url, 'https://example.com/page-prev');
  assert.equal(host.tabs.get(tab.tab_id).title, 'Previous Page');
  reconcileGate.resolve();
}, { realCdp: true }));

test('BrowserHeaderState publishes document-bound hints, discards stale revisions, redacts Vault values, and open() bounds inline mirror_subscribe', () => using(async ({ host, connection, handlers }) => {
  const prevMirror = process.env.CHARIOX_KERNEL_BROWSER_MIRROR;
  const subscribed = [], dropped = [];
  const origSubscribe = host.mirror.subscribe.bind(host.mirror);
  host.mirror.subscribe = async (cmd, scope) => {
    subscribed.push({ cmd, scope });
    return { subscription_id: `sub-inline-${subscribed.length}`, generation: cmd.generation, tab_id: cmd.tab_id, initial_packet: { wire: 2, sequence: 1 } };
  };
  host.mirror.drop = id => { dropped.push(id); };
  try {
    process.env.CHARIOX_KERNEL_BROWSER_MIRROR = '0';
    const disabled = await host.request({
      op: 'open',
      url: 'about:blank',
      mirror_subscribe: { device_scale_factor: 1, wire: 2, inline_initial_packet: true },
    });
    assert.equal(disabled.mirror_subscription, undefined, 'mirror_subscribe is ignored when CHARIOX_KERNEL_BROWSER_MIRROR is disabled');
    assert.equal(subscribed.length, 0);

    // 1. about:blank attaches inline mirror immediately.
    process.env.CHARIOX_KERNEL_BROWSER_MIRROR = '1';
    const openedBlank = await host.request({
      op: 'open',
      url: 'about:blank',
      mirror_subscribe: { device_scale_factor: 1, wire: 2, inline_initial_packet: true },
    });
    assert.equal(openedBlank.mirror_subscription?.subscription_id, 'sub-inline-1');
    assert.equal(openedBlank.mirror_subscription?.tab_id, openedBlank.tab_id);
    assert.equal(subscribed.length, 1);

    // 2. Remote URL with inline mirror_subscribe overlaps target session setup + Page.navigate with the viewer RTT.
    const opened = await host.request({
      op: 'open',
      url: 'https://example.com/page-2',
      mirror_subscribe: { device_scale_factor: 1, wire: 2, inline_initial_packet: true },
    });
    assert.ok(opened.tab_id, 'remote foreground open returns tab_id immediately');
    assert.equal(opened.mirror_subscription, undefined, 'remote foreground open defers mirror attach instead of stalling on cold session setup');
    await host.browser.ensureTargetSession(connection, host.tabs.get(opened.tab_id).target_id);
    if (!host.tabs.get(opened.tab_id).document_id) host.tabs.get(opened.tab_id).document_id = host.browser.documentIdsByTarget.get(host.tabs.get(opened.tab_id).target_id);

    // 3. Document-bound back_url/forward_url: known cross-document is published; pushState same-document & stale revision are suppressed; Vault values are redacted.
    const tab = host.tabs.get(opened.tab_id);
    const origSend = connection.send.bind(connection);
    const historyGate = Promise.withResolvers();
    let historyCall = 0;
    connection.send = async (method, params, session) => {
      if (method === 'Page.getNavigationHistory') {
        historyCall++;
        if (historyCall === 1) {
          await historyGate.promise;
          return {
            currentIndex: 1,
            entries: [
              { id: 100, url: 'https://example.com/stale-old-page' },
              { id: 102, url: 'https://example.com/page-2' },
            ],
          };
        }
        return {
          currentIndex: 1,
          entries: [
            { id: 101, url: 'https://example.com/page-1?secret=VaultSuperSecret99' },
            { id: 102, url: 'https://example.com/page-2' },
            { id: 103, url: 'https://example.com/page-2/pushstate-step' },
            { id: 104, url: 'https://example.com/unknown-entry' },
          ],
        };
      }
      return origSend(method, params, session);
    };
    host.browser.historyEntryDocumentsByTarget = new Map([[tab.target_id, new Map([
      [100, 'doc-stale'],
      [101, 'doc-page-1'],
      [102, tab.document_id],
      [103, tab.document_id],
    ])]]);
    // Stale revision while Page.getNavigationHistory is in flight must be discarded.
    host.browser.navigationHistoryByTarget?.delete(tab.target_id);
    host.browser.historyRevisionByTarget = new Map([[tab.target_id, 1]]);
    host.header.update([tab], tab.tab_id, host.browser, host.tabGroups);
    host.browser.historyRevisionByTarget.set(tab.target_id, 2);
    historyGate.resolve();
    await host.header.history(tab.tab_id);
    assert.equal(host.tabState().tabs.find(t => t.tab_id === tab.tab_id).back_url, null, 'stale revision history read must not be published');

    // Fresh revision publishes known cross-document back_url, suppresses same-document pushState forward_url, and redacts protected Vault values in observe().
    await new Promise(resolve => setTimeout(resolve, 0));
    host.header.update([tab], tab.tab_id, host.browser, host.tabGroups);
    await host.header.history(tab.tab_id);
    host.protection = { ...host.protection, values: [...(host.protection?.values ?? []), 'VaultSuperSecret99'] };
    const observed = host.observe(host.tabState(), null, 'agent:test');
    const entry = observed.tabs.find(t => t.tab_id === tab.tab_id);
    assert.equal(entry.back_url, 'https://example.com/page-1?secret=[redacted]', 'protected Vault value in back_url is redacted at observation boundary');
    assert.equal(entry.forward_url, null, 'same-document pushState path forward_url is suppressed');

    // 4. Busy renderer hold during open() mirror registration returns the created tab within bound, never resets Chromium, and drops the late subscription.
    host.inlineOpenMirrorMs = 40;
    const holdGate = Promise.withResolvers();
    let releasedLate = false;
    host.mirror.subscribe = origSubscribe;
    const origHold = host.browser.inputCapture.hold.bind(host.browser.inputCapture);
    host.browser.inputCapture.hold = async () => {
      await holdGate.promise;
      return async () => { releasedLate = true; };
    };
    host.mirror.drop = id => { dropped.push(id); origSubscribe && host.mirror.streams.delete(id); };
    const genBefore = host.generation;
    const startedBusy = performance.now();
    const busyOpened = await host.request({
      op: 'open',
      url: 'about:blank',
      mirror_subscribe: { device_scale_factor: 1, wire: 2, inline_initial_packet: true },
    });
    assert.ok(performance.now() - startedBusy < 250, 'open() bounds blocked renderer registration');
    assert.equal(busyOpened.mirror_subscription, undefined, 'timed-out registration omits mirror_subscription and returns created tab');
    assert.equal(host.generation, genBefore, 'bounded mirror timeout does not reset Chromium');
    assert.ok(host.tabs.has(busyOpened.tab_id), 'created tab remains alive');
    holdGate.resolve();
    await new Promise(resolve => setTimeout(resolve, 40));
    assert.ok(dropped.length >= 1, 'late subscription is dropped once blocked renderer hold finishes');
    host.browser.inputCapture.hold = origHold;
  } finally {
    if (prevMirror === undefined) delete process.env.CHARIOX_KERNEL_BROWSER_MIRROR;
    else process.env.CHARIOX_KERNEL_BROWSER_MIRROR = prevMirror;
  }
}, { realCdp: true }));

test('MP-08/MP-10/MP-11: Page.navigateToHistoryEntry CDP timeout refuses without replaying or restarting Chromium', () => using(async ({ host, connection }) => {
  const first = await host.request({ op: 'open', url: 'https://example.com/first' });
  const second = await host.request({ op: 'open', url: 'https://example.com/second' });
  const tab = host.tabs.get(second.tab_id);
  const genBefore = host.generation;
  const origSend = connection.send.bind(connection);
  let navCalls = 0;
  connection.send = async (method, params, session) => {
    if (method === 'Page.getNavigationHistory') {
      return { currentIndex: 1, entries: [{ id: 10, url: 'https://example.com/prev' }, { id: 20, url: 'https://example.com/second' }] };
    }
    if (method === 'Page.navigateToHistoryEntry') {
      navCalls++;
      throw Object.assign(new Error('browser CDP method Page.navigateToHistoryEntry timed out after 5000ms'), { code: 'browser_cdp_timeout' });
    }
    return origSend(method, params, session);
  };
  await assert.rejects(
    host.request({ op: 'input', tab_id: tab.tab_id, generation: genBefore, document_id: tab.document_id, input: { kind: 'key', key: 'BrowserBack' } }),
    { code: 'browser_cdp_timeout' },
  );
  assert.equal(navCalls, 1, 'timed-out history traversal must not replay');
  assert.equal(host.generation, genBefore, 'history timeout must not reset Chromium generation');
  assert.ok(host.tabs.has(first.tab_id), 'other tabs survive history timeout');
  assert.ok(host.tabs.has(second.tab_id), 'acted tab survives history timeout');
  await new Promise(resolve => setTimeout(resolve, 20));
}, { realCdp: true }));

test('MP-08/MP-10/MP-11: agent history traversal omits history_url and redacts protected URLs at host boundary', () => using(async ({ host, connection }) => {
  const opened = await host.request({ op: 'open', url: 'https://example.com/current' });
  const tab = host.tabs.get(opened.tab_id);
  const origSend = connection.send.bind(connection);
  const secret = 'VaultHistorySecret77';
  const protectedBackUrl = `https://example.com/login?token=${secret}`;
  host.protection = { ...host.protection, values: [...(host.protection?.values ?? []), secret] };
  host.browser.historyEntryDocumentsByTarget = new Map([[tab.target_id, new Map([
    [10, 'doc-prev-secret'],
    [20, tab.document_id],
  ])]]);
  connection.send = async (method, params, session) => {
    if (method === 'Page.getNavigationHistory') {
      return { currentIndex: 1, entries: [{ id: 10, url: protectedBackUrl }, { id: 20, url: 'https://example.com/current' }] };
    }
    if (method === 'Page.navigateToHistoryEntry') return {};
    return origSend(method, params, session);
  };
  const agentReply = await host.request({
    op: 'input',
    _agent_input: true,
    tab_id: tab.tab_id,
    generation: host.generation,
    document_id: tab.document_id,
    input: { kind: 'key', key: 'BrowserBack' },
  });
  assert.equal(agentReply.history_url, undefined, 'agent history traversal must not include top-level history_url');
  assert.equal(JSON.stringify(agentReply).includes(secret), false, 'protected destination URL text must not appear anywhere in agent reply');

  // Even on the viewer boundary, redactBrowserState scrubs top-level history_url.
  const viewerResponse = await host.handle({
    id: 'viewer-back-redact',
    method: 'host.browser',
    params: {
      op: 'input',
      tab_id: tab.tab_id,
      generation: host.generation,
      document_id: tab.document_id,
      input: { kind: 'key', key: 'BrowserBack' },
    },
  });
  assert.equal(viewerResponse.ok, true, JSON.stringify(viewerResponse.error));
  assert.equal(viewerResponse.result.history_url, 'https://example.com/login?token=[redacted]', 'viewer history_url is redacted at the host inventory boundary');
  assert.equal(JSON.stringify(viewerResponse.result).includes(secret), false, 'protected text never leaks through viewer host boundary');
  await new Promise(resolve => setTimeout(resolve, 20));
}, { realCdp: true }));

test('MP-08/MP-10/MP-11: definitive CDP refusal on uncached history traversal preserves refusal without resetting Chromium', () => using(async ({ host, connection }) => {
  const first = await host.request({ op: 'open', url: 'https://example.com/keep-open' });
  const second = await host.request({ op: 'open', url: 'https://example.com/acted' });
  const tab = host.tabs.get(second.tab_id);
  const genBefore = host.generation;
  host.browser.navigationHistoryByTarget?.delete(tab.target_id);
  const origSend = connection.send.bind(connection);
  connection.send = async (method, params, session) => {
    if (method === 'Page.getNavigationHistory') {
      return { currentIndex: 1, entries: [{ id: 55, url: 'https://example.com/vanished' }, { id: 56, url: 'https://example.com/acted' }] };
    }
    if (method === 'Page.navigateToHistoryEntry') {
      throw Object.assign(new Error('No entry with given id'), { code: 'browser_cdp_command_failed' });
    }
    return origSend(method, params, session);
  };
  await assert.rejects(
    host.request({ op: 'input', tab_id: tab.tab_id, generation: genBefore, document_id: tab.document_id, input: { kind: 'key', key: 'BrowserBack' } }),
    { code: 'browser_history_refused' },
  );
  assert.equal(host.generation, genBefore, 'definitive history refusal must not reset Chromium generation');
  assert.ok(host.tabs.has(first.tab_id), 'other open tab survives definitive history refusal');
  assert.ok(host.tabs.has(second.tab_id), 'acted tab survives definitive history refusal');
  await new Promise(resolve => setTimeout(resolve, 20));
}, { realCdp: true }));

test('MP-08/MP-10/MP-11: deferred Open recovers unsent Page.navigate on subsequent viewer attach after initial attach failure', () => using(async ({ host, connection }) => {
  const prevMirror = process.env.CHARIOX_KERNEL_BROWSER_MIRROR;
  process.env.CHARIOX_KERNEL_BROWSER_MIRROR = '1';
  await host.start({});
  const origSend = connection.send.bind(connection);
  const origHeaderUpdate = host.header.update.bind(host.header);
  host.header.update = () => {};
  let failNextAttach = true;
  const navigatedUrls = [];
  connection.send = async (method, params, session) => {
    if (method === 'Target.attachToTarget' && failNextAttach) {
      failNextAttach = false;
      throw Object.assign(new Error('browser CDP method Target.attachToTarget timed out'), { code: 'browser_cdp_timeout' });
    }
    if (method === 'Page.navigate') navigatedUrls.push(params?.url);
    return origSend(method, params, session);
  };
  try {
    const opened = await host.request({
      op: 'open',
      url: 'https://example.com/deferred-recovery',
      mirror_subscribe: { device_scale_factor: 1, wire: 2, inline_initial_packet: true },
    });
    assert.ok(opened.tab_id, 'deferred open returns provisional tab_id');
    // Allow initial failed attach to settle.
    await new Promise(resolve => setTimeout(resolve, 25));
    assert.deepEqual(navigatedUrls, [], 'failed initial attach did not dispatch Page.navigate yet');
    const tab = host.tabs.get(opened.tab_id);
    assert.ok(tab, 'transient attach failure keeps provisional tab for recovery');
    // Later viewer attach / resolvePageTarget recovers the session and dispatches the unsent navigation.
    await host.browser.resolvePageTarget(tab.target_id);
    assert.deepEqual(navigatedUrls, ['https://example.com/deferred-recovery'], 'recovered viewer attach dispatches the still-unsent deferred navigation URL');
    // A second resolve does not double-navigate once dispatched.
    await host.browser.resolvePageTarget(tab.target_id);
    assert.deepEqual(navigatedUrls, ['https://example.com/deferred-recovery'], 'unsent navigation is cleared once dispatched');

    // Session-only detach during deferred Open setup ("Target closed or detached during session initialization.")
    // must preserve the provisional tab when Target.getTargetInfo confirms the page target is still alive,
    // allowing a subsequent mirror_subscribe using the returned tab_id to recover and dispatch Page.navigate.
    let failSessionDetach = true;
    const detachNavUrls = [];
    const origMirrorSub = host.mirror.subscribe.bind(host.mirror);
    host.mirror.subscribe = async (cmd) => {
      const liveTab = host.tabs.get(cmd.tab_id);
      assert.ok(liveTab, 'mirror_subscribe finds the preserved provisional tab by returned tab_id');
      await host.browser.resolvePageTarget(liveTab.target_id);
      return { subscription_id: 'sub-after-detach', generation: cmd.generation, tab_id: cmd.tab_id };
    };
    connection.send = async (method, params, session) => {
      if (method === 'Target.attachToTarget' && failSessionDetach) {
        failSessionDetach = false;
        throw Object.assign(new Error('Target closed or detached during session initialization.'), { code: 'browser_cdp_disconnected' });
      }
      if (method === 'Target.getTargetInfo') {
        return { targetInfo: { targetId: params.targetId, type: 'page', url: 'about:blank' } };
      }
      if (method === 'Page.navigate') detachNavUrls.push(params?.url);
      return origSend(method, params, session);
    };
    try {
      const detachedOpen = await host.request({
        op: 'open',
        url: 'https://example.com/session-detach-recovery',
        mirror_subscribe: { device_scale_factor: 1, wire: 2, inline_initial_packet: true },
      });
      await new Promise(resolve => setTimeout(resolve, 25));
      assert.ok(host.tabs.has(detachedOpen.tab_id), 'session-only detach preserves provisional tab while target is alive');
      assert.deepEqual(detachNavUrls, [], 'detached initial session did not dispatch Page.navigate yet');
      const sub = await host.request({
        op: 'mirror_subscribe',
        tab_id: detachedOpen.tab_id,
        generation: host.generation,
        device_scale_factor: 1,
        wire: 2,
      });
      assert.equal(sub.subscription_id, 'sub-after-detach');
      assert.deepEqual(detachNavUrls, ['https://example.com/session-detach-recovery'], 'subsequent mirror_subscribe recovers session and dispatches unsent URL');
    } finally {
      host.mirror.subscribe = origMirrorSub;
    }
    await new Promise(resolve => setTimeout(resolve, 20));
  } finally {
    host.header.update = origHeaderUpdate;
    connection.send = origSend;
    if (prevMirror === undefined) delete process.env.CHARIOX_KERNEL_BROWSER_MIRROR;
    else process.env.CHARIOX_KERNEL_BROWSER_MIRROR = prevMirror;
  }
}, { realCdp: true }));

test('MP-08/MP-10/MP-11: header and input history reads ignore stale tab metadata when CDP already committed document B', () => using(async ({ host, connection }) => {
  const opened = await host.request({ op: 'open', url: 'https://example.com/page-a' });
  const tab = host.tabs.get(opened.tab_id);
  const docA = tab.document_id;
  const docB = `${docA}-committed-b`;
  const origSend = connection.send.bind(connection);
  // 1. Simulate CDP committing document B BEFORE host tab.document_id advances from A.
  host.browser.documentIdsByTarget.set(tab.target_id, docB);
  const frameEntry = host.browser.pageFramesByTarget.get(tab.target_id);
  if (frameEntry?.frame) frameEntry.frame.loaderId = docB;
  let commitDuringHistoryRead = false;
  connection.send = async (method, params, session) => {
    if (method === 'Page.getNavigationHistory') {
      if (commitDuringHistoryRead) {
        host.browser.documentIdsByTarget.set(tab.target_id, docB);
        if (frameEntry?.frame) frameEntry.frame.loaderId = docB;
      }
      return {
        currentIndex: 1,
        entries: [
          { id: 201, url: 'https://example.com/page-b/step-1' },
          { id: 202, url: 'https://example.com/page-b/step-2' },
        ],
      };
    }
    if (method === 'Page.navigateToHistoryEntry') return {};
    return origSend(method, params, session);
  };
  host.browser.historyEntryDocumentsByTarget?.delete(tab.target_id);
  host.browser.navigationHistoryByTarget?.delete(tab.target_id);
  host.header.update([tab], tab.tab_id, host.browser, host.tabGroups);
  await host.header.history(tab.tab_id);
  assert.equal(host.browser.historyEntryDocumentsByTarget?.get(tab.target_id)?.get(202), undefined, 'header read under stale metadata A must not record entry 202 under docA');
  assert.equal(host.browser.navigationHistoryByTarget?.get(tab.target_id), undefined, 'header read under stale metadata A must not cache B entries under docA');

  // 2. Simulate CDP committing docB MID-FLIGHT during input-side Page.getNavigationHistory while tab still holds docA.
  host.browser.documentIdsByTarget.set(tab.target_id, docA);
  if (frameEntry?.frame) frameEntry.frame.loaderId = docA;
  commitDuringHistoryRead = true;
  await assert.rejects(
    host.request({ op: 'input', tab_id: tab.tab_id, generation: host.generation, document_id: docA, input: { kind: 'key', key: 'BrowserBack' } }),
    { code: 'stale_document_reference' },
  );
  assert.equal(host.browser.historyEntryDocumentsByTarget?.get(tab.target_id)?.get(202), undefined, 'input read invalidated by mid-flight commit to docB must not bind entry 202 to docA');

  // 3. Once tab metadata catches up to docB, same-document traversal between 202 and 201 must NOT be classified as cross-document.
  commitDuringHistoryRead = false;
  tab.document_id = docB;
  tab.url = 'https://example.com/page-b/step-2';
  host.browser.historyEntryDocumentsByTarget = new Map([[tab.target_id, new Map([[201, docB], [202, docB]])]]);
  host.header.update([tab], tab.tab_id, host.browser, host.tabGroups);
  await host.header.history(tab.tab_id);
  assert.equal(host.tabState().tabs.find(t => t.tab_id === tab.tab_id).back_url, null, 'same-document entry 201 in docB is never misclassified as cross-document');
  await new Promise(resolve => setTimeout(resolve, 20));
}, { realCdp: true }));

test('MP-08/MP-10/MP-11: closed CDP pipe during deferred Open preserves tab across state reads, respects recovery backoff, and preserves stale_epoch on wire', () => using(async ({ host, chromium, handlers, connection }) => {
  const prevMirror = process.env.CHARIOX_KERNEL_BROWSER_MIRROR;
  process.env.CHARIOX_KERNEL_BROWSER_MIRROR = '1';
  const unhandled = [];
  const onUnhandled = err => unhandled.push(err);
  process.on('unhandledRejection', onUnhandled);
  const origHeaderUpdate = host.header.update.bind(host.header);
  const origSend = connection.send.bind(connection);
  const origStart = chromium.start;
  let pipeOpen = true;
  let failAttachTarget = null;
  const navigatedUrls = [];
  try {
    host.header.update = () => {};
    chromium.connection = connection;
    connection.isOpen = () => pipeOpen;
    chromium.start = async (...args) => {
      pipeOpen = true;
      failAttachTarget = null;
      return origStart.apply(chromium, args);
    };
    await host.request({ op: 'open', url: 'about:blank' });

    let failMode = 'none';
    let holdSetupSessionTarget = null;
    let setupPausedResolve = null;
    let releaseSetupPause = null;
    let pendingAttachReachedResolve = null;
    let rejectPendingAttach = null;
    connection.send = async (method, params, session) => {
      if (method === 'Target.attachToTarget' && failAttachTarget && params?.targetId === failAttachTarget) {
        if (failMode === 'reject') throw new Error('Target closed or detached during session initialization.');
        if (failMode === 'hang') {
          pendingAttachReachedResolve?.();
          return await new Promise((_resolve, reject) => { rejectPendingAttach = reject; });
        }
      }
      if (method === 'Page.enable' && holdSetupSessionTarget && host.browser.targetsBySession.get(session) === holdSetupSessionTarget) {
        setupPausedResolve?.();
        await new Promise(resolve => { releaseSetupPause = resolve; });
      }
      if (method === 'Page.navigate' && params?.url) navigatedUrls.push(params.url);
      if (method === 'Target.createTarget' && failAttachTarget === 'NEXT') {
        const res = await origSend(method, params, session);
        failAttachTarget = res.targetId;
        return res;
      }
      if (method === 'Target.createTarget' && holdSetupSessionTarget === 'NEXT') {
        const res = await origSend(method, params, session);
        holdSetupSessionTarget = res.targetId;
        return res;
      }
      return origSend(method, params, session);
    };
    host.spareTargetId = null;
    host.spareTargetPromise = null;
    failAttachTarget = 'NEXT';
    failMode = 'reject';
    const opened = await host.request({
      op: 'open',
      url: 'https://example.com/pipe-closed-during-open',
      mirror_subscribe: { device_scale_factor: 1, wire: 2, inline_initial_packet: true },
    });
    await new Promise(resolve => setTimeout(resolve, 25));
    assert.ok(host.tabs.has(opened.tab_id), 'deferred Open returns provisional tab_id and keeps it after transient attach failure');
    assert.deepEqual(navigatedUrls, [], 'Page.navigate has not been dispatched before pipe closes');

    // 1. State read between failed attach and pipe loss (at TAB_LIMIT=128 with a newly discovered native tab)
    // must preserve the provisional deferred Open's existing slot and order, closing the excess native tab instead.
    const fillerTabs = [];
    for (let i = 0; i < 126; i++) {
      const tid = `filler-target-${i}`;
      const id = `host-tab-filler-${i}`;
      host.tabs.set(id, { tab_id: id, target_id: tid, url: `https://example.com/filler/${i}`, title: '', document_id: `doc-filler-${i}` });
      fillerTabs.push({ tab_id: id, target_id: tid, url: `https://example.com/filler/${i}`, title: '', document_id: `doc-filler-${i}` });
    }
    const closedTargets = [];
    const origReconcile = host.browser.reconcile.bind(host.browser);
    const origSendWithClose = connection.send;
    connection.send = async (method, params, session) => {
      if (method === 'Target.closeTarget') { closedTargets.push(params?.targetId); return {}; }
      return origSendWithClose(method, params, session);
    };
    const existingNonProvisional = [...host.tabs.values()].filter(t => t.target_id !== failAttachTarget);
    assert.equal(existingNonProvisional.length, 127, '127 other tabs + 1 provisional Open fill TAB_LIMIT=128');
    host.browser.reconcile = async () => ({
      tabs: [
        ...existingNonProvisional.map(t => ({ target_id: t.target_id, document_id: t.document_id || `doc-${t.target_id}`, url: t.url, title: '' })),
        { target_id: 'newly-discovered-native-129', document_id: 'doc-native-129', url: 'https://example.com/native-popup', title: '' },
      ],
    });
    const atCapState = await host.handle({ id: 'cap-state', method: 'host.browser', params: { op: 'state' } });
    assert.equal(atCapState.ok, true);
    assert.equal(atCapState.result.tabs.length, 128);
    assert.ok(atCapState.result.tabs.some(t => t.tab_id === opened.tab_id), 'at TAB_LIMIT=128, provisional Open keeps its admitted slot ahead of newly discovered native tab');
    assert.deepEqual(closedTargets, ['newly-discovered-native-129'], 'excess newly discovered native tab is closed instead of evicting admitted deferred Open');
    host.browser.reconcile = origReconcile;
    connection.send = origSendWithClose;
    for (const f of fillerTabs) host.tabs.delete(f.tab_id);

    // 2. Concurrent Open that attaches a real target and publishes its CDP session while reconcile
    // awaits retired-target frame cleanup must keep its session binding, deferred destination, and commit.
    let releaseFrameCleanup;
    const origForget = host.browser.forgetTarget.bind(host.browser);
    host.browser.sessionsByTarget.set('retired-target-cleanup', 'session-retired-cleanup');
    let cleanupEntered;
    const cleanupWaiting = new Promise(resolve => { cleanupEntered = resolve; });
    host.browser.forgetTarget = async (tid, opts) => {
      if (tid === 'retired-target-cleanup') {
        cleanupEntered();
        await new Promise(resolve => { releaseFrameCleanup = resolve; });
      }
      return origForget(tid, opts);
    };
    const reconcileDuringCleanup = host.browser.reconcile(host.viewport());
    await cleanupWaiting;
    host.spareTargetId = null;
    host.spareTargetPromise = null;
    failAttachTarget = null;
    holdSetupSessionTarget = 'NEXT';
    const setupPaused = new Promise(resolve => { setupPausedResolve = resolve; });
    const concurrentOpen = await host.request({
      op: 'open',
      url: 'https://example.com/concurrent-during-reconcile',
      mirror_subscribe: { device_scale_factor: 1, wire: 2, inline_initial_packet: true },
    });
    await setupPaused;
    const concurrentTargetId = host.tabs.get(concurrentOpen.tab_id)?.target_id;
    assert.ok(concurrentTargetId && concurrentTargetId !== 'NEXT', 'concurrent Open created a real target');
    const publishedSessionId = host.browser.sessionsByTarget.get(concurrentTargetId);
    assert.ok(publishedSessionId, 'concurrent Open published its CDP session while setup was still running');
    const pendingAttempt = host.browser.targetSessionAttempts.get(concurrentTargetId);
    assert.ok(pendingAttempt && !pendingAttempt.invalidated, 'concurrent Open session setup is still active before reconcile finishes');
    const setupPromise = pendingAttempt.promise;
    host.browser.deferredOpenOptionsByTarget.set('concurrent-unattached-open', { navigateUrl: 'https://example.com/concurrent-unattached' });
    releaseFrameCleanup();
    await reconcileDuringCleanup;
    host.browser.forgetTarget = origForget;
    assert.equal(
      host.browser.sessionsByTarget.get(concurrentTargetId),
      publishedSessionId,
      'reconcile cleanup must preserve CDP session published by concurrent Open during cleanup',
    );
    assert.equal(
      host.browser.targetsBySession.get(publishedSessionId),
      concurrentTargetId,
      'reconcile cleanup must preserve reverse target lookup for concurrent Open session',
    );
    assert.equal(pendingAttempt.invalidated, false, 'reconcile cleanup must not invalidate concurrent Open in-flight setup');
    assert.equal(
      host.browser.deferredOpenOptionsByTarget.get('concurrent-unattached-open')?.navigateUrl,
      'https://example.com/concurrent-unattached',
      'unattached deferred Open registered while reconcile awaited frame cleanup must not be swept',
    );
    host.browser.deferredOpenOptionsByTarget.delete('concurrent-unattached-open');
    releaseSetupPause();
    holdSetupSessionTarget = null;
    const completedSessionId = await setupPromise;
    assert.equal(completedSessionId, publishedSessionId, 'concurrent Open setup finishes on the original preserved session');
    assert.ok(
      navigatedUrls.includes('https://example.com/concurrent-during-reconcile'),
      'concurrent Open finishes Page.navigate cleanly on its preserved session after reconcile completes',
    );
    for (const handler of [...handlers]) {
      handler({
        sessionId: publishedSessionId,
        method: 'Page.frameNavigated',
        params: {
          frame: {
            id: 'frame-concurrent-reconcile',
            loaderId: 'loader-concurrent-preserved',
            url: 'https://example.com/concurrent-during-reconcile',
          },
        },
      });
    }
    assert.equal(
      host.browser.documentIdsByTarget.get(concurrentTargetId),
      'loader-concurrent-preserved',
      'commit on the preserved CDP session updates target document identity before Mirror2 subscribes',
    );
    const concurrentSub = await host.handle({
      id: 'concurrent-sub',
      method: 'host.browser',
      params: { op: 'mirror_subscribe', tab_id: concurrentOpen.tab_id, generation: concurrentOpen.generation, device_scale_factor: 1, wire: 2 },
    });
    assert.equal(concurrentSub.ok, true, 'Mirror2 subscribe succeeds on concurrent Open tab after reconcile');
    await host.handle({ id: 'concurrent-sub-close', method: 'host.browser', params: { op: 'mirror_close', subscription_id: concurrentSub.result.subscription_id, generation: concurrentOpen.generation } });

    // 3. Close the production CDP pipe while Open's OWN Target.attachToTarget is pending and reject the in-flight attach on pipe loss.
    host.spareTargetId = null;
    host.spareTargetPromise = null;
    failAttachTarget = 'NEXT';
    failMode = 'hang';
    const pendingAttachReached = new Promise(resolve => { pendingAttachReachedResolve = resolve; });
    const pendingOpened = await host.request({
      op: 'open',
      url: 'https://example.com/pipe-closed-during-own-open',
      mirror_subscribe: { device_scale_factor: 1, wire: 2, inline_initial_packet: true },
    });
    await pendingAttachReached;
    assert.equal(typeof rejectPendingAttach, 'function', 'second deferred Open reached its own pending Target.attachToTarget call');
    assert.ok(host.tabs.has(pendingOpened.tab_id), 'second deferred Open has its own in-flight attach pending');
    const retiredBrowser = host.browser;
    let retiredReconnects = 0;
    const origEnsureConn = retiredBrowser.ensureConnection.bind(retiredBrowser);
    retiredBrowser.ensureConnection = async (...args) => { retiredReconnects++; return origEnsureConn(...args); };

    pipeOpen = false;
    for (const handler of [...handlers]) handler({ method: 'Chariox.browserDisconnected' });
    retiredBrowser.invalidateConnection(connection);
    rejectPendingAttach(new Error('CDP pipe closed'));
    await new Promise(resolve => setTimeout(resolve, 35));
    assert.equal(unhandled.length, 0, 'closed pipe during Open own pending attach must not throw unhandledRejection');
    assert.equal(retiredReconnects, 0, 'retired controller must not attempt ensureConnection() when Open own attach rejects on pipe close');
    assert.ok(host.tabs.has(pendingOpened.tab_id), 'returned tab stays queued for production tabs.json recovery');

    // 4. Early observation during the 250ms recovery backoff receives explicit browser_unavailable on the wire.
    const duringBackoff = await host.handle({
      id: 'early-sub',
      method: 'host.browser',
      params: { op: 'mirror_subscribe', tab_id: pendingOpened.tab_id, generation: pendingOpened.generation, device_scale_factor: 1, wire: 2 },
    });
    assert.equal(duringBackoff.ok, false);
    assert.equal(duringBackoff.error.code, 'browser_unavailable', 'early Mirror2 subscribe observes recovery backoff');

    // 5. After recovery backoff wakes, old-generation subscribe through handle() triggers restart and preserves typed user_domain_stale_epoch on the wire.
    await new Promise(resolve => setTimeout(resolve, 260));
    const staleWire = await host.handle({
      id: 'stale-sub',
      method: 'host.browser',
      params: { op: 'mirror_subscribe', tab_id: pendingOpened.tab_id, generation: pendingOpened.generation, device_scale_factor: 1, wire: 2 },
    });
    assert.equal(staleWire.ok, false);
    assert.equal(staleWire.error.code, 'user_domain_stale_epoch', 'host wire preserves typed stale_epoch refusal after recovery restart');

    // 6. State read reports restored generation + preserved tab ID + navigated destination URL; real Mirror2 rebind succeeds.
    const stateWire = await host.handle({ id: 'post-state', method: 'host.browser', params: { op: 'state' } });
    assert.equal(stateWire.ok, true);
    assert.equal(stateWire.result.generation, pendingOpened.generation + 1, 'production lifecycle bumped browser generation');
    assert.ok(stateWire.result.tabs.some(t => t.tab_id === pendingOpened.tab_id), 'restored generation preserves returned tab_id');
    assert.ok(navigatedUrls.includes('https://example.com/pipe-closed-during-own-open'), 'production recovery navigated restored tab to unsent destination URL');

    const reboundWire = await host.handle({
      id: 'rebound-sub',
      method: 'host.browser',
      params: { op: 'mirror_subscribe', tab_id: pendingOpened.tab_id, generation: stateWire.result.generation, device_scale_factor: 1, wire: 2 },
    });
    assert.equal(reboundWire.ok, true);
    assert.equal(typeof reboundWire.result.subscription_id, 'string');
    assert.equal(reboundWire.result.generation, stateWire.result.generation);
    await host.handle({ id: 'close-sub', method: 'host.browser', params: { op: 'mirror_close', subscription_id: reboundWire.result.subscription_id, generation: stateWire.result.generation } });
  } finally {
    process.off('unhandledRejection', onUnhandled);
    chromium.start = origStart;
    host.header.update = origHeaderUpdate;
    connection.send = origSend;
    if (prevMirror === undefined) delete process.env.CHARIOX_KERNEL_BROWSER_MIRROR;
    else process.env.CHARIOX_KERNEL_BROWSER_MIRROR = prevMirror;
  }
}, { realCdp: true }));
test('row 691: cold restart marks restored OAuth popup as interrupted (opener lost), re-open clears it, hot reload keeps opener untouched', () => using(async ({ host, pages }) => {
  // (c) Live popup opened from opener (as during a hot reload where Chrome stays untouched): no interruption.
  const opened = await host.request({ op: 'open', url: 'https://claude.ai/login' });
  const openerTarget = host.tabs.get(opened.tab_id).target_id;
  pages.set('oauth-popup', { url: 'https://accounts.google.com/o/oauth2/auth', opener_target_id: openerTarget });
  const liveState = await host.request({ op: 'state' });
  const livePopup = liveState.tabs.find(tab => tab.url === 'https://accounts.google.com/o/oauth2/auth');
  assert.ok(livePopup, 'live popup is listed');
  assert.equal(livePopup.opener_tab_id, opened.tab_id);
  assert.equal(livePopup.opener_lost_on_restart, undefined, 'live popup keeps its opener');
  assert.equal(livePopup.popup_interrupted_reason, undefined, 'live popup is not interrupted');
  const liveSnap = await host.request({ op: 'snapshot', tab_id: livePopup.tab_id, generation: liveState.generation, observed_by: 'agent:a' });
  assert.equal(liveSnap.opener_lost_on_restart, undefined);
  assert.equal(liveSnap.popup_interrupted_reason, undefined);

  // (a) Cold restart of the kernel browser: saved tabs restore by URL without window.opener.
  await host.save();
  pages.delete('oauth-popup');
  await host.stop({ recovering: true });
  for (let n = 0; n < 100; n++) { try { await host.request({ op: 'state' }); break; } catch { await new Promise(r => setTimeout(r, 50)); } }
  const afterRestart = await host.request({ op: 'state' });
  const restoredOpener = afterRestart.tabs.find(tab => tab.tab_id === opened.tab_id);
  const restoredPopup = afterRestart.tabs.find(tab => tab.tab_id === livePopup.tab_id);
  assert.ok(restoredOpener, 'opener tab survives cold restart');
  assert.equal(restoredOpener.opener_lost_on_restart, undefined, 'opener tab itself is not interrupted');
  assert.ok(restoredPopup, 'popup tab is still listed for attribution');
  assert.equal(restoredPopup.opener_tab_id, opened.tab_id, 'restored popup still names its opener');
  assert.equal(restoredPopup.opener_lost_on_restart, true, 'restored popup records that window.opener was lost on cold restart');
  assert.match(restoredPopup.popup_interrupted_reason ?? '', /interrupted by a restart/i);
  assert.match(restoredPopup.popup_interrupted_reason ?? '', /start the sign-in again/i);

  const restoredSnap = await host.request({ op: 'snapshot', tab_id: restoredPopup.tab_id, generation: afterRestart.generation, observed_by: 'agent:a' });
  assert.equal(restoredSnap.opener_lost_on_restart, true);
  assert.equal(restoredSnap.opener_tab_id, opened.tab_id);
  assert.match(restoredSnap.popup_interrupted_reason ?? '', /interrupted by a restart/i);
  assert.match(restoredSnap.popup_interrupted_reason ?? '', /start the sign-in again/i);

  // (b) Closing the broken restored popup and re-opening from the opener clears the interrupted state.
  await host.request({ op: 'close', tab_id: restoredPopup.tab_id, generation: afterRestart.generation });
  assert.equal(host.restoredOpeners.has(restoredPopup.tab_id), false, 'closing the interrupted popup clears its restored opener entry');
  const freshOpenerTarget = host.tabs.get(opened.tab_id).target_id;
  pages.set('oauth-popup-retry', { url: 'https://accounts.google.com/o/oauth2/auth?retry=1', opener_target_id: freshOpenerTarget });
  const retriedState = await host.request({ op: 'state' });
  const freshPopup = retriedState.tabs.find(tab => tab.url === 'https://accounts.google.com/o/oauth2/auth?retry=1');
  assert.ok(freshPopup, 're-opened popup is listed');
  assert.equal(freshPopup.opener_tab_id, opened.tab_id);
  assert.equal(freshPopup.opener_lost_on_restart, undefined, 'fresh popup has a live window.opener');
  assert.equal(freshPopup.popup_interrupted_reason, undefined, 'fresh popup is not marked interrupted');
}));

test('row 691: explicit navigate or fresh popup clears opener_lost_on_restart while passive OAuth redirects preserve it', () => using(async ({ host, pages }) => {
  const coldRestart = async () => {
    await host.save();
    await host.stop({ recovering: true });
    for (let n = 0; n < 100; n++) { try { return await host.request({ op: 'state' }); } catch { await new Promise(r => setTimeout(r, 50)); } }
    throw new Error('host did not recover');
  };

  // Explicit navigate clears opener_lost_on_restart so a reused child tab is not permanently blocked.
  const opened = await host.request({ op: 'open', url: 'https://claude.ai/login' });
  pages.set('oauth-popup-nav', { url: 'https://accounts.google.com/o/oauth2/auth', opener_target_id: host.tabs.get(opened.tab_id).target_id });
  const liveState = await host.request({ op: 'state' });
  const livePopup = liveState.tabs.find(tab => tab.url === 'https://accounts.google.com/o/oauth2/auth');
  assert.ok(livePopup);
  pages.delete('oauth-popup-nav');
  const afterRestart1 = await coldRestart();
  const restoredPopup = afterRestart1.tabs.find(tab => tab.tab_id === livePopup.tab_id);
  assert.equal(restoredPopup?.opener_lost_on_restart, true);

  const navigatedState = await host.request({ op: 'navigate', tab_id: restoredPopup.tab_id, generation: afterRestart1.generation, url: 'https://example.com/reused' });
  const navigatedTab = navigatedState.tabs.find(tab => tab.tab_id === restoredPopup.tab_id);
  assert.equal(navigatedTab?.opener_lost_on_restart, undefined, 'explicit navigate clears opener_lost_on_restart');
  assert.equal(navigatedTab?.popup_interrupted_reason, undefined, 'explicit navigate clears popup_interrupted_reason');
  assert.equal(navigatedTab?.opener_tab_id, undefined, 'explicit navigate clears restored opener_tab_id');
  assert.equal(host.restoredOpeners.has(restoredPopup.tab_id), false);
  const reusedSnap = await host.request({ op: 'snapshot', tab_id: restoredPopup.tab_id, generation: afterRestart1.generation, observed_by: 'agent:a' });
  assert.equal(reusedSnap.opener_lost_on_restart, undefined);
  assert.equal(reusedSnap.popup_interrupted_reason, undefined);

  // Passive OAuth redirects (same-origin and cross-origin SSO/callback chains) after cold restart MUST preserve restoredOpeners.
  pages.set('oauth-popup-redirect', { url: 'https://accounts.google.com/o/oauth2/auth?redirect=1', opener_target_id: host.tabs.get(opened.tab_id).target_id });
  const liveState2 = await host.request({ op: 'state' });
  const livePopup2 = liveState2.tabs.find(tab => tab.url === 'https://accounts.google.com/o/oauth2/auth?redirect=1');
  assert.ok(livePopup2);
  pages.delete('oauth-popup-redirect');
  const afterRestart2 = await coldRestart();
  const restoredPopup2 = afterRestart2.tabs.find(tab => tab.tab_id === livePopup2.tab_id);
  assert.equal(restoredPopup2?.opener_lost_on_restart, true);

  const redirectTarget = host.tabs.get(restoredPopup2.tab_id).target_id;
  pages.set(redirectTarget, { ...pages.get(redirectTarget), url: 'https://accounts.google.com/v3/signin/identifier?flowName=GlifWebSignIn' });
  const afterSameOriginRedirect = await host.request({ op: 'state' });
  const redirectedTab1 = afterSameOriginRedirect.tabs.find(tab => tab.tab_id === restoredPopup2.tab_id);
  assert.equal(redirectedTab1?.opener_lost_on_restart, true, 'same-origin OAuth redirect preserves opener_lost_on_restart');
  assert.equal(host.restoredOpeners.has(restoredPopup2.tab_id), true);

  pages.set(redirectTarget, { ...pages.get(redirectTarget), url: 'https://sso.corp.example/login/callback?code=abc' });
  const afterCrossOriginRedirect = await host.request({ op: 'state' });
  const redirectedTab2 = afterCrossOriginRedirect.tabs.find(tab => tab.tab_id === restoredPopup2.tab_id);
  assert.equal(redirectedTab2?.opener_lost_on_restart, true, 'cross-origin OAuth redirect preserves opener_lost_on_restart');
  assert.ok(host.interruptedPopupForOpener(opened.tab_id), 'opener interruption survives OAuth redirect until explicit navigate or fresh popup');

  // Opening a fresh popup from the same opener clears stale restoredOpeners even while the old popup stays open.
  pages.set('oauth-popup-fresh', { url: 'https://accounts.google.com/o/oauth2/auth?stale=1', opener_target_id: host.tabs.get(opened.tab_id).target_id });
  const liveState3 = await host.request({ op: 'state' });
  const livePopup3 = liveState3.tabs.find(tab => tab.url === 'https://accounts.google.com/o/oauth2/auth?stale=1');
  assert.ok(livePopup3);
  pages.delete('oauth-popup-fresh');
  const afterRestart3 = await coldRestart();
  const restoredPopup3 = afterRestart3.tabs.find(tab => tab.tab_id === livePopup3.tab_id);
  assert.equal(restoredPopup3?.opener_lost_on_restart, true);
  assert.ok(host.interruptedPopupForOpener(opened.tab_id));

  pages.set('oauth-popup-replacement', { url: 'https://accounts.google.com/o/oauth2/auth?retry=3', opener_target_id: host.tabs.get(opened.tab_id).target_id });
  const afterFreshPopup = await host.request({ op: 'state' });
  assert.equal(host.interruptedPopupForOpener(opened.tab_id), null, 'fresh popup from opener clears stale interrupted popup state');
  assert.equal(host.restoredOpeners.has(restoredPopup3.tab_id), false);
  const replacement = afterFreshPopup.tabs.find(tab => tab.url === 'https://accounts.google.com/o/oauth2/auth?retry=3');
  assert.equal(replacement?.opener_tab_id, opened.tab_id);
  assert.equal(replacement?.opener_lost_on_restart, undefined);
}));

test('row 691: subsequent cold restart does not re-persist restoredOpeners into tabs.json', () => using(async ({ host, pages }, root) => {
  const coldRestart = async () => {
    await host.save();
    await host.stop({ recovering: true });
    for (let n = 0; n < 100; n++) { try { return await host.request({ op: 'state' }); } catch { await new Promise(r => setTimeout(r, 50)); } }
    throw new Error('host did not recover');
  };

  const opened = await host.request({ op: 'open', url: 'https://claude.ai/login' });
  pages.set('oauth-popup', { url: 'https://accounts.google.com/o/oauth2/auth', opener_target_id: host.tabs.get(opened.tab_id).target_id });
  const liveState = await host.request({ op: 'state' });
  const livePopup = liveState.tabs.find(tab => tab.url === 'https://accounts.google.com/o/oauth2/auth');
  assert.ok(livePopup);
  pages.delete('oauth-popup');

  // First cold restart marks the popup interrupted in memory, but does NOT re-persist opener_tab_id into tabs.json.
  const afterRestart1 = await coldRestart();
  const restored1 = afterRestart1.tabs.find(tab => tab.tab_id === livePopup.tab_id);
  assert.equal(restored1?.opener_lost_on_restart, true);
  await host.save();
  const savedAfterRestart1 = JSON.parse(await readFile(path.join(root, 'tabs.json'), 'utf8'));
  const savedPopup = savedAfterRestart1.tabs.find(tab => tab.tab_id === livePopup.tab_id);
  assert.ok(savedPopup, 'lingering tab is still persisted by URL');
  assert.equal(savedPopup.opener_tab_id, undefined, 'a popup that already lost its opener is not re-persisted with opener_tab_id');

  // Second cold restart with that tab still open does NOT re-populate restoredOpeners or interrupt the opener.
  const afterRestart2 = await coldRestart();
  const restored2 = afterRestart2.tabs.find(tab => tab.tab_id === livePopup.tab_id);
  assert.ok(restored2);
  assert.equal(restored2.opener_lost_on_restart, undefined, 'subsequent cold restart does not re-mark lingering popup');
  assert.equal(restored2.popup_interrupted_reason, undefined);
  assert.equal(restored2.opener_tab_id, undefined);
  assert.equal(host.restoredOpeners.size, 0);
  assert.equal(host.interruptedPopupForOpener(opened.tab_id), null);
}));

test("row 664: direct navigate on a deferred Web Bot Auth tab trims the synthetic about:blank placeholder", () => using(async ({ host, connection, sent, pages }, root) => {
  const tabId = "host-tab-wba-direct-nav";
  await writeFile(path.join(root, "tabs.json"), JSON.stringify({
    generation: 4,
    tabs: [{ tab_id: tabId, url: "https://example.test/restored", web_bot_auth: true, web_bot_auth_project_id: "project-a" }],
  }));
  await host.start();
  assert.equal(host.webBotAuthRestoreUrls.has(tabId), true);

  const send = connection.send;
  connection.send = async (method, params, session) => {
    if (method === "Page.getNavigationHistory") {
      const target = session?.replace("session-", "");
      const currentUrl = pages.get(target)?.url ?? "about:blank";
      return currentUrl === "about:blank"
        ? { currentIndex: 0, entries: [{ id: 1, url: "about:blank" }] }
        : { currentIndex: 1, entries: [{ id: 1, url: "about:blank" }, { id: 2, url: currentUrl }] };
    }
    return send(method, params, session);
  };

  await host.request({ op: "navigate", tab_id: tabId, generation: host.generation, url: "https://example.test/direct" });
  assert.equal(host.webBotAuthRestoreUrls.has(tabId), false);
  await host.header.history(tabId);
  const state = await host.request({ op: "state" });
  const tab = state.tabs.find(entry => entry.tab_id === tabId);
  assert.equal(tab.url, "https://example.test/direct");
  assert.equal(tab.can_go_back, false, "synthetic about:blank placeholder must be trimmed on direct navigate");
  assert.ok(sent.some(call => call.method === "Page.resetNavigationHistory"), "Page.resetNavigationHistory must trim about:blank");
}));

test("row 664: download-only navigate preserves restored forward history", () => using(async ({ host }, root) => {
  const tabId = "host-tab-download-nav";
  await writeFile(path.join(root, "tabs.json"), JSON.stringify({
    generation: 2,
    tabs: [{
      tab_id: tabId,
      url: "https://example.test/current",
      history_back: ["https://example.test/prev"],
      history_forward: ["https://example.test/next"],
    }],
  }));
  await host.start();

  host.browser.navigate = async ({ target_id, document_id, url }) => ({
    target_id,
    document_id,
    url,
    download_started: true,
  });

  await host.request({ op: "navigate", tab_id: tabId, generation: host.generation, url: "https://example.test/file.zip" });
  assert.deepEqual(host.tabHistory.serialize(tabId, "https://example.test/current"), {
    url: "https://example.test/current",
    back: ["https://example.test/prev"],
    forward: ["https://example.test/next"],
  });
}));

// Row 667 (popup664 2026-11-26): after a browser restart, Chrome opens the internal keepalive popup
// at the profile's saved popup placement (e.g. 1280x921), focused and on top of the person's window.
test('row 667: openKeepalive shrinks and minimizes the keepalive popup window, and handles unsupported CDP gracefully', () => using(async ({ host, connection, sent }) => {
  const send = connection.send;
  const popupBounds = { left: 1, top: 22, width: 1280, height: 921, windowState: 'maximized' };
  const moves = [];
  connection.send = async (method, params, session) => {
    if (method === 'Browser.getWindowForTarget') {
      sent.push({ method, params, session });
      return fixture.popups.includes(params.targetId) ? { windowId: 9, bounds: { ...popupBounds } } : { windowId: 7, bounds: { width: 1280, height: 888, windowState: 'normal' } };
    }
    if (method === 'Browser.setWindowBounds') {
      sent.push({ method, params, session });
      moves.push(params);
      if (params.windowId === 9) Object.assign(popupBounds, params.bounds);
      return {};
    }
    return send(method, params, session);
  };
  await host.request({ op: 'start' });
  assert.deepEqual(moves, [
    { windowId: 9, bounds: { windowState: 'normal' } },
    { windowId: 9, bounds: { left: 0, top: 0, width: 64, height: 64 } },
    { windowId: 9, bounds: { windowState: 'minimized' } },
  ]);
  assert.equal(popupBounds.windowState, 'minimized');
  assert.equal(popupBounds.width, 64);
  assert.equal(popupBounds.height, 64);

  // Unsupported or failing Browser.getWindowForTarget never aborts browser startup.
  connection.send = async (method, params, session) => {
    if (method === 'Browser.getWindowForTarget') throw new Error('unsupported');
    return send(method, params, session);
  };
  await host.stop();
  await host.request({ op: 'start' });
  assert.ok(host.keepaliveTarget);
}));

test('row 667: cold restart minimizes the keepalive popup and activates the person tab even when tabGroups already reports it active', () => using(async ({ host, chromium, connection, sent }, root) => {
  const send = connection.send;
  const windows = new Map();
  const windowOf = targetId => fixture.popups.includes(targetId) ? 9 : 7;
  const boundsOf = id => {
    if (!windows.has(id)) windows.set(id, id === 9 ? { left: 0, top: 0, width: 1280, height: 921, windowState: 'normal' } : { left: 0, top: 0, width: 1280, height: 888, windowState: 'normal' });
    return windows.get(id);
  };
  connection.send = async (method, params, session) => {
    if (method === 'Browser.getWindowForTarget') {
      const windowId = windowOf(params.targetId);
      return { windowId, bounds: { ...boundsOf(windowId) } };
    }
    if (method === 'Browser.setWindowBounds') {
      sent.push({ method, params, session });
      Object.assign(boundsOf(params.windowId), params.bounds);
      return {};
    }
    return send(method, params, session);
  };

  // Case 1: saved active_tab_id matches the tab Chrome already considers active inside its backgrounded normal window.
  await writeFile(path.join(root, 'tabs.json'), JSON.stringify({
    generation: 2,
    active_tab_id: 'host-tab-person-1',
    tabs: [
      { tab_id: 'host-tab-person-1', url: 'https://example.com/one' },
      { tab_id: 'host-tab-person-2', url: 'https://example.com/two' },
    ],
  }));
  // Simulate Chrome's tab-groups extension reporting tab 1 as active inside the unfocused normal window.
  const reconcile = host.reconcile.bind(host);
  host.reconcile = async options => {
    const firstTarget = host.tabs.get('host-tab-person-1')?.target_id ?? null;
    host.tabGroups = { active: async () => firstTarget, sync: async () => true, close() {}, keepalive: async () => {}, viewport: () => null };
    return reconcile(options);
  };
  await host.request({ op: 'start' });
  const restoredTarget = host.tabs.get('host-tab-person-1').target_id;
  assert.equal(boundsOf(9).windowState, 'minimized', 'keepalive popup is minimized on cold restart');
  assert.equal(boundsOf(9).width, 64);
  assert.equal(boundsOf(9).height, 64);
  assert.equal(boundsOf(7).windowState, 'normal', 'person window stays normal');
  assert.ok(sent.some(call => call.method === 'Target.activateTarget' && call.params.targetId === restoredTarget),
    'person tab is activated so the tabbed window regains OS focus over the keepalive popup');

  // Case 2: saved tabs with no active_tab_id still focus a restored person tab after restart.
  sent.length = 0;
  windows.clear();
  await writeFile(path.join(root, 'tabs.json'), JSON.stringify({
    generation: 5,
    active_tab_id: null,
    tabs: [{ tab_id: 'host-tab-person-3', url: 'https://example.com/three' }],
  }));
  chromium.child.exitCode = 1;
  host.reconcile = reconcile;
  await host.request({ op: 'start' });
  const fallbackTarget = host.tabs.get('host-tab-person-3').target_id;
  assert.equal(boundsOf(9).windowState, 'minimized');
  assert.ok(sent.some(call => call.method === 'Target.activateTarget' && call.params.targetId === fallbackTarget),
    'first restored person tab is activated even when active_tab_id was unset');
}));

test('row 667: keepalive replacement opens an isolated popup and never minimizes a normal window', () => using(async ({ host, connection, pages }) => {
  const send = connection.send;
  const bounds = new Map();
  let blockPopup = false;
  let forceSharedWindow = false;
  let nextPopupWindow = 9;
  const popupWindows = new Map();
  const windowOf = targetId => {
    if (forceSharedWindow && targetId === fixture.popups.at(-1)) return 7;
    if (fixture.popups.includes(targetId)) {
      if (!popupWindows.has(targetId)) popupWindows.set(targetId, nextPopupWindow++);
      return popupWindows.get(targetId);
    }
    // Non-popup targets (created via Target.createTarget) always live in Chrome's normal tabbed window (7).
    return 7;
  };
  const ensureBounds = windowId => {
    if (!bounds.has(windowId)) bounds.set(windowId, { width: 1280, height: windowId === 7 ? 888 : 921, windowState: 'normal' });
    return bounds.get(windowId);
  };
  connection.send = async (method, params, session) => {
    if (method === 'Runtime.evaluate' && params.expression.includes("'popup") && blockPopup) {
      return { result: { value: false } };
    }
    if (method === 'Browser.getWindowForTarget') {
      const windowId = windowOf(params.targetId);
      return { windowId, bounds: { ...ensureBounds(windowId) } };
    }
    if (method === 'Browser.setWindowBounds') {
      Object.assign(ensureBounds(params.windowId), params.bounds);
      return {};
    }
    return send(method, params, session);
  };
  await host.request({ op: 'start' });

  // Subcase A: no normal window exists yet; replacement opens a new isolated popup window (10) -> minimized,
  // while both the adopted tab's window (9) and Chrome's normal tabbed window (7) remain untouched.
  const firstKeepalive = host.keepaliveTarget;
  bounds.set(9, { width: 1280, height: 888, windowState: 'normal' });
  bounds.set(7, { width: 1280, height: 888, windowState: 'normal' });
  pages.set(firstKeepalive, { url: 'https://example.com/adopted', document_id: 'doc-adopted' });
  const keepaliveUpdates = [];
  host.tabGroups = { active: async () => null, sync: async () => true, close() {}, keepalive: async target => { keepaliveUpdates.push(target); }, viewport: () => null };
  await host.request({ op: 'state' });
  const replacementPopup = host.keepaliveTarget;
  assert.ok(fixture.popups.includes(replacementPopup), 'replacement keepalive opens in a popup window');
  assert.deepEqual(keepaliveUpdates, [null, replacementPopup], 'popup folding pauses while the replacement popup opens');
  const replacementWindow = windowOf(replacementPopup);
  assert.notEqual(replacementWindow, 7);
  assert.equal(bounds.get(replacementWindow)?.windowState, 'minimized', 'isolated replacement popup window is minimized');
  assert.equal(bounds.get(replacementWindow)?.width, 64);
  assert.equal(bounds.get(9)?.windowState, 'normal', 'adopted user tab window is not minimized');
  assert.equal(bounds.get(7)?.windowState, 'normal', 'normal tabbed window is never minimized');
  assert.equal(bounds.get(7)?.width, 1280);

  // Subcase A2: popup open is blocked when no normal window exists -> falls back to Target.createTarget
  // in the normal tabbed window (7) WITHOUT shrinking or minimizing it.
  blockPopup = true;
  const secondKeepalive = host.keepaliveTarget;
  bounds.set(7, { width: 1280, height: 888, windowState: 'normal' });
  pages.set(secondKeepalive, { url: 'https://example.com/adopted-fallback', document_id: 'doc-adopted-fallback' });
  await host.request({ op: 'state' });
  assert.notEqual(host.keepaliveTarget, secondKeepalive);
  assert.equal(fixture.popups.includes(host.keepaliveTarget), false, 'falls back to background Target.createTarget');
  assert.equal(bounds.get(7)?.windowState, 'normal', 'fallback normal tabbed window is never minimized');
  assert.equal(bounds.get(7)?.width, 1280);

  // Subcase A3: tabGroups cannot confirm popup folding is paused -> falls back without minimizing the normal window.
  blockPopup = false;
  const thirdKeepalive = host.keepaliveTarget;
  bounds.set(7, { width: 1280, height: 888, windowState: 'normal' });
  host.tabGroups = { active: async () => null, sync: async () => true, close() {}, keepalive: async target => { if (target === null) throw new Error('extension unavailable'); }, viewport: () => null };
  pages.set(thirdKeepalive, { url: 'https://example.com/adopted-unpaused', document_id: 'doc-adopted-unpaused' });
  await host.request({ op: 'state' });
  assert.notEqual(host.keepaliveTarget, thirdKeepalive);
  assert.equal(fixture.popups.includes(host.keepaliveTarget), false, 'does not open a foldable popup when tabGroups cannot pause folding');
  assert.equal(bounds.get(7)?.windowState, 'normal', 'normal tabbed window stays normal when folding pause fails');
  assert.equal(bounds.get(7)?.width, 1280);

  // Subcase B: replacement popup shares the tabbed user window (7) -> must NOT minimize the person's window.
  host.tabGroups = null;
  forceSharedWindow = true;
  const fourthKeepalive = host.keepaliveTarget;
  bounds.set(7, { width: 1280, height: 888, windowState: 'normal' });
  pages.set(fourthKeepalive, { url: 'https://example.com/adopted-shared', document_id: 'doc-adopted-shared' });
  await host.request({ op: 'state' });
  assert.equal(bounds.get(7)?.windowState, 'normal', 'shared user window is never minimized');
  assert.equal(bounds.get(7)?.width, 1280);
}));

test('row 667: settleKeepaliveWindow checks live targets outside state.tabs and fails closed on CDP errors', () => using(async ({ host, connection, pages }) => {
  const send = connection.send;
  const bounds = new Map();
  let failOtherTarget = false;
  let sharedWindowId = 10;
  const adopted = new Set();
  const ensureBounds = windowId => {
    if (!bounds.has(windowId)) bounds.set(windowId, { width: 1280, height: 921, windowState: 'normal' });
    return bounds.get(windowId);
  };
  connection.send = async (method, params, session) => {
    if (method === 'Browser.getWindowForTarget') {
      if (params.targetId === 'target-bg-app') {
        if (failOtherTarget) throw new Error('transient CDP error');
        return { windowId: sharedWindowId, bounds: { ...ensureBounds(sharedWindowId) } };
      }
      const windowId = adopted.has(params.targetId) ? 9
        : (fixture.popups.includes(params.targetId) || params.targetId === host.keepaliveTarget) ? 10 : 7;
      return { windowId, bounds: { ...ensureBounds(windowId) } };
    }
    if (method === 'Browser.setWindowBounds') {
      Object.assign(ensureBounds(params.windowId), params.bounds);
      return {};
    }
    return send(method, params, session);
  };
  await host.request({ op: 'start' });

  // Simulate a background App tab / concurrent target visible to Target.getTargets() but omitted from browser.reconcile().
  const rawReconcile = host.browser.reconcile;
  host.browser.reconcile = async (...args) => {
    const state = await rawReconcile(...args);
    return { ...state, tabs: state.tabs.filter(tab => tab.target_id !== 'target-bg-app') };
  };
  pages.set('target-bg-app', { url: 'https://app.example.test' });

  // Case 1: background App tab shares window 10 with the replacement keepalive -> must NOT minimize window 10.
  const firstKeepalive = host.keepaliveTarget;
  adopted.add(firstKeepalive);
  bounds.set(10, { width: 1280, height: 888, windowState: 'normal' });
  pages.set(firstKeepalive, { url: 'https://example.com/adopted-app', document_id: 'doc-adopted-app' });
  await host.request({ op: 'state' });
  assert.equal(bounds.get(10)?.windowState, 'normal', 'window shared with a background App tab outside state.tabs is never minimized');
  assert.equal(bounds.get(10)?.width, 1280);

  // Case 2: Browser.getWindowForTarget throws transiently for another live target -> fails closed (no minimize).
  failOtherTarget = true;
  sharedWindowId = 7;
  const secondKeepalive = host.keepaliveTarget;
  adopted.add(secondKeepalive);
  bounds.set(10, { width: 1280, height: 921, windowState: 'normal' });
  pages.set(secondKeepalive, { url: 'https://example.com/adopted-err', document_id: 'doc-adopted-err' });
  await host.request({ op: 'state' });
  assert.equal(bounds.get(10)?.windowState, 'normal', 'transient Browser.getWindowForTarget error on another target fails closed');
  assert.equal(bounds.get(10)?.width, 1280);

  // Case 3 (control): once target-bg-app is in window 7 and CDP succeeds, the isolated popup window 10 settles cleanly.
  failOtherTarget = false;
  const thirdKeepalive = host.keepaliveTarget;
  adopted.add(thirdKeepalive);
  bounds.set(10, { width: 1280, height: 921, windowState: 'normal' });
  pages.set(thirdKeepalive, { url: 'https://example.com/adopted-isolated', document_id: 'doc-adopted-isolated' });
  await host.request({ op: 'state' });
  assert.equal(bounds.get(10)?.windowState, 'minimized', 'verified isolated popup window settles once every other live target is in another window');
  assert.equal(bounds.get(10)?.width, 64);
}));

test('row 667: concurrent reconcile calls deduplicate replaceKeepalive so only one replacement popup is created', () => using(async ({ host, pages }) => {
  await host.request({ op: 'start' });
  const conn = await host.browser.ensureConnection();
  const rawSend = conn.send.bind(conn);
  let replaceCalls = 0;
  let releaseReplace;
  const replaceGate = new Promise(resolve => { releaseReplace = resolve; });
  const origReplace = host.replaceKeepalive.bind(host);
  host.replaceKeepalive = async c => {
    replaceCalls++;
    await replaceGate;
    return origReplace(c);
  };
  let createTargetCount = 0;
  conn.send = async (method, params, session) => {
    if (method === 'Target.createTarget') createTargetCount++;
    return rawSend(method, params, session);
  };

  const originalKeepalive = host.keepaliveTarget;
  pages.set(originalKeepalive, { url: 'https://example.com/concurrent-nav', document_id: 'doc-concurrent' });

  const first = host.reconcile();
  const second = host.reconcile();
  // Let both reconciles reach the navigated-keepalive check.
  await new Promise(resolve => setTimeout(resolve, 40));
  releaseReplace();
  const [state1, state2] = await Promise.all([first, second]);

  assert.equal(replaceCalls, 1, 'concurrent reconcile() calls must share one replaceKeepalive() invocation');
  assert.equal(createTargetCount, 1, 'only one replacement opener target is created');
  assert.notEqual(host.keepaliveTarget, originalKeepalive);
  assert.equal([...host.tabs.values()].some(t => t.target_id === originalKeepalive), true);
  assert.equal(state1.tabs.some(t => t.url === 'https://example.com/concurrent-nav'), true);
  assert.equal(state2.tabs.some(t => t.url === 'https://example.com/concurrent-nav'), true);
}));

test('row 667: settleKeepaliveWindow retries past a transiently closing target then minimizes isolated popup', () => using(async ({ host }) => {
  await host.request({ op: 'start' });
  const bounds = new Map();
  let getTargetsCalls = 0;
  const conn = {
    async send(method, params) {
      if (method === 'Target.getTargets') {
        getTargetsCalls++;
        return {
          targetInfos: getTargetsCalls === 1
            ? [
                { targetId: 'ka-popup', type: 'page', url: 'about:blank' },
                { targetId: 'closing-opener', type: 'page', url: 'about:blank' },
              ]
            : [{ targetId: 'ka-popup', type: 'page', url: 'about:blank' }],
        };
      }
      if (method === 'Browser.getWindowForTarget') {
        if (params.targetId === 'ka-popup') return { windowId: 20 };
        throw new Error('No window for target');
      }
      if (method === 'Browser.setWindowBounds') {
        bounds.set(params.windowId, { ...(bounds.get(params.windowId) ?? {}), ...params.bounds });
        return {};
      }
      return {};
    },
  };
  await host.settleKeepaliveWindow(conn, 'ka-popup');
  assert.equal(getTargetsCalls, 2, 'retries Target.getTargets once the closing target fails lookup');
  assert.equal(bounds.get(20)?.windowState, 'minimized', 'settles isolated popup once closing target disappears');
  assert.equal(bounds.get(20)?.width, 64);
}));

test('row 667: concurrent reconcile woken mid-replacement re-observes instead of adopting transient opener target', () => using(async ({ host, pages }) => {
  await host.request({ op: 'start' });
  host.windowLayout = { width: 1024, height: 768 };
  const conn = await host.browser.ensureConnection();
  const rawSend = conn.send.bind(conn);
  let releaseOpenerPhase;
  const openerPhaseGate = new Promise(resolve => { releaseOpenerPhase = resolve; });
  let openerCreated;
  const openerCreatedPromise = new Promise(resolve => { openerCreated = resolve; });
  let transientOpenerId = null;

  conn.send = async (method, params, session) => {
    const res = await rawSend(method, params, session);
    if (method === 'Target.createTarget') {
      transientOpenerId = res.targetId;
      openerCreated(transientOpenerId);
      await openerPhaseGate;
    }
    return res;
  };

  const originalKeepalive = host.keepaliveTarget;
  pages.set(originalKeepalive, { url: 'https://example.com/mid-replace-nav', document_id: 'doc-mid-replace' });

  const first = host.reconcile();
  const openerId = await openerCreatedPromise;
  // Simulate a concurrent reconcile woken by Target.createTarget while opener is alive (and even if originalKeepalive closes).
  const second = host.reconcile();
  // Let second reconcile snapshot pages (including transientOpenerId) and hit the replacement gate.
  await new Promise(resolve => setTimeout(resolve, 40));
  releaseOpenerPhase();

  const [state1, state2] = await Promise.all([first, second]);
  assert.ok(transientOpenerId, 'replacement created a transient opener target');
  assert.equal([...host.tabs.values()].some(t => t.target_id === openerId), false, 'transient opener must never be adopted as a user tab');
  assert.equal(state1.tabs.some(t => t.target_id === openerId), false);
  assert.equal(state2.tabs.some(t => t.target_id === openerId), false);
  assert.equal(state2.tabs.some(t => t.url === 'https://example.com/mid-replace-nav'), true);

  // Also test when the navigated keepalive closes mid-replacement so a concurrent reconcile sees no navigated keepalive.
  let releaseSecond;
  const secondGate = new Promise(resolve => { releaseSecond = resolve; });
  let secondOpenerCreated;
  const secondOpenerPromise = new Promise(resolve => { secondOpenerCreated = resolve; });
  let secondOpenerId = null;
  conn.send = async (method, params, session) => {
    const res = await rawSend(method, params, session);
    if (method === 'Target.createTarget') {
      secondOpenerId = res.targetId;
      secondOpenerCreated(secondOpenerId);
      await secondGate;
    }
    return res;
  };
  const nextKeepalive = host.keepaliveTarget;
  pages.set(nextKeepalive, { url: 'https://example.com/closes-mid-replace', document_id: 'doc-closes-mid' });
  const r1 = host.reconcile();
  const opener2 = await secondOpenerPromise;
  pages.delete(nextKeepalive);
  const r2 = host.reconcile();
  await new Promise(resolve => setTimeout(resolve, 40));
  releaseSecond();
  const [, s2] = await Promise.all([r1, r2]);
  assert.equal([...host.tabs.values()].some(t => t.target_id === opener2), false, 'concurrent reconcile must wait even if navigated keepalive closed mid-replacement');
  assert.equal(s2.tabs.some(t => t.target_id === opener2), false);
}));

test('row 667: openKeepalivePopup prefers target.openerId === opener over an unrelated blank target', () => using(async ({ host }) => {
  await host.request({ op: 'start' });
  const conn = {
    async send(method) {
      if (method === 'Target.attachToTarget') return { sessionId: 'sess-1' };
      if (method === 'Runtime.evaluate') return { result: { value: true } };
      if (method === 'Target.getTargets') {
        return {
          targetInfos: [
            { targetId: 'opener-1', type: 'page', url: 'about:blank' },
            { targetId: 'concurrent-user-blank', type: 'page', url: 'about:blank' },
            { targetId: 'real-keepalive-popup', type: 'page', url: 'about:blank', openerId: 'opener-1' },
          ],
        };
      }
      return {};
    },
  };
  const popup = await host.openKeepalivePopup(conn, 'opener-1', new Set(['opener-1']), '_blank');
  assert.equal(popup, 'real-keepalive-popup', 'must pick the popup opened by opener ahead of an unrelated blank page without openerId');
}));

async function setupQuarantinedHistoryTab(ctx, root, tabId = "host-tab-quarantine-hist") {
  const { host, chromium, handlers, connection, pages } = ctx;
  await writeFile(path.join(root, "tabs.json"), JSON.stringify({
    generation: 4,
    active_tab_id: tabId,
    last_crash_at_ms: Date.now() - 5000,
    rapid_crashes: 1,
    tabs: [{
      tab_id: tabId,
      url: "https://example.test/crashed",
      history_back: ["https://example.test/prev"],
      history_forward: ["https://example.test/next"],
    }],
  }));
  await host.request({ op: "start" });
  chromium.child.signalCode = "SIGSEGV";
  for (const handler of [...handlers]) handler({ method: "Chariox.browserDisconnected", params: { code: "browser_cdp_disconnected" } });
  await new Promise(resolve => setTimeout(resolve, 350));
  await host.request({ op: "state" });
  assert.equal(host.quarantinedRestoreUrls.get(tabId), "https://example.test/crashed");

  // Track realistic Chromium navigation history entries per target after the crash restart.
  const targetId = host.tabs.get(tabId).target_id;
  let nextEntryId = 2;
  const navEntries = [{ id: 1, url: "about:blank" }];
  let navIndex = 0;
  const resetCalls = [];
  const origSend = connection.send.bind(connection);
  connection.send = async (method, params, session) => {
    if (method === "Page.getNavigationHistory") {
      return { currentIndex: navIndex, entries: navEntries.map(e => ({ ...e })) };
    }
    if (method === "Page.resetNavigationHistory") {
      resetCalls.push(session);
      const cur = navEntries[navIndex];
      navEntries.length = 0;
      navEntries.push(cur);
      navIndex = 0;
      return {};
    }
    if (method === "Page.navigate") {
      const res = await origSend(method, params, session);
      navEntries.splice(navIndex + 1);
      navEntries.push({ id: nextEntryId++, url: params.url });
      navIndex = navEntries.length - 1;
      pages.get(targetId).url = params.url;
      pages.get(targetId).document_id = `doc-nav-${nextEntryId}`;
      return res;
    }
    if (method === "Page.navigateToHistoryEntry") {
      const idx = navEntries.findIndex(e => e.id === params.entryId);
      assert.ok(idx >= 0, `unexpected entryId ${params.entryId}`);
      navIndex = idx;
      pages.get(targetId).url = navEntries[navIndex].url;
      pages.get(targetId).document_id = `doc-hist-${params.entryId}`;
      return {};
    }
    return origSend(method, params, session);
  };
  const origBrowserNavigate = host.browser.navigate.bind(host.browser);
  host.browser.navigate = async (opts, extra) => {
    const res = await origBrowserNavigate(opts, extra);
    if (opts?.target_id === targetId && !res?.download_started) {
      navEntries.splice(navIndex + 1);
      navEntries.push({ id: nextEntryId++, url: opts.url });
      navIndex = navEntries.length - 1;
    }
    return res;
  };
  return { tabId, targetId, navEntries, resetCalls };
}

test("row 663: crash-quarantined tab resumed via Ctrl+R trims synthetic about:blank and steps Back into restored history", { timeout: 10000 }, () => using(async (ctx, root) => {
  const { host } = ctx;
  const { tabId, resetCalls } = await setupQuarantinedHistoryTab(ctx, root, "host-tab-q-ctrlr");
  const before = await host.request({ op: "state" });
  const tab = before.tabs.find(t => t.tab_id === tabId);
  assert.equal(tab.url, "about:blank");

  const resumed = await host.request({
    op: "input",
    tab_id: tabId,
    generation: before.generation,
    document_id: tab.document_id,
    input: { kind: "key", key: "r", modifiers: 2 },
  });
  assert.equal(resumed.tabs.find(t => t.tab_id === tabId)?.url, "https://example.test/crashed");
  assert.equal(host.quarantinedRestoreUrls.has(tabId), false);

  await host.header.history(tabId);
  assert.ok(resetCalls.length >= 1, "resuming a quarantined tab must trim the synthetic about:blank entry");

  await host.request({
    op: "input",
    observed_by: "terminal:q-ctrlr",
    tab_id: tabId,
    generation: resumed.generation,
    input: { kind: "key", key: "BrowserBack" },
  });
  const afterBack = await host.request({ op: "state" });
  assert.equal(afterBack.tabs.find(t => t.tab_id === tabId)?.url, "https://example.test/prev", "Back after Ctrl+R resume must land on restored history_back, not about:blank");

  await host.request({
    op: "input",
    observed_by: "terminal:q-ctrlr",
    tab_id: tabId,
    generation: afterBack.generation,
    input: { kind: "key", key: "BrowserForward" },
  });
  const afterFwd1 = await host.request({ op: "state" });
  assert.equal(afterFwd1.tabs.find(t => t.tab_id === tabId)?.url, "https://example.test/crashed");

  await host.request({
    op: "input",
    observed_by: "terminal:q-ctrlr",
    tab_id: tabId,
    generation: afterFwd1.generation,
    input: { kind: "key", key: "BrowserForward" },
  });
  const afterFwd2 = await host.request({ op: "state" });
  assert.equal(afterFwd2.tabs.find(t => t.tab_id === tabId)?.url, "https://example.test/next");
}));

test("row 663: crash-quarantined tab resumed via toolbar Reload (navigate about:blank) trims about:blank and preserves forward history", { timeout: 10000 }, () => using(async (ctx, root) => {
  const { host } = ctx;
  const { tabId, resetCalls } = await setupQuarantinedHistoryTab(ctx, root, "host-tab-q-reload");
  const before = await host.request({ op: "state" });

  const resumed = await host.request({
    op: "navigate",
    tab_id: tabId,
    generation: before.generation,
    url: "about:blank",
  });
  assert.equal(resumed.tabs.find(t => t.tab_id === tabId)?.url, "https://example.test/crashed");
  assert.equal(host.quarantinedRestoreUrls.has(tabId), false);

  await host.header.history(tabId);
  assert.ok(resetCalls.length >= 1, "toolbar Reload on a quarantined tab must trim the synthetic about:blank entry");

  await host.request({
    op: "input",
    observed_by: "terminal:q-reload",
    tab_id: tabId,
    generation: resumed.generation,
    input: { kind: "key", key: "BrowserBack" },
  });
  const afterBack = await host.request({ op: "state" });
  assert.equal(afterBack.tabs.find(t => t.tab_id === tabId)?.url, "https://example.test/prev", "Back after toolbar Reload must skip about:blank");

  await host.request({
    op: "input",
    observed_by: "terminal:q-reload",
    tab_id: tabId,
    generation: afterBack.generation,
    input: { kind: "key", key: "BrowserForward" },
  });
  const afterFwd1 = await host.request({ op: "state" });
  assert.equal(afterFwd1.tabs.find(t => t.tab_id === tabId)?.url, "https://example.test/crashed");

  await host.request({
    op: "input",
    observed_by: "terminal:q-reload",
    tab_id: tabId,
    generation: afterFwd1.generation,
    input: { kind: "key", key: "BrowserForward" },
  });
  const afterFwd2 = await host.request({ op: "state" });
  assert.equal(afterFwd2.tabs.find(t => t.tab_id === tabId)?.url, "https://example.test/next", "toolbar Reload on a quarantined tab must preserve restored forward history");
}));

for (const way of ["the reload button", "Ctrl+R"]) test(`${way} brings back a held-back tab whose server answers late`, { timeout: 10000 }, () => using(async (ctx, root) => {
  const { host, connection } = ctx, tabId = "host-tab-held-slow";
  await setupQuarantinedHistoryTab(ctx, root, tabId);
  const before = await host.request({ op: "state" }), send = connection.send;
  connection.send = async (method, params, session) => {
    if (["Page.navigate", "Page.getFrameTree", "Runtime.evaluate"].includes(method)) throw new BrowserControllerError("browser_cdp_timeout", `browser CDP method ${method} timed out after 5000ms`);
    return send(method, params, session);
  };
  const target = { tab_id: tabId, generation: before.generation };
  const reply = await host.request(way === "Ctrl+R"
    ? { ...target, op: "input", document_id: before.tabs.find(tab => tab.tab_id === tabId).document_id, input: { kind: "key", key: "r", modifiers: 2 } }
    : { ...target, op: "navigate", url: "about:blank" });
  assert.equal(reply.still_loading, true);
  assert.equal(reply.tabs.find(tab => tab.tab_id === tabId).url, "https://example.test/crashed", "the tab keeps the address it loads");
  assert.equal(host.quarantinedRestoreUrls.has(tabId), false);
  assert.equal(host.generation, before.generation);
}, { realCdp: true }));

test("row 663: pressing Back while a tab is still crash-quarantined preserves the held-back URL in forward history and tabs.json", { timeout: 10000 }, () => using(async (ctx, root) => {
  const { host } = ctx;
  const { tabId } = await setupQuarantinedHistoryTab(ctx, root, "host-tab-q-back-first");
  const before = await host.request({ op: "state" });
  assert.equal(before.tabs.find(t => t.tab_id === tabId)?.url, "about:blank");

  // User presses Back without reloading first.
  await host.request({
    op: "input",
    observed_by: "terminal:q-back",
    tab_id: tabId,
    generation: before.generation,
    input: { kind: "key", key: "BrowserBack" },
  });
  const afterBack = await host.request({ op: "state" });
  assert.equal(afterBack.tabs.find(t => t.tab_id === tabId)?.url, "https://example.test/prev");
  assert.equal(host.quarantinedRestoreUrls.has(tabId), false, "leaving about:blank clears quarantine");

  await host.header.history(tabId);
  await host.save();
  const saved = JSON.parse(await readFile(path.join(root, "tabs.json"), "utf8"));
  const savedTab = saved.tabs.find(t => t.tab_id === tabId);
  assert.equal(savedTab.url, "https://example.test/prev");
  assert.deepEqual(savedTab.history_forward, ["https://example.test/crashed", "https://example.test/next"], "held-back quarantined URL must move onto forward history instead of being lost");

  await host.request({
    op: "input",
    observed_by: "terminal:q-back",
    tab_id: tabId,
    generation: afterBack.generation,
    input: { kind: "key", key: "BrowserForward" },
  });
  const afterForward = await host.request({ op: "state" });
  assert.equal(afterForward.tabs.find(t => t.tab_id === tabId)?.url, "https://example.test/crashed", "Forward must return to the held-back quarantined URL");
}));

test("row 663: direct address-bar navigate on a crash-quarantined tab trims about:blank and clears forward history", { timeout: 10000 }, () => using(async (ctx, root) => {
  const { host } = ctx;
  const { tabId, resetCalls } = await setupQuarantinedHistoryTab(ctx, root, "host-tab-q-direct");
  const before = await host.request({ op: "state" });

  const navigated = await host.request({
    op: "navigate",
    tab_id: tabId,
    generation: before.generation,
    url: "https://example.test/fresh",
  });
  assert.equal(navigated.tabs.find(t => t.tab_id === tabId)?.url, "https://example.test/fresh");
  assert.equal(host.quarantinedRestoreUrls.has(tabId), false);

  await host.header.history(tabId);
  assert.ok(resetCalls.length >= 1, "direct navigate from a quarantined tab must trim about:blank");

  const afterNav = await host.request({ op: "state" });
  const tab = afterNav.tabs.find(t => t.tab_id === tabId);
  assert.equal(tab.can_go_back, true);
  assert.equal(tab.can_go_forward, false, "direct address-bar navigate clears restored forward history");

  await host.request({
    op: "input",
    observed_by: "terminal:q-direct",
    tab_id: tabId,
    generation: afterNav.generation,
    input: { kind: "key", key: "BrowserBack" },
  });
  const afterBack = await host.request({ op: "state" });
  assert.equal(afterBack.tabs.find(t => t.tab_id === tabId)?.url, "https://example.test/prev", "Back after direct navigate from quarantine skips about:blank");
}));

test('Row 2285 v6: default SHOWN_IDLE_MS stays at main 120s while phone kiosk uses 5s', () => {
  assert.equal(SHOWN_IDLE_MS, 120_000);
  assert.equal(PHONE_SHOWN_IDLE_MS, 5_000);
});

test("Row 502: mute updates tab muted state through tabGroups and refuses invalid or unavailable mute", () => using(async ({ host }) => {
  const started = await host.request({ op: "start" });
  const opened = await host.request({ op: "open", url: "https://example.com/" });
  const tabId = opened.tab_id;
  const mutedTargets = new Set();
  host.tabGroups = {
    async setMuted(target, muted) {
      if (muted) mutedTargets.add(target);
      else mutedTargets.delete(target);
      return Boolean(muted);
    },
    async mutedTargets() { return [...mutedTargets]; },
    close() {},
  };

  const muted = await host.request({ op: "mute", tab_id: tabId, generation: started.generation, muted: true });
  assert.equal(muted.tabs.find(t => t.tab_id === tabId)?.muted, true);
  assert.equal(mutedTargets.size, 1);

  const unmuted = await host.request({ op: "mute", tab_id: tabId, generation: started.generation, muted: false });
  assert.equal(unmuted.tabs.find(t => t.tab_id === tabId)?.muted, false);
  assert.equal(mutedTargets.size, 0);

  await assert.rejects(
    host.request({ op: "mute", tab_id: tabId, generation: started.generation, muted: "yes" }),
    /boolean muted/,
  );

  host.tabGroups = null;
  await assert.rejects(
    host.request({ op: "mute", tab_id: tabId, generation: started.generation, muted: true }),
    { code: "browser_action_failed" },
  );
}));

test("Row 1264: tab audible state flows from tabGroups into tabState and clears on mute", () => using(async ({ host }) => {
  const started = await host.request({ op: "start" });
  const opened = await host.request({ op: "open", url: "https://example.com/audio" });
  const tabId = opened.tab_id;
  const target = host.tabs.get(tabId).target_id;
  const mutedTargets = new Set();
  const audibleTargets = new Set([target]);
  host.tabGroups = {
    async setMuted(targetId, muted) {
      if (muted) {
        mutedTargets.add(targetId);
        audibleTargets.delete(targetId);
      } else {
        mutedTargets.delete(targetId);
      }
      return Boolean(muted);
    },
    async audioStates() {
      return { muted: [...mutedTargets], audible: [...audibleTargets] };
    },
    async mutedTargets() { return [...mutedTargets]; },
    async audibleTargets() { return [...audibleTargets]; },
    close() {},
  };

  const playing = await host.reconcile();
  const playingTab = playing.tabs.find(t => t.tab_id === tabId);
  assert.equal(playingTab?.audible, true, "playing tab must report audible=true");
  assert.equal(playingTab?.muted, false, "playing tab must report muted=false");

  const muted = await host.request({ op: "mute", tab_id: tabId, generation: started.generation, muted: true });
  const mutedTab = muted.tabs.find(t => t.tab_id === tabId);
  assert.equal(mutedTab?.muted, true, "muted tab must report muted=true");
  assert.equal(mutedTab?.audible, false, "muted tab must clear audible=false immediately");

  // Silence without muting also clears audible=false
  audibleTargets.clear();
  mutedTargets.clear();
  const quiet = await host.reconcile();
  assert.equal(quiet.tabs.find(t => t.tab_id === tabId)?.audible, false, "stopped audio must report audible=false");
}));

// Review o#2096 (P2): native tab muting needs only the owned Tab and its generation, never a read of every page's renderer.
test("Row 502: mute reaches the tab extension while another Tab's renderer does not answer", { timeout: 8000 }, () => using(async ({ host }) => {
  const playing = await host.request({ op: "open", url: "https://example.com/playing" });
  const loading = await host.request({ op: "open", url: "https://example.com/loading" });
  const tab = playing.tabs[0];
  const target = host.tabs.get(tab.tab_id).target_id;
  const calls = [];
  host.tabGroups = {
    async setMuted(targetId, muted) { calls.push([targetId, muted]); return muted; },
    async mutedTargets() { return []; },
    close() {},
  };
  // Reading every page waits on the unrelated (loading) renderer for good.
  host.browser.reconcile = () => new Promise(() => {});
  const limit = promise => Promise.race([promise, new Promise(resolve => setTimeout(() => resolve(null), 3000))]);
  const muted = await limit(host.request({ op: "mute", tab_id: tab.tab_id, generation: loading.generation, muted: true }));
  assert.ok(muted, "mute waited for the renderer of another Tab");
  assert.deepEqual(calls, [[target, true]]);
  assert.equal(muted.tabs.find(t => t.tab_id === tab.tab_id)?.muted, true);
  await assert.rejects(
    limit(host.request({ op: "mute", tab_id: "host-tab-missing", generation: loading.generation, muted: true })).then(r => { if (r === null) throw new Error("timed out"); return r; }),
    { code: "user_domain_stale_reference" },
  );
  await assert.rejects(host.request({ op: "mute", tab_id: tab.tab_id, generation: loading.generation + 1, muted: false }), { code: "user_domain_stale_epoch" });
}));

test("row 665: a watched background tab stays unthrottled while watched by a viewer and releases when unwatched", () => using(async ({ host, sent }) => {
  const tabA = await host.request({ op: "open", url: "https://example.com/a" });
  const tabB = await host.request({ op: "open", url: "https://example.com/b" });
  const targetA = host.tabs.get(tabA.tab_id).target_id;
  const targetB = host.tabs.get(tabB.tab_id).target_id;
  host.tabGroups = { active: async () => targetB, sync: async () => true, close() {}, keepalive: async () => {}, viewport: () => null };
  host.activeTarget = targetB;
  host.browser.inputCapture = new BrowserInputCapture();

  // Simulate a human viewer watching background Tab A via Mirror2.
  host.mirror.streams.set("mirror-a", { tab_id: tabA.tab_id });
  await host.holdBackground(host.tabs.get(tabA.tab_id));
  assert.ok(host.backgroundHolds.has(targetA), "watched background tab holds a background renderer lease");
  assert.ok(sent.some(call => call.method === "Page.startScreencast"), "watched background tab starts renderer capture");

  // Past backgroundIdleMs, a watched tab MUST NOT be released while its viewer stream is still open!
  await new Promise(resolve => setTimeout(resolve, 120));
  await host.keepBackground();
  try {
    assert.ok(host.backgroundHolds.has(targetA), "watched background tab stays held past backgroundIdleMs");
  } finally {
    host.mirror.streams.delete("mirror-a");
  }
  await new Promise(resolve => setTimeout(resolve, 120));
  await host.keepBackground();
  assert.ok(!host.backgroundHolds.has(targetA), "unwatched background tab releases after idle linger");
}, { backgroundIdleMs: 60 }));

test("row 2285: mirror_close on a background tab stops its viewer screencast hold immediately and keeps windowLayout", () => using(async ({ host, sent }) => {
  const previousMirror = process.env.CHARIOX_KERNEL_BROWSER_MIRROR;
  process.env.CHARIOX_KERNEL_BROWSER_MIRROR = "1";
  try {
    const tabA = await host.request({ op: "open", url: "https://example.com/a" });
    const tabB = await host.request({ op: "open", url: "https://example.com/b" });
    const targetA = host.tabs.get(tabA.tab_id).target_id;
    const targetB = host.tabs.get(tabB.tab_id).target_id;
    host.activeTarget = targetB;
    host.browser.inputCapture = new BrowserInputCapture();
    host.windowLayout = { width: 432, height: 752 };
    const layoutCalls = [];
    const origSetLayout = host.browser.setLayout?.bind(host.browser);
    host.browser.setLayout = async (target, layout) => { layoutCalls.push([target, layout]); return origSetLayout?.(target, layout); };

    const sub = await host.request({ op: "mirror_subscribe", tab_id: tabA.tab_id, generation: host.generation, wire: 2, device_scale_factor: 2, layout_width: 432, layout_height: 752 }, { observed_by: "terminal:phone" });
    await host.backgroundHolds.get(targetA)?.pending;
    assert.ok(host.backgroundHolds.has(targetA), "background mirror subscribe acquires a background renderer hold");
    assert.equal(sent.filter(call => call.method === "Page.startScreencast").length, 1, "background mirror subscribe starts screencast");

    await host.request({ op: "mirror_close", subscription_id: sub.subscription_id, generation: host.generation }, { observed_by: "terminal:phone" });
    assert.equal(host.backgroundHolds.has(targetA), false, "mirror_close releases a viewer-only background hold immediately instead of waiting backgroundIdleMs");
    assert.equal(sent.filter(call => call.method === "Page.stopScreencast").length, 1, "mirror_close stops background screencast immediately");
    assert.ok(host.tabUnwatchedAt.has(tabA.tab_id), "mirror_close records the tab as unwatched immediately");
    assert.deepEqual(host.pageSize(tabA.tab_id), { width: 432, height: 752 }, "mirror_close keeps windowLayout instead of reverting to canonical desktop size");
    assert.equal(layoutCalls.some(([target, layout]) => target === targetA && layout === null), false, "releaseLayout does not clear emulation back to desktop when windowLayout is set");
  } finally {
    if (previousMirror === undefined) delete process.env.CHARIOX_KERNEL_BROWSER_MIRROR;
    else process.env.CHARIOX_KERNEL_BROWSER_MIRROR = previousMirror;
  }
}, { backgroundIdleMs: 30_000 }));

test("row 2285: mirror_close on a background tab preserves an active agent linger hold", () => using(async ({ host, sent }) => {
  const previousMirror = process.env.CHARIOX_KERNEL_BROWSER_MIRROR;
  process.env.CHARIOX_KERNEL_BROWSER_MIRROR = "1";
  try {
    const tabA = await host.request({ op: "open", url: "https://example.com/a", focused_agent: true });
    const tabB = await host.request({ op: "open", url: "https://example.com/b" });
    const targetA = host.tabs.get(tabA.tab_id).target_id;
    const targetB = host.tabs.get(tabB.tab_id).target_id;
    host.activeTarget = targetB;
    host.browser.inputCapture = new BrowserInputCapture();

    await host.holdBackground(host.tabs.get(tabA.tab_id));
    const sub = await host.request({ op: "mirror_subscribe", tab_id: tabA.tab_id, generation: host.generation, wire: 2, device_scale_factor: 1 }, { observed_by: "terminal:phone" });
    await host.request({ op: "mirror_close", subscription_id: sub.subscription_id, generation: host.generation }, { observed_by: "terminal:phone" });
    assert.ok(host.backgroundHolds.has(targetA), "agent background hold stays active across viewer mirror_close until backgroundIdleMs elapses");
    assert.equal(sent.filter(call => call.method === "Page.stopScreencast").length, 0, "agent screencast is not stopped early by viewer close");
  } finally {
    if (previousMirror === undefined) delete process.env.CHARIOX_KERNEL_BROWSER_MIRROR;
    else process.env.CHARIOX_KERNEL_BROWSER_MIRROR = previousMirror;
  }
}, { backgroundIdleMs: 30_000 }));

test("row 665: whole-page display_subscribe on a background tab falls back to CDP compositor without stealing foreground", () => using(async ({ host }) => {
  const previousDisplay = process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;
  process.env.CHARIOX_KERNEL_BROWSER_DISPLAY = "1";
  const tabA = await host.request({ op: "open", url: "https://example.com/a" });
  const tabB = await host.request({ op: "open", url: "https://example.com/b" });
  const targetA = host.tabs.get(tabA.tab_id).target_id;
  host.activeTarget = targetA;
  host.tabGroups = { active: async () => targetA, cachedActive: () => targetA, sync: async () => true, close() {}, keepalive: async () => {}, viewport: () => null };
  // Simulate headed Linux desktop binding where subscribeVisiblePage would otherwise refuse non-active tabB.
  host.chromium.desktop = { binding: () => ({ surface_id: "d", generation: 1 }) };
  host.chromium.display = {};
  host.mirror.streams.set("mirror-a", { tab_id: tabA.tab_id });

  try {
    const sub = await host.request({
      op: "display_subscribe",
      tab_id: tabB.tab_id,
      generation: host.generation,
      codecs: ["png", "avc1.420033"],
      bitrate: 2_000_000,
      device_scale_factor: 1,
    }, { observed_by: "terminal:b" });
    assert.ok(sub.subscription_id, "background tab whole-page subscribe must succeed via CDP fallback instead of refusing");
    const stream = host.displays.get(sub.subscription_id);
    assert.ok(stream && !stream.regionSource, "background whole-page display uses CDP DisplayStream");

    // compositorFor on background tabB must NOT start LinuxCapture (which would steal Chrome's foreground from watched tabA).
    const { LinuxCapture } = await import("./kernel-browser-native.mjs");
    const origStart = LinuxCapture.prototype.start;
    let linuxStarted = 0;
    LinuxCapture.prototype.start = async function () { linuxStarted++; return this; };
    try {
      const source = await host.compositorFor(host.tabs.get(tabB.tab_id), stream);
      assert.equal(linuxStarted, 0, "background tab compositor must not steal foreground via LinuxCapture");
      assert.equal(source instanceof LinuxCapture, false, "background tab uses CompositorSource");
    } finally {
      LinuxCapture.prototype.start = origStart;
      await host.removeDisplay(stream);
      await host.closeCompositors();
    }
  } finally {
    host.mirror.streams.delete("mirror-a");
    if (previousDisplay === undefined) delete process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;
    else process.env.CHARIOX_KERNEL_BROWSER_DISPLAY = previousDisplay;
  }
}));

test("row 1219: navigating a tab to about:blank succeeds and closing the last tab retries across a redirect and notifies stateSignal", () => using(async ({ host, pages }) => {
  const opened = await host.request({ op: "open", url: "https://example.com/start" });
  const targetId = host.tabs.get(opened.tab_id).target_id;
  // Simulate Chromium returning an empty targetInfo.url right after Page.navigate("about:blank").
  const conn = await host.browser.ensureConnection();
  const origSend = conn.send.bind(conn);
  conn.send = async (method, params, sessionId) => {
    const res = await origSend(method, params, sessionId);
    if (method === "Target.getTargetInfo" && params?.targetId === targetId && res?.targetInfo?.url === "about:blank") {
      return { targetInfo: { ...res.targetInfo, url: "" } };
    }
    return res;
  };
  const nav = await host.request({ op: "navigate", tab_id: opened.tab_id, generation: opened.generation, url: "about:blank" });
  assert.equal(nav.tabs.find(t => t.tab_id === opened.tab_id)?.url, "about:blank");

  // Simulate a redirect changing the tab's document right before human close reaches manageTab.
  const origManage = host.browser.manageTab.bind(host.browser);
  let attempts = 0;
  host.browser.manageTab = async (req, opts) => {
    attempts++;
    if (attempts === 1 && req.action === "close") {
      const page = pages.get(targetId);
      if (page) page.document_id = `${page.document_id}-redirected`;
      const err = new Error("browser target moved away from the requested document");
      err.code = "stale_document_reference";
      throw err;
    }
    return origManage(req, opts);
  };
  const signalBefore = host.stateSignal.count;
  const closed = await host.request({ op: "close", tab_id: opened.tab_id, generation: nav.generation });
  assert.equal(attempts, 2, "human close retries once when document changes mid-close");
  assert.deepEqual(closed.tabs, [], "closing the last tab leaves an empty tab list");
  assert.ok(host.stateSignal.count > signalBefore, "closing the last tab wakes parked stateSignal readers");
}));

test("row 1264: reconcile suppresses audible when Chrome reports both muted and audible on a muted playing tab", () => using(async ({ host }) => {
  const opened = await host.request({ op: "open", url: "https://example.com/audio" });
  const target = host.tabs.get(opened.tab_id).target_id;
  host.tabGroups = {
    active: async () => target,
    cachedActive: () => target,
    sync: async () => true,
    close() {},
    keepalive: async () => {},
    viewport: () => null,
    audioStates: async () => ({ muted: [target], audible: [target] }),
  };
  const state = await host.reconcile();
  const tab = state.tabs.find(t => t.tab_id === opened.tab_id);
  assert.equal(tab.muted, true);
  assert.equal(tab.audible, false, "muted tab must never project audible=true after reconcile");
}));

test("row 1373: Assistant _bring_to_front opens and navigates in foreground while regular Room agents stay backgrounded", () => using(async ({ host, connection, sent }) => {
  let active = null;
  let personSelections = 0;
  const origSend = connection.send.bind(connection);
  connection.send = async (method, params, session) => {
    const res = await origSend(method, params, session);
    if (method === "Target.createTarget" && params?.background !== true && res?.targetId) active = res.targetId;
    if (method === "Target.activateTarget" && params?.targetId) active = params.targetId;
    return res;
  };
  await host.request({ op: "start" });
  host.tabGroups = {
    active: async () => active,
    cachedActive: () => active,
    personSelection: async () => { personSelections++; },
    sync: async () => true,
    close() {},
    keepalive: async () => {},
    viewport: () => null,
  };

  const google = await host.request({ op: "open", url: "https://google.com" });
  assert.equal(google.active_tab_id, google.tab_id, "person open sets active_tab_id");

  // 1. Regular Room agent open (no _bring_to_front): opens in background, never steals active_tab_id (BTAB-01).
  sent.length = 0;
  const roomDocs = await host.request({ op: "open", url: "https://docs.example", focused_agent: true });
  const roomCreate = sent.find(call => call.method === "Target.createTarget");
  assert.equal(roomCreate?.params?.background, true, "regular agent open passes background: true");
  assert.equal(roomDocs.active_tab_id, google.tab_id, "regular agent open leaves person tab in front");
  assert.ok(host.backgroundHolds.has(host.tabs.get(roomDocs.tab_id).target_id), "regular agent tab holds background lease");

  // 2. Assistant open (_bring_to_front: true): opens in foreground, clears tabGroups guard, updates active_tab_id to Wikipedia.
  sent.length = 0;
  const selBeforeOpen = personSelections;
  const wiki = await host.request({ op: "open", url: "https://wikipedia.org", focused_agent: true, _bring_to_front: true });
  const wikiCreate = sent.find(call => call.method === "Target.createTarget");
  assert.notEqual(wikiCreate?.params?.background, true, "Assistant _bring_to_front open must not pass background: true");
  assert.equal(personSelections, selBeforeOpen + 1, "Assistant _bring_to_front open retires creation-time activation guards");
  assert.equal(wiki.active_tab_id, wiki.tab_id, "Assistant _bring_to_front open brings Wikipedia to front");
  assert.equal(host.backgroundHolds.has(host.tabs.get(wiki.tab_id).target_id), false, "foreground Assistant tab does not take a background hold");

  // 3. Person switches back to Google; Assistant navigating its reused/person tab with _bring_to_front activates it again.
  await host.request({ op: "show_tab", tab_id: google.tab_id, generation: wiki.generation });
  assert.equal(host.tabState().active_tab_id, google.tab_id);

  sent.length = 0;
  const selBeforeNav = personSelections;
  const observedBeforeNav = host.observed;
  let observedDuringNavigate = observedBeforeNav;
  let bgHeldDuringNavigate = null;
  const origNavigate = host.browser.navigate.bind(host.browser);
  host.browser.navigate = async (...args) => {
    observedDuringNavigate = host.observed;
    bgHeldDuringNavigate = host.backgroundHolds.has(host.tabs.get(wiki.tab_id).target_id);
    return origNavigate(...args);
  };
  const navWiki = await host.request({
    op: "navigate",
    tab_id: wiki.tab_id,
    generation: wiki.generation,
    url: "https://en.wikipedia.org/wiki/Mars",
    focused_agent: true,
    _bring_to_front: true,
  });
  host.browser.navigate = origNavigate;
  const wikiTarget = host.tabs.get(wiki.tab_id).target_id;
  assert.equal(personSelections, selBeforeNav + 1, "Assistant _bring_to_front navigate retires creation-time activation guards");
  assert.ok(observedDuringNavigate > observedBeforeNav, "Assistant _bring_to_front navigate advances observation fence before awaiting browser.navigate");
  assert.equal(bgHeldDuringNavigate, false, "Assistant _bring_to_front navigate skips holdBackground before navigating");
  assert.equal(host.backgroundHolds.has(wikiTarget), false, "Assistant _bring_to_front navigate does not leave a background hold on the foreground tab");
  assert.ok(
    sent.some(call => call.method === "Target.activateTarget" && call.params?.targetId === wikiTarget),
    "Assistant _bring_to_front navigate activates the target tab in Chromium",
  );
  assert.equal(navWiki.active_tab_id, wiki.tab_id, "Assistant _bring_to_front navigate moves active_tab_id to navigated tab");

  // 4. Regular Room agent navigate (no _bring_to_front) never activates or steals active_tab_id.
  sent.length = 0;
  const navRoom = await host.request({
    op: "navigate",
    tab_id: roomDocs.tab_id,
    generation: wiki.generation,
    url: "https://docs.example/page2",
    focused_agent: true,
  });
  assert.equal(
    sent.some(call => call.method === "Target.activateTarget"),
    false,
    "regular agent navigate must not activate its background tab",
  );
  assert.equal(navRoom.active_tab_id, wiki.tab_id, "regular agent navigate leaves active_tab_id unchanged");
}));

test('row 1374: passive mirror leave/blur does not hijack pendingActive after foreground open/show_tab, foreground open announces personSelection, and confirmed show_tab saves tabs.json even when reconcile stalls', () => using(async ({ host }) => {
  await host.request({ op: 'start' });
  let personSelections = 0;
  let activeNative = null;
  host.tabGroups = {
    personSelection: async () => { personSelections++; },
    active: async () => activeNative,
    close() {},
  };
  const first = await host.request({ op: 'open', url: 'https://www.google.com/' });
  assert.equal(personSelections, 1, 'viewer foreground open retires prior creation-time activation guards');
  const firstTab = host.tabs.get(first.tab_id);
  activeNative = firstTab.target_id;

  const second = await host.request({ op: 'open', url: 'https://example.com/' });
  assert.equal(personSelections, 2, 'second viewer foreground open calls personSelection again');
  const secondTab = host.tabs.get(second.tab_id);
  activeNative = secondTab.target_id;
  await host.request({ op: 'show_tab', tab_id: second.tab_id, generation: second.generation });
  assert.equal(host.activeTarget, secondTab.target_id);

  // Simulate passive mirror leave/blur/move/selection arriving for the outgoing first tab after tab2 is shown.
  host.mirror.resolveInput = async () => ({ perform: (_send, mark) => { mark?.(); return {}; } });
  for (const kind of ['leave', 'blur', 'move', 'selection']) {
    await host.request({
      op: 'input',
      tab_id: first.tab_id,
      generation: first.generation,
      document_id: firstTab.document_id,
      input: { kind: 'mirror', action: { kind } },
    });
    assert.equal(host.pendingActive, null, `passive mirror ${kind} on outgoing tab must not set pendingActive`);
    await host.reconcile();
    assert.equal(host.activeTarget, secondTab.target_id, `passive mirror ${kind} must not pull activeTarget back to tab1`);
  }
  await host.saving;
  const savedAfterPassive = JSON.parse(await readFile(path.join(host.root, 'tabs.json'), 'utf8'));
  assert.equal(savedAfterPassive.active_tab_id, second.tab_id, 'tabs.json stays on second tab after passive mirror inputs');

  // Even if reconcile stalls past SHOW_TAB_OBSERVE_MS, a confirmed show_tab persists active_tab_id to tabs.json.
  activeNative = firstTab.target_id;
  const origReconcile = host.browser.reconcile.bind(host.browser);
  host.browser.reconcile = () => new Promise(() => {});
  try {
    const shown = await host.request({ op: 'show_tab', tab_id: first.tab_id, generation: first.generation });
    assert.equal(shown.active_tab_id, first.tab_id);
    await host.saving;
    const saved = JSON.parse(await readFile(path.join(host.root, 'tabs.json'), 'utf8'));
    assert.equal(saved.active_tab_id, first.tab_id, 'confirmed show_tab persists tabs.json even if reconcile times out');
  } finally {
    host.browser.reconcile = origReconcile;
  }
}));

test("row 1374: show_tab updates activeTarget and active_tab_id even when tabGroups extension is absent", () => using(async ({ host }) => {
  await host.request({ op: "start" });
  host.tabGroups = null;
  const first = await host.request({ op: "open", url: "https://www.google.com/" });
  const second = await host.request({ op: "open", url: "https://example.com/" });
  const firstTab = host.tabs.get(first.tab_id);
  const secondTab = host.tabs.get(second.tab_id);
  host.activeTarget = firstTab.target_id;

  // 1. Normal completing reconcile() path: show_tab and subsequent state/reconcile preserve second tab.
  const shownNormal = await host.request({ op: "show_tab", tab_id: second.tab_id, generation: second.generation });
  assert.equal(host.activeTarget, secondTab.target_id, "show_tab with normal reconcile must keep activeTarget on second tab without tabGroups");
  assert.equal(shownNormal.active_tab_id, second.tab_id, "show_tab reply with normal reconcile must report second tab_id without tabGroups");

  const afterReconcile = await host.reconcile();
  assert.equal(host.activeTarget, secondTab.target_id, "subsequent reconcile without tabGroups must preserve activeTarget");
  assert.equal(afterReconcile.active_tab_id, second.tab_id, "subsequent reconcile without tabGroups must preserve active_tab_id");

  const afterState = await host.request({ op: "state" });
  assert.equal(afterState.active_tab_id, second.tab_id, "subsequent state read without tabGroups must preserve active_tab_id");

  // 2. Slow/timed-out reconcile() fallback path also reports newly activated tab immediately.
  const origReconcile = host.browser.reconcile.bind(host.browser);
  host.browser.reconcile = () => new Promise(() => {});
  try {
    const shownSlow = await host.request({ op: "show_tab", tab_id: first.tab_id, generation: first.generation });
    assert.equal(host.activeTarget, firstTab.target_id, "show_tab with slow reconcile must update activeTarget without tabGroups");
    assert.equal(shownSlow.active_tab_id, first.tab_id, "show_tab reply with slow reconcile must report first tab_id without tabGroups");
  } finally {
    host.browser.reconcile = origReconcile;
  }

  // 3. Closing the active tab without tabGroups drops the stale activeTarget instead of keeping a closed target.
  await host.request({ op: "close", tab_id: first.tab_id, generation: first.generation });
  assert.equal(host.activeTarget, null, "closing the active tab without tabGroups must not retain its closed target");
}));

test("row 1348: display_subscribe and ensureWatchedWindow convert transient tabGroups / closed-tab errors to retryable stale_reference", () => using(async ({ host }) => {
  const previousDisplay = process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;
  process.env.CHARIOX_KERNEL_BROWSER_DISPLAY = "1";
  try {
    await host.request({ op: "start" });
    const opened = await host.request({ op: "open", url: "https://example.com/" });
    const tab = host.tabs.get(opened.tab_id);
    host.chromium.display = {};
    host.chromium.desktop = { binding: () => ({ surface_id: "desktop-1", generation: 1 }) };

    const subscribeReq = id => ({
      id,
      method: "host.browser",
      params: {
        op: "display_subscribe",
        tab_id: opened.tab_id,
        generation: opened.generation,
        observed_by: "terminal:r1348",
        codecs: ["png", "avc1.420033"],
        bitrate: 4_000_000,
        device_scale_factor: 1,
      },
    });

    for (const message of [
      "MP-11: kernel tab-groups extension unavailable",
      "MP-11: kernel tab-groups extension failed",
      "MP-11: native state observer closed",
      "No tab with id: 99",
    ]) {
      let assignCalls = 0;
      host.tabGroups = {
        assignWatchedWindow: async () => { assignCalls++; throw new Error(message); },
      };
      const reply = await host.handle(subscribeReq(`r1348-${message}`));
      assert.equal(assignCalls, 1, `display_subscribe must reach assignWatchedWindow for "${message}"`);
      assert.equal(reply.ok, false);
      assert.equal(reply.error.code, "user_domain_stale_reference", `transient "${message}" must return retryable stale_reference, not ${reply.error.code}`);
      assert.equal(host.watchedWindows.has(tab.tab_id), false, "failed assignWatchedWindow must not poison watchedWindows");
    }

    // Cancellation, CDP disconnect, and programming bugs must never be converted to stale_reference.
    let cancelCalls = 0;
    host.tabGroups = {
      assignWatchedWindow: async () => { cancelCalls++; throw Object.assign(new Error("cancelled"), { code: "browser_action_cancelled" }); },
    };
    const cancelled = await host.handle(subscribeReq("r1348-cancel"));
    assert.equal(cancelCalls, 1);
    assert.equal(cancelled.ok, false);
    assert.equal(cancelled.error.code, "browser_action_cancelled");

    host.tabGroups = {
      assignWatchedWindow: async () => { throw new TypeError("unexpected bug"); },
    };
    await assert.rejects(host.ensureWatchedWindow(tab, "holder-bug"), TypeError);

    const disconnected = Object.assign(new Error("pipe closed"), { code: "browser_cdp_disconnected" });
    host.tabGroups = {
      assignWatchedWindow: async () => { throw disconnected; },
    };
    await assert.rejects(host.ensureWatchedWindow(tab, "holder-disc"), err => err === disconnected);

    // If the tab closes while assignWatchedWindow is in flight and resolves with a new window, release it and refuse cleanly.
    const released = [];
    host.tabGroups = {
      assignWatchedWindow: async () => {
        host.tabs.delete(tab.tab_id);
        return { main: false, window_id: 77 };
      },
      releaseWatchedWindow: async targetId => { released.push(targetId); },
    };
    await assert.rejects(host.ensureWatchedWindow(tab, "holder-closed"), err => err.code === "user_domain_stale_reference" && err.race === "region_retired");
    assert.equal(host.watchedWindows.has(tab.tab_id), false);
    assert.deepEqual(released, [tab.target_id]);
  } finally {
    if (previousDisplay === undefined) delete process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;
    else process.env.CHARIOX_KERNEL_BROWSER_DISPLAY = previousDisplay;
  }
}));

test("unwatched hidden video tab pauses media and freezes after grace, then wakes cleanly on viewer return", () => using(async ({ host, sent, connection }) => {
  assert.equal(UNWATCHED_MEDIA_PAUSE_MS, 5_000);
  assert.equal(PHONE_UNWATCHED_MEDIA_PAUSE_MS, 250);
  const opened = await host.request({ op: "open", url: "https://video.example/watch" });
  const tabId = opened.tab_id;
  const targetId = host.tabs.get(tabId).target_id;
  host.activeTarget = targetId;

  let mediaPlaying = true;
  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sessionId) => {
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("querySelectorAll('video')")) {
      sent.push({ method, params, sessionId });
      const paused = mediaPlaying ? 1 : 0;
      mediaPlaying = false;
      return { result: { value: paused } };
    }
    return origSend(method, params, sessionId);
  };

  const lifecycleStates = () => sent.filter(c => c.method === "Page.setWebLifecycleState").map(c => c.params.state);
  const pauseCalls = () => sent.filter(c => c.method === "Runtime.evaluate" && String(c.params?.expression || "").includes("querySelectorAll('video')")).length;

  // While watched by a person viewer, media is NEVER paused or frozen.
  host.mirror.streams.set("viewer-1", { tab_id: tabId });
  await host.pauseUnwatchedMedia();
  await new Promise(resolve => setTimeout(resolve, 70));
  await host.pauseUnwatchedMedia();
  assert.equal(mediaPlaying, true, "watched tab keeps playing");
  assert.equal(pauseCalls(), 0);
  assert.deepEqual(lifecycleStates(), []);

  // Viewer disconnects: grace clock starts, media pauses + tab freezes once unwatchedMediaPauseMs elapses.
  host.mirror.streams.delete("viewer-1");
  host.noteTabUnwatched(tabId);
  await host.pauseUnwatchedMedia();
  assert.equal(mediaPlaying, true, "grace window protects quick switches before unwatchedMediaPauseMs");
  await new Promise(resolve => setTimeout(resolve, 70));
  await host.pauseUnwatchedMedia();
  assert.equal(mediaPlaying, false, "unwatched video tab pauses active media after grace");
  assert.equal(pauseCalls(), 1);
  assert.deepEqual(lifecycleStates(), ["frozen"], "unwatched media tab freezes immediately after pausing media");

  // Returning viewer / request wakes the frozen tab cleanly.
  await host.wakeTarget(targetId);
  assert.deepEqual(lifecycleStates(), ["frozen", "active"], "returning viewer wakes frozen tab immediately");
}, { shownIdleMs: 60_000, unwatchedMediaPauseMs: 40 }));

test("off-screen agent task and projected browser_region card are NEVER paused or frozen while unwatched", () => using(async ({ host, sent, connection }) => {
  const agentTab = await host.request({ op: "open", url: "https://www.w3.org/WAI/ARIA/apg/patterns/dialog-modal/examples/dialog/", focused_agent: true });
  const cardTab = await host.request({ op: "open", url: "https://example.com/consent" });
  const agentTarget = host.tabs.get(agentTab.tab_id).target_id;
  const cardTarget = host.tabs.get(cardTab.tab_id).target_id;
  host.activeTarget = agentTarget;
  // Simulate an active request_popup view.browser_region card anchor on cardTab.
  host.cardAnchors.set("card-1", { tab_id: cardTab.tab_id, scope: "terminal:phone" });

  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sessionId) => {
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("querySelectorAll('video')")) {
      sent.push({ method, params, sessionId });
      return { result: { value: 1 } };
    }
    return origSend(method, params, sessionId);
  };

  // Even with ZERO person viewers and elapsed time past unwatchedMediaPauseMs + shownIdleMs,
  // neither the agent-driven tab nor the projected card tab is touched.
  assert.equal(host.watched(), false);
  await new Promise(resolve => setTimeout(resolve, 80));
  await host.freezeIdleShown();
  const pauseCalls = sent.filter(c => c.method === "Runtime.evaluate" && String(c.params?.expression || "").includes("querySelectorAll('video')"));
  const frozenCalls = sent.filter(c => c.method === "Page.setWebLifecycleState" && c.params?.state === "frozen");
  assert.equal(pauseCalls.length, 0, "must never pause media on an agent-driven or card-anchored tab");
  assert.equal(frozenCalls.length, 0, "must never freeze an agent-driven or card-anchored tab");

  // Agent continues working off-screen (navigate + state) with zero interruption.
  const nav = await host.request({ op: "navigate", tab_id: agentTab.tab_id, generation: host.generation, url: "https://www.w3.org/WAI/ARIA/apg/patterns/dialog-modal/examples/dialog/#done", focused_agent: true });
  assert.ok(nav.tabs.some(t => t.tab_id === agentTab.tab_id && t.url.includes("#done")), "agent completes off-screen navigation cleanly");

  // Once cardAnchor is released and grace elapses, cardTab CAN pause & freeze while agentTab STILL stays protected!
  host.cardAnchors.delete("card-1");
  host.noteTabUnwatched(cardTab.tab_id);
  await new Promise(resolve => setTimeout(resolve, 60));
  await host.pauseUnwatchedMedia();
  assert.equal(host.frozenTargets.has(cardTarget), true, "released non-agent tab freezes after grace");
  assert.equal(host.frozenTargets.has(agentTarget), false, "active agent tab stays unfrozen");
}, { shownIdleMs: 50, unwatchedMediaPauseMs: 40, backgroundIdleMs: 30_000 }));

test("Computer desktop viewer protects visible browser video and delayed autoplay is caught on later pass", () => using(async ({ host, sent, connection }) => {
  const opened = await host.request({ op: "open", url: "https://video.example/delayed" });
  const tabId = opened.tab_id;
  const targetId = host.tabs.get(tabId).target_id;
  host.activeTarget = targetId;

  let mediaPlaying = true;
  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sessionId) => {
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("querySelectorAll('video')")) {
      sent.push({ method, params, sessionId });
      const paused = mediaPlaying ? 1 : 0;
      mediaPlaying = false;
      return { result: { value: paused } };
    }
    return origSend(method, params, sessionId);
  };

  // 1. Live Computer desktop stream (source_kind: 'desktop', tab_id is surface_id, not browser tab_id) protects the browser tab.
  host.displays.set("desktop-1", { subscription_id: "desktop-1", source_kind: "desktop", tab_id: "desktop-surface-1", parked: false });
  await host.pauseUnwatchedMedia();
  await new Promise(resolve => setTimeout(resolve, 60));
  await host.freezeIdleShown();
  assert.equal(mediaPlaying, true, "live Computer desktop viewer must protect visible browser video");
  assert.equal(host.frozenTargets.has(targetId), false, "live Computer desktop viewer must not freeze browser tab");

  // 2. Desktop viewer detaches while video has NOT started yet (first check returns 0), then delayed autoplay starts later.
  host.displays.delete("desktop-1");
  mediaPlaying = false;
  host.noteTabUnwatched(tabId);
  await new Promise(resolve => setTimeout(resolve, 60));
  await host.pauseUnwatchedMedia();
  assert.equal(host.frozenTargets.has(targetId), false, "non-playing tab is not media-frozen when first check returns 0");
  assert.equal(host.mediaPausedTargets.has(targetId), false, "tab with 0 paused media stays eligible for later autoplay checks");

  mediaPlaying = true;
  await host.pauseUnwatchedMedia();
  assert.equal(mediaPlaying, false, "delayed autoplay started after initial check is paused on later pass");
  assert.equal(host.frozenTargets.has(targetId), true, "delayed autoplay tab freezes once paused");
}, { shownIdleMs: 60_000, unwatchedMediaPauseMs: 40 }));

test("Row 1484: non-active unwatched background tabs freeze after backgroundFreezeMs even without playing media or while another tab is watched, and wake cleanly on focus", () => using(async ({ host, sent, connection }) => {
  assert.equal(BACKGROUND_FREEZE_MS, 30_000);
  assert.equal(PHONE_BACKGROUND_FREEZE_MS, 5_000);
  const bg = await host.request({ op: "open", url: "https://bg.example/feed" });
  const fg = await host.request({ op: "open", url: "https://fg.example/active" });
  const bgTarget = host.tabs.get(bg.tab_id).target_id;
  const fgTarget = host.tabs.get(fg.tab_id).target_id;
  host.activeTarget = fgTarget;

  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sessionId) => {
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("querySelectorAll('video')")) {
      sent.push({ method, params, sessionId });
      return { result: { value: 0 } };
    }
    return origSend(method, params, sessionId);
  };

  // Viewer is watching fg ONLY; bg is hidden/unwatched and has NO active video (paused=0).
  host.mirror.streams.set("viewer-fg", { tab_id: fg.tab_id });
  await host.freezeIdleShown();
  assert.equal(host.frozenTargets.has(bgTarget), false, "first tick starts background idle grace");
  assert.equal(host.frozenTargets.has(fgTarget), false, "watched foreground tab stays active");

  await new Promise(resolve => setTimeout(resolve, 75));
  await host.freezeIdleShown();
  assert.equal(host.frozenTargets.has(bgTarget), true, "idle background tab freezes even with 0 active media and another tab watched");
  assert.equal(host.frozenTargets.has(fgTarget), false, "watched foreground tab stays active");

  // Already-frozen background tab is not poked again by subsequent pauseUnwatchedMedia ticks.
  const evalsBefore = sent.filter(c => c.method === "Runtime.evaluate" && String(c.params?.expression || "").includes("querySelectorAll('video')")).length;
  await host.pauseUnwatchedMedia();
  const evalsAfter = sent.filter(c => c.method === "Runtime.evaluate" && String(c.params?.expression || "").includes("querySelectorAll('video')")).length;
  assert.equal(evalsAfter, evalsBefore, "already-frozen background tab is not woken by media checks");

  // Focusing/subscribing to the frozen background tab wakes it immediately.
  await host.wakeTarget(bgTarget);
  assert.equal(host.frozenTargets.has(bgTarget), false, "wakeTarget unfreezes background tab cleanly");
  const lifecycle = sent.filter(c => c.method === "Page.setWebLifecycleState").map(c => c.params.state);
  assert.deepEqual(lifecycle, ["frozen", "active"]);
}, { shownIdleMs: 60_000, unwatchedMediaPauseMs: 20, backgroundFreezeMs: 50 }));

test("Row 1484: in-flight mirror_next and audio_next long-polls do not pin host.running or block background tab freeze", () => using(async ({ host, connection }) => {
  const bg = await host.request({ op: "open", url: "https://bg.example/counter" });
  const fg = await host.request({ op: "open", url: "https://fg.example/active" });
  const bgTarget = host.tabs.get(bg.tab_id).target_id;
  const fgTarget = host.tabs.get(fg.tab_id).target_id;
  host.activeTarget = fgTarget;

  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sessionId) => {
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("querySelectorAll('video")) {
      return { result: { value: { paused: 0, pausedAudible: 0, audioPlaying: 0 } } };
    }
    return origSend(method, params, sessionId);
  };

  // Simulate an active foreground mirror_next long-poll and audio_next long-poll going through host.handle().
  let releaseMirrorPoll, releaseAudioPoll;
  host.mirror.streams.set("viewer-fg", { tab_id: fg.tab_id });
  host.mirror.next = () => new Promise(resolve => { releaseMirrorPoll = () => resolve({ wire: 2, sequence: 1 }); });
  host.audio.next = () => new Promise(resolve => { releaseAudioPoll = () => resolve({ frames: [], ended: false }); });

  const mirrorPoll = host.handle({ id: 101, method: "host.browser", params: { op: "mirror_next", subscription_id: "viewer-fg", generation: host.generation, after_sequence: 1, drift_nodes: [], wait_ms: 10_000 } });
  const audioPoll = host.handle({ id: 102, method: "host.browser", params: { op: "audio_next", subscription_id: "audio-fg", wait_ms: 10_000 } });
  await new Promise(resolve => setTimeout(resolve, 10));

  try {
    assert.equal(host.running, 0, "passive viewer stream long-polls must not increment host.running");
    await host.freezeIdleShown();
    await new Promise(resolve => setTimeout(resolve, 75));
    await host.freezeIdleShown();
    assert.equal(host.frozenTargets.has(bgTarget), true, "idle background tab freezes while fg mirror_next and audio_next are in flight");
    assert.equal(host.frozenTargets.has(fgTarget), false, "watched foreground tab stays active");
  } finally {
    releaseMirrorPoll?.();
    releaseAudioPoll?.();
    await Promise.all([mirrorPoll, audioPoll]);
    host.mirror.streams.delete("viewer-fg");
  }
}, { shownIdleMs: 60_000, unwatchedMediaPauseMs: 20, backgroundFreezeMs: 50 }));

test("Row 1484 / Row 1826: hidden warm Mirror2 stream releases background hold and freezes bg tab while resting activeTarget stream stays watched", () => using(async ({ host, connection }) => {
  const bg = await host.request({ op: "open", url: "https://bg.example/tick" });
  const fg = await host.request({ op: "open", url: "https://fg.example/read" });
  const bgTarget = host.tabs.get(bg.tab_id).target_id;
  const fgTarget = host.tabs.get(fg.tab_id).target_id;
  host.activeTarget = fgTarget;

  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sessionId) => {
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("querySelectorAll('video")) {
      return { result: { value: { paused: 0, pausedAudible: 0, audioPlaying: 0 } } };
    }
    return origSend(method, params, sessionId);
  };

  let bgRenderReleased = 0;
  let fgRenderReleased = 0;
  const bgStream = { wire: 2, tab_id: bg.tab_id, hiddenAt: undefined, releaseRender: async () => { bgRenderReleased++; } };
  const fgStream = { wire: 2, tab_id: fg.tab_id, hiddenAt: undefined, releaseRender: async () => { fgRenderReleased++; } };
  host.mirror.streams.set("m-bg", bgStream);
  host.mirror.streams.set("m-fg", fgStream);

  // Before flush arrives, holdWatchedBackground takes a background hold on bg.
  host.holdWatchedBackground(bgTarget);
  assert.equal(host.backgroundHolds.has(bgTarget), true);

  // Viewer hides bg (flush:true -> noteHidden).
  bgStream.hiddenAt = 1;
  host.noteMirrorHidden(bg.tab_id);
  await new Promise(resolve => setTimeout(resolve, 10));
  assert.equal(host.isTabWatched(bg.tab_id), false, "hidden warm stream on background tab is not watched");
  assert.equal(host.backgroundHolds.has(bgTarget), false, "viewer-only background hold releases immediately on hide");
  assert.equal(bgRenderReleased, 1, "hidden background stream releases focus emulation");
  assert.equal(host.tabUnwatchedAt.has(bg.tab_id), true, "tabUnwatchedAt stamped immediately on hide");

  // Row 1826: resting stream on activeTarget (dark screen) stays watched and keeps its render hold.
  fgStream.hiddenAt = 2;
  host.noteMirrorHidden(fg.tab_id);
  assert.equal(host.isTabWatched(fg.tab_id), true, "resting stream on activeTarget stays watched");
  assert.equal(host.watched(), true);
  assert.equal(fgRenderReleased, 0, "resting stream on activeTarget keeps its render hold");

  await new Promise(resolve => setTimeout(resolve, 75));
  await host.freezeIdleShown();
  assert.equal(host.frozenTargets.has(bgTarget), true, "background tab with hidden warm stream freezes past backgroundFreezeMs");
  assert.equal(host.frozenTargets.has(fgTarget), false, "activeTarget with dark-screen resting stream stays unfrozen");
  host.mirror.streams.delete("m-bg");
  host.mirror.streams.delete("m-fg");
}, { shownIdleMs: 50, unwatchedMediaPauseMs: 20, backgroundFreezeMs: 50, backgroundIdleMs: 30_000 }));

test("Row 1484 review F2/F3/F4: hidden frozen flush/resend skips CDP, wake during in-flight freeze re-activates, and background wake restores backgroundHolds", () => using(async ({ host, sent, connection }) => {
  const bg = await host.request({ op: "open", url: "https://bg.example/split" });
  const fg = await host.request({ op: "open", url: "https://fg.example/front" });
  const bgTarget = host.tabs.get(bg.tab_id).target_id;
  const fgTarget = host.tabs.get(fg.tab_id).target_id;
  host.activeTarget = fgTarget;

  let releaseFreezeCdp;
  let freezeCdpStarted;
  const freezeStarted = new Promise(resolve => { freezeCdpStarted = resolve; });
  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sessionId) => {
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("querySelectorAll('video")) {
      return { result: { value: { paused: 0, pausedAudible: 0, audioPlaying: 0 } } };
    }
    if (method === "Page.setWebLifecycleState" && params.state === "frozen" && sessionId === `session-${bgTarget}`) {
      sent.push({ method, params, session: sessionId });
      freezeCdpStarted?.();
      await new Promise(resolve => { releaseFreezeCdp = resolve; });
      return {};
    }
    return origSend(method, params, sessionId);
  };

  // F3: Start freezeIdleBackground on bg; while Page.setWebLifecycleState('frozen') is in flight,
  // a visible poll clears hiddenAt -> host must re-activate immediately and restore backgroundHolds (F4).
  const bgStream = host.mirror.v2.stream({ id: "m-bg", scope: "viewer", tab_id: bg.tab_id, expires: Date.now() + 60_000, policy: null, releaseRender: null });
  bgStream.hiddenAt = 1;
  host.mirror.streams.set("m-bg", bgStream);
  host.tabUnwatchedAt.set(bg.tab_id, Date.now() - 100);

  const freezing = host.freezeIdleBackground();
  await freezeStarted;
  assert.equal(host.freezingTargets.has(bgTarget), true, "target is tracked in freezingTargets while freeze CDP is in flight");

  // F2: flush:true and resend:true on a hidden freezing/frozen stream answer/park without poking CDP.
  let cdpWorldCalls = 0;
  const origWorld = host.mirror.v2.world.bind(host.mirror.v2);
  host.mirror.v2.world = async (...args) => { cdpWorldCalls++; return origWorld(...args); };
  const flushPkt = await host.mirror.v2.build(bgStream, { subscription_id: "m-bg", generation: host.generation, after_sequence: 4, flush: true, wait_ms: 0 }, "viewer", undefined, Date.now());
  assert.deepEqual(flushPkt, { wire: 2, sequence: 4 }, "flush:true on hidden frozen/freezing stream answers without CDP");
  const resendPkt = await host.mirror.v2.build(bgStream, { subscription_id: "m-bg", generation: host.generation, after_sequence: 4, resend: true, wait_ms: 15 }, "viewer", undefined, Date.now() + 15);
  assert.deepEqual(resendPkt, { wire: 2, sequence: 4 }, "resend:true on hidden frozen/freezing stream parks without CDP");
  assert.equal(cdpWorldCalls, 0, "hidden frozen/freezing flush and resend must never invoke CDP world()");

  // F3 + F4: visible poll arrives mid-freeze.
  host.mirror.v2.noteAsked(bgStream);
  assert.equal(bgStream.hiddenAt, undefined);
  assert.equal(host.backgroundHolds.has(bgTarget), true, "F4: visible poll of hidden background pane restores backgroundHolds");

  releaseFreezeCdp();
  await freezing;
  assert.equal(host.frozenTargets.has(bgTarget), false, "F3: tab woken during in-flight freeze must not stay in frozenTargets");
  const states = sent.filter(c => c.method === "Page.setWebLifecycleState" && c.session === `session-${bgTarget}`).map(c => c.params.state);
  assert.deepEqual(states, ["frozen", "active"], "F3: in-flight freeze immediately sends active when tab became watched mid-CDP");

  host.mirror.streams.delete("m-bg");
}, { shownIdleMs: 60_000, unwatchedMediaPauseMs: 20, backgroundFreezeMs: 50, backgroundIdleMs: 30_000 }));

test("Row 1484 review2 F2/F3: freezing awaits releasingBackground by target_id and does not deadlock with queued wakeTarget on stream.chain", () => using(async ({ host, sent, connection }) => {
  const bg = await host.request({ op: "open", url: "https://bg.example/deadlock" });
  const fg = await host.request({ op: "open", url: "https://fg.example/front" });
  const bgTarget = host.tabs.get(bg.tab_id).target_id;
  const fgTarget = host.tabs.get(fg.tab_id).target_id;
  host.activeTarget = fgTarget;

  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sessionId) => {
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("querySelectorAll('video")) {
      return { result: { value: { paused: 0, pausedAudible: 0, audioPlaying: 0 } } };
    }
    return origSend(method, params, sessionId);
  };

  // F3: releasingBackground is keyed by target_id (not tab_id). freezeIdleBackground must await it before freezing.
  let releaseBgLease;
  const bgLeasePromise = new Promise(resolve => { releaseBgLease = resolve; });
  host.backgroundHolds.set(bgTarget, { pending: Promise.resolve(), lease: { release: () => bgLeasePromise } });
  const releaseCall = host.releaseBackground(bgTarget);
  host.tabUnwatchedAt.set(bg.tab_id, Date.now() - 100);

  const bgStream = host.mirror.v2.stream({ id: "m-bg-dl", scope: "viewer", tab_id: bg.tab_id, expires: Date.now() + 60_000, policy: null, releaseRender: null });
  bgStream.hiddenAt = 1;
  host.mirror.streams.set("m-bg-dl", bgStream);

  // Stub Mirror2.world so the queued wake credit completes immediately once wakeTarget unblocks.
  let worldCalls = 0;
  host.mirror.v2.world = async () => { worldCalls++; throw new Error("reached-world-after-wake"); };

  // Start freezeIdleShown under host.freezing just like shownTimer does.
  let enteredFreezing;
  const freezingEntered = new Promise(resolve => { enteredFreezing = resolve; });
  const origReleaseHidden = host.mirror.releaseHiddenRender.bind(host.mirror);
  host.mirror.releaseHiddenRender = async (tabId) => {
    const out = await origReleaseHidden(tabId);
    if (tabId === bg.tab_id) enteredFreezing();
    return out;
  };
  host.freezing = host.freezeIdleShown().finally(() => { host.freezing = null; });
  await freezingEntered;
  // Yield past releaseHiddenRender resolution into releasingBackground wait.
  await new Promise(resolve => setTimeout(resolve, 15));
  assert.equal(host.freezingTargets.has(bgTarget), true, "F3: target stays in freezingTargets while releasingBackground.get(target_id) is pending");
  const frozenBeforeRelease = sent.filter(c => c.method === "Page.setWebLifecycleState" && c.params?.state === "frozen" && c.session === `session-${bgTarget}`);
  assert.equal(frozenBeforeRelease.length, 0, "F3: freezeIdleBackground must wait for releasingBackground.get(target_id) before freezing");

  // F2: Queue a reset credit on stream.chain while freezingTargets holds bgTarget and host.freezing is active.
  // Before the fix, endTabWaits awaits stream.chain while the credit awaits wakeTarget -> host.freezing (cyclic deadlock).
  const resetCredit = host.mirror.next({ subscription_id: "m-bg-dl", generation: host.generation, after_sequence: 0, wait_ms: 0 }, "viewer").catch(err => err);
  await new Promise(resolve => setTimeout(resolve, 15));
  releaseBgLease();
  await releaseCall;

  const outcome = await Promise.race([
    Promise.all([host.freezing, resetCredit]).then(([, res]) => ({ ok: true, res })),
    new Promise(resolve => setTimeout(() => resolve({ ok: false, reason: "deadlock" }), 400)),
  ]);
  assert.equal(outcome.ok, true, "F2: freezing and queued wakeTarget credit on stream.chain must not deadlock");
  assert.equal(host.frozenTargets.has(bgTarget), false, "F2: reset credit wakes bgTarget cleanly after freezing settles");
  assert.equal(worldCalls, 1, `reset credit wakes target and proceeds to world() after freezing settles (got ${outcome.res?.message ?? outcome.res})`);
  host.mirror.streams.delete("m-bg-dl");
}, { shownIdleMs: 60_000, unwatchedMediaPauseMs: 20, backgroundFreezeMs: 50, backgroundIdleMs: 30_000 }));

test("Row 1484 review3: suspended displays are excluded from isTabWatched/watched/isTabActiveOrProtected so display_suspend releases viewer holds and starts unwatched timer", () => using(async ({ host }) => {
  const prevDisplay = process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;
  process.env.CHARIOX_KERNEL_BROWSER_DISPLAY = "1";
  try {
    const bg = await host.request({ op: "open", url: "https://bg.example/suspend" });
    const fg = await host.request({ op: "open", url: "https://fg.example/front" });
    const bgTab = host.tabs.get(bg.tab_id);
    const fgTarget = host.tabs.get(fg.tab_id).target_id;
    host.activeTarget = fgTarget;

    let releasedRender = 0;
    let resumedRender = 0;
    let releasedBg = 0;
    host.backgroundHolds.set(bgTab.target_id, { pending: Promise.resolve(), lease: { release: async () => { releasedBg++; } } });

    const subId = "disp-suspend-test";
    const fakeStream = {
      subscription_id: subId,
      observed_by: "viewer:main",
      tab_id: bg.tab_id,
      source_kind: "region",
      regionTarget: { kind: "visible_page" },
      regionLease: { binding_id: "b1", document_id: bgTab.document_id, sequence: 1 },
      parked: false,
      suspended: false,
      expires: Date.now() + 60_000,
      lastCreditAt: Date.now(),
      codec: "avc1.420033",
      bitrate: 1_000_000,
      device_scale_factor: 1,
      invalidate: () => {},
      releaseRegionRender: async () => { releasedRender++; },
      ensureRegionRender: async () => { resumedRender++; },
      close: async () => {},
    };
    host.displays.set(subId, fakeStream);
    const sameSource = { id: "src-1" };
    host.displayResumeBinding = async () => sameSource;

    assert.equal(host.isTabWatched(bg.tab_id), true);
    assert.equal(host.watched(), true);
    assert.equal(host.isTabActiveOrProtected(bgTab), true);

    await host.request({ op: "display_suspend", subscription_id: subId, generation: host.generation, observed_by: "viewer:main" });
    assert.equal(fakeStream.suspended, true);
    assert.equal(releasedRender, 1, "display_suspend releases region render hold");
    assert.equal(host.isTabWatched(bg.tab_id), false, "suspended display does not keep tab watched");
    assert.equal(host.watched(), false, "suspended display does not keep host watched");
    await host.releasingBackground.get(bgTab.target_id);
    assert.equal(releasedBg, 1, "display_suspend releases viewer-only background hold");
    assert.equal(host.isTabActiveOrProtected(bgTab), false, "suspended display does not protect background tab");
    assert.equal(host.tabUnwatchedAt.has(bg.tab_id), true, "display_suspend stamps tabUnwatchedAt");

    // Desktop display suspended also does not protect background tabs.
    fakeStream.source_kind = "desktop";
    assert.equal(host.isTabActiveOrProtected(bgTab), false, "suspended desktop display does not protect background tab");
    fakeStream.source_kind = "region";

    await host.request({ op: "display_resume", subscription_id: subId, generation: host.generation, observed_by: "viewer:main" });
    assert.equal(fakeStream.suspended, false);
    assert.equal(resumedRender, 1, "display_resume re-acquires region render hold");
    assert.equal(host.isTabWatched(bg.tab_id), true);
    host.displays.delete(fakeStream.subscription_id);
  } finally {
    if (prevDisplay === undefined) delete process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;
    else process.env.CHARIOX_KERNEL_BROWSER_DISPLAY = prevDisplay;
  }
}, { shownIdleMs: 60_000, unwatchedMediaPauseMs: 20, backgroundFreezeMs: 50, backgroundIdleMs: 30_000 }));

test("Row 1566: after Home music (<audio> or audible audio-only tab) plays on past idle freezes while <video> pauses, freezes, and clears audible", () => using(async ({ host, sent, connection }) => {
  const musicTab = await host.request({ op: "open", url: "https://music.example/radio" });
  const videoTab = await host.request({ op: "open", url: "https://video.example/watch" });
  const musicEntry = host.tabs.get(musicTab.tab_id);
  const videoEntry = host.tabs.get(videoTab.tab_id);
  musicEntry.audible = true;
  videoEntry.audible = true;
  host.activeTarget = musicEntry.target_id;

  let videoPaused = false;
  let audioPaused = false;
  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sessionId) => {
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("querySelectorAll('video")) {
      sent.push({ method, params, sessionId });
      // Evaluate the real selector logic against simulated DOM elements so the test fails if <audio> is paused.
      const pausesAudio = params.expression.includes("video, audio");
      if (sessionId === `session-${musicEntry.target_id}`) {
        if (pausesAudio) {
          audioPaused = true;
          return { result: { value: 1 } };
        }
        return { result: { value: { paused: 0, audioPlaying: 1 } } };
      }
      if (sessionId === `session-${videoEntry.target_id}`) {
        const paused = videoPaused ? 0 : 1;
        videoPaused = true;
        return { result: { value: pausesAudio ? paused : { paused, audioPlaying: 0 } } };
      }
    }
    return origSend(method, params, sessionId);
  };

  const signalBefore = host.stateSignal.count;
  // Go to Home: zero viewers watching either tab.
  host.noteTabUnwatched(musicTab.tab_id);
  host.noteTabUnwatched(videoTab.tab_id);
  await new Promise(resolve => setTimeout(resolve, 110));
  await host.freezeIdleShown();

  // Video tab MUST pause, freeze, and clear audible (and notify Home so the speaker sign clears).
  assert.equal(videoPaused, true, "video must pause after Home");
  assert.equal(host.frozenTargets.has(videoEntry.target_id), true, "paused video tab must freeze to stop 30fps rendering");
  assert.equal(videoEntry.audible, false, "paused video tab must clear audible for the Home speaker sign");
  assert.ok(host.stateSignal.count > signalBefore, "clearing audible on paused video must notify stateSignal");

  // Music tab MUST keep playing and stay unfrozen past unwatchedMediaPauseMs, backgroundFreezeMs, AND shownIdleMs!
  assert.equal(audioPaused, false, "music (<audio>) must never be paused after Home");
  assert.equal(host.frozenTargets.has(musicEntry.target_id), false, "music tab must stay unfrozen on Home");
  assert.equal(host.frozen, null, "active music tab must stay unfrozen past shownIdleMs");
  assert.equal(musicEntry.audible, true, "music tab stays audible so Home speaker sign stays active");

  // Once muted (e.g. from Home's speaker sign), music protection ends and the tab freezes cleanly once idle.
  host.tabGroups = { setMuted: async () => true };
  await host.request({ op: "mute", tab_id: musicTab.tab_id, generation: host.generation, muted: true });
  assert.equal(musicEntry.muted, true);
  assert.equal(musicEntry.audible, false);
  host.usedAt = Date.now() - 200;
  await host.freezeIdleShown();
  assert.equal(host.frozenTargets.has(musicEntry.target_id), true, "muted music tab freezes once idle");
}, { shownIdleMs: 60, unwatchedMediaPauseMs: 20, backgroundFreezeMs: 40 }));

test("Row 1566: background music tab behind another active tab stays unfrozen while silent background tab freezes", () => using(async ({ host, connection }) => {
  const musicTab = await host.request({ op: "open", url: "https://music.example/web-audio" });
  const silentTab = await host.request({ op: "open", url: "https://silent.example/article" });
  const fgTab = await host.request({ op: "open", url: "https://fg.example/reading" });
  const musicEntry = host.tabs.get(musicTab.tab_id);
  const silentEntry = host.tabs.get(silentTab.tab_id);
  const fgEntry = host.tabs.get(fgTab.tab_id);
  musicEntry.audible = true; // e.g. Web Audio API (no <audio> element, audible reported by Chrome)
  host.activeTarget = fgEntry.target_id;
  host.mirror.streams.set("viewer-fg", { tab_id: fgTab.tab_id });

  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sessionId) => {
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("querySelectorAll('video")) {
      return { result: { value: { paused: 0, audioPlaying: 0 } } };
    }
    return origSend(method, params, sessionId);
  };

  await host.freezeIdleShown();
  await new Promise(resolve => setTimeout(resolve, 75));
  await host.freezeIdleShown();

  assert.equal(host.frozenTargets.has(musicEntry.target_id), false, "audible Web Audio music tab behind another tab stays unfrozen");
  assert.equal(host.frozenTargets.has(silentEntry.target_id), true, "silent background tab still freezes cleanly");
  assert.equal(host.frozenTargets.has(fgEntry.target_id), false, "watched foreground tab stays active");
}, { shownIdleMs: 60_000, unwatchedMediaPauseMs: 20, backgroundFreezeMs: 40 }));

test("Row 1566: music tab keeps audio playing while pausing a delayed <video> started later", () => using(async ({ host, connection }) => {
  const musicTab = await host.request({ op: "open", url: "https://music.example/playlist" });
  const musicEntry = host.tabs.get(musicTab.tab_id);
  musicEntry.audible = true;
  host.activeTarget = musicEntry.target_id;

  let delayedVideoPlaying = false;
  let delayedVideoPaused = 0;
  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sessionId) => {
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("querySelectorAll('video")) {
      if (sessionId === `session-${musicEntry.target_id}`) {
        if (delayedVideoPlaying) {
          delayedVideoPlaying = false;
          delayedVideoPaused += 1;
          return { result: { value: { paused: 1, pausedAudible: 1, audioPlaying: 1 } } };
        }
        return { result: { value: { paused: 0, pausedAudible: 0, audioPlaying: 1 } } };
      }
    }
    return origSend(method, params, sessionId);
  };

  // First pass detects background music and protects the tab from freezing.
  host.noteTabUnwatched(musicTab.tab_id);
  await new Promise(resolve => setTimeout(resolve, 40));
  await host.pauseUnwatchedMedia();
  assert.equal(host.audioPlayingTargets.has(musicEntry.target_id), true, "music tab recorded as playing background audio");
  assert.equal(host.frozenTargets.has(musicEntry.target_id), false, "music tab stays unfrozen");

  // Later on the same unwatched tab, a delayed <video> (e.g. ad) starts playing alongside the music.
  delayedVideoPlaying = true;
  await host.pauseUnwatchedMedia();
  assert.equal(delayedVideoPaused, 1, "delayed <video> on music tab must still be paused");
  assert.equal(delayedVideoPlaying, false);
  assert.equal(host.frozenTargets.has(musicEntry.target_id), false, "music tab stays unfrozen while audio keeps playing");
  assert.equal(musicEntry.audible, true, "music tab stays audible");
}, { shownIdleMs: 60_000, unwatchedMediaPauseMs: 15, backgroundFreezeMs: 40 }));

test("Row 1484: stale audio subscription is reaped on idle tick so active tab can freeze", () => using(async ({ host, sent }) => {
  const shown = await host.request({ op: "open", url: "https://example.com/audio" });
  const targetId = host.tabs.get(shown.tab_id).target_id;
  host.activeTarget = targetId;
  let now = 10_000;
  host.audio.now = () => now;
  host.audio.idleTimeoutMs = 50;
  host.audio.startCapture = async () => ({ codec: "opus", sample_rate_hz: 48_000, channels: 2, frame_duration_us: 20_000 });
  const stopped = [];
  host.audio.stopCapture = async target => { stopped.push(target); };

  await host.audio.subscribe({ tab_id: shown.tab_id, target_id: targetId, generation: host.generation });
  assert.equal(host.watched(), true);

  await new Promise(resolve => setTimeout(resolve, 75));
  await host.freezeIdleShown();
  assert.equal(host.frozenTargets.has(targetId), false, "fresh audio subscription still counts as watched");

  now += 100;
  await host.freezeIdleShown();
  assert.deepEqual(stopped, [targetId], "stale audio subscription is reaped and capture stopped");
  assert.equal(host.audio.size, 0);
  assert.equal(host.frozenTargets.has(targetId), true, "active tab freezes once stale audio subscription is reaped");
}, { shownIdleMs: 50, unwatchedMediaPauseMs: 50_000, backgroundFreezeMs: 50_000 }));

test("row 1374: ensureWatchedWindow and show_tab keep the active foreground tab in Chrome's main window (slot 0) so reconcile never snaps active_tab_id back to a background tab", () => using(async ({ host }) => {
  await host.request({ op: "start" });
  const tab1Open = await host.request({ op: "open", url: "https://www.google.com/" });
  const tab1 = host.tabs.get(tab1Open.tab_id);
  const tab2Open = await host.request({ op: "open", url: "https://example.com/" });
  const tab2 = host.tabs.get(tab2Open.tab_id);
  host.chromium.display = {};
  host.chromium.desktop = { binding: () => ({ surface_id: "desktop-1", generation: 1 }) };

  // Simulate Chrome's main window (10) and secondary watched windows (10 + slotIndex).
  const tabWindow = new Map([[tab1.target_id, 10], [tab2.target_id, 10]]);
  let mainActiveTarget = tab2.target_id;
  const assignCalls = [];
  const nextMainActive = () => {
    if (tabWindow.get(mainActiveTarget) === 10) return mainActiveTarget;
    for (const [target, win] of tabWindow) if (win === 10) return target;
    return null;
  };
  host.tabGroups = {
    async personSelection() {},
    async active() { return nextMainActive(); },
    async assignWatchedWindow(target, slotIndex) {
      assignCalls.push({ target, slotIndex });
      if (slotIndex === 0) {
        tabWindow.set(target, 10);
        mainActiveTarget = target;
        return { window_id: 10, created: false, main: true };
      }
      const winId = 10 + slotIndex;
      tabWindow.set(target, winId);
      if (mainActiveTarget === target) mainActiveTarget = nextMainActive();
      return { window_id: winId, created: true, main: false };
    },
    async releaseWatchedWindow(target) {
      tabWindow.set(target, 10);
      return { released: true, window_id: 10 };
    },
  };

  // 1. Exact P6.3 repro: background Tab 1 (google.com) still holds slot 0 (parked/warm in recent)
  //    while newly opened foreground Tab 2 (example.com) subscribes its display.
  host.watchedWindows.set(tab1.tab_id, { slotIndex: 0, windowId: 10, holders: new Set(["visible-page-tab1"]) });
  host.displays.set("disp-tab1", { subscription_id: "disp-tab1", tab_id: tab1.tab_id, parked: true, expires: Date.now() + 60_000, close: async () => {} });
  host.activeTarget = tab2.target_id;

  const entry2 = await host.ensureWatchedWindow(tab2, "visible-page-tab2");
  assert.equal(entry2?.slotIndex, 0, "active foreground Tab 2 must stay in main window (slot 0)");
  assert.equal(entry2?.windowId, 10);
  assert.equal(tabWindow.get(tab2.target_id), 10, "foreground Tab 2 must never be ripped out of main window");
  assert.equal(host.watchedWindows.has(tab1.tab_id), false, "parked background Tab 1 releases slot 0 without creating a second window");
  assert.deepEqual(assignCalls, [{ target: tab2.target_id, slotIndex: 0 }]);

  const stateAfterSubscribe = await host.reconcile();
  assert.equal(stateAfterSubscribe.active_tab_id, tab2.tab_id, "reconcile must keep active_tab_id on Tab 2");
  assert.equal(host.activeTarget, tab2.target_id);
  const saved = JSON.parse(await readFile(path.join(host.root, "tabs.json"), "utf8"));
  assert.equal(saved.active_tab_id, tab2.tab_id, "tabs.json must keep active_tab_id on Tab 2");

  // 2. Active multi-view (unparked Tab 1 holds slot 0 when foreground Tab 2 calls ensureWatchedWindow):
  //    demote Tab 1 to slot 1 so foreground Tab 2 keeps main (slot 0).
  assignCalls.length = 0;
  host.watchedWindows.clear();
  tabWindow.set(tab1.target_id, 10);
  tabWindow.set(tab2.target_id, 10);
  mainActiveTarget = tab2.target_id;
  host.watchedWindows.set(tab1.tab_id, { slotIndex: 0, windowId: 10, holders: new Set(["visible-page-tab1"]) });
  host.displays.set("disp-tab1", { subscription_id: "disp-tab1", tab_id: tab1.tab_id, parked: false, expires: Date.now() + 60_000, close: async () => {} });
  host.activeTarget = tab2.target_id;

  const entry2Multi = await host.ensureWatchedWindow(tab2, "visible-page-tab2-multi");
  assert.equal(entry2Multi?.slotIndex, 0, "foreground Tab 2 takes main (slot 0) even when Tab 1 is unparked");
  assert.equal(host.watchedWindows.get(tab1.tab_id)?.slotIndex, 1, "unparked background Tab 1 moves to dedicated slot 1");
  assert.equal(tabWindow.get(tab1.target_id), 11);
  assert.equal(tabWindow.get(tab2.target_id), 10);
  assert.equal((await host.reconcile()).active_tab_id, tab2.tab_id);

  // 3. Background Tab 1 subscribing while foreground Tab 2 is activeTarget and watchedWindows is empty
  //    must take slot 1 rather than stealing main (slot 0) from Tab 2.
  assignCalls.length = 0;
  host.watchedWindows.clear();
  host.displays.clear();
  tabWindow.set(tab1.target_id, 10);
  tabWindow.set(tab2.target_id, 10);
  mainActiveTarget = tab2.target_id;
  host.activeTarget = tab2.target_id;

  const bgEntry1 = await host.ensureWatchedWindow(tab1, "visible-page-bg");
  assert.equal(bgEntry1?.slotIndex, 1, "background tab must not steal main (slot 0) from active foreground tab");
  assert.equal(tabWindow.get(tab2.target_id), 10);
  assert.equal(await host.tabGroups.active(), tab2.target_id);

  // 4. show_tab on a tab currently in a secondary watched window (slot 1) promotes it back into main (slot 0)
  //    so nativeFront/reconcile confirms it as the active tab.
  host.watchedWindows.set(tab2.tab_id, { slotIndex: 0, windowId: 10, holders: new Set(["visible-page-tab2"]) });
  const shown = await host.request({ op: "show_tab", tab_id: tab1.tab_id, generation: tab1Open.generation });
  assert.equal(shown.active_tab_id, tab1.tab_id, "show_tab promotes secondary watched tab back into main");
  assert.equal(host.activeTarget, tab1.target_id);
  assert.equal(tabWindow.get(tab1.target_id), 10);
  assert.equal(host.watchedWindows.get(tab1.tab_id)?.slotIndex, 0);

  // 5. Foreground Tab 2 already tracked in a secondary slot promotes back to main (slot 0) on ensureWatchedWindow.
  host.watchedWindows.set(tab2.tab_id, { slotIndex: 1, windowId: 11, holders: new Set(["visible-page-tab2"]) });
  tabWindow.set(tab2.target_id, 11);
  host.activeTarget = tab2.target_id;
  const promoted = await host.ensureWatchedWindow(tab2, "visible-page-tab2-promoted");
  assert.equal(promoted?.slotIndex, 0, "ensureWatchedWindow promotes a foreground tab out of secondary slot 1 into main");
  assert.equal(promoted?.windowId, 10);
  assert.equal(tabWindow.get(tab2.target_id), 10);
  assert.equal(promoted?.holders.has("visible-page-tab2"), true);
  assert.equal(promoted?.holders.has("visible-page-tab2-promoted"), true);
}));

test("audio_unsubscribe immediately marks the tab unwatched when the last viewer leaves while preserving the wire reply", () => using(async ({ host, sent, connection }) => {
  const opened = await host.request({ op: "open", url: "https://video.example/audio-only" });
  const tabId = opened.tab_id;
  const targetId = host.tabs.get(tabId).target_id;
  host.activeTarget = targetId;

  const stopped = [];
  host.tabGroups = {
    startAudioCapture: async () => ({ codec: "opus", sample_rate_hz: 48_000, channels: 2, frame_duration_us: 20_000 }),
    stopAudioCapture: async target => { stopped.push(target); },
  };

  let mediaPlaying = true;
  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sessionId) => {
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("querySelectorAll('video')")) {
      sent.push({ method, params, sessionId });
      const paused = mediaPlaying ? 1 : 0;
      mediaPlaying = false;
      return { result: { value: paused } };
    }
    return origSend(method, params, sessionId);
  };

  const sub1 = await host.handle({ id: "a-sub-1", method: "host.browser", params: { op: "audio_subscribe", tab_id: tabId, generation: opened.generation } });
  const sub2 = await host.handle({ id: "a-sub-2", method: "host.browser", params: { op: "audio_subscribe", tab_id: tabId, generation: opened.generation } });
  assert.equal(sub1.ok, true);
  assert.equal(sub2.ok, true);
  assert.equal(host.isTabWatched(tabId), true);
  assert.equal(host.tabUnwatchedAt.has(tabId), false);

  // Removing the first of two viewers keeps the tab watched and does not start the unwatched clock.
  const unsub1 = await host.handle({ id: "a-unsub-1", method: "host.browser", params: { op: "audio_unsubscribe", subscription_id: sub1.result.subscription_id } });
  assert.equal(unsub1.ok, true);
  assert.deepEqual(unsub1.result, { unsubscribed: true }, "wire reply shape must remain { unsubscribed }");
  assert.equal(host.tabUnwatchedAt.has(tabId), false, "second audio viewer still protects the tab");

  // Removing the last audio viewer immediately stamps tabUnwatchedAt before any idle poll runs.
  const unsub2 = await host.handle({ id: "a-unsub-2", method: "host.browser", params: { op: "audio_unsubscribe", subscription_id: sub2.result.subscription_id } });
  assert.equal(unsub2.ok, true);
  assert.deepEqual(unsub2.result, { unsubscribed: true });
  assert.deepEqual(stopped, [targetId]);
  assert.equal(host.tabUnwatchedAt.has(tabId), true, "audio_unsubscribe must call noteTabUnwatched immediately");

  // Re-unsubscribing an already-removed subscription returns { unsubscribed: false }.
  const unsubAgain = await host.handle({ id: "a-unsub-3", method: "host.browser", params: { op: "audio_unsubscribe", subscription_id: sub2.result.subscription_id } });
  assert.equal(unsubAgain.ok, true);
  assert.deepEqual(unsubAgain.result, { unsubscribed: false });

  // After unwatchedMediaPauseMs elapses, the very first pauseUnwatchedMedia() pass pauses and freezes the tab without an extra tick delay.
  await new Promise(resolve => setTimeout(resolve, 60));
  await host.pauseUnwatchedMedia();
  assert.equal(mediaPlaying, false, "first pauseUnwatchedMedia pass must pause media once grace elapses from audio_unsubscribe");
  assert.equal(host.frozenTargets.has(targetId), true, "first pauseUnwatchedMedia pass must freeze the tab");

  // If another viewer (mirror) still watches the tab, audio_unsubscribe must NOT mark it unwatched.
  await host.wakeTarget(targetId);
  host.mirror.streams.set("mirror-1", { tab_id: tabId });
  const sub3 = await host.handle({ id: "a-sub-3", method: "host.browser", params: { op: "audio_subscribe", tab_id: tabId, generation: opened.generation } });
  assert.equal(sub3.ok, true);
  const unsub3 = await host.handle({ id: "a-unsub-4", method: "host.browser", params: { op: "audio_unsubscribe", subscription_id: sub3.result.subscription_id } });
  assert.equal(unsub3.ok, true);
  assert.deepEqual(unsub3.result, { unsubscribed: true });
  assert.equal(host.tabUnwatchedAt.has(tabId), false, "live mirror viewer must keep tab protected after audio_unsubscribe");
  host.mirror.streams.delete("mirror-1");
}, { shownIdleMs: 60_000, unwatchedMediaPauseMs: 40 }));

test("host.secret fill and capture wake a frozen background tab directly without waking stale requests", () => using(async ({ host, connection }) => {
  const bgUrl = "https://example.test/login";
  const bgOpen = await host.request({ op: "open", url: bgUrl });
  const bgTab = bgOpen.tabs.find(t => t.tab_id === bgOpen.tab_id);
  const bgTarget = host.tabs.get(bgTab.tab_id).target_id;

  const fgOpen = await host.request({ op: "open", url: "https://example.test/foreground" });
  const fgTarget = host.tabs.get(fgOpen.tab_id).target_id;
  host.activeTarget = fgTarget;
  host.frozen = null;

  const order = [];
  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sessionId) => {
    if (method === "Page.setWebLifecycleState") {
      order.push(["lifecycle", params.state, sessionId]);
      return {};
    }
    return origSend(method, params, sessionId);
  };
  host.browser.performAction = async action => {
    order.push(["performAction", action.target_id]);
    return {};
  };
  host.browser.captureValue = async req => {
    order.push(["captureValue", req.target_id]);
    return "captured-secret-value";
  };

  const freezeBackground = () => {
    host.frozenTargets.set(bgTarget, { connection, sessionId: "bg-session", targetId: bgTarget });
    host.mediaPausedTargets.add(bgTarget);
    host.tabUnwatchedAt.set(bgTab.tab_id, Date.now() - 10_000);
  };

  // 1. Stale host.secret fill must fail before waking the frozen background tab.
  freezeBackground();
  const staleFill = await host.handle({
    id: "stale-fill",
    method: "host.secret",
    params: {
      tab_id: bgTab.tab_id,
      generation: fgOpen.generation,
      document_id: "stale-doc-id",
      node_ref: "backend:10",
      observed_by: "terminal:owner",
      action: { kind: "fill", text: "fixture-secret", expected_document_url: bgUrl },
    },
  });
  assert.equal(staleFill.ok, false);
  assert.equal(host.frozenTargets.has(bgTarget), true, "stale host.secret must not wake a frozen background tab");
  assert.deepEqual(order, []);

  // 2. Valid host.secret fill wakes the frozen background tab before performAction runs.
  const okFill = await host.handle({
    id: "bg-fill",
    method: "host.secret",
    params: {
      tab_id: bgTab.tab_id,
      generation: fgOpen.generation,
      document_id: bgTab.document_id,
      node_ref: "backend:10",
      observed_by: "terminal:owner",
      action: { kind: "fill", text: "fixture-secret", expected_document_url: bgUrl },
    },
  });
  assert.equal(okFill.ok, true);
  assert.deepEqual(order, [
    ["lifecycle", "active", "bg-session"],
    ["performAction", bgTarget],
  ], "host.secret fill must wake frozen background target before performAction");
  assert.equal(host.frozenTargets.has(bgTarget), false);
  assert.equal(host.mediaPausedTargets.has(bgTarget), false);
  assert.equal(host.tabUnwatchedAt.has(bgTab.tab_id), false);

  // 3. Stale host.secret capture must fail before waking the frozen background tab.
  order.length = 0;
  freezeBackground();
  const staleCapture = await host.handle({
    id: "stale-capture",
    method: "host.secret",
    params: {
      op: "capture",
      tab_id: bgTab.tab_id,
      generation: fgOpen.generation,
      document_id: "stale-doc-id",
      node_ref: "backend:11",
      expected_document_url: bgUrl,
    },
  });
  assert.equal(staleCapture.ok, false);
  assert.equal(host.frozenTargets.has(bgTarget), true, "stale captureSecret must not wake a frozen background tab");
  assert.deepEqual(order, []);

  // 4. Valid host.secret capture wakes the frozen background tab before captureValue runs.
  const okCapture = await host.handle({
    id: "bg-capture",
    method: "host.secret",
    params: {
      op: "capture",
      tab_id: bgTab.tab_id,
      generation: fgOpen.generation,
      document_id: bgTab.document_id,
      node_ref: "backend:11",
      expected_document_url: bgUrl,
    },
  });
  assert.equal(okCapture.ok, true);
  assert.equal(okCapture.result.value, "captured-secret-value");
  assert.deepEqual(order, [
    ["lifecycle", "active", "bg-session"],
    ["captureValue", bgTarget],
  ], "captureSecret must wake frozen background target before captureValue");
  assert.equal(host.frozenTargets.has(bgTarget), false);
  assert.equal(host.mediaPausedTargets.has(bgTarget), false);
  assert.equal(host.tabUnwatchedAt.has(bgTab.tab_id), false);
}));

test("row 1462: agent open and navigate report DNS, connection, and HTTP load failures while human open stays fire-and-forget", () => using(async ({ host, connection, pages }) => {
  const realCdp = new BrowserCdpClient({ connectionFactory: async () => connection });
  host.browserFactory = () => realCdp;
  const origSend = connection.send;
  let nextNavReply = { loaderId: "doc-ok" };
  let nextHttpStatus = null;
  let nextFrameTree = null;
  let pageNavigateCount = 0;
  let releaseSlowHumanNavigate = null;
  let holdHumanNavigate = false;
  connection.send = async (method, params, session) => {
    if (method === "Page.navigate") {
      pageNavigateCount += 1;
      if (holdHumanNavigate) {
        return await new Promise((resolve) => { releaseSlowHumanNavigate = () => resolve({ loaderId: "doc-human" }); });
      }
      const target = session?.replace("session-", "");
      if (target && pages.has(target)) pages.set(target, { ...pages.get(target), url: params.url });
      if (nextHttpStatus && session) {
        realCdp.recordConnectionEvent({
          method: "Network.responseReceived",
          sessionId: session,
          params: {
            type: "Document",
            loaderId: nextNavReply.loaderId,
            response: { status: nextHttpStatus.status, statusText: nextHttpStatus.statusText, url: params.url },
          },
        });
      }
      return nextNavReply;
    }
    if (method === "Page.getFrameTree" && nextFrameTree) {
      return { frameTree: { frame: nextFrameTree } };
    }
    return origSend(method, params, session);
  };

  const started = await host.handle({ id: 9001, method: "host.browser", params: { op: "start" } });
  assert.equal(started.ok, true);
  const gen = started.result.generation;

  // 1. Agent open with DNS failure reports load_failed + navigation_error
  nextNavReply = { loaderId: "doc-dns", errorText: "net::ERR_NAME_NOT_RESOLVED" };
  nextHttpStatus = null;
  nextFrameTree = null;
  const openDns = await host.handle({
    id: 9002,
    method: "host.browser",
    params: { op: "open", url: "https://nonexistent.invalid/", focused_agent: true },
  });
  assert.equal(openDns.ok, true);
  assert.equal(openDns.result.load_failed, true);
  assert.equal(openDns.result.navigation_error?.kind, "dns");
  assert.equal(openDns.result.navigation_error?.error_text, "net::ERR_NAME_NOT_RESOLVED");

  // 2. Agent open with HTTP 404 reports load_failed + http_status 404
  nextNavReply = { loaderId: "doc-404" };
  nextHttpStatus = { status: 404, statusText: "Not Found" };
  const open404 = await host.handle({
    id: 9003,
    method: "host.browser",
    params: { op: "open", url: "https://example.test/missing", focused_agent: true },
  });
  assert.equal(open404.ok, true);
  assert.equal(open404.result.load_failed, true);
  assert.equal(open404.result.navigation_error?.kind, "http");
  assert.equal(open404.result.navigation_error?.http_status, 404);

  // 3. Agent navigate with connection refused committing chrome-error reports load_failed
  const tabId = open404.result.tab_id;
  const currentDoc = host.tabs.get(tabId)?.document_id;
  let frameTreeCalls = 0;
  nextNavReply = { loaderId: "doc-conn", errorText: "net::ERR_CONNECTION_REFUSED" };
  nextHttpStatus = null;
  const origSend2 = connection.send;
  connection.send = async (method, params, session) => {
    if (method === "Page.getFrameTree") {
      frameTreeCalls += 1;
      if (frameTreeCalls === 1) return { frameTree: { frame: { id: "frame", url: "https://example.test/missing", loaderId: currentDoc } } };
      return { frameTree: { frame: { id: "frame", url: "chrome-error://chromewebdata/", loaderId: "doc-conn", unreachableUrl: "http://127.0.0.1:1/" } } };
    }
    return origSend2(method, params, session);
  };
  const navConn = await host.handle({
    id: 9004,
    method: "host.browser",
    params: { op: "navigate", tab_id: tabId, generation: gen, url: "http://127.0.0.1:1/", focused_agent: true },
  });
  assert.equal(navConn.ok, true);
  assert.equal(navConn.result.load_failed, true);
  assert.equal(navConn.result.navigation_error?.kind, "connection");
  assert.equal(navConn.result.navigation_error?.error_text, "net::ERR_CONNECTION_REFUSED");
  connection.send = origSend2;

  // 4. Human open does NOT block on Page.navigate (stays fire-and-forget)
  holdHumanNavigate = true;
  const humanOpen = await host.handle({
    id: 9005,
    method: "host.browser",
    params: { op: "open", url: "https://example.test/slow" },
  });
  assert.equal(humanOpen.ok, true);
  assert.equal(humanOpen.result.load_failed, undefined);
  assert.ok(pageNavigateCount >= 4);
  releaseSlowHumanNavigate?.();
}));

test("Row 1764: an App's sound starts the browser, plays in its keepalive window and uses no Tab", () => using(async ({ host, connection }) => {
  const started = [], send = connection.send;
  connection.send = async (method, params, session) => {
    if (method === "Runtime.evaluate" && params.expression.startsWith("charioxSound.")) { started.push([session, params.expression.split("(")[0]]); return { result: { value: { state: "playing", position_ms: 0, duration_ms: null } } }; }
    return send(method, params, session);
  };
  let id = 0;
  const ask = params => host.handle({ id: ++id, method: "host.sound", params });
  const source = { kind: "stream", url: "https://radio.example.test/live" };
  assert.deepEqual((await ask({ action: "wait", after: null, wait_ms: 0 })).result.state, "stopped", "asking starts no browser");
  assert.equal(host.browser, null);
  const usedAt = host.usedAt, played = await ask({ action: "play", source, volume: 0.15 });
  assert.equal(played.ok, true, JSON.stringify(played));
  assert.equal(played.result.state, "playing");
  assert.deepEqual(started, [[`session-${host.keepaliveTarget}`, "charioxSound.start"]]);
  assert.equal(host.tabState().tabs.length, 0);
  assert.equal(host.usedAt, usedAt, "sound does not keep the shown Tab awake");
  assert.equal(host.watched(), false);
  assert.deepEqual(scheduleHostRequest({ method: "host.sound", params: { action: "play" } }), { kind: "bridge" });
  host.tabGroups = { startAudioCapture: async () => null, stopAudioCapture: async () => {} };
  assert.equal((await ask({ action: "play", source, volume: 0.15, listener: true })).result.state, "playing");
  assert.deepEqual([host.audio.size, host.watched()], [1, false], "nor does the recording for a screen elsewhere");
  assert.equal((await ask({ action: "play", source, volume: 0.15 })).result.state, "playing");
  assert.equal(host.audio.size, 0);

  const now = await ask({ action: "wait", after: null, wait_ms: 0 });
  const waiting = ask({ action: "wait", after: now.result.signal, wait_ms: 5_000 });
  await host.request({ op: "stop" });
  const { result } = await waiting;
  assert.deepEqual([result.state, result.reason], ["failed", "browser_stopped"], "a stopped browser is told at once");
  assert.equal((await ask({ action: "resume" })).result.state, "playing", "and Play starts it again");

  assert.equal((await ask({ action: "play", source: { kind: "file", path: "/nonexistent/song.mp3", type: "audio/mpeg" } })).error.code, "sound_file_missing");
  assert.equal((await ask({ action: "open" })).ok, false);
  const cancelled = new AbortController(), browser = host.browser;
  cancelled.abort();
  assert.equal((await host.handle({ id: ++id, method: "host.sound", params: { action: "play", source } }, { signal: cancelled.signal })).ok, false);
  assert.equal(host.browser, browser, "a cancelled Play leaves the browser alone");
}));

test("Row 1764: over the machine's own line a sound request can be cancelled, a wait and a slow Play", () => using(async ({ host, connection }) => {
  let started, stops = 0;
  const starting = new Promise(resolve => { started = resolve; }), send = connection.send;
  connection.send = async (method, params, session) => {
    const [, call] = /^charioxSound\.(\w+)/.exec(method === "Runtime.evaluate" ? params.expression : "") ?? [];
    if (call === "start") { started(); return new Promise(() => {}); }
    if (call) { stops++; return { result: { value: { position_ms: 0, duration_ms: null } } }; }
    return send(method, params, session);
  };
  const input = new PassThrough(), output = new PassThrough(), answers = new Map();
  let text = "";
  output.on("data", chunk => { text += chunk; for (let end; (end = text.indexOf("\n")) >= 0; text = text.slice(end + 1)) { const reply = JSON.parse(text.slice(0, end)); answers.get(reply.id)(reply); } });
  const running = new BrowserControllerStdioServer({ input, output, scheduleRequest: scheduleHostRequest, handleRequest: (request, options) => host.handle(request, options) }).run();
  const ask = (id, method, params) => { const reply = new Promise(resolve => answers.set(id, resolve)); input.write(`${JSON.stringify({ id, method, params })}\n`); return reply; };
  const { signal } = host.sound;
  const waiting = ask(1, "host.sound", { action: "wait", after: signal.count, wait_ms: 10_000 });
  while (!signal.waiters.size) await new Promise(setImmediate);
  assert.equal((await ask(2, "browser.cancel", { request_id: 1 })).result.accepted, true);
  assert.equal((await waiting).result.state, "stopped", "a cancelled wait ends at once");
  const playing = ask(3, "host.sound", { action: "play", source: { kind: "stream", url: "https://radio.example.test/slow" } });
  await starting;
  const browser = host.browser;
  assert.equal((await ask(4, "browser.cancel", { request_id: 3 })).result.accepted, true);
  assert.equal((await playing).error.code, "browser_action_cancelled");
  assert.deepEqual([host.sound.status().state, stops, host.browser === browser], ["paused", 1, true]);
  input.end();
  await running;
}));

test("row 2532: agent foreground open/navigate grants one-document userGesture playback and ends at next page while background, human, popup and muted tabs stay silent", () => using(async ({ host, connection, handlers, sent, pages }) => {
  let loaderSeq = 0;
  const emit = event => { for (const fn of handlers) fn(event); };
  const emitNavigated = (session, loaderId, url) => {
    const target = session.replace("session-", "");
    if (pages.has(target)) pages.set(target, { ...pages.get(target), document_id: loaderId, url });
    emit({ method: "Page.frameNavigated", sessionId: session, params: { frame: { id: "frame", loaderId, url } } });
  };
  const origSend = connection.send.bind(connection);
  connection.send = async (method, params, session) => {
    const res = await origSend(method, params, session);
    if (method === "Page.navigate" && session) {
      const loaderId = `doc-nav-${++loaderSeq}`;
      emitNavigated(session, loaderId, params.url);
      return { ...res, loaderId };
    }
    return res;
  };
  await host.request({ op: "start" });
  const playbackCalls = () => sent.filter(
    call => call.method === "Runtime.evaluate"
      && call.params?.userGesture === true
      && typeof call.params?.expression === "string"
      && call.params.expression.includes("defaultMuted"),
  );

  // 1. Human open: Chrome's default autoplay rule stays untouched (no userGesture playback grant).
  sent.length = 0;
  await host.request({ op: "open", url: "https://video.example.test/human" });
  assert.equal(playbackCalls().length, 0, "ordinary human open must not inject userGesture playback grant");

  // 2. Regular Room agent open (background tab, no _bring_to_front): stays silent.
  sent.length = 0;
  const bg = await host.request({ op: "open", url: "https://video.example.test/bg", focused_agent: true });
  assert.equal(playbackCalls().length, 0, "background Room agent open must stay silent");

  // 3. Regular Room agent navigate (no _bring_to_front): stays silent.
  sent.length = 0;
  await host.request({
    op: "navigate",
    tab_id: bg.tab_id,
    generation: bg.generation,
    url: "https://video.example.test/bg2",
    focused_agent: true,
  });
  assert.equal(playbackCalls().length, 0, "background Room agent navigate must stay silent");

  // 4. Assistant foreground open (_bring_to_front: true): grants userGesture playback for this one document.
  sent.length = 0;
  const film = await host.request({
    op: "open",
    url: "https://video.example.test/film1",
    focused_agent: true,
    _bring_to_front: true,
  });
  const filmTarget = host.tabs.get(film.tab_id).target_id;
  const filmSession = host.browser.sessionsByTarget.get(filmTarget);
  const filmDoc = host.browser.documentIdsByTarget.get(filmTarget);
  assert.equal(playbackCalls().length, 1, "Assistant _bring_to_front open grants userGesture playback once on commit");
  assert.equal(playbackCalls()[0].session, filmSession);

  // Page.loadEventFired on the same document runs one final pass and retires the grant.
  sent.length = 0;
  emit({ method: "Page.loadEventFired", sessionId: filmSession, params: {} });
  await new Promise(setImmediate);
  assert.equal(playbackCalls().length, 1, "load on the same requested document takes back late autoplay mute once");
  assert.equal(host.requestedPlaybackTargets.has(filmTarget), false, "grant is retired after load of the requested document");

  // A subsequent page load (next page) without a new _bring_to_front gets NO userGesture grant.
  sent.length = 0;
  emitNavigated(filmSession, `${filmDoc}-next`, "https://other.example.test/ad");
  emit({ method: "Page.loadEventFired", sessionId: filmSession, params: {} });
  await new Promise(setImmediate);
  assert.equal(playbackCalls().length, 0, "next page without _bring_to_front must get no userGesture grant");

  // 5. Assistant foreground navigate (_bring_to_front: true): grants userGesture for that document,
  //    and immediately revokes if the page navigates to another document before load fires.
  sent.length = 0;
  await host.request({
    op: "navigate",
    tab_id: film.tab_id,
    generation: film.generation,
    url: "https://video.example.test/film2",
    focused_agent: true,
    _bring_to_front: true,
  });
  assert.equal(playbackCalls().length, 1, "Assistant _bring_to_front navigate grants userGesture playback for the navigated document");
  assert.ok(host.requestedPlaybackTargets.has(filmTarget), "grant waits for load on the same document");

  // Next document commits before load -> grant ends immediately at the next page.
  sent.length = 0;
  emitNavigated(filmSession, "doc-next-before-load", "https://other.example.test/next");
  emit({ method: "Page.loadEventFired", sessionId: filmSession, params: {} });
  await new Promise(setImmediate);
  assert.equal(playbackCalls().length, 0, "moving to a new document revokes pending grant before load");
  assert.equal(host.requestedPlaybackTargets.has(filmTarget), false);

  // 6. Explicitly muted tab must never be unmuted or granted playback.
  host.tabs.get(film.tab_id).muted = true;
  sent.length = 0;
  await host.request({
    op: "navigate",
    tab_id: film.tab_id,
    generation: film.generation,
    url: "https://video.example.test/film3",
    focused_agent: true,
    _bring_to_front: true,
  });
  assert.equal(playbackCalls().length, 0, "explicitly muted tab must stay muted");
  host.tabs.get(film.tab_id).muted = false;

  // 7. about:blank never arms a playback grant.
  sent.length = 0;
  const blank = await host.request({
    op: "open",
    url: "about:blank",
    focused_agent: true,
    _bring_to_front: true,
  });
  assert.equal(playbackCalls().length, 0, "about:blank must not arm playback grant");
  assert.equal(host.requestedPlaybackTargets.has(host.tabs.get(blank.tab_id).target_id), false);

  // 7b. Switching away to another tab before load fires cancels the pending playback grant.
  sent.length = 0;
  const switched = await host.request({
    op: "open",
    url: "https://video.example.test/switched-away",
    focused_agent: true,
    _bring_to_front: true,
  });
  const switchedTarget = host.tabs.get(switched.tab_id).target_id;
  const switchedSession = host.browser.sessionsByTarget.get(switchedTarget);
  assert.ok(host.requestedPlaybackTargets.has(switchedTarget));
  await host.request({ op: "show_tab", tab_id: film.tab_id, generation: film.generation });
  assert.equal(host.requestedPlaybackTargets.has(switchedTarget), false, "selecting another tab revokes pending playback grant");
  sent.length = 0;
  emit({ method: "Page.loadEventFired", sessionId: switchedSession, params: {} });
  await new Promise(setImmediate);
  assert.equal(playbackCalls().length, 0, "tab moved to background before load gets no late playback grant");

  // 8. Pure behavior check of GRANT_REQUESTED_PLAYBACK_EXPRESSION:
  //    unmutes autoplay-muted media and plays paused autoplay media without touching intentionally muted or non-autoplay media.
  sent.length = 0;
  await host.request({ op: "open", url: "https://video.example.test/script-check", focused_agent: true, _bring_to_front: true });
  const script = playbackCalls()[0]?.params?.expression;
  assert.ok(script, "must have emitted playback expression");
  let autoPlayCalls = 0, manualPlayCalls = 0, decoPlayCalls = 0;
  const makeMedia = ({ autoplay = false, paused = true, muted = false, defaultMuted = false, hasMutedAttr = false, onPlay = () => {} }) => ({
    autoplay,
    paused,
    ended: false,
    muted,
    defaultMuted,
    hasAttribute: attr => attr === "muted" && hasMutedAttr,
    play() { onPlay(); this.paused = false; return Promise.resolve(); },
  });
  const blockedAutoplay = makeMedia({ autoplay: true, paused: true, muted: false, onPlay: () => { autoPlayCalls++; } });
  const fallbackMuted = makeMedia({ autoplay: false, paused: false, muted: true, defaultMuted: false, hasMutedAttr: false });
  const decorativeMuted = makeMedia({ autoplay: true, paused: false, muted: true, defaultMuted: true, hasMutedAttr: true, onPlay: () => { decoPlayCalls++; } });
  const manualPaused = makeMedia({ autoplay: false, paused: true, muted: false, onPlay: () => { manualPlayCalls++; } });
  const shadowAutoplay = makeMedia({ autoplay: true, paused: true, muted: false, onPlay: () => { autoPlayCalls++; } });
  const shadowHost = {
    tagName: "DIV",
    shadowRoot: {
      querySelectorAll: sel => (sel === "video, audio" ? [shadowAutoplay] : []),
    },
  };
  const fakeDoc = {
    querySelectorAll: sel => (sel === "video, audio"
      ? [blockedAutoplay, fallbackMuted, decorativeMuted, manualPaused]
      : [shadowHost]),
  };
  const outcome = new Function("document", `return ${script}`)(fakeDoc);
  assert.equal(autoPlayCalls, 2, "blocked autoplay videos (document + shadowRoot) start playing");
  assert.equal(blockedAutoplay.paused, false);
  assert.equal(shadowAutoplay.paused, false);
  assert.equal(fallbackMuted.muted, false, "autoplay-muted playing video is unmuted");
  assert.equal(decorativeMuted.muted, true, "intentionally muted decorative video stays muted");
  assert.equal(decoPlayCalls, 0);
  assert.equal(manualPaused.paused, true, "non-autoplay paused video is not started");
  assert.equal(manualPlayCalls, 0);
  assert.deepEqual(outcome, { resumed: 2, unmuted: 1 });
}, { realCdp: true }));

test("row 2532: the playback grant waits for the asked page when open or navigate answers before its commit", () => using(async ({ host, connection, handlers, sent, pages }) => {
  let loaderSeq = 0, asked = null;
  const emit = event => { for (const fn of handlers) fn(event); };
  const commit = (session, loaderId, url) => {
    const target = session.replace("session-", "");
    if (pages.has(target)) pages.set(target, { ...pages.get(target), document_id: loaderId, url });
    emit({ method: "Page.frameNavigated", sessionId: session, params: { frame: { id: "frame", loaderId, url } } });
  };
  // Chrome names the document of the asked page in its answer; the page itself commits only when the test says so.
  const origSend = connection.send.bind(connection);
  connection.send = async (method, params, session) => {
    const res = await origSend(method, params, session);
    if (method !== "Page.navigate" || !session) return res;
    asked = { session, loaderId: `doc-late-${++loaderSeq}`, url: params.url };
    return { ...res, loaderId: asked.loaderId };
  };
  const arrive = async () => { sent.length = 0; commit(asked.session, asked.loaderId, asked.url); await new Promise(setImmediate); };
  const load = async session => { emit({ method: "Page.loadEventFired", sessionId: session, params: {} }); await new Promise(setImmediate); };
  const playbackCalls = () => sent.filter(call => call.method === "Runtime.evaluate" && call.params?.userGesture === true && call.params.expression?.includes("defaultMuted"));
  await host.request({ op: "start" });

  // 1. Open answers while the Tab still shows about:blank: nothing is spent there, the asked page gets it once.
  sent.length = 0;
  const film = await host.request({ op: "open", url: "https://video.example.test/film", focused_agent: true, _bring_to_front: true });
  const target = host.tabs.get(film.tab_id).target_id, { session } = asked;
  assert.equal(host.browser.currentPageFrame(target)?.frame.url, "about:blank", "the asked page has not committed yet");
  assert.equal(playbackCalls().length, 0, "the grant is not spent on about:blank");
  assert.equal(host.requestedPlaybackTargets.get(target)?.documentId, null, "the grant still waits for the asked page");
  await arrive();
  assert.equal(playbackCalls().length, 1, "the asked page gets the grant when it commits");
  assert.equal(playbackCalls()[0].session, session);
  await load(session);
  assert.equal(host.requestedPlaybackTargets.has(target), false, "load ends the grant");
  sent.length = 0;
  commit(session, "doc-reloaded", asked.url);
  await load(session);
  assert.equal(playbackCalls().length, 0, "a reload is a new document and gets no grant");

  // 2. Navigate answers while the Tab still shows the older page: the older page gets nothing; a redirect by the page ends the grant.
  const navigate = (extra = { focused_agent: true, _bring_to_front: true }) => host.request({ op: "navigate", tab_id: film.tab_id, generation: film.generation, url: "https://video.example.test/next", ...extra });
  sent.length = 0;
  await navigate();
  assert.equal(playbackCalls().length, 0, "the grant is not spent on the older page");
  await arrive();
  assert.equal(playbackCalls().length, 1, "the asked page gets the grant when it commits");
  sent.length = 0;
  commit(session, "doc-redirected", "https://other.example.test/");
  await load(session);
  assert.equal(playbackCalls().length, 0, "the page after the asked one gets no grant");
  assert.equal(host.requestedPlaybackTargets.has(target), false);

  // 3. A page the person asks for while a grant still waits takes that grant away and gets none itself.
  await navigate();
  assert.ok(host.requestedPlaybackTargets.has(target));
  await navigate({});
  assert.equal(host.requestedPlaybackTargets.has(target), false, "the person's own navigation ends a waiting grant");
  await arrive();
  await load(session);
  assert.equal(playbackCalls().length, 0, "a page the person opens gets no grant");

  // 4. No page record at the answer, and no commit seen: the load of the asked page still takes the grant.
  sent.length = 0;
  await navigate();
  host.browser.pageFramesByTarget.delete(target);
  await host.settleRequestedPlayback(target, asked.loaderId);
  assert.equal(playbackCalls().length, 0, "an unknown page gets nothing");
  await load(session);
  assert.equal(playbackCalls().length, 1, "the load of the asked page takes the waiting grant");
  assert.equal(host.requestedPlaybackTargets.has(target), false);

  // 5. The asked page is known without a commit event (read from the frame tree): the answer itself applies the grant.
  sent.length = 0;
  host.armRequestedPlayback(target);
  host.browser.pageFramesByTarget.set(target, { connection: host.browser.connection, sessionId: session, frame: { id: "frame", loaderId: asked.loaderId, url: asked.url } });
  await host.settleRequestedPlayback(target, asked.loaderId);
  assert.equal(playbackCalls().length, 1, "a shown asked page gets the grant at the answer");
}, { realCdp: true }));

test("Row 2016: slow-disk Extensions.loadUnpacked timeout at startup keeps tabGroups recoverable for headed setLayout, display, and resize", () => using(async ({ host, chromium, connection, pages }) => {
  const { TAB_GROUPS_EXTENSION_ID, TAB_GROUPS_REVISION_CHECK } = await import("./kernel-browser-tab-groups.mjs");
  chromium.desktop = { binding: () => ({ display: ":99" }), isLive: () => true };
  chromium.display = ":99";
  chromium.scale = 1;
  chromium.browserPid = 4242;
  host.nativeComputer = { primeKeyboard: async () => {}, close: async () => {} };
  let loadAttempts = 0;
  let workerReady = false;
  const keepalives = [];
  const origSend = connection.send;
  connection.send = async (method, params, session, options) => {
    if (method === "Extensions.loadUnpacked") {
      loadAttempts++;
      if (loadAttempts === 1) {
        throw Object.assign(new Error("browser CDP method Extensions.loadUnpacked timed out after 12000ms"), { code: "browser_cdp_timeout" });
      }
      workerReady = true;
      return { id: TAB_GROUPS_EXTENSION_ID };
    }
    if (method === "Extensions.uninstall") return {};
    if (method === "Target.getTargets") {
      const base = await origSend(method, params, session, options);
      if (workerReady) {
        base.targetInfos.push({ type: "service_worker", targetId: "sw-r2016", url: `chrome-extension://${TAB_GROUPS_EXTENSION_ID}/sw.js` });
      }
      return base;
    }
    if (method === "Target.attachToTarget" && params?.targetId === "sw-r2016") return { sessionId: "session-sw-r2016" };
    if (session === "session-sw-r2016" && method === "Runtime.evaluate") {
      if (params?.expression === TAB_GROUPS_REVISION_CHECK) return { result: { value: true } };
      if (params?.expression?.startsWith("charioxTabs.keepalive(")) {
        keepalives.push(params.expression);
        return { result: { value: true } };
      }
      if (params?.expression?.startsWith("charioxTabs.viewport(")) {
        const targetId = [...pages.keys()].find(id => id !== host.keepaliveTarget) ?? null;
        return { result: { value: targetId ? { target_id: targetId, width: 1280, height: 800 } : null } };
      }
      if (params?.expression?.startsWith("charioxTabs.tabWindow(")) {
        const targetId = [...pages.keys()].find(id => id !== host.keepaliveTarget) ?? null;
        return { result: { value: targetId ? { target_id: targetId, width: 1280, height: 800, window_id: 1, active: true } : null } };
      }
      if (params?.expression?.startsWith("charioxTabs.active(")) {
        const targetId = [...pages.keys()].find(id => id !== host.keepaliveTarget) ?? null;
        return { result: { value: targetId } };
      }
      return { result: { value: true } };
    }
    return origSend(method, params, session, options);
  };

  // Startup open succeeds even though initial Extensions.loadUnpacked timed out on a slow disk.
  const opened = await host.request({ op: "open", url: "https://example.test/video" });
  assert.ok(opened.tab_id);
  assert.ok(host.tabGroups, "timed-out startup load must not permanently discard host.tabGroups");

  // Once Chrome finishes loading the extension (or reloads on retry), setLayout must succeed instead of
  // refusing every mirror/display/resize attempt with user_domain_stale_reference forever.
  const tab = host.tabs.get(opened.tab_id);
  await host.setLayout(tab, "sub-1", { width: 1000, height: 700 });
  assert.deepEqual(host.pageSize(opened.tab_id), { width: 1000, height: 700 });
  assert.ok(keepalives.some(expr => expr.includes(JSON.stringify(host.keepaliveTarget))),
    "keepalive target must be replayed once the deferred tabGroups session connects");
}));

test("Row 2016: setLayout converts transient tabGroups unavailability into retryable user_domain_stale_reference", () => using(async ({ host, chromium }) => {
  const opened = await host.request({ op: "open", url: "https://example.test/video" });
  const tab = host.tabs.get(opened.tab_id);
  chromium.desktop = { binding: () => ({ display: ":99" }), isLive: () => true };
  host.browser.nativeViewport = async () => { throw new Error("MP-11: kernel tab-groups extension unavailable"); };
  await assert.rejects(
    host.setLayout(tab, "sub-1", { width: 1000, height: 700 }),
    error => error?.code === "user_domain_stale_reference",
    "transient tabGroups recovery must surface retryable stale_reference, not an unrecoverable host failure",
  );
}));

test("Row 2016: failed startNow after deferred tabGroups timeout closes the deferred helper without leaking listeners", () => using(async ({ host, connection, handlers }) => {
  const origSend = connection.send;
  connection.send = async (method, params, session, options) => {
    if (method === "Extensions.loadUnpacked") {
      throw Object.assign(new Error("browser CDP method Extensions.loadUnpacked timed out after 12000ms"), { code: "browser_cdp_timeout" });
    }
    if (method === "Runtime.evaluate" && params?.expression?.includes("'popup")) {
      return { result: { value: false } };
    }
    return origSend(method, params, session, options);
  };
  await assert.rejects(host.request({ op: "open", url: "about:blank" }), /keepalive window unavailable/);
  assert.equal(host.tabGroups, null);
  assert.equal(handlers.size, 0, "failed startup must release all CDP listeners including deferred tabGroups");
}));

test("Row 2016: slow-disk keepalive worker startup unavailability defers tabGroups instead of failing startNow", () => using(async ({ host, chromium, connection, pages }) => {
  const { TAB_GROUPS_EXTENSION_ID, TAB_GROUPS_REVISION_CHECK } = await import("./kernel-browser-tab-groups.mjs");
  chromium.desktop = { binding: () => ({ display: ":99" }), isLive: () => true };
  chromium.display = ":99";
  chromium.scale = 1;
  chromium.browserPid = 4242;
  host.nativeComputer = { primeKeyboard: async () => {}, close: async () => {} };
  let workerReady = false;
  let loadCalls = 0;
  const origSend = connection.send;
  connection.send = async (method, params, session, options) => {
    if (method === "Extensions.loadUnpacked") {
      loadCalls++;
      // Succeed on initial load and on post-startup reload; worker only comes up once startup completes.
      if (loadCalls >= 3) workerReady = true;
      return { id: TAB_GROUPS_EXTENSION_ID };
    }
    if (method === "Extensions.uninstall") return {};
    if (method === "Target.getTargets") {
      const base = await origSend(method, params, session, options);
      if (workerReady) {
        base.targetInfos.push({ type: "service_worker", targetId: "sw-keepalive", url: `chrome-extension://${TAB_GROUPS_EXTENSION_ID}/sw.js` });
      }
      return base;
    }
    if (method === "Target.attachToTarget" && params?.targetId === "sw-keepalive") return { sessionId: "session-sw-keepalive" };
    if (session === "session-sw-keepalive" && method === "Runtime.evaluate") {
      if (params?.expression === TAB_GROUPS_REVISION_CHECK) return { result: { value: true } };
      if (params?.expression?.startsWith("charioxTabs.viewport(")) {
        const targetId = [...pages.keys()].find(id => id !== host.keepaliveTarget) ?? null;
        return { result: { value: targetId ? { target_id: targetId, width: 1280, height: 800 } : null } };
      }
      return { result: { value: true } };
    }
    return origSend(method, params, session, options);
  };

  // Speed up worker polling inside this unit test by injecting a fast worker() once created.
  const origKeepalive = (await import("./kernel-browser-tab-groups.mjs")).ChromeTabGroups.prototype.worker;
  (await import("./kernel-browser-tab-groups.mjs")).ChromeTabGroups.prototype.worker = async function () {
    const res = await this.connection.send("Target.getTargets");
    return res.targetInfos.find(t => t.type === "service_worker" && t.url.startsWith(`chrome-extension://${TAB_GROUPS_EXTENSION_ID}/`)) ?? null;
  };
  try {
    const opened = await host.request({ op: "open", url: "https://example.test/slow-worker" });
    assert.ok(opened.tab_id);
    assert.ok(host.tabGroups, "slow keepalive worker must keep host.tabGroups recoverable");
    workerReady = true;
    const tab = host.tabs.get(opened.tab_id);
    await host.setLayout(tab, "sub-1", { width: 960, height: 640 });
    assert.deepEqual(host.pageSize(opened.tab_id), { width: 960, height: 640 });
  } finally {
    (await import("./kernel-browser-tab-groups.mjs")).ChromeTabGroups.prototype.worker = origKeepalive;
  }
}));

test("Row 2233: tabGroups.load failure logs its safe cause to CHARIOX-LOG instead of swallowing it silently", () => using(async ({ host, connection }) => {
  const logged = [];
  const origWrite = process.stderr.write.bind(process.stderr);
  process.stderr.write = (chunk, ...rest) => {
    const text = String(chunk);
    if (text.includes("CHARIOX-LOG ")) logged.push(text.trim());
    return origWrite(chunk, ...rest);
  };
  try {
    connection.beforeSend = async method => {
      if (method === "Extensions.loadUnpacked") {
        throw new BrowserControllerError("browser_cdp_command_failed", "Extensions.loadUnpacked: File path cannot be resolved.");
      }
    };
    const state = await host.request({ op: "open", url: "https://example.com/" });
    assert.ok(state.generation >= 1, "browser still starts when tab-groups extension fails to load");
    assert.equal(host.tabGroups, null, "failed tabGroups load leaves host.tabGroups null");
    const line = logged.find(entry => entry.startsWith("CHARIOX-LOG tab_groups_unavailable "));
    assert.ok(line, `expected CHARIOX-LOG tab_groups_unavailable with cause, got: ${JSON.stringify(logged)}`);
    assert.match(line, /browser_cdp_command_failed Extensions\.loadUnpacked extension_path_unresolvable kernel-browser-tab-groups\.mjs:\d+:\d+/);
    assert.ok(line.slice("CHARIOX-LOG ".length).length <= 160, `log line must fit controller_log MAX_CHARS=160: ${line}`);

    // Private path / arbitrary error text must never leak into CHARIOX-LOG.
    await host.request({ op: "stop" });
    logged.length = 0;
    connection.beforeSend = async method => {
      if (method === "Extensions.loadUnpacked") {
        throw new BrowserControllerError("browser_cdp_command_failed", "Extensions.loadUnpacked: /tmp/private-canary/secret");
      }
    };
    await host.request({ op: "open", url: "https://example.com/" });
    const privateLine = logged.find(entry => entry.startsWith("CHARIOX-LOG tab_groups_unavailable "));
    assert.ok(privateLine, `expected CHARIOX-LOG tab_groups_unavailable on unknown CDP error, got: ${JSON.stringify(logged)}`);
    assert.match(privateLine, /browser_cdp_command_failed Extensions\.loadUnpacked kernel-browser-tab-groups\.mjs:\d+:\d+/);
    assert.ok(!privateLine.includes("private-canary"), `must not leak private text: ${privateLine}`);
  } finally {
    process.stderr.write = origWrite;
  }
}));

test("Row 2520: half-written form text survives stop/start and crash recovery while excluding secrets, sign-out sites, and reloads", { timeout: 10000 }, () => using(async ({ host, chromium, connection, handlers }, root) => {
  const formUrl = "https://notes.example.test/compose?id=4";
  let liveFields = [
    { tag: "input", type: "text", id: "subject", name: "subject", formIndex: 0, index: 0, defaultValue: "", value: "Draft heading" },
    { tag: "textarea", type: "", id: "body", name: "body", formIndex: 0, index: 0, defaultValue: "", value: "Half-written paragraph" },
  ];
  const restoredCalls = [];
  const origSend = connection.send;
  connection.send = async (method, params, sessionId) => {
    if (method === "Runtime.evaluate" && typeof params?.expression === "string") {
      if (params.expression.includes("document.querySelectorAll(\"input, textarea\")") && params.expression.includes("return { url: location.href, readyState: document.readyState, fields }")) {
        return { result: { value: { url: formUrl, readyState: "complete", fields: liveFields } } };
      }
      if (params.expression.includes("const DRAFT = ")) {
        const match = /const DRAFT = (\{.*?\});/s.exec(params.expression);
        const parsed = match ? JSON.parse(match[1]) : null;
        restoredCalls.push(parsed);
        return { result: { value: { status: "applied", restored: parsed?.fields?.length ?? 0, matched: parsed?.fields?.length ?? 0, readyState: "complete" } } };
      }
    }
    return origSend(method, params, sessionId);
  };

  // 1. Clean stop/start captures dirty fields into tabs.json and restores them on restart.
  const opened = await host.request({ op: "open", url: formUrl });
  await host.stop();
  const savedAfterStop = JSON.parse(await readFile(path.join(root, "tabs.json"), "utf8"));
  assert.deepEqual(savedAfterStop.tabs[0].form_draft, {
    url: formUrl,
    fields: liveFields,
  });
  await host.start();
  for (let i = 0; i < 40 && restoredCalls.length === 0; i++) await new Promise(r => setTimeout(r, 25));
  assert.equal(restoredCalls.length, 1);
  assert.deepEqual(restoredCalls[0].fields.map(f => [f.id, f.value]), [
    ["subject", "Draft heading"],
    ["body", "Half-written paragraph"],
  ]);

  // 2. Sudden crash after debounced post-input checkpoint (isBrowserLive() false at stopNow) still restores updated text.
  host.formDraftCheckpointMs = 40;
  liveFields = [
    { tag: "textarea", type: "", id: "body", name: "body", formIndex: 0, index: 0, defaultValue: "", value: "Typed right before crash" },
  ];
  host.notePersonInput({ op: "input", tab_id: opened.tab_id, input: { kind: "mirror", action: { kind: "text", text: "!" } } });
  await new Promise(r => setTimeout(r, 120));
  const savedBeforeCrash = JSON.parse(await readFile(path.join(root, "tabs.json"), "utf8"));
  assert.equal(savedBeforeCrash.tabs[0].form_draft?.fields?.[0]?.value, "Typed right before crash");
  chromium.child.signalCode = "SIGSEGV";
  for (const handler of [...handlers]) handler({ method: "Chariox.browserDisconnected", params: { code: "browser_cdp_disconnected" } });
  await new Promise(r => setTimeout(r, 300));
  await host.start({ allowStart: false });
  for (let i = 0; i < 40 && restoredCalls.length < 2; i++) await new Promise(r => setTimeout(r, 25));
  assert.equal(restoredCalls.length, 2);
  assert.equal(restoredCalls[1].fields[0].value, "Typed right before crash");

  // 3. Vault protection strips matching values from memory and tabs.json; sign_out_site purges matching site drafts.
  await host.protect({ values: ["Typed right before crash"], targets: [], unknown: false });
  await host.save();
  const savedAfterProtect = JSON.parse(await readFile(path.join(root, "tabs.json"), "utf8"));
  assert.equal(savedAfterProtect.tabs[0].form_draft, undefined, "protected Vault value must never remain in tabs.json");

  await host.protect({ values: [], targets: [], unknown: false });
  liveFields = [{ tag: "textarea", type: "", id: "body", name: "body", formIndex: 0, index: 0, defaultValue: "", value: "Account note" }];
  assert.equal(await host.snapshotTabFormDraft(host.tabs.get(opened.tab_id)), true);
  await host.save();
  assert.equal(JSON.parse(await readFile(path.join(root, "tabs.json"), "utf8")).tabs[0].form_draft?.fields?.[0]?.value, "Account note");
  await host.request({ op: "sign_out_site", site: "example.test" });
  assert.equal(JSON.parse(await readFile(path.join(root, "tabs.json"), "utf8")).tabs[0].form_draft, undefined, "sign_out_site clears persisted form drafts for that site");

  // 4. host.secret fill excludes that document from form draft capture.
  const tab = host.tabs.get(opened.tab_id);
  host.browser.performAction = async () => ({});
  const filled = await host.handle({
    id: "fill-secret",
    method: "host.secret",
    params: {
      tab_id: tab.tab_id,
      generation: host.generation,
      document_id: tab.document_id,
      node_ref: "backend:7",
      observed_by: "terminal:owner",
      action: { kind: "fill", text: "secret-code", expected_document_url: tab.url },
    },
  });
  assert.equal(filled.ok, true);
  liveFields = [{ tag: "input", type: "text", id: "code", name: "code", formIndex: 0, index: 0, defaultValue: "", value: "secret-code" }];
  assert.equal(await host.snapshotTabFormDraft(tab), false);
  await host.save();
  assert.equal(JSON.parse(await readFile(path.join(root, "tabs.json"), "utf8")).tabs[0].form_draft, undefined, "Vault-filled document never persists form drafts");

  // 5. Navigating away or reloading to a new document clears the draft so submitted/reloaded text does not come back.
  host.secretFilledDocs.delete(tab.tab_id);
  liveFields = [{ tag: "textarea", type: "", id: "body", name: "body", formIndex: 0, index: 0, defaultValue: "", value: "Before reload" }];
  assert.equal(await host.snapshotTabFormDraft(tab), true);
  await host.save();
  assert.equal(JSON.parse(await readFile(path.join(root, "tabs.json"), "utf8")).tabs[0].form_draft?.fields?.[0]?.value, "Before reload");
  host.formDrafts.noteLiveTab(tab.tab_id, formUrl, "reloaded-doc-id");
  await host.save();
  assert.equal(JSON.parse(await readFile(path.join(root, "tabs.json"), "utf8")).tabs[0].form_draft, undefined, "same-URL reload clears old draft");
}));

test("Row 2520: staggered async form mount keeps unmatched fields pending across passes until all saved fields restore", { timeout: 10000 }, () => using(async ({ host, connection }, root) => {
  const formUrl = "https://notes.example.test/async-compose";
  const savedFields = [
    { tag: "input", type: "text", id: "subject", name: "subject", formIndex: 0, index: 0, defaultValue: "", value: "Immediate subject" },
    { tag: "textarea", type: "", id: "lateBody", name: "lateBody", formIndex: 0, index: 0, defaultValue: "", value: "Delayed body" },
  ];
  const appliedIds = [];
  let restoreAttempts = 0;
  const origSend = connection.send;
  connection.send = async (method, params, sessionId) => {
    if (method === "Runtime.evaluate" && typeof params?.expression === "string") {
      if (params.expression.includes("return { url: location.href, readyState: document.readyState, fields }")) {
        return { result: { value: { url: formUrl, readyState: "complete", fields: savedFields } } };
      }
      if (params.expression.includes("const DRAFT = ")) {
        restoreAttempts++;
        const match = /const DRAFT = (\{.*?\});/s.exec(params.expression);
        const parsed = match ? JSON.parse(match[1]) : { fields: [] };
        // Pass 1: only #subject is mounted; #lateBody mounts on pass 3 (after pass 2 sees no_match).
        const mounted = restoreAttempts >= 3 ? new Set(["subject", "lateBody"]) : new Set(["subject"]);
        const matchedIndices = [];
        for (let i = 0; i < parsed.fields.length; i++) {
          if (mounted.has(parsed.fields[i].id)) {
            matchedIndices.push(i);
            appliedIds.push([parsed.fields[i].id, parsed.fields[i].value]);
          }
        }
        const status = matchedIndices.length === parsed.fields.length ? "applied"
          : matchedIndices.length > 0 ? "partial" : "no_match";
        return { result: { value: { status, restored: matchedIndices.length, matched: matchedIndices.length, matchedIndices, readyState: "complete" } } };
      }
    }
    return origSend(method, params, sessionId);
  };

  const opened = await host.request({ op: "open", url: formUrl });
  await host.stop();
  assert.equal(JSON.parse(await readFile(path.join(root, "tabs.json"), "utf8")).tabs[0].form_draft.fields.length, 2);

  await host.start();
  for (let i = 0; i < 60 && appliedIds.length < 2; i++) await new Promise(r => setTimeout(r, 25));
  assert.deepEqual(appliedIds, [
    ["subject", "Immediate subject"],
    ["lateBody", "Delayed body"],
  ]);
  assert.equal(host.formDrafts.pendingFor(opened.tab_id), null, "pending queue clears once every staggered field has restored");
}));

test("Row 3067: deferred background tab keeps form draft past 30s and across a second restart, restores on wake, and drops on close or address change", { timeout: 10000 }, async (t) => using(async ({ host, connection, pages }, root) => {
  const fgUrl = "https://reading.example.test/article";
  const bgUrl = "https://notes.example.test/bg-draft";
  const otherUrl = "https://other.example.test/elsewhere";
  const draftText = "Half-written note in background tab";
  const draftFields = [
    { tag: "textarea", type: "", id: "draft-field", name: "", formIndex: -1, index: 0, defaultValue: "", value: draftText },
  ];

  const restoreCalls = [];
  const applied = [];
  const origSend = connection.send;
  connection.send = async (method, params, sessionId) => {
    if (method === "Runtime.evaluate" && typeof params?.expression === "string") {
      const targetId = typeof sessionId === "string" ? sessionId.replace(/^session-/, "") : "";
      const liveUrl = pages.get(targetId)?.url ?? "about:blank";
      if (params.expression.includes("return { url: location.href, readyState: document.readyState, fields }")) {
        if (liveUrl === bgUrl) return { result: { value: { url: bgUrl, readyState: "complete", fields: draftFields } } };
        return { result: { value: { url: liveUrl, readyState: "complete", fields: [] } } };
      }
      if (params.expression.includes("const DRAFT = ")) {
        restoreCalls.push({ targetId, liveUrl });
        const match = /const DRAFT = (\{.*?\});/s.exec(params.expression);
        const parsed = match ? JSON.parse(match[1]) : { url: "", fields: [] };
        if (liveUrl !== parsed.url) {
          return { result: { value: { status: "url_mismatch", currentUrl: liveUrl, readyState: "complete" } } };
        }
        for (const f of parsed.fields) applied.push([f.id, f.value]);
        return { result: { value: { status: "applied", restored: parsed.fields.length, matched: parsed.fields.length, matchedIndices: parsed.fields.map((_, i) => i), readyState: "complete" } } };
      }
    }
    return origSend(method, params, sessionId);
  };

  // Seed two tabs: background tab with form draft, then foreground tab active.
  const bg = await host.request({ op: "open", url: bgUrl });
  const fg = await host.request({ op: "open", url: fgUrl });
  await host.stop();
  const savedBefore = JSON.parse(await readFile(path.join(root, "tabs.json"), "utf8"));
  assert.equal(savedBefore.tabs.find(x => x.tab_id === bg.tab_id)?.form_draft?.fields?.[0]?.value, draftText);

  // 1. Restart #1: background tab stays deferred on about:blank. Advance 35s (>30s) with intermediate reconciles & saves.
  t.mock.timers.enable({ apis: ["setTimeout"] });
  try {
    await host.start();
    assert.equal(host.deferredRestoreTabs.has(bg.tab_id), true, "background tab must restore lazily as deferred");
    assert.equal(host.formDraftRestoreTasks.has(bg.tab_id), false, "unloaded background tab must not start form-draft restore timer");
    for (let s = 0; s < 35; s++) {
      t.mock.timers.tick(1000);
      await Promise.resolve();
      await Promise.resolve();
    }
    await host.reconcile({ readOnly: true });
    await host.save();
    assert.equal(restoreCalls.filter(c => c.liveUrl === "about:blank").length, 0, "must never poll form-draft restore against unloaded about:blank");
    assert.equal(host.formDrafts.pendingFor(bg.tab_id)?.fields?.[0]?.value, draftText, "pending draft survives >30s while background tab stays unloaded");
    assert.equal(
      JSON.parse(await readFile(path.join(root, "tabs.json"), "utf8")).tabs.find(x => x.tab_id === bg.tab_id)?.form_draft?.fields?.[0]?.value,
      draftText,
      "tabs.json keeps form_draft across >30s while background tab stays unloaded",
    );

    // 2. Restart #2 before the background tab is ever opened: draft survives a second restart intact.
    await host.stop();
    assert.equal(
      JSON.parse(await readFile(path.join(root, "tabs.json"), "utf8")).tabs.find(x => x.tab_id === bg.tab_id)?.form_draft?.fields?.[0]?.value,
      draftText,
      "stop() before opening background tab preserves form_draft in tabs.json",
    );
    await host.start();
    assert.equal(host.deferredRestoreTabs.has(bg.tab_id), true, "background tab stays deferred after second restart");
    assert.equal(host.formDraftRestoreTasks.has(bg.tab_id), false, "second restart still does not start timer before wake");
    for (let s = 0; s < 35; s++) {
      t.mock.timers.tick(1000);
      await Promise.resolve();
      await Promise.resolve();
    }
    assert.equal(host.formDrafts.pendingFor(bg.tab_id)?.fields?.[0]?.value, draftText, "pending draft survives second restart + >30s");

    // Wake the background tab via show_tab -> timer starts only now and restores the draft!
    await host.request({ op: "show_tab", tab_id: bg.tab_id, generation: host.generation });
    for (let i = 0; i < 10 && applied.length === 0; i++) {
      t.mock.timers.tick(100);
      await Promise.resolve();
      await Promise.resolve();
    }
    assert.deepEqual(applied, [["draft-field", draftText]], "opening deferred tab after second restart + >30s restores draft");
    assert.equal(host.formDrafts.pendingFor(bg.tab_id), null, "pending draft clears once restored");

    // 3. Tab closed while still unloaded -> text gone.
    await host.request({ op: "show_tab", tab_id: fg.tab_id, generation: host.generation });
    await host.stop();
    await host.start();
    assert.equal(host.deferredRestoreTabs.has(bg.tab_id), true);
    assert.equal(host.formDrafts.pendingFor(bg.tab_id)?.fields?.[0]?.value, draftText);
    await host.request({ op: "close", tab_id: bg.tab_id, generation: host.generation });
    assert.equal(host.formDrafts.pendingFor(bg.tab_id), null, "closing deferred tab clears pending draft");
    assert.equal(host.formDrafts.tabs.has(bg.tab_id), false, "closing deferred tab removes draft entry");
    await host.save();
    assert.equal(JSON.parse(await readFile(path.join(root, "tabs.json"), "utf8")).tabs.find(x => x.tab_id === bg.tab_id), undefined);

    // 4. Deferred tab navigated to a different address -> old draft dropped, as today.
    const bg2 = await host.request({ op: "open", url: bgUrl });
    await host.request({ op: "show_tab", tab_id: fg.tab_id, generation: host.generation });
    await host.stop();
    await host.start();
    assert.equal(host.deferredRestoreTabs.has(bg2.tab_id), true);
    assert.equal(host.formDrafts.pendingFor(bg2.tab_id)?.fields?.[0]?.value, draftText);
    await host.request({ op: "navigate", tab_id: bg2.tab_id, generation: host.generation, url: otherUrl });
    await host.save();
    assert.equal(host.formDrafts.pendingFor(bg2.tab_id), null, "navigating deferred tab to another address drops old draft");
    assert.equal(JSON.parse(await readFile(path.join(root, "tabs.json"), "utf8")).tabs.find(x => x.tab_id === bg2.tab_id)?.form_draft, undefined);

    // 5. Protected Vault value stays excluded even while deferred across restart.
    host.protection = { values: [draftText], unknown: false };
    assert.equal(host.formDrafts.restoreTab("host-tab-vault-check", { form_draft: { url: bgUrl, fields: draftFields } }, host.protection.values), false, "protected Vault value stays excluded");
  } finally {
    t.mock.timers.reset();
  }
}));

test("Row 3067: quarantined and web_bot_auth held-back tabs keep form drafts until resumed, then restore on load", { timeout: 10000 }, async (t) => using(async ({ host, connection, pages }, root) => {
  const qUrl = "https://quarantine.example.test/form";
  const wbaUrl = "https://wba.example.test/form";
  const qDraft = [{ tag: "textarea", type: "", id: "q-box", name: "", formIndex: -1, index: 0, defaultValue: "", value: "Quarantined draft" }];
  const wbaDraft = [{ tag: "textarea", type: "", id: "wba-box", name: "", formIndex: -1, index: 0, defaultValue: "", value: "WBA draft" }];
  const applied = [];
  const origSend = connection.send;
  connection.send = async (method, params, sessionId) => {
    if (method === "Runtime.evaluate" && typeof params?.expression === "string") {
      const targetId = typeof sessionId === "string" ? sessionId.replace(/^session-/, "") : "";
      const liveUrl = pages.get(targetId)?.url ?? "about:blank";
      if (params.expression.includes("return { url: location.href, readyState: document.readyState, fields }")) {
        return { result: { value: { url: liveUrl, readyState: "complete", fields: [] } } };
      }
      if (params.expression.includes("const DRAFT = ")) {
        const match = /const DRAFT = (\{.*?\});/s.exec(params.expression);
        const parsed = match ? JSON.parse(match[1]) : { url: "", fields: [] };
        if (liveUrl !== parsed.url) return { result: { value: { status: "url_mismatch", currentUrl: liveUrl, readyState: "complete" } } };
        for (const f of parsed.fields) applied.push([f.id, f.value]);
        return { result: { value: { status: "applied", restored: parsed.fields.length, matched: parsed.fields.length, matchedIndices: parsed.fields.map((_, i) => i), readyState: "complete" } } };
      }
    }
    return origSend(method, params, sessionId);
  };

  await host.stop();
  await writeFile(path.join(root, "tabs.json"), JSON.stringify({
    generation: 2,
    active_tab_id: "host-tab-q1",
    last_crash_at_ms: Date.now(),
    rapid_crashes: 1,
    tabs: [
      { tab_id: "host-tab-q1", url: qUrl, title: "Q", form_draft: { url: qUrl, fields: qDraft } },
      { tab_id: "host-tab-wba1", url: wbaUrl, title: "WBA", web_bot_auth: true, web_bot_auth_project_id: "proj-1", form_draft: { url: wbaUrl, fields: wbaDraft } },
    ],
  }));
  host.pendingCrashExit = { cause: "browser_crashed_sigsegv", signal: "SIGSEGV" };

  t.mock.timers.enable({ apis: ["setTimeout"] });
  try {
    await host.start();
    assert.equal(host.quarantinedRestoreUrls.has("host-tab-q1"), true);
    assert.equal(host.webBotAuthRestoreUrls.has("host-tab-wba1"), true);
    assert.equal(host.formDraftRestoreTasks.has("host-tab-q1"), false);
    assert.equal(host.formDraftRestoreTasks.has("host-tab-wba1"), false);
    for (let s = 0; s < 35; s++) {
      t.mock.timers.tick(1000);
      await Promise.resolve();
    }
    assert.equal(host.formDrafts.pendingFor("host-tab-q1")?.fields?.[0]?.value, "Quarantined draft");
    assert.equal(host.formDrafts.pendingFor("host-tab-wba1")?.fields?.[0]?.value, "WBA draft");

    await host.resumeQuarantinedRestore("host-tab-q1");
    await host.resumeWebBotAuthRestore("host-tab-wba1", { allowUnsigned: true });
    for (let i = 0; i < 10 && applied.length < 2; i++) {
      t.mock.timers.tick(100);
      await Promise.resolve();
      await Promise.resolve();
    }
    assert.deepEqual(applied.sort((a, b) => a[0].localeCompare(b[0])), [
      ["q-box", "Quarantined draft"],
      ["wba-box", "WBA draft"],
    ]);
  } finally {
    t.mock.timers.reset();
  }
}));

test("Row 3067: slow page answering after 12s keeps form draft until load completes, while complete page with no matching field gives up", { timeout: 10000 }, async (t) => using(async ({ host, connection, pages }, root) => {
  const fgSlowUrl = "https://slow.example.test/fg-form";
  const bgSlowUrl = "https://slow.example.test/bg-form";
  const noFieldUrl = "https://slow.example.test/empty";
  const fgDraft = [{ tag: "textarea", type: "", id: "fg-note", name: "", formIndex: -1, index: 0, defaultValue: "", value: "Slow front draft" }];
  const bgDraft = [{ tag: "textarea", type: "", id: "bg-note", name: "", formIndex: -1, index: 0, defaultValue: "", value: "Slow bg draft" }];
  const emptyDraft = [{ tag: "textarea", type: "", id: "gone-note", name: "", formIndex: -1, index: 0, defaultValue: "", value: "Missing field draft" }];

  // Per-URL simulated load phase: "blank" -> "loading" -> "complete"
  const loadPhaseByUrl = new Map([
    [fgSlowUrl, { url: "about:blank", readyState: "loading" }],
    [bgSlowUrl, { url: "about:blank", readyState: "loading" }],
    [noFieldUrl, { url: noFieldUrl, readyState: "complete" }],
  ]);
  const applied = [];
  const origSend = connection.send;
  connection.send = async (method, params, sessionId) => {
    if (method === "Runtime.evaluate" && typeof params?.expression === "string") {
      const targetId = typeof sessionId === "string" ? sessionId.replace(/^session-/, "") : "";
      const targetUrl = pages.get(targetId)?.url ?? "about:blank";
      const sim = loadPhaseByUrl.get(targetUrl);
      const liveUrl = sim ? sim.url : targetUrl;
      const readyState = sim ? sim.readyState : "complete";
      if (params.expression.includes("return { url: location.href, readyState: document.readyState, fields }")) {
        return { result: { value: { url: liveUrl, readyState, fields: [] } } };
      }
      if (params.expression.includes("const DRAFT = ")) {
        const match = /const DRAFT = (\{.*?\});/s.exec(params.expression);
        const parsed = match ? JSON.parse(match[1]) : { url: "", fields: [] };
        if (liveUrl !== parsed.url) {
          return { result: { value: { status: "url_mismatch", currentUrl: liveUrl, readyState } } };
        }
        if (readyState === "loading") {
          return { result: { value: { status: "loading", readyState } } };
        }
        if (liveUrl === noFieldUrl) {
          return { result: { value: { status: "no_match", restored: 0, matched: 0, matchedIndices: [], readyState } } };
        }
        for (const f of parsed.fields) applied.push([f.id, f.value]);
        return { result: { value: { status: "applied", restored: parsed.fields.length, matched: parsed.fields.length, matchedIndices: parsed.fields.map((_, i) => i), readyState } } };
      }
    }
    return origSend(method, params, sessionId);
  };

  await host.stop();
  await writeFile(path.join(root, "tabs.json"), JSON.stringify({
    generation: 2,
    active_tab_id: "host-tab-slow-fg",
    tabs: [
      { tab_id: "host-tab-slow-fg", url: fgSlowUrl, title: "Slow FG", form_draft: { url: fgSlowUrl, fields: fgDraft } },
      { tab_id: "host-tab-slow-bg", url: bgSlowUrl, title: "Slow BG", form_draft: { url: bgSlowUrl, fields: bgDraft } },
    ],
  }));

  t.mock.timers.enable({ apis: ["setTimeout"] });
  const advanceMs = async (ms) => {
    for (let elapsed = 0; elapsed < ms; elapsed += 100) {
      t.mock.timers.tick(100);
      for (let m = 0; m < 6; m++) await Promise.resolve();
    }
  };
  try {
    await host.start();
    const frames = new Map();
    host.browser.currentPageFrame = tid => frames.get(tid) ?? null;
    const fgTarget = host.tabs.get("host-tab-slow-fg").target_id;
    const bgTarget = host.tabs.get("host-tab-slow-bg").target_id;

    // Front tab starts slow: 6s still about:blank, then 6s readyState="loading" (12s total, past old ~8.5s limit).
    await advanceMs(6000);
    assert.equal(host.formDrafts.pendingFor("host-tab-slow-fg")?.fields?.[0]?.value, "Slow front draft", "front draft stays pending while slow server is still at about:blank (6s)");

    loadPhaseByUrl.set(fgSlowUrl, { url: fgSlowUrl, readyState: "loading" });
    await advanceMs(6000);
    assert.equal(host.formDrafts.pendingFor("host-tab-slow-fg")?.fields?.[0]?.value, "Slow front draft", "front draft stays pending while slow server is still loading at 12s");

    // Server finishes after 12s -> load event fires -> draft restores immediately!
    loadPhaseByUrl.set(fgSlowUrl, { url: fgSlowUrl, readyState: "complete" });
    frames.set(fgTarget, { connection, sessionId: `session-${fgTarget}`, frame: { loaderId: "fg-doc-complete", url: fgSlowUrl } });
    host.browser.onDocumentCommitted?.(fgTarget, "fg-doc-complete", `session-${fgTarget}`, fgSlowUrl);
    host.browser.onDocumentLoaded?.(fgTarget, "fg-doc-complete", `session-${fgTarget}`);
    await advanceMs(500);
    assert.ok(applied.some(([id, v]) => id === "fg-note" && v === "Slow front draft"), "front draft restores once slow server answers after 12s");
    assert.equal(host.formDrafts.pendingFor("host-tab-slow-fg"), null);

    // Now wake background tab, whose server ALSO takes 12s after show_tab!
    await host.request({ op: "show_tab", tab_id: "host-tab-slow-bg", generation: host.generation });
    await advanceMs(6000);
    loadPhaseByUrl.set(bgSlowUrl, { url: bgSlowUrl, readyState: "loading" });
    await advanceMs(6000);
    assert.equal(host.formDrafts.pendingFor("host-tab-slow-bg")?.fields?.[0]?.value, "Slow bg draft", "woken background tab draft stays pending across 12s slow load");

    loadPhaseByUrl.set(bgSlowUrl, { url: bgSlowUrl, readyState: "complete" });
    frames.set(bgTarget, { connection, sessionId: `session-${bgTarget}`, frame: { loaderId: "bg-doc-complete", url: bgSlowUrl } });
    host.browser.onDocumentCommitted?.(bgTarget, "bg-doc-complete", `session-${bgTarget}`, bgSlowUrl);
    host.browser.onDocumentLoaded?.(bgTarget, "bg-doc-complete", `session-${bgTarget}`);
    await advanceMs(500);
    assert.ok(applied.some(([id, v]) => id === "bg-note" && v === "Slow bg draft"), "woken background draft restores once slow server answers after 12s");
    assert.equal(host.formDrafts.pendingFor("host-tab-slow-bg"), null);

    // Complete page with NO matching field gives up after bounded post-load retries.
    await host.stop();
    await writeFile(path.join(root, "tabs.json"), JSON.stringify({
      generation: 3,
      active_tab_id: "host-tab-no-field",
      tabs: [
        { tab_id: "host-tab-no-field", url: noFieldUrl, title: "Empty", form_draft: { url: noFieldUrl, fields: emptyDraft } },
      ],
    }));
    await host.start();
    await advanceMs(5000);
    assert.equal(host.formDrafts.pendingFor("host-tab-no-field"), null, "complete page with no matching field gives up pending restore");
  } finally {
    t.mock.timers.reset();
  }
}));

test("Row 3067: unreachable server error page keeps form draft across a second restart until Reload succeeds, and drops if navigated elsewhere", { timeout: 10000 }, async (t) => using(async ({ host, connection, pages }, root) => {
  const formUrl = "http://127.0.0.1:41999/offline-form";
  const otherUrl = "https://other.example.test/elsewhere";
  const errorUrl = "chrome-error://chromewebdata/";
  const draftText = "Typed before server went down";
  const draftFields = [{ tag: "textarea", type: "", id: "offline-box", name: "", formIndex: -1, index: 0, defaultValue: "", value: draftText }];

  let serverUp = false;
  const applied = [];
  const frames = new Map();
  const bindFrames = () => { host.browser.currentPageFrame = tid => frames.get(tid) ?? null; };
  const origSend = connection.send;
  connection.send = async (method, params, sessionId) => {
    if (method === "Runtime.evaluate" && typeof params?.expression === "string") {
      const targetId = typeof sessionId === "string" ? sessionId.replace(/^session-/, "") : "";
      const targetUrl = pages.get(targetId)?.url ?? "about:blank";
      const pageHref = targetUrl === formUrl && !serverUp ? errorUrl : targetUrl;
      if (params.expression.includes("return { url: location.href, readyState: document.readyState, fields }")) {
        return { result: { value: { url: pageHref, readyState: "complete", fields: [] } } };
      }
      if (params.expression.includes("const DRAFT = ")) {
        const match = /const DRAFT = (\{.*?\});/s.exec(params.expression);
        const parsed = match ? JSON.parse(match[1]) : { url: "", fields: [] };
        if (pageHref !== parsed.url) {
          return { result: { value: { status: "url_mismatch", currentUrl: pageHref, readyState: "complete" } } };
        }
        for (const f of parsed.fields) applied.push([f.id, f.value]);
        return { result: { value: { status: "applied", restored: parsed.fields.length, matched: parsed.fields.length, matchedIndices: parsed.fields.map((_, i) => i), readyState: "complete" } } };
      }
    }
    return origSend(method, params, sessionId);
  };

  await host.stop();
  await writeFile(path.join(root, "tabs.json"), JSON.stringify({
    generation: 2,
    active_tab_id: "host-tab-offline",
    tabs: [
      { tab_id: "host-tab-offline", url: formUrl, title: "Offline Form", form_draft: { url: formUrl, fields: draftFields } },
    ],
  }));

  t.mock.timers.enable({ apis: ["setTimeout"] });
  try {
    // Restart #1 while server is DOWN: Chrome commits chrome-error://chromewebdata/ with unreachableUrl = formUrl.
    await host.start();
    bindFrames();
    let targetId = host.tabs.get("host-tab-offline").target_id;
    frames.set(targetId, {
      connection,
      sessionId: `session-${targetId}`,
      frame: { loaderId: "err-doc-1", url: errorUrl, unreachableUrl: formUrl },
    });
    host.browser.onDocumentCommitted?.(targetId, "err-doc-1", `session-${targetId}`, errorUrl);
    host.browser.onDocumentLoaded?.(targetId, "err-doc-1", `session-${targetId}`);
    for (let s = 0; s < 15; s++) {
      t.mock.timers.tick(1000);
      await Promise.resolve();
      await Promise.resolve();
    }
    await host.reconcile({ readOnly: true });
    await host.save();
    assert.equal(host.tabs.get("host-tab-offline")?.url, formUrl, "error page must not overwrite tab.url with chrome-error://");
    assert.equal(host.formDrafts.pendingFor("host-tab-offline")?.fields?.[0]?.value, draftText, "error page must keep form draft pending");
    assert.equal(
      JSON.parse(await readFile(path.join(root, "tabs.json"), "utf8")).tabs.find(x => x.tab_id === "host-tab-offline")?.form_draft?.fields?.[0]?.value,
      draftText,
      "tabs.json keeps form_draft while tab is on Chrome error page",
    );

    // Restart #2 while server is STILL DOWN: stop() snapshots against error page, must NOT drop draft.
    await host.stop();
    const savedBetween = JSON.parse(await readFile(path.join(root, "tabs.json"), "utf8"));
    assert.equal(savedBetween.tabs.find(x => x.tab_id === "host-tab-offline")?.url, formUrl);
    assert.equal(savedBetween.tabs.find(x => x.tab_id === "host-tab-offline")?.form_draft?.fields?.[0]?.value, draftText, "second restart while server is down preserves draft");

    await host.start();
    bindFrames();
    targetId = host.tabs.get("host-tab-offline").target_id;
    frames.set(targetId, {
      connection,
      sessionId: `session-${targetId}`,
      frame: { loaderId: "err-doc-2", url: errorUrl, unreachableUrl: formUrl },
    });
    host.browser.onDocumentCommitted?.(targetId, "err-doc-2", `session-${targetId}`, errorUrl);
    for (let s = 0; s < 5; s++) {
      t.mock.timers.tick(1000);
      await Promise.resolve();
      await Promise.resolve();
    }
    assert.equal(host.formDrafts.pendingFor("host-tab-offline")?.fields?.[0]?.value, draftText, "draft stays pending after second restart on error page");

    // Server comes back UP and person reloads the tab -> draft restores!
    serverUp = true;
    frames.set(targetId, {
      connection,
      sessionId: `session-${targetId}`,
      frame: { loaderId: "live-doc-1", url: formUrl },
    });
    host.browser.onDocumentCommitted?.(targetId, "live-doc-1", `session-${targetId}`, formUrl);
    host.browser.onDocumentLoaded?.(targetId, "live-doc-1", `session-${targetId}`);
    for (let i = 0; i < 10 && (applied.length === 0 || host.formDrafts.pendingFor("host-tab-offline") !== null); i++) {
      t.mock.timers.tick(100);
      for (let m = 0; m < 6; m++) await Promise.resolve();
    }
    assert.deepEqual(applied, [["offline-box", draftText]], "reloading after server returns restores saved draft");
    assert.equal(host.formDrafts.pendingFor("host-tab-offline"), null);

    // Navigating away from an error page to a DIFFERENT address drops the draft.
    serverUp = false;
    await host.stop();
    await writeFile(path.join(root, "tabs.json"), JSON.stringify({
      generation: 4,
      active_tab_id: "host-tab-offline",
      tabs: [
        { tab_id: "host-tab-offline", url: formUrl, title: "Offline Form", form_draft: { url: formUrl, fields: draftFields } },
      ],
    }));
    await host.start();
    bindFrames();
    targetId = host.tabs.get("host-tab-offline").target_id;
    frames.set(targetId, {
      connection,
      sessionId: `session-${targetId}`,
      frame: { loaderId: "err-doc-3", url: errorUrl, unreachableUrl: formUrl },
    });
    host.browser.onDocumentCommitted?.(targetId, "err-doc-3", `session-${targetId}`, errorUrl);
    assert.equal(host.formDrafts.pendingFor("host-tab-offline")?.fields?.[0]?.value, draftText);
    await host.request({ op: "navigate", tab_id: "host-tab-offline", generation: host.generation, url: otherUrl });
    await host.save();
    assert.equal(host.formDrafts.pendingFor("host-tab-offline"), null, "navigating away from error page to another address drops draft");
    assert.equal(JSON.parse(await readFile(path.join(root, "tabs.json"), "utf8")).tabs.find(x => x.tab_id === "host-tab-offline")?.form_draft, undefined);
  } finally {
    t.mock.timers.reset();
  }
}));

test("Row 2372: background <video> pauses and freezes while an in-flight foreground request keeps host.running > 0, and background <audio> keeps playing", () => using(async ({ host, sent, connection }) => {
  const prevMirror = process.env.CHARIOX_KERNEL_BROWSER_MIRROR;
  process.env.CHARIOX_KERNEL_BROWSER_MIRROR = "1";
  try {
  const videoTab = await host.request({ op: "open", url: "https://video.example/clip" });
  const musicTab = await host.request({ op: "open", url: "https://music.example/radio" });
  const fgTab = await host.request({ op: "open", url: "https://fg.example/home" });
  const videoEntry = host.tabs.get(videoTab.tab_id);
  const musicEntry = host.tabs.get(musicTab.tab_id);
  const fgEntry = host.tabs.get(fgTab.tab_id);
  videoEntry.audible = true;
  musicEntry.audible = true;
  host.activeTarget = fgEntry.target_id;

  let videoPaused = false;
  let audioPaused = false;
  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sessionId) => {
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("querySelectorAll('video")) {
      sent.push({ method, params, sessionId });
      if (sessionId === `session-${videoEntry.target_id}`) {
        const paused = videoPaused ? 0 : 1;
        videoPaused = true;
        return { result: { value: { paused, pausedAudible: paused, audioPlaying: 0 } } };
      }
      if (sessionId === `session-${musicEntry.target_id}`) {
        return { result: { value: { paused: 0, pausedAudible: 0, audioPlaying: 1 } } };
      }
      return { result: { value: { paused: 0, pausedAudible: 0, audioPlaying: 0 } } };
    }
    return origSend(method, params, sessionId);
  };

  // Simulate phone v3 tab switch: viewer rests the old tab's mirror stream (command.flush -> noteHidden)
  // while holding an active parked mirror_next on the foreground tab (so host.running >= 1).
  let renderReleased = 0;
  let bgLeaseReleased = 0;
  const hiddenStream = host.mirror.v2.stream({
    id: "mirror-bg-video",
    scope: "terminal:phone",
    audience: "owner",
    tab_id: videoTab.tab_id,
    expires: Date.now() + 60_000,
    policy: null,
    releaseRender: async () => { renderReleased += 1; },
  });
  host.mirror.streams.set(hiddenStream.id, hiddenStream);
  // Also attach a live region video display tied to hiddenStream: hiding the parent mirror stream must
  // stop treating that region display as an active viewer of the background tab.
  host.displays.set("region-bg-video", {
    subscription_id: "region-bg-video",
    tab_id: videoTab.tab_id,
    source_kind: "region",
    parked: false,
    expires: Date.now() + 60_000,
    regionTarget: { kind: "region", mirror_subscription_id: hiddenStream.id },
    close: async () => {},
  });
  host.backgroundHolds.set(videoEntry.target_id, {
    pending: null,
    lease: { release: async () => { bgLeaseReleased += 1; } },
    tabId: videoTab.tab_id,
    usedAt: Date.now(),
  });
  host.mirror.streams.set("mirror-fg", { id: "mirror-fg", tab_id: fgTab.tab_id, scope: "terminal:phone" });

  // Park a real foreground request through host.handle() so host.running > 0 throughout.
  let releaseFgReq;
  const origRequest = host.request.bind(host);
  host.request = async (params, options) => {
    if (params.op === "wait" && params.tab_id === fgTab.tab_id) {
      await new Promise(resolve => { releaseFgReq = resolve; });
      return { ok: true };
    }
    return origRequest(params, options);
  };
  const fgPoll = host.handle({
    id: "wait-fg",
    method: "host.browser",
    params: { op: "wait", tab_id: fgTab.tab_id, generation: host.generation },
  });
  await new Promise(resolve => setTimeout(resolve, 10));
  assert.ok(host.running >= 1, "in-flight foreground request keeps host.running > 0");

  try {
    // Viewer hides videoTab (mirror2.rest -> flush -> noteHidden).
    host.mirror.v2.noteHidden(hiddenStream);
    assert.equal(host.isTabWatched(videoTab.tab_id), false, "hidden mirror stream and its region display no longer mark tab watched");
    assert.equal(host.backgroundHolds.has(videoEntry.target_id), false, "viewer-only background hold releases immediately on hide");
    assert.ok(host.tabUnwatchedAt.has(videoTab.tab_id), "unwatched clock starts immediately on hide");
    host.noteTabUnwatched(musicTab.tab_id);

    await new Promise(resolve => setTimeout(resolve, 55));
    await host.freezeIdleShown();

    assert.equal(videoPaused, true, "hidden background <video> pauses while foreground request keeps host.running > 0");
    assert.equal(host.frozenTargets.has(videoEntry.target_id), true, "paused background video tab freezes while Browser runs");
    assert.equal(videoEntry.audible, false, "paused background video clears audible");
    assert.equal(renderReleased, 1, "hidden mirror render hold is released");
    assert.equal(bgLeaseReleased, 1, "background renderer hold lease was released");

    assert.equal(audioPaused, false, "background <audio> is never paused");
    assert.equal(host.frozenTargets.has(musicEntry.target_id), false, "background <audio> tab stays unfrozen");
    assert.equal(musicEntry.audible, true, "background <audio> tab stays audible");
    assert.equal(host.frozenTargets.has(fgEntry.target_id), false, "watched foreground tab stays active");

    // Switching back to the frozen video tab wakes it cleanly.
    await host.request({ op: "show_tab", tab_id: videoTab.tab_id, generation: host.generation });
    assert.equal(host.frozenTargets.has(videoEntry.target_id), false, "show_tab wakes previously frozen background video tab");
  } finally {
    releaseFgReq?.();
    await fgPoll;
  }
  } finally {
    if (prevMirror === undefined) delete process.env.CHARIOX_KERNEL_BROWSER_MIRROR;
    else process.env.CHARIOX_KERNEL_BROWSER_MIRROR = prevMirror;
  }
}, { shownIdleMs: 60_000, unwatchedMediaPauseMs: 25, backgroundFreezeMs: 60_000 }));

test("Row 2372: in-flight request on one background tab protects only that tab while another background video pauses", () => using(async ({ host, connection }) => {
  const busyBg = await host.request({ op: "open", url: "https://video.example/busy" });
  const idleBg = await host.request({ op: "open", url: "https://video.example/idle" });
  const fgTab = await host.request({ op: "open", url: "https://fg.example/active" });
  const busyEntry = host.tabs.get(busyBg.tab_id);
  const idleEntry = host.tabs.get(idleBg.tab_id);
  const fgEntry = host.tabs.get(fgTab.tab_id);
  host.activeTarget = fgEntry.target_id;
  host.mirror.streams.set("mirror-fg", { id: "mirror-fg", tab_id: fgTab.tab_id });

  const pausedSessions = [];
  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sessionId) => {
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("querySelectorAll('video")) {
      pausedSessions.push(sessionId);
      return { result: { value: { paused: 1, pausedAudible: 0, audioPlaying: 0 } } };
    }
    return origSend(method, params, sessionId);
  };

  let releaseBusyReq;
  const origRequest = host.request.bind(host);
  host.request = async (params, options) => {
    if (params.op === "wait" && params.tab_id === busyBg.tab_id) {
      await new Promise(resolve => { releaseBusyReq = resolve; });
      return { ok: true };
    }
    return origRequest(params, options);
  };

  host.noteTabUnwatched(busyBg.tab_id);
  host.noteTabUnwatched(idleBg.tab_id);
  const busyReq = host.handle({
    id: "bg-wait",
    method: "host.browser",
    params: { op: "wait", tab_id: busyBg.tab_id, generation: host.generation },
  });
  await new Promise(resolve => setTimeout(resolve, 45));

  try {
    await host.freezeIdleShown();
    assert.equal(host.frozenTargets.has(idleEntry.target_id), true, "idle background video tab pauses and freezes");
    assert.equal(host.frozenTargets.has(busyEntry.target_id), false, "background tab with in-flight request is protected");
    assert.ok(pausedSessions.includes(`session-${idleEntry.target_id}`));
    assert.ok(!pausedSessions.includes(`session-${busyEntry.target_id}`));
  } finally {
    releaseBusyReq?.();
    await busyReq;
  }
}, { shownIdleMs: 60_000, unwatchedMediaPauseMs: 20, backgroundFreezeMs: 60_000 }));

test("Row 2372: actively watched second-pane background tab stays unfrozen and returning before grace clears hide", () => using(async ({ host, connection }) => {
  const pane2 = await host.request({ op: "open", url: "https://video.example/pane2" });
  const fgTab = await host.request({ op: "open", url: "https://fg.example/main" });
  const pane2Entry = host.tabs.get(pane2.tab_id);
  const fgEntry = host.tabs.get(fgTab.tab_id);
  host.activeTarget = fgEntry.target_id;
  host.mirror.streams.set("mirror-fg", { id: "mirror-fg", tab_id: fgTab.tab_id });

  const pane2Stream = host.mirror.v2.stream({
    id: "mirror-pane2",
    scope: "terminal:desktop-pane2",
    audience: "owner",
    tab_id: pane2.tab_id,
    expires: Date.now() + 60_000,
    policy: null,
  });
  host.mirror.streams.set(pane2Stream.id, pane2Stream);

  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sessionId) => {
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("querySelectorAll('video")) {
      return { result: { value: { paused: 1, pausedAudible: 0, audioPlaying: 0 } } };
    }
    return origSend(method, params, sessionId);
  };

  // Actively watched second pane (hiddenAt === undefined) must never be paused or frozen.
  await new Promise(resolve => setTimeout(resolve, 45));
  await host.freezeIdleShown();
  assert.equal(host.frozenTargets.has(pane2Entry.target_id), false, "watched second-pane background tab stays unfrozen");

  // Brief hide followed by one visible poll (noteAsked) clears hiddenAt and unwatched clock.
  host.mirror.v2.noteHidden(pane2Stream);
  assert.equal(host.isTabWatched(pane2.tab_id), false);
  host.mirror.v2.noteAsked(pane2Stream);
  assert.equal(pane2Stream.hiddenAt, undefined);
  assert.equal(host.isTabWatched(pane2.tab_id), true);
  assert.equal(host.tabUnwatchedAt.has(pane2.tab_id), false);
  await new Promise(resolve => setTimeout(resolve, 45));
  await host.freezeIdleShown();
  assert.equal(host.frozenTargets.has(pane2Entry.target_id), false, "re-shown second-pane tab stays unfrozen");
}, { shownIdleMs: 60_000, unwatchedMediaPauseMs: 20, backgroundFreezeMs: 35 }));

test("Row 2372 review fixes: wakeShown never stalls behind slow background pause, disposed mirror retires immediately without touching frozen renderer, and display_suspend releases hold", () => using(async ({ host, connection }) => {
  const slowBg = await host.request({ op: "open", url: "https://video.example/slow-bg" });
  const fgTab = await host.request({ op: "open", url: "https://fg.example/active" });
  const slowEntry = host.tabs.get(slowBg.tab_id);
  const fgEntry = host.tabs.get(fgTab.tab_id);
  host.activeTarget = fgEntry.target_id;
  host.mirror.streams.set("mirror-fg", { id: "mirror-fg", tab_id: fgTab.tab_id });

  // 1. Slow background Runtime.evaluate(PAUSE_VIDEO_EXPRESSION) must not stall foreground wakeShown().
  let releaseSlowEval;
  let seenEvalOpts = null;
  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sessionId, options) => {
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("querySelectorAll('video")) {
      if (sessionId === `session-${slowEntry.target_id}`) {
        seenEvalOpts = options;
        await new Promise(resolve => { releaseSlowEval = resolve; });
        return { result: { value: { paused: 1, pausedAudible: 0, audioPlaying: 0 } } };
      }
    }
    return origSend(method, params, sessionId, options);
  };
  host.noteTabUnwatched(slowBg.tab_id);
  await new Promise(resolve => setTimeout(resolve, 35));
  const bgMaintenance = host.freezing = host.freezeIdleShown().finally(() => { host.freezing = null; });
  await new Promise(resolve => setTimeout(resolve, 15));
  assert.equal(typeof releaseSlowEval, "function", "background pause evaluation is in flight");

  const t0 = Date.now();
  const safety = setTimeout(() => releaseSlowEval?.(), 250);
  try {
    await host.wakeShown();
  } finally {
    clearTimeout(safety);
  }
  const wakeElapsed = Date.now() - t0;
  assert.ok(wakeElapsed < 100, `wakeShown must not wait for background tab pause/freeze (took ${wakeElapsed} ms)`);
  assert.ok(Number.isFinite(seenEvalOpts?.timeoutMs) && seenEvalOpts.timeoutMs <= 2_000, "PAUSE_VIDEO_EXPRESSION must use a short CDP timeout");

  // 2. Parked resting Mirror2.build()/withinDeadline() must abort immediately as stale/foreign mirror on dispose without calling post-waitDrain CDP.
  const restingStream = host.mirror.v2.stream({
    id: "mirror-resting-bg",
    scope: "terminal:phone",
    audience: "owner",
    tab_id: slowBg.tab_id,
    expires: Date.now() + 60_000,
    policy: null,
    releaseRender: async () => {},
  });
  restingStream.hiddenAt = 1;
  host.mirror.streams.set(restingStream.id, restingStream);
  let postDrainCalled = false;
  let releaseWait;
  const parkedCreditErr = host.mirror.v2.withinDeadline(restingStream, undefined, Date.now() + 10_000, async sig => {
    await new Promise(resolve => { releaseWait = resolve; sig.addEventListener("abort", resolve, { once: true }); });
    if (restingStream.disposed) return null;
    postDrainCalled = true;
    return { wire: 2, sequence: 1 };
  }).then(() => null, err => err);
  // Also test real Mirror2.build() waking out of waitDrain right as dispose(stream) fires: must reject with stale/foreign mirror before calling tiles/refreshFonts/askWheel.
  const restingStream2 = host.mirror.v2.stream({
    id: "mirror-resting-bg-2",
    scope: "terminal:phone",
    audience: "owner",
    tab_id: slowBg.tab_id,
    expires: Date.now() + 60_000,
    policy: host.protection,
    releaseRender: async () => {},
  });
  restingStream2.hiddenAt = 1;
  restingStream2.document_id = slowEntry.document_id;
  restingStream2.issued = 1;
  restingStream2.acked = 1;
  restingStream2.tilesAt = Date.now();
  restingStream2.pageScroll = [0, 0];
  restingStream2.header = { scroll: "[0,0]", focused: "null", focus_visible: "false", selection: "null", fragment: "null", font_failures: "[]", page_wheel: "false", media_playing: "false", snapshot_complete: "true" };
  restingStream2.layoutKey = host.mirror.v2.layoutKey(slowBg.tab_id);
  let tilesCalledOnDisposed = false;
  let releaseWaitDrain;
  const fakeWorld = {
    ref: "w",
    sessionId: `session-${slowEntry.target_id}`,
    connection,
    frame: { loaderId: slowEntry.document_id },
  };
  restingStream2.world = fakeWorld;
  host.mirror.streams.set(restingStream2.id, restingStream2);
  host.browser.documentIdsByTarget ??= new Map();
  host.browser.documentIdsByTarget.set(slowEntry.target_id, slowEntry.document_id);
  host.browser.sessionsByTarget ??= new Map();
  host.browser.sessionsByTarget.set(slowEntry.target_id, fakeWorld.sessionId);
  const origEval = host.mirror.v2.evaluate.bind(host.mirror.v2);
  const origTiles = host.mirror.v2.tiles.bind(host.mirror.v2);
  const origKept = host.mirror.v2.kept.bind(host.mirror.v2);
  host.mirror.v2.kept = s => s === restingStream2 ? { tab: { ...slowEntry }, world: fakeWorld } : origKept(s);
  host.mirror.v2.tiles = async (...args) => {
    if (args[2] === restingStream2) tilesCalledOnDisposed = true;
    return origTiles(...args);
  };
  const emptyDrain = () => ({ ops: [], resources: [], changed: [], loaded: [], sheets: [], opaque: true, scroll: [0, 0], focused: null, focus_visible: false, selection: null, page_wheel: false, media_playing: false, snapshot_complete: true });
  host.mirror.v2.evaluate = async (world, expr, ...rest) => {
    if (world === fakeWorld) {
      if (String(expr).includes("waitDrain(")) {
        await new Promise(resolve => { releaseWaitDrain = resolve; });
        return emptyDrain();
      }
      if (String(expr).includes("drain(")) return emptyDrain();
      return [];
    }
    return origEval(world, expr, ...rest);
  };
  try {
    const parkedBuildErr = host.mirror.v2.build(
      restingStream2,
      { subscription_id: restingStream2.id, generation: host.generation, after_sequence: 1, wait_ms: 5_000 },
      "terminal:phone",
      undefined,
      Date.now() + 5_000,
    ).then(pkt => ({ resolvedPacket: pkt }), err => err);
    await new Promise(resolve => setTimeout(resolve, 20));
    if (typeof releaseWaitDrain !== "function") {
      const early = await Promise.race([parkedBuildErr, new Promise(r => setTimeout(() => r("still-pending"), 50))]);
      assert.fail(`build() did not park in waitDrain; early=${early?.stack ?? JSON.stringify(early)}`);
    }
    host.mirror.drop(restingStream.id);
    host.mirror.drop(restingStream2.id);
    releaseWaitDrain?.();
    releaseSlowEval();
    await bgMaintenance;
    const err1 = await parkedCreditErr;
    const err2 = await parkedBuildErr;
    assert.match(String(err1?.message), /stale or foreign mirror/, "disposed hidden mirror credit must reject immediately with stale/foreign mirror");
    assert.match(String(err2?.message), /stale or foreign mirror/, "disposed hidden mirror build() must reject with stale/foreign mirror after waitDrain");
    assert.equal(postDrainCalled, false, "disposed hidden mirror credit must not continue into post-waitDrain CDP calls");
    assert.equal(tilesCalledOnDisposed, false, "disposed hidden mirror build() must never invoke tiles() on a frozen renderer");
  } finally {
    releaseWait?.();
    releaseWaitDrain?.();
    host.mirror.v2.evaluate = origEval;
    host.mirror.v2.tiles = origTiles;
    host.mirror.v2.kept = origKept;
  }

  // 3. display_suspend (stream.suspended = true) and orphaned region display must count as unwatched and release viewer-only background hold.
  let holdReleased = 0;
  host.backgroundHolds.set(slowEntry.target_id, {
    pending: null,
    lease: { release: async () => { holdReleased += 1; } },
    tabId: slowBg.tab_id,
    usedAt: Date.now(),
  });
  const disp = {
    subscription_id: "disp-susp-1",
    tab_id: slowBg.tab_id,
    source_kind: "whole_page",
    parked: false,
    suspended: false,
    expires: Date.now() + 5_000,
    close: async () => {},
  };
  host.displays.set(disp.subscription_id, disp);
  assert.equal(host.isTabWatched(slowBg.tab_id), true);
  disp.suspended = true;
  assert.equal(host.isTabWatched(slowBg.tab_id), false, "suspended display must not mark tab watched");
  host.releaseViewerBackgroundHold(slowBg.tab_id);
  host.noteTabUnwatched(slowBg.tab_id);
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(host.backgroundHolds.has(slowEntry.target_id), false, "suspended display releases viewer-only background hold");
  assert.equal(holdReleased, 1);

  // Orphaned region display whose parent mirror stream is absent must also not mark tab watched.
  host.displays.set("region-orphan", {
    subscription_id: "region-orphan",
    tab_id: slowBg.tab_id,
    source_kind: "region",
    parked: false,
    suspended: false,
    expires: Date.now() + 60_000,
    regionTarget: { kind: "region", mirror_subscription_id: "missing-parent" },
    close: async () => {},
  });
  assert.equal(host.isTabWatched(slowBg.tab_id), false, "orphaned region display must not mark tab watched");
}, { shownIdleMs: 60_000, unwatchedMediaPauseMs: 20, backgroundFreezeMs: 60_000 }));

test("Row 2372 v3: timed-out background pause or failed idle freeze never fails a concurrent wakeTarget or wakeShown user request", () => using(async ({ host, connection }) => {
  const bg = await host.request({ op: "open", url: "https://video.example/slow-timeout" });
  const fg = await host.request({ op: "open", url: "https://example.test/front" });
  const bgEntry = host.tabs.get(bg.tab_id);
  const fgEntry = host.tabs.get(fg.tab_id);
  host.activeTarget = fgEntry.target_id;
  host.tabUnwatchedAt.set(bg.tab_id, Date.now() - 10_000);
  host.mediaPausedTargets.add(bgEntry.target_id);
  host.frozenTargets.set(bgEntry.target_id, { connection, sessionId: `session-${bgEntry.target_id}`, targetId: bgEntry.target_id });
  // Let pauseUnwatchedMedia actually run against bgEntry by clearing the guards just for the pause pass,
  // while simulating a timed-out Runtime.evaluate(PAUSE_VIDEO_EXPRESSION) racing with a user show_tab on bg.
  host.mediaPausedTargets.delete(bgEntry.target_id);
  host.frozenTargets.delete(bgEntry.target_id);

  let rejectPauseEval;
  let pauseStarted;
  const pauseEvalEntered = new Promise(resolve => { pauseStarted = resolve; });
  let rejectShownFreeze;
  let shownFreezeStarted;
  const shownFreezeEntered = new Promise(resolve => { shownFreezeStarted = resolve; });
  const lifecycleStates = [];
  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sessionId, options) => {
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("querySelectorAll('video')")) {
      pauseStarted();
      return await new Promise((_, reject) => {
        rejectPauseEval = () => reject(Object.assign(new Error("CDP timed out: Runtime.evaluate"), { code: "browser_cdp_timeout" }));
      });
    }
    if (method === "Page.setWebLifecycleState") {
      lifecycleStates.push([sessionId, params.state]);
      if (params.state === "frozen" && sessionId === `session-${fgEntry.target_id}`) {
        shownFreezeStarted();
        return await new Promise((_, reject) => {
          rejectShownFreeze = () => reject(Object.assign(new Error("Target closed during freeze"), { code: "browser_cdp_error" }));
        });
      }
      return {};
    }
    return origSend(method, params, sessionId, options);
  };

  // 1. Background pause times out while the user opens that exact tab via show_tab (wakeTarget).
  const pauseRun = host.pauseUnwatchedMedia();
  await pauseEvalEntered;
  // Also pre-mark as paused/frozen so we prove wakeTarget runs its cleanup & Page.setWebLifecycleState('active') after swallowing the rejection.
  host.mediaPausedTargets.add(bgEntry.target_id);
  host.frozenTargets.set(bgEntry.target_id, { connection, sessionId: `session-${bgEntry.target_id}`, targetId: bgEntry.target_id });
  const userShow = host.handle({
    id: "v3-show-racing-timeout",
    method: "host.browser",
    params: { op: "show_tab", tab_id: bg.tab_id, generation: fg.generation },
  });
  await new Promise(resolve => setTimeout(resolve, 15));
  rejectPauseEval();
  const [showRes] = await Promise.all([userShow, pauseRun]);
  assert.equal(showRes.ok, true, `show_tab must succeed even when background pause times out: ${JSON.stringify(showRes)}`);
  assert.equal(host.mediaPausedTargets.has(bgEntry.target_id), false, "wakeTarget must clear mediaPausedTargets after background error");
  assert.equal(host.frozenTargets.has(bgEntry.target_id), false, "wakeTarget must clear frozenTargets after background error");
  assert.ok(lifecycleStates.some(([s, st]) => s === `session-${bgEntry.target_id}` && st === "active"), "wakeTarget must still send Page.setWebLifecycleState('active')");

  // 2. Active-tab freezeActive() rejects while a foreground request enters handle() -> wakeShown().
  host.activeTarget = fgEntry.target_id;
  host.usedAt = Date.now() - 120_000;
  host.running = 0;
  host.tabUnwatchedAt.delete(bg.tab_id);
  host.mediaPausedTargets.add(bgEntry.target_id);
  const shownRun = host.freezeIdleShown();
  await shownFreezeEntered;
  const fgState = host.handle({
    id: "v3-fg-racing-freeze",
    method: "host.browser",
    params: { op: "state" },
  });
  await new Promise(resolve => setTimeout(resolve, 15));
  rejectShownFreeze();
  const [fgRes] = await Promise.all([fgState, shownRun]);
  assert.equal(fgRes.ok, true, `foreground request must succeed even when freezeActive rejects: ${JSON.stringify(fgRes)}`);
}, { shownIdleMs: 10, unwatchedMediaPauseMs: 20, backgroundFreezeMs: 60_000 }));

test("Row 2372 v4: mirror_hide arriving before show_tab releases a stale viewer backgroundHold immediately so background video pauses on time", () => using(async ({ host, connection }) => {
  const vid = await host.request({ op: "open", url: "https://video.example/r60" });
  const form = await host.request({ op: "open", url: "https://example.test/form" });
  const vidEntry = host.tabs.get(vid.tab_id);

  // Simulate earlier background prewarm of vid (puts vid in backgroundHolds with fresh usedAt),
  // followed by bringing vid to foreground (assertBackground releases lease but leaves entry in backgroundHolds).
  let leaseReleased = 0;
  host.backgroundHolds.set(vidEntry.target_id, {
    pending: null,
    lease: { release: async () => { leaseReleased += 1; } },
    tabId: vid.tab_id,
    usedAt: Date.now(),
  });
  host.activeTarget = vidEntry.target_id;
  host.mirror.streams.set("mirror-vid", { id: "mirror-vid", tab_id: vid.tab_id, hiddenAt: undefined });

  let pausedCalls = 0;
  const frozenSessions = [];
  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sessionId, options) => {
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("querySelectorAll('video')")) {
      assert.equal(sessionId, `session-${vidEntry.target_id}`, "only the background video should be paused");
      pausedCalls += 1;
      return { result: { value: { paused: 1, pausedAudible: 0, audioPlaying: 0 } } };
    }
    if (method === "Page.setWebLifecycleState" && params.state === "frozen") {
      frozenSessions.push(sessionId);
      return {};
    }
    return origSend(method, params, sessionId, options);
  };

  // Exact race ordering: mirror_hide arrives BEFORE show_tab(form) while vid is still activeTarget.
  host.mirror.streams.get("mirror-vid").hiddenAt = 1;
  host.noteMirrorHidden(vid.tab_id);
  assert.equal(host.backgroundHolds.has(vidEntry.target_id), true, "while vid is still activeTarget, noteMirrorHidden returns early");

  // The new foreground viewer watches the form. Only the video is unwatched.
  host.mirror.streams.set("mirror-form", { id: "mirror-form", tab_id: form.tab_id, hiddenAt: undefined });
  // Now show_tab(form) moves vid to background and invokes holdWatchedBackground(vidEntry.target_id).
  const switched = await host.handle({
    id: "v4-show-form",
    method: "host.browser",
    params: { op: "show_tab", tab_id: form.tab_id, generation: form.generation },
  });
  assert.equal(switched.ok, true, JSON.stringify(switched));
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(host.backgroundHolds.has(vidEntry.target_id), false, "holdWatchedBackground must release stale viewer backgroundHold when leaving tab is already unwatched");
  assert.equal(leaseReleased, 1, "stale backgroundHold lease must be released");
  assert.equal(host.tabUnwatchedAt.has(vid.tab_id), true, "tabUnwatchedAt must be stamped immediately on switch away");

  // Once unwatchedMediaPauseMs elapses (far shorter than backgroundIdleMs=60s), pauseUnwatchedMedia pauses & freezes vid immediately.
  await new Promise(resolve => setTimeout(resolve, 40));
  await host.pauseUnwatchedMedia();
  assert.equal(pausedCalls, 1, "background video must pause after unwatchedMediaPauseMs without waiting 30 s for backgroundIdleMs");
  assert.equal(host.frozenTargets.has(vidEntry.target_id), true, "background video tab must freeze immediately");
  assert.ok(frozenSessions.includes(`session-${vidEntry.target_id}`));
}, { shownIdleMs: 60_000, unwatchedMediaPauseMs: 20, backgroundIdleMs: 60_000, backgroundFreezeMs: 60_000 }));

test("Row 2280: unwatched paused video resumes only when a viewer returns, never on agent wake, and never restarts person-paused video", t => using(async ({ host, sent, connection }) => {
  const previousDisplay = process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;
  const previousMirror = process.env.CHARIOX_KERNEL_BROWSER_MIRROR;
  process.env.CHARIOX_KERNEL_BROWSER_DISPLAY = "1";
  process.env.CHARIOX_KERNEL_BROWSER_MIRROR = "1";
  t.after(() => {
    if (previousDisplay === undefined) delete process.env.CHARIOX_KERNEL_BROWSER_DISPLAY; else process.env.CHARIOX_KERNEL_BROWSER_DISPLAY = previousDisplay;
    if (previousMirror === undefined) delete process.env.CHARIOX_KERNEL_BROWSER_MIRROR; else process.env.CHARIOX_KERNEL_BROWSER_MIRROR = previousMirror;
  });

  const opened = await host.request({ op: "open", url: "https://video.example/film" });
  const tabId = opened.tab_id;
  const targetId = host.tabs.get(tabId).target_id;
  host.activeTarget = targetId;

  let mediaPlaying = true;
  let resumeCalls = 0;
  let lastResumeUserGesture = false;
  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sessionId) => {
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("querySelectorAll('video')")) {
      sent.push({ method, params, sessionId });
      const paused = mediaPlaying ? 1 : 0;
      mediaPlaying = false;
      return { result: { value: { paused, pausedAudible: paused, audioPlaying: 0 } } };
    }
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("chariox.unwatchedPausedVideos") && params.expression.includes("delete globalThis[key]")) {
      sent.push({ method, params, sessionId });
      resumeCalls++;
      lastResumeUserGesture = params.userGesture === true;
      mediaPlaying = true;
      return { result: { value: 1 } };
    }
    return origSend(method, params, sessionId);
  };

  const pauseNow = async () => {
    host.noteTabUnwatched(tabId);
    await new Promise(resolve => setTimeout(resolve, 60));
    await host.pauseUnwatchedMedia();
    assert.equal(mediaPlaying, false, "unwatched video is paused");
    assert.equal(host.pausedMedia.has(targetId), true, "host remembers paused video for returning viewer");
  };

  // 1. Agent wakeTarget does NOT resume the video; pausedMedia stays remembered for the viewer.
  await pauseNow();
  await host.wakeTarget(targetId);
  assert.equal(mediaPlaying, false, "agent wake must not resume unwatched paused video");
  assert.equal(resumeCalls, 0);
  assert.equal(host.pausedMedia.has(targetId), true);

  // 2. Rejected mirror_subscribe (stale generation) does NOT resume the video.
  await assert.rejects(() => host.request({ op: "mirror_subscribe", tab_id: tabId, generation: host.generation + 99, wire: 2 }));
  assert.equal(mediaPlaying, false, "rejected subscribe must not resume paused video");
  assert.equal(resumeCalls, 0);

  // 3. Returning viewer via display_subscribe resumes once with userGesture:true and drains pausedMedia.
  const sub = await host.request({ op: "display_subscribe", tab_id: tabId, generation: host.generation, codecs: ["png"], bitrate: 8_000_000, device_scale_factor: 1 });
  assert.equal(mediaPlaying, true, "returning display viewer resumes host-paused video");
  assert.equal(resumeCalls, 1);
  assert.equal(lastResumeUserGesture, true);
  assert.equal(host.pausedMedia.has(targetId), false);

  // 4. Person pauses video themselves, leaves, and returns: pausedCount=0, so nothing resumes.
  mediaPlaying = false;
  await host.request({ op: "unsubscribe", subscription_id: sub.subscription_id, generation: host.generation });
  await new Promise(resolve => setTimeout(resolve, 60));
  await host.pauseUnwatchedMedia();
  assert.equal(host.pausedMedia.has(targetId), false, "person-paused video is not recorded");
  const sub2 = await host.request({ op: "display_subscribe", tab_id: tabId, generation: host.generation, codecs: ["png"], bitrate: 8_000_000, device_scale_factor: 1 });
  assert.equal(mediaPlaying, false, "person-paused video stays paused on viewer return");
  assert.equal(resumeCalls, 1);

  // 5. display_park(true) -> unwatched pause -> display_park(false) resumes the video.
  mediaPlaying = true;
  await host.request({ op: "display_park", subscription_id: sub2.subscription_id, generation: host.generation, parked: true });
  await pauseNow();
  await host.request({ op: "display_park", subscription_id: sub2.subscription_id, generation: host.generation, parked: false });
  assert.equal(mediaPlaying, true, "unparking display resumes host-paused video");
  assert.equal(resumeCalls, 2);

  // 6. Computer desktop viewer (host.computer display_subscribe) resumes activeTab's paused video.
  await host.request({ op: "unsubscribe", subscription_id: sub2.subscription_id, generation: host.generation });
  await pauseNow();
  host.desktopDisplay.subscribe = async () => ({ subscription_id: "desktop-2" });
  const deskReply = await host.handle({ id: 1, method: "host.computer", params: { op: "display_subscribe", codecs: ["png"] } });
  assert.equal(deskReply.ok, true, JSON.stringify(deskReply.error));
  assert.equal(mediaPlaying, true, "returning Computer desktop viewer resumes active tab's paused video");
  assert.equal(resumeCalls, 3);

  // 7. Warm Mirror2 visible poll (noteAsked) resumes a paused video without a fresh subscribe.
  await pauseNow();
  const warmStream = { tab_id: tabId, hiddenAt: 1 };
  host.mirror.v2.noteAsked(warmStream);
  await new Promise(resolve => setTimeout(resolve, 10));
  assert.equal(mediaPlaying, true, "warm Mirror2 return from Home resumes host-paused video");
  assert.equal(resumeCalls, 4);
}, { shownIdleMs: 60_000, unwatchedMediaPauseMs: 40 }));

test("Row 2285 v6: leaving active tab (left:true) stops capture immediately, freezes silent tab via event-driven timer, and wakes on mirror shown", () => using(async ({ host, sent, connection }) => {
  const opened = await host.request({ op: "open", url: "https://example.test/front" });
  const tabId = opened.tab_id;
  const targetId = host.tabs.get(tabId).target_id;
  host.activeTarget = targetId;

  let compositorClosed = 0;
  let regionScreencastClosed = 0;
  host.compositors.set(tabId, { document: opened.tabs[0].document_id, policy: host.protection, ready: Promise.resolve(), source: { close: async () => { compositorClosed++; } } });
  host.regionScreencasts = new Map([[tabId, { source: { close: async () => { regionScreencastClosed++; } } }]]);

  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sessionId) => {
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("querySelectorAll('video')")) {
      return { result: { type: "object", value: { paused: 0, pausedAudible: 0, audioPlaying: 0, liveStreamPlaying: 0 } } };
    }
    return origSend(method, params, sessionId);
  };

  // Mark stream left (as mirror_next flush:true, left:true does on Home / lit lock).
  const stream = { id: "m-front", tab_id: tabId, hiddenAt: 1, left: true };
  host.mirror.streams.set("m-front", stream);
  host.noteMirrorHidden(tabId);
  await new Promise(resolve => setTimeout(resolve, 10));

  assert.equal(compositorClosed, 1, "leaving active tab stops compositor screencast immediately");
  assert.equal(regionScreencastClosed, 1, "leaving active tab stops region screencast immediately");
  assert.ok(host.tabUnwatchedAt.has(tabId), "noteMirrorHidden stamps left activeTarget as unwatched");

  // Event-driven timer freezes the unwatched active tab around shownIdleMs without needing the 5s poll.
  await new Promise(resolve => setTimeout(resolve, 140));
  assert.ok(host.frozenTargets.has(targetId), "unwatched active tab freezes promptly via event-driven timer");

  // Returning to the kept-warm mirror stream wakes the tab immediately.
  stream.hiddenAt = undefined;
  stream.left = false;
  host.onMirrorStreamShown(tabId);
  await new Promise(resolve => setTimeout(resolve, 25));
  assert.equal(host.frozenTargets.has(targetId), false, "onMirrorStreamShown wakes frozen active tab");
  const states = sent.filter(c => c.method === "Page.setWebLifecycleState").map(c => c.params.state);
  assert.deepEqual(states, ["frozen", "active"]);
}, { shownIdleMs: 60, unwatchedMediaPauseMs: 20, backgroundFreezeMs: 60 }));

test("Row 2285 + 1826: each signal in turn on activeTarget (dark stays alive; Home/lit-lock rests silent page while sound keeps playing in all three cases)", () => using(async ({ host, connection }) => {
  const silentOpen = await host.request({ op: "open", url: "https://silent.example/" });
  const musicOpen = await host.request({ op: "open", url: "https://music.example/" });
  const silentId = silentOpen.tab_id;
  const musicId = musicOpen.tab_id;
  const silentTarget = host.tabs.get(silentId).target_id;
  const musicTarget = host.tabs.get(musicId).target_id;
  host.tabs.get(musicId).audible = true;

  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sessionId) => {
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("querySelectorAll('video')")) {
      if (sessionId === `session-${musicTarget}`) {
        return { result: { type: "object", value: { paused: 0, pausedAudible: 0, audioPlaying: 1, liveStreamPlaying: 0 } } };
      }
      return { result: { type: "object", value: { paused: 0, pausedAudible: 0, audioPlaying: 0, liveStreamPlaying: 0 } } };
    }
    return origSend(method, params, sessionId);
  };

  // 1. Silent tab on activeTarget: dark screen (plain flush) keeps watched & unfrozen; Home (left:true) freezes; wake thaws.
  host.activeTarget = silentTarget;
  const silentStream = { id: "m-silent", tab_id: silentId, hiddenAt: undefined, left: false };
  host.mirror.streams.set(silentStream.id, silentStream);

  host.mirror.v2.noteHidden(silentStream);
  assert.equal(host.isTabWatched(silentId), true, "dark screen (plain flush) keeps silent activeTarget watched");
  assert.equal(host.watched(), true);
  await new Promise(resolve => setTimeout(resolve, 90));
  await host.freezeIdleShown();
  assert.equal(host.frozenTargets.has(silentTarget), false, "dark screen must not freeze silent activeTarget");

  host.mirror.v2.noteHidden(silentStream, { left: true });
  assert.equal(host.isTabWatched(silentId), false, "Home / lit-lock (left:true) marks silent activeTarget unwatched");
  assert.equal(host.watched(), false);
  await new Promise(resolve => setTimeout(resolve, 90));
  await host.freezeIdleShown();
  assert.equal(host.frozenTargets.has(silentTarget), true, "Home / lit-lock freezes silent activeTarget after shownIdleMs");

  host.mirror.v2.noteAsked(silentStream);
  await new Promise(resolve => setTimeout(resolve, 25));
  assert.equal(silentStream.left, false, "visible poll clears stream.left");
  assert.equal(host.isTabWatched(silentId), true, "visible poll marks tab watched again");
  assert.equal(host.frozenTargets.has(silentTarget), false, "visible poll unfreezes activeTarget");
  host.mirror.streams.delete(silentStream.id);

  // 2. Sound-playing tab on activeTarget: keeps playing and stays unfrozen in dark, lock+dark, Home, and lit-lock.
  host.activeTarget = musicTarget;
  const musicStream = { id: "m-music", tab_id: musicId, hiddenAt: undefined, left: false };
  host.mirror.streams.set(musicStream.id, musicStream);

  host.mirror.v2.noteHidden(musicStream); // dark / lock+dark
  await new Promise(resolve => setTimeout(resolve, 90));
  await host.freezeIdleShown();
  assert.equal(host.frozenTargets.has(musicTarget), false, "sound tab stays unfrozen on dark / lock+dark");

  host.mirror.v2.noteHidden(musicStream, { left: true }); // Home / lit-lock
  await new Promise(resolve => setTimeout(resolve, 90));
  await host.freezeIdleShown();
  assert.equal(host.frozenTargets.has(musicTarget), false, "sound tab keeps playing and stays unfrozen on Home / lit-lock");
  assert.equal(host.audioPlayingTargets.has(musicTarget), true, "sound tab confirmed in audioPlayingTargets");
  host.mirror.streams.delete(musicStream.id);
}, { shownIdleMs: 50, unwatchedMediaPauseMs: 15, backgroundFreezeMs: 50 }));

test("Row 2285 v6: hidden video pauses in cross-origin OOPIF child sessions and is not misclassified as background audio", () => using(async ({ host, sent, connection }) => {
  const opened = await host.request({ op: "open", url: "https://host.example/article" });
  const tabId = opened.tab_id;
  const targetId = host.tabs.get(tabId).target_id;
  const tab = host.tabs.get(tabId);
  tab.audible = true;
  host.activeTarget = targetId;

  const childSession = "oopif-youtube-session-1";
  host.browser.frameSessions = {
    sessionsForTarget: tid => (tid === targetId ? [childSession] : []),
  };

  let childPaused = false;
  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sessionId) => {
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("querySelectorAll('video')")) {
      if (sessionId === childSession) {
        childPaused = true;
        return { result: { type: "object", value: { paused: 1, pausedAudible: 1, audioPlaying: 0, liveStreamPlaying: 0 } } };
      }
      // Top frame sees SecurityError on cross-origin iframe -> 0 paused, 0 audio.
      return { result: { type: "object", value: { paused: 0, pausedAudible: 0, audioPlaying: 0, liveStreamPlaying: 0 } } };
    }
    return origSend(method, params, sessionId);
  };

  host.noteMirrorHidden(tabId);
  await new Promise(resolve => setTimeout(resolve, 90));

  assert.equal(childPaused, true, "cross-origin OOPIF <video> is paused promptly");
  assert.equal(host.audioPlayingTargets.has(targetId), false, "audible OOPIF <video> must not be misclassified as background audio");
  assert.equal(host.frozenTargets.has(targetId), true, "tab with paused OOPIF <video> freezes immediately");
  assert.equal(tab.audible, false, "audible badge clears after pausing audible OOPIF <video>");

  await host.wakeTarget(targetId);
  assert.equal(host.frozenTargets.has(targetId), false, "returning viewer thaws the tab cleanly");
}, { shownIdleMs: 5_000, unwatchedMediaPauseMs: 20, backgroundFreezeMs: 5_000 }));

test("Row 2285 v6: pegged 100%-CPU non-audible renderer freezes directly without waiting on JS, while downloads, uploads, and live MediaStream calls stay protected", () => using(async ({ host, sent, connection }) => {
  const peg = await host.request({ op: "open", url: "https://pegged.example/spin" });
  const dl = await host.request({ op: "open", url: "https://files.example/dl" });
  const ul = await host.request({ op: "open", url: "https://files.example/ul" });
  const call = await host.request({ op: "open", url: "https://meet.example/room" });

  const pegTarget = host.tabs.get(peg.tab_id).target_id;
  const dlTarget = host.tabs.get(dl.tab_id).target_id;
  const ulTarget = host.tabs.get(ul.tab_id).target_id;
  const callTarget = host.tabs.get(call.tab_id).target_id;
  host.activeTarget = pegTarget;

  // Active download on dl, active browser upload on ul.
  host.downloads.records.set("dl-1", { download_id: "dl-1", tab_id: dl.tab_id, session: "browser-viewer", state: "in_progress" });
  host.browser.hasActiveUpload = tid => tid === ulTarget;

  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sessionId) => {
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("querySelectorAll('video')")) {
      if (sessionId === `session-${pegTarget}`) {
        throw Object.assign(new Error("CDP timed out: Runtime.evaluate"), { code: "browser_cdp_timeout" });
      }
      if (sessionId === `session-${callTarget}`) {
        return { result: { type: "object", value: { paused: 0, pausedAudible: 0, audioPlaying: 0, liveStreamPlaying: 1 } } };
      }
      return { result: { type: "object", value: { paused: 0, pausedAudible: 0, audioPlaying: 0, liveStreamPlaying: 0 } } };
    }
    return origSend(method, params, sessionId);
  };

  for (const id of [peg.tab_id, dl.tab_id, ul.tab_id, call.tab_id]) {
    host.tabUnwatchedAt.set(id, Date.now() - 10_000);
  }
  host.usedAt = Date.now() - 10_000;
  await host.freezeIdleShown();

  assert.equal(host.frozenTargets.has(pegTarget), true, "100%-pegged non-audible renderer freezes directly without JS answer");
  assert.equal(host.frozenTargets.has(dlTarget), false, "tab with active download must not freeze");
  assert.equal(host.frozenTargets.has(ulTarget), false, "tab with active upload must not freeze");
  assert.equal(host.frozenTargets.has(callTarget), false, "tab with live MediaStream call must not freeze");
  assert.equal(host.audioPlayingTargets.has(callTarget), true, "live MediaStream call is protected as background media");

  // Once download & upload finish, both tabs get a post-transfer grace and then freeze cleanly.
  host.downloads.records.get("dl-1").state = "done";
  host.browser.hasActiveUpload = () => false;
  await new Promise(resolve => setTimeout(resolve, 45));
  await host.freezeIdleShown();
  assert.equal(host.frozenTargets.has(dlTarget), true, "tab freezes once download completes");
  assert.equal(host.frozenTargets.has(ulTarget), true, "tab freezes once upload completes");
}, { shownIdleMs: 30, unwatchedMediaPauseMs: 15, backgroundFreezeMs: 30 }));

test("Row 2285 v6: host defers reload for crashed unwatched background tab and reloads it on show_tab, while front tab reloads immediately", () => using(async ({ host, connection }) => {
  const front = await host.request({ op: "open", url: "https://front.example/" });
  const bg = await host.request({ op: "open", url: "https://bg.example/" });
  const frontTarget = host.tabs.get(front.tab_id).target_id;
  const bgTarget = host.tabs.get(bg.tab_id).target_id;
  host.activeTarget = frontTarget;

  // Verify host predicate directly.
  assert.equal(host.shouldAutoReloadCrashedTarget(frontTarget), true, "front tab auto-reloads on crash");
  assert.equal(host.shouldAutoReloadCrashedTarget(bgTarget), false, "unwatched background tab defers reload on crash");

  // Watching background tab in a pane or running an agent on it allows auto-reload.
  host.mirror.streams.set("pane-bg", { id: "pane-bg", tab_id: bg.tab_id, hiddenAt: undefined });
  assert.equal(host.shouldAutoReloadCrashedTarget(bgTarget), true, "watched background tab auto-reloads on crash");
  host.mirror.streams.delete("pane-bg");

  // Wire a real BrowserRendererRecovery and prove show_tab resumes a deferred crashed background tab.
  const { BrowserRendererRecovery } = await import("./browser-renderer-recovery.mjs");
  const reloads = [];
  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sid) => {
    if (method === "Page.reload") { reloads.push(sid); return {}; }
    return origSend(method, params, sid);
  };
  const fakeBrowser = {
    connection,
    memory: { requireHeadroom: async () => {} },
    targetsBySession: new Map([[`session-${bgTarget}`, bgTarget]]),
    sessionsByTarget: new Map([[bgTarget, `session-${bgTarget}`]]),
    documentIdsByTarget: new Map([[bgTarget, host.tabs.get(bg.tab_id).document_id]]),
    pageFramesByTarget: new Map(),
    focusWorldsByTarget: new Map(),
    snapshotStateByTarget: new Map(),
  };
  host.browser.rendererRecovery = new BrowserRendererRecovery(fakeBrowser, {
    shouldAutoReload: tid => host.shouldAutoReloadCrashedTarget(tid),
  });
  try {
    host.browser.rendererRecovery.observe({ method: "Inspector.targetCrashed", sessionId: `session-${bgTarget}` });
    assert.equal(host.browser.rendererRecovery.crashed.get(bgTarget)?.deferred, true);
    await new Promise(resolve => setTimeout(resolve, 40));
    assert.deepEqual(reloads, [], "unwatched crashed background tab does not auto-reload");

    await host.request({ op: "show_tab", tab_id: bg.tab_id, generation: bg.generation });
    await new Promise(resolve => setTimeout(resolve, 40));
    assert.deepEqual(reloads, [`session-${bgTarget}`], "show_tab reloads the deferred crashed background tab immediately");
  } finally {
    host.browser.rendererRecovery.close();
  }
}));

test("Row 2285 v6: stale this.frozen from another tab never blocks freezing the active tab, and hide/close ops do not wake a frozen tab", () => using(async ({ host, sent }) => {
  const first = await host.request({ op: "open", url: "https://one.example/" });
  const second = await host.request({ op: "open", url: "https://two.example/" });
  const firstTarget = host.tabs.get(first.tab_id).target_id;
  const secondTarget = host.tabs.get(second.tab_id).target_id;

  // Simulate stale this.frozen from an earlier active tab after activeTarget moved to second.
  host.activeTarget = secondTarget;
  host.frozen = { connection: host.browser.connection, sessionId: `session-${firstTarget}`, targetId: firstTarget };
  host.usedAt = Date.now() - 10_000;
  host.tabUnwatchedAt.set(second.tab_id, Date.now() - 10_000);
  host.mediaCheckedTargets.add(secondTarget);
  await host.freezeIdleShown();

  assert.equal(host.frozenTargets.has(secondTarget), true, "active tab freezes even if this.frozen held another target");
  assert.equal(host.frozen?.targetId, secondTarget);

  // Late hide/close ops arriving after freeze must NOT wake the frozen tab.
  const activeBefore = sent.filter(entry => entry.method === "Page.setWebLifecycleState" && entry.params?.state === "active").length;
  await host.handle({ id: 1, method: "host.browser", params: { op: "display_suspend", subscription_id: "missing", generation: host.generation } }).catch(() => {});
  await host.handle({ id: 2, method: "host.browser", params: { op: "mirror_close", subscription_id: "missing", generation: host.generation } }).catch(() => {});
  await host.handle({ id: 3, method: "host.browser", params: { op: "unsubscribe", subscription_id: "missing", generation: host.generation } }).catch(() => {});
  const activeAfter = sent.filter(entry => entry.method === "Page.setWebLifecycleState" && entry.params?.state === "active").length;
  assert.equal(activeAfter, activeBefore, "late close/suspend/unsubscribe must not thaw an already-frozen tab");
  assert.equal(host.frozenTargets.has(secondTarget), true);
}, { shownIdleMs: 30, unwatchedMediaPauseMs: 15, backgroundFreezeMs: 30 }));

test("Row 2285 v6 review P2-2: display_suspend preserves compositor and region screencast sources so display_resume succeeds within 5 s grace", () => using(async ({ host }) => {
  const prevDisplay = process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;
  process.env.CHARIOX_KERNEL_BROWSER_DISPLAY = "1";
  try {
    const opened = await host.request({ op: "open", url: "https://resume.example/" });
    const tabId = opened.tab_id;
    const sub = await host.request({ op: "display_subscribe", tab_id: tabId, generation: opened.generation, codecs: ["png"], bitrate: 2_000_000, device_scale_factor: 1, observed_by: "viewer-1" });
    host.displays.get(sub.subscription_id).document_id = opened.tabs[0].document_id;
    let compositorClosed = 0;
    let regionClosed = 0;
    const compSource = { close: async () => { compositorClosed++; } };
    const regionSource = { closed: false, valid: () => !regionSource.closed, close: async () => { regionSource.closed = true; regionClosed++; } };
    host.compositors.set(tabId, { document: opened.tabs[0].document_id, policy: host.protection, ready: Promise.resolve(), source: compSource });
    host.regionScreencasts = new Map([[tabId, { source: regionSource }]]);

    await host.request({ op: "display_suspend", subscription_id: sub.subscription_id, generation: opened.generation, observed_by: "viewer-1" });
    await new Promise(resolve => setTimeout(resolve, 15));
    assert.equal(compositorClosed, 0, "display_suspend must not close compositor during resume grace");
    assert.equal(regionClosed, 0, "display_suspend must not close region screencast during resume grace");

    const resumed = await host.request({ op: "display_resume", subscription_id: sub.subscription_id, generation: opened.generation, observed_by: "viewer-1" });
    assert.equal(resumed.generation, opened.generation, "display_resume returns current generation");
    assert.equal(Boolean(host.displays.get(sub.subscription_id)?.suspended), false, "display_resume clears suspended within 5 s grace");
    assert.equal(host.compositors.get(tabId)?.source, compSource, "compositor source identity preserved across suspend/resume");
  } finally {
    if (prevDisplay === undefined) delete process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;
    else process.env.CHARIOX_KERNEL_BROWSER_DISPLAY = prevDisplay;
  }
}));

test("Row 2285 v6 review P2-3: close, navigate, mute, and explicit reload do not trigger resumeDeferred on a crashed background tab", () => using(async ({ host, connection }) => {
  const front = await host.request({ op: "open", url: "https://front.example/" });
  const bgClose = await host.request({ op: "open", url: "https://bg-close.example/" });
  const bgNav = await host.request({ op: "open", url: "https://bg-nav.example/" });
  const bgMute = await host.request({ op: "open", url: "https://bg-mute.example/" });
  const bgReload = await host.request({ op: "open", url: "https://bg-reload.example/" });
  host.activeTarget = host.tabs.get(front.tab_id).target_id;
  host.tabGroups = { setMuted: async () => true, active: async () => host.activeTarget, personSelection: async () => {} };

  const { BrowserRendererRecovery } = await import("./browser-renderer-recovery.mjs");
  const deferredReloads = [];
  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sid) => {
    if (method === "Page.reload") { deferredReloads.push(sid); return {}; }
    return origSend(method, params, sid);
  };
  const targets = [bgClose, bgNav, bgMute, bgReload].map(t => host.tabs.get(t.tab_id));
  const fakeBrowser = {
    connection,
    memory: { requireHeadroom: async () => {} },
    targetsBySession: new Map(targets.map(t => [`session-${t.target_id}`, t.target_id])),
    sessionsByTarget: new Map(targets.map(t => [t.target_id, `session-${t.target_id}`])),
    documentIdsByTarget: new Map(targets.map(t => [t.target_id, t.document_id])),
    pageFramesByTarget: new Map(),
    focusWorldsByTarget: new Map(),
    snapshotStateByTarget: new Map(),
  };
  host.browser.rendererRecovery = new BrowserRendererRecovery(fakeBrowser, {
    shouldAutoReload: tid => host.shouldAutoReloadCrashedTarget(tid),
  });
  try {
    for (const t of targets) {
      host.browser.rendererRecovery.observe({ method: "Inspector.targetCrashed", sessionId: `session-${t.target_id}` });
      assert.equal(host.browser.rendererRecovery.crashed.get(t.target_id)?.deferred, true);
    }

    await host.request({ op: "mute", tab_id: bgMute.tab_id, generation: host.generation, muted: true });
    await host.request({ op: "navigate", tab_id: bgNav.tab_id, generation: host.generation, url: "https://new-dest.example/" });
    await host.request({ op: "input", tab_id: bgReload.tab_id, generation: host.generation, document_id: host.tabs.get(bgReload.tab_id).document_id, input: { kind: "key", key: "F5" } }).catch(() => {});
    await host.request({ op: "close", tab_id: bgClose.tab_id, generation: host.generation });
    await new Promise(resolve => setTimeout(resolve, 40));

    assert.deepEqual(deferredReloads, [], "mute, navigate, explicit reload, and close must not trigger deferred Page.reload");
    assert.equal(host.browser.rendererRecovery.crashed.get(host.tabs.get(bgMute.tab_id).target_id)?.deferred, true, "mute keeps background crash deferred");
  } finally {
    host.browser.rendererRecovery.close();
  }
}));

test("Row 2285 v6 review P2-4: sibling OOPIF rejection does not clear confirmed or audible background audio protection", () => using(async ({ host, connection }) => {
  const opened = await host.request({ op: "open", url: "https://music-web-audio.example/" });
  const tabId = opened.tab_id;
  const targetId = host.tabs.get(tabId).target_id;
  const tab = host.tabs.get(tabId);
  tab.audible = true;
  host.activeTarget = targetId;

  const detachedChild = "oopif-ad-detached-1";
  host.browser.frameSessions = { sessionsForTarget: tid => (tid === targetId ? [detachedChild] : []) };
  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sid) => {
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("querySelectorAll('video')")) {
      if (sid === detachedChild) throw new Error("Target closed");
      // Top frame pauses a muted ad <video> while Web Audio plays (tab.audible=true, audioPlaying=0, pausedAudible=0).
      return { result: { type: "object", value: { paused: 1, pausedAudible: 0, audioPlaying: 0, liveStreamPlaying: 0 } } };
    }
    return origSend(method, params, sid);
  };

  host.tabUnwatchedAt.set(tabId, Date.now() - 10_000);
  await host.pauseUnwatchedMedia();
  assert.equal(host.audioPlayingTargets.has(targetId), true, "audible Web Audio tab stays protected when sibling OOPIF rejects");
  assert.equal(host.frozenTargets.has(targetId), false, "audible Web Audio tab must not freeze on sibling OOPIF error");

  // Even if all sessions later time out transiently, already-confirmed audio stays protected while audible.
  connection.send = async (method, params = {}, sid) => {
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("querySelectorAll('video')")) {
      throw Object.assign(new Error("CDP timed out: Runtime.evaluate"), { code: "browser_cdp_timeout" });
    }
    return origSend(method, params, sid);
  };
  await host.pauseUnwatchedMedia();
  assert.equal(host.audioPlayingTargets.has(targetId), true, "already-confirmed audible tab stays protected across transient timeout");
  assert.equal(host.frozenTargets.has(targetId), false);
}, { shownIdleMs: 30, unwatchedMediaPauseMs: 15, backgroundFreezeMs: 30 }));

test("Row 2285 v6 review P2-5: freezeIdleShown checks pauseMedia before freezing an active tab whose tabUnwatchedAt was unset", () => using(async ({ host, connection }) => {
  const opened = await host.request({ op: "open", url: "https://meet-muted-video.example/" });
  const tabId = opened.tab_id;
  const targetId = host.tabs.get(tabId).target_id;
  const tab = host.tabs.get(tabId);
  tab.audible = false; // muted / video-only live MediaStream call
  host.activeTarget = targetId;

  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sid) => {
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("querySelectorAll('video')")) {
      return { result: { type: "object", value: { paused: 0, pausedAudible: 0, audioPlaying: 0, liveStreamPlaying: 1 } } };
    }
    return origSend(method, params, sid);
  };

  // Protection ended (e.g. DisplayStream expired or audio reaped) without stamping tabUnwatchedAt, while usedAt is old.
  host.tabUnwatchedAt.delete(tabId);
  host.mediaCheckedTargets.delete(targetId);
  host.usedAt = Date.now() - 10_000;
  await host.freezeIdleShown();

  assert.equal(host.audioPlayingTargets.has(targetId), true, "active live MediaStream call is detected before freeze");
  assert.equal(host.frozenTargets.has(targetId), false, "active muted/video-only live call must not freeze");
}, { shownIdleMs: 30, unwatchedMediaPauseMs: 15, backgroundFreezeMs: 30 }));

test("Row 2372: 8-tab cold start loads only front tab, keeps saved title/icon/history/mute/order without background CDP churn, and loads lazily for person or agent", () => using(async ({ host, sent, pages, connection }, root) => {
  const icon1 = encodePng(16, 16, Buffer.alloc(16 * 16 * 4, 0x22));
  const icon2 = encodePng(16, 16, Buffer.alloc(16 * 16 * 4, 0x44));
  const icon5 = encodePng(16, 16, Buffer.alloc(16 * 16 * 4, 0xaa));
  const icon8 = encodePng(16, 16, Buffer.alloc(16 * 16 * 4, 0xee));
  const ids = Array.from({ length: 8 }, (_, i) => `host-tab-row2372-${i + 1}`);
  await writeFile(path.join(root, "tabs.json"), JSON.stringify({
    generation: 4,
    active_tab_id: ids[7],
    groups: [{ tab_id: ids[3], label: "researcher" }],
    window_layout: { width: 800, height: 600 },
    tabs: [
      { tab_id: ids[0], url: "https://site1.example/a", title: "Site One", favicon_png_base64: icon1, history_back: ["https://site1.example/prev"], history_forward: ["https://site1.example/next"] },
      { tab_id: ids[1], url: "https://site2.example/video", title: "Muted Video", favicon_png_base64: icon2, muted: true },
      { tab_id: ids[2], url: "https://site3.example/popup", title: "Popup Child", opener_tab_id: ids[0], favicon_png_base64: "not-a-valid-png" },
      { tab_id: ids[3], url: "https://site4.example/agent", title: "Grouped Tab" },
      { tab_id: ids[4], url: "https://site5.example/docs", title: "Docs Five", favicon_png_base64: icon5 },
      { tab_id: ids[5], url: "https://site6.example/news", title: "News Six" },
      { tab_id: ids[6], url: "https://site7.example/closeme", title: "Close Seven" },
      { tab_id: ids[7], url: "https://site8.example/front", title: "Front Eight", favicon_png_base64: icon8 },
    ],
  }));

  const attachedTargets = [];
  const origFactory = host.browserFactory;
  host.browserFactory = conn => {
    const browser = origFactory(conn);
    const origEnsure = browser.ensureTargetSession.bind(browser);
    browser.ensureTargetSession = async (c, targetId, opts) => {
      attachedTargets.push(targetId);
      return origEnsure(c, targetId, opts);
    };
    const origResolve = browser.resolvePageTarget.bind(browser);
    browser.resolvePageTarget = async (targetId, opts) => {
      attachedTargets.push(targetId);
      return origResolve(targetId, opts);
    };
    return browser;
  };

  await host.start();
  let nativeActiveTarget = host.tabs.get(ids[7])?.target_id ?? null;
  const origSend = connection.send.bind(connection);
  connection.send = async (method, params, session) => {
    if (method === "Target.activateTarget" && params?.targetId) nativeActiveTarget = params.targetId;
    return origSend(method, params, session);
  };
  const faviconCalls = [];
  host.tabGroups = {
    active: async () => nativeActiveTarget,
    favicon: async targetId => { faviconCalls.push(targetId); return targetId === host.tabs.get(ids[7])?.target_id ? icon8 : null; },
    sync: async () => {},
    setMuted: async (_target, muted) => Boolean(muted),
  };

  const state = await host.request({ op: "state" });
  const navUrls = () => sent.filter(m => m.method === "Page.navigate").map(m => m.params.url);

  // 1. Only the front tab (#8) navigated at cold start; background tabs 1-7 stayed inert at about:blank.
  assert.deepEqual(navUrls(), ["https://site8.example/front"], "only front tab #8 should load at cold start");
  assert.deepEqual(state.tabs.map(t => t.tab_id), ids, "tab strip order must be preserved");
  assert.equal(state.active_tab_id, ids[7], "active tab must be #8");

  const bgTargets = new Set(ids.slice(0, 7).map(id => host.tabs.get(id).target_id));
  const bgAttached = attachedTargets.filter(t => bgTargets.has(t));
  assert.deepEqual(bgAttached, [], "cold start and state/window_layout restore must not attach CDP sessions to deferred background tabs");
  assert.deepEqual(faviconCalls.filter(t => bgTargets.has(t)), [], "deferred background tabs must not poll tabGroups.favicon");

  // 2. Saved title, valid icon, history bounds, mute, and opener metadata are preserved in state.
  const t1 = state.tabs.find(t => t.tab_id === ids[0]);
  const t2 = state.tabs.find(t => t.tab_id === ids[1]);
  const t3 = state.tabs.find(t => t.tab_id === ids[2]);
  const t5 = state.tabs.find(t => t.tab_id === ids[4]);
  assert.equal(t1.url, "https://site1.example/a");
  assert.equal(t1.title, "Site One");
  assert.equal(t1.favicon_png_base64, icon1, "deferred tab must show saved favicon_png_base64");
  assert.equal(t1.can_go_back, true, "deferred tab must keep saved can_go_back");
  assert.equal(t1.can_go_forward, true, "deferred tab must keep saved can_go_forward");
  assert.equal(t2.muted, true, "deferred tab must keep muted state");
  assert.equal(t2.favicon_png_base64, icon2);
  assert.equal(t3.opener_tab_id, ids[0], "deferred tab must keep opener_tab_id");
  assert.equal(t3.favicon_png_base64, null, "invalid saved favicon must be rejected");
  assert.equal(t5.favicon_png_base64, icon5);

  // 3. Background media-pause / idle-freeze sweeps skip unloaded deferred tabs without touching CDP.
  host.unwatchedMediaPauseMs = 0;
  host.backgroundFreezeMs = 0;
  for (const id of ids.slice(0, 7)) host.tabUnwatchedAt.set(id, Date.now() - 60_000);
  await host.pauseUnwatchedMedia();
  await host.freezeIdleBackground();
  assert.deepEqual(attachedTargets.filter(t => bgTargets.has(t)), [], "idle background maintenance must skip unloaded deferred tabs");

  // 4. tabs.json retains all saved URLs, titles, favicons, history, mute, and groups before visiting background tabs.
  const persisted = JSON.parse(await readFile(path.join(root, "tabs.json"), "utf8"));
  assert.equal(persisted.tabs.find(t => t.tab_id === ids[0])?.favicon_png_base64, icon1);
  assert.deepEqual(persisted.tabs.find(t => t.tab_id === ids[0])?.history_back, ["https://site1.example/prev"]);
  assert.equal(persisted.tabs.find(t => t.tab_id === ids[1])?.muted, true);
  assert.equal(persisted.tabs.find(t => t.tab_id === ids[4])?.title, "Docs Five");

  // 5. Closing an unvisited deferred tab (#7) never loads it.
  await host.request({ op: "close", tab_id: ids[6], generation: state.generation });
  assert.equal(navUrls().includes("https://site7.example/closeme"), false);

  // 6. Person chooses deferred tab #2 via show_tab -> loads ONLY tab #2, keeps muted=true, leaves others unloaded.
  await host.request({ op: "show_tab", tab_id: ids[1], generation: state.generation });
  assert.equal(navUrls().includes("https://site2.example/video"), true, "show_tab loads chosen deferred tab");
  assert.equal(host.tabs.get(ids[1]).muted, true, "resumed tab stays muted");
  assert.equal(pages.get(host.tabs.get(ids[4]).target_id)?.url, "about:blank", "unvisited sibling #5 stays unloaded");

  // 7. Agent snapshot on deferred tab #5 loads ONLY tab #5 and binds to committed document_id.
  const t5Target = host.tabs.get(ids[4]).target_id;
  const t5Blank = host.tabs.get(ids[4]).document_id;
  let snapBinding = null;
  const origNav = host.browser.navigate.bind(host.browser);
  host.browser.navigate = async (...args) => {
    const res = await origNav(...args);
    const nextDoc = `${t5Blank}-committed`;
    pages.get(t5Target).document_id = nextDoc;
    return { ...res, document_id: nextDoc };
  };
  const origSnap = host.browser.snapshot.bind(host.browser);
  host.browser.snapshot = async binding => { snapBinding = binding; return origSnap(binding); };
  await host.request({ op: "snapshot", tab_id: ids[4], generation: state.generation, _agent_input: true });
  assert.equal(pages.get(t5Target)?.url, "https://site5.example/docs");
  assert.equal(snapBinding?.document_id, `${t5Blank}-committed`);
  assert.equal(pages.get(host.tabs.get(ids[0]).target_id)?.url, "about:blank", "tab #1 still unloaded");
}));

test("Row 2372: real BrowserCdpClient keeps deferred background targets unattached across cold start, state polls, and close, then attaches on demand", () => using(async ({ host, sent, pages, connection }, root) => {
  const icon = encodePng(16, 16, Buffer.alloc(16 * 16 * 4, 0x77));
  const frontId = "host-tab-realcdp-front";
  const bg1Id = "host-tab-realcdp-bg1";
  const bg2Id = "host-tab-realcdp-bg2";
  await writeFile(path.join(root, "tabs.json"), JSON.stringify({
    generation: 2,
    active_tab_id: frontId,
    tabs: [
      { tab_id: frontId, url: "https://front.example/home", title: "Front Home" },
      { tab_id: bg1Id, url: "https://bg1.example/stay", title: "Stay Deferred", favicon_png_base64: icon },
      { tab_id: bg2Id, url: "https://bg2.example/close", title: "Close Deferred" },
    ],
  }));

  await host.start();
  const state1 = await host.request({ op: "state" });
  const state2 = await host.request({ op: "state" });
  const bg1Target = host.tabs.get(bg1Id).target_id;
  const bg2Target = host.tabs.get(bg2Id).target_id;
  const attachedIds = () => sent.filter(m => m.method === "Target.attachToTarget").map(m => m.params.targetId);

  assert.equal(attachedIds().includes(bg1Target), false, "real BrowserCdpClient must not attach deferred bg1 during cold start or state polls");
  assert.equal(attachedIds().includes(bg2Target), false, "real BrowserCdpClient must not attach deferred bg2 during cold start or state polls");
  assert.equal(state2.tabs.find(t => t.tab_id === bg1Id)?.favicon_png_base64, icon);
  assert.equal(state2.tabs.find(t => t.tab_id === bg1Id)?.title, "Stay Deferred");

  // Closing bg2 works cleanly with its deferred document_id and never attaches a CDP session.
  const origSend = connection.send.bind(connection);
  connection.send = async (method, params, session) => {
    const res = await origSend(method, params, session);
    return method === "Target.closeTarget" ? { success: true, ...res } : res;
  };
  await host.request({ op: "close", tab_id: bg2Id, generation: state1.generation });
  assert.equal(pages.has(bg2Target), false, "deferred bg2 closes cleanly");
  assert.equal(attachedIds().includes(bg2Target), false, "closing deferred bg2 must not attach a CDP session");

  // Showing bg1 attaches and navigates it on demand.
  await host.request({ op: "show_tab", tab_id: bg1Id, generation: state1.generation });
  assert.equal(attachedIds().includes(bg1Target), true, "show_tab attaches deferred bg1 on demand");
  assert.equal(sent.some(m => m.method === "Page.navigate" && m.params?.url === "https://bg1.example/stay"), true);
}, { realCdp: true }));

test("Row 2372: live favicon arrival persists to tabs.json and redacted secret URL persists neither title nor favicon", () => using(async ({ host, pages }, root) => {
  const icon = encodePng(16, 16, Buffer.alloc(16 * 16 * 4, 0x33));
  const secretIcon = encodePng(16, 16, Buffer.alloc(16 * 16 * 4, 0x99));
  await host.protect({ values: ["super-secret-token"], targets: [], unknown: false });
  const pub = await host.request({ op: "open", url: "https://public.example/page" });
  const sec = await host.request({ op: "open", url: "https://secret.example/?token=super-secret-token" });
  const pubTarget = host.tabs.get(pub.tab_id).target_id;
  const secTarget = host.tabs.get(sec.tab_id).target_id;
  pages.get(pubTarget).title = "Public Page";
  pages.get(secTarget).title = "Secret Title";
  host.tabGroups = {
    active: async () => secTarget,
    favicon: async targetId => (targetId === pubTarget ? icon : secretIcon),
  };
  await host.request({ op: "state" });
  await new Promise(resolve => setTimeout(resolve, 40));
  await host.save();
  const saved = JSON.parse(await readFile(path.join(root, "tabs.json"), "utf8"));
  const savedPub = saved.tabs.find(t => t.tab_id === pub.tab_id);
  const savedSec = saved.tabs.find(t => t.tab_id === sec.tab_id);
  assert.equal(savedPub.favicon_png_base64, icon, "live favicon is persisted to tabs.json");
  assert.equal(savedPub.title, "Public Page");
  assert.equal(savedSec.url, "about:blank", "redacted URL saves as about:blank");
  assert.equal(savedSec.title, undefined, "redacted URL must not persist title");
  assert.equal(savedSec.favicon_png_base64, undefined, "redacted URL must not persist favicon");
}));

test("Row 2372: background display_subscribe never wakes deferred tab, crash mid-load preserves saved URL/title/icon, and waitForCommit handles deferred.navigated and concurrent joiner", () => using(async ({ host, sent, pages, connection }, root) => {
  const prevDisplay = process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;
  process.env.CHARIOX_KERNEL_BROWSER_DISPLAY = "1";
  try {
    const iconA = encodePng(16, 16, Buffer.alloc(16 * 16 * 4, 0x55));
    const tFront = "host-tab-edge-front";
    const tBg = "host-tab-edge-bg";
    const tSlow = "host-tab-edge-slow";
    const tJoin = "host-tab-edge-join";
    await writeFile(path.join(root, "tabs.json"), JSON.stringify({
      generation: 7,
      active_tab_id: tFront,
      tabs: [
        { tab_id: tFront, url: "https://front.example/page", title: "Front" },
        { tab_id: tBg, url: "https://bg.example/film", title: "BG Film", favicon_png_base64: iconA },
        { tab_id: tSlow, url: "https://slow.example/page", title: "Slow Page" },
        { tab_id: tJoin, url: "https://join.example/page", title: "Join Page" },
      ],
    }));

    const state = await host.request({ op: "start" });
    const bgTab = host.tabs.get(tBg);

    // 1. Background prewarm display_subscribe (prefetch:true) must not wake or navigate deferred tBg.
    let wakeCalls = 0;
    const origWake = host.wakeTarget.bind(host);
    host.wakeTarget = async targetId => {
      if (targetId === bgTab.target_id) wakeCalls++;
      return origWake(targetId);
    };
    await assert.rejects(
      host.request({
        op: "display_subscribe",
        tab_id: tBg,
        generation: state.generation,
        codecs: ["png"],
        bitrate: 1_000_000,
        device_scale_factor: 1,
        prefetch: true,
      }),
      error => error?.race === "deferred_tab",
      "background prefetch display_subscribe must be refused without waking deferred tab",
    );
    assert.equal(wakeCalls, 0, "background prefetch display_subscribe must not wake deferred tab");
    assert.equal(sent.some(m => m.method === "Page.navigate" && m.params?.url === "https://bg.example/film"), false);

    // 2. Crash/save mid-load before commit preserves saved URL, title, and icon in tabs.json.
    const slowTab = host.tabs.get(tSlow);
    const slowBlankDoc = slowTab.document_id;
    host.browser.documentIdsByTarget ??= new Map();
    host.browser.documentIdsByTarget.set(slowTab.target_id, slowBlankDoc);
    const origSend = connection.send.bind(connection);
    connection.send = async (method, params = {}, sessionId) => {
      if (method === "Page.navigate" && sessionId === `session-${slowTab.target_id}`) {
        return { frameId: slowTab.target_id, loaderId: "pending-loader" };
      }
      return origSend(method, params, sessionId);
    };
    await host.resumeDeferredRestore(tSlow);
    assert.equal(host.deferredRestoreTabs.get(tSlow)?.navigated, true);
    assert.equal(pages.get(slowTab.target_id)?.url, "about:blank");
    await host.save();
    const midLoadSaved = JSON.parse(await readFile(path.join(root, "tabs.json"), "utf8"));
    assert.equal(midLoadSaved.tabs.find(t => t.tab_id === tSlow)?.url, "https://slow.example/page");
    assert.equal(midLoadSaved.tabs.find(t => t.tab_id === tSlow)?.title, "Slow Page");

    // 3. Snapshot arriving while deferred.navigated awaits whenDocumentMoves and binds to committed doc.
    const moveCalls = [];
    let resolveMove;
    host.browser.whenDocumentMoves = (targetId, beforeDoc) => {
      moveCalls.push([targetId, beforeDoc]);
      return { promise: new Promise(resolve => { resolveMove = resolve; }), cancel() {} };
    };
    let snapBinding = null;
    const origSnap = host.browser.snapshot.bind(host.browser);
    host.browser.snapshot = async binding => { snapBinding = binding; return origSnap(binding); };
    const pSnap = host.request({ op: "snapshot", tab_id: tSlow, generation: state.generation, _agent_input: true });
    await new Promise(resolve => setTimeout(resolve, 20));
    assert.deepEqual(moveCalls, [[slowTab.target_id, slowBlankDoc]]);
    const committedSlowDoc = `${slowBlankDoc}-committed`;
    pages.get(slowTab.target_id).url = "https://slow.example/page";
    pages.get(slowTab.target_id).document_id = committedSlowDoc;
    host.browser.documentIdsByTarget.set(slowTab.target_id, committedSlowDoc);
    resolveMove(committedSlowDoc);
    await pSnap;
    assert.equal(snapBinding?.document_id, committedSlowDoc);

    // 4. Concurrent waitForCommit joiner on a pending browser.navigate() commit must not stall in whenDocumentMoves.
    moveCalls.length = 0;
    const joinTab = host.tabs.get(tJoin);
    const joinBlankDoc = joinTab.document_id;
    host.browser.documentIdsByTarget.set(joinTab.target_id, joinBlankDoc);
    let releaseJoinNav;
    const origNav = host.browser.navigate.bind(host.browser);
    host.browser.navigate = async (params, opts) => {
      if (params.target_id === joinTab.target_id) {
        await new Promise(resolve => { releaseJoinNav = resolve; });
        const res = await origNav(params, opts);
        const committed = `${joinBlankDoc}-committed`;
        pages.get(joinTab.target_id).document_id = committed;
        host.browser.documentIdsByTarget.set(joinTab.target_id, committed);
        return { ...res, document_id: committed };
      }
      return origNav(params, opts);
    };
    let joinSnapBinding = null;
    host.browser.snapshot = async binding => { joinSnapBinding = binding; return origSnap(binding); };
    const pFirst = host.resumeDeferredRestore(tJoin, { waitForCommit: true });
    await new Promise(resolve => setTimeout(resolve, 15));
    const t0 = Date.now();
    const pJoin = host.request({ op: "snapshot", tab_id: tJoin, generation: state.generation, _agent_input: true });
    await new Promise(resolve => setTimeout(resolve, 15));
    releaseJoinNav();
    await Promise.all([pFirst, pJoin]);
    assert.deepEqual(moveCalls, [], "post-commit pending joiner must not wait in whenDocumentMoves");
    assert.ok(Date.now() - t0 < 1000, "post-commit pending joiner must not stall");
    assert.equal(joinSnapBinding?.document_id, `${joinBlankDoc}-committed`);
  } finally {
    if (prevDisplay === undefined) delete process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;
    else process.env.CHARIOX_KERNEL_BROWSER_DISPLAY = prevDisplay;
  }
}));

test("Row 2372: across restart, background playing audio stops without auto-resuming at cold start while mute state stays intact before and after lazy load", () => using(async ({ host, sent, pages, connection }, root) => {
  const frontId = "host-tab-sound-front";
  const loudBgId = "host-tab-sound-loud";
  const mutedBgId = "host-tab-sound-muted";
  await writeFile(path.join(root, "tabs.json"), JSON.stringify({
    generation: 3,
    active_tab_id: frontId,
    tabs: [
      { tab_id: frontId, url: "https://front.example/article", title: "Front Article" },
      { tab_id: loudBgId, url: "https://music.example/stream", title: "Music Stream" },
      { tab_id: mutedBgId, url: "https://video.example/muted", title: "Muted Stream", muted: true },
    ],
  }));

  await host.start();
  let nativeActive = host.tabs.get(frontId).target_id;
  const mutedTargets = new Set([host.tabs.get(mutedBgId).target_id]);
  const origSend = connection.send.bind(connection);
  connection.send = async (method, params, session) => {
    if (method === "Target.activateTarget" && params?.targetId) nativeActive = params.targetId;
    return origSend(method, params, session);
  };
  host.tabGroups = {
    active: async () => nativeActive,
    audioStates: async () => ({ muted: [...mutedTargets], audible: [] }),
    setMuted: async (targetId, muted) => {
      if (muted) mutedTargets.add(targetId);
      else mutedTargets.delete(targetId);
      return Boolean(muted);
    },
    sync: async () => {},
  };

  // Cold start: neither background audio tab navigates; audible is false; mute flags are preserved.
  const state = await host.request({ op: "state" });
  const navUrls = () => sent.filter(m => m.method === "Page.navigate").map(m => m.params.url);
  assert.deepEqual(navUrls(), ["https://front.example/article"]);
  const loudBefore = state.tabs.find(t => t.tab_id === loudBgId);
  const mutedBefore = state.tabs.find(t => t.tab_id === mutedBgId);
  assert.equal(loudBefore.muted, false, "unmuted audio tab keeps muted=false");
  assert.equal(loudBefore.audible, false, "stopped background audio tab is silent after restart");
  assert.equal(mutedBefore.muted, true, "muted audio tab stays muted");
  assert.equal(mutedBefore.audible, false);

  // Choosing the unmuted music tab loads it on demand and preserves muted=false; muted sibling stays unloaded and muted.
  await host.request({ op: "show_tab", tab_id: loudBgId, generation: state.generation });
  assert.equal(navUrls().includes("https://music.example/stream"), true);
  assert.equal(navUrls().includes("https://video.example/muted"), false);
  const afterShow = await host.request({ op: "state" });
  assert.equal(afterShow.tabs.find(t => t.tab_id === loudBgId)?.muted, false);
  assert.equal(afterShow.tabs.find(t => t.tab_id === mutedBgId)?.muted, true);
}));

test("Row 2372 P2: real BrowserCdpClient lets an agent navigate an unvisited deferred tab directly without stale_document_reference or loading the old URL", () => using(async ({ host, sent, pages, connection }, root) => {
  const frontId = "host-tab-agentnav-front";
  const bgId = "host-tab-agentnav-bg";
  await writeFile(path.join(root, "tabs.json"), JSON.stringify({
    generation: 4,
    active_tab_id: frontId,
    tabs: [
      { tab_id: frontId, url: "https://front.example/home", title: "Front" },
      { tab_id: bgId, url: "https://old-saved.example/never-load", title: "Old Saved" },
    ],
  }));

  await host.start();
  const state = await host.request({ op: "state" });
  const bgTarget = host.tabs.get(bgId).target_id;
  assert.ok(host.browser.documentIdsByTarget.get(bgTarget)?.startsWith("deferred:"), "unvisited background tab starts with synthetic deferred document_id");

  const origSend = connection.send.bind(connection);
  connection.send = async (method, params, session) => {
    const target = session?.replace("session-", "");
    if (method === "Page.navigate" && target && pages.has(target)) {
      const loaderId = `doc-nav-${target}`;
      pages.set(target, { ...pages.get(target), url: params.url, document_id: loaderId });
      sent.push({ method, params, session });
      return { frameId: "frame", loaderId };
    }
    if (method === "Page.getFrameTree" && target && pages.has(target)) {
      sent.push({ method, params, session });
      const page = pages.get(target);
      return { frameTree: { frame: { id: "frame", url: page.url ?? "about:blank", loaderId: page.document_id ?? `doc-${target}` } } };
    }
    return origSend(method, params, session);
  };

  const navigated = await host.request({
    op: "navigate",
    tab_id: bgId,
    generation: state.generation,
    url: "https://direct-target.example/new",
    _agent_input: true,
  });
  const navUrls = sent.filter(m => m.method === "Page.navigate").map(m => m.params.url);
  assert.equal(navUrls.includes("https://old-saved.example/never-load"), false, "direct agent navigate must not load the old saved URL first");
  assert.equal(navUrls.includes("https://direct-target.example/new"), true, "direct agent navigate must reach the requested URL");
  assert.equal(pages.get(bgTarget)?.url, "https://direct-target.example/new");
  assert.equal(navigated.tabs.find(t => t.tab_id === bgId)?.url, "https://direct-target.example/new");
}, { realCdp: true }));

test("Row 2372 P2: commit-wait timeout on slow deferred restore refuses to snapshot about:blank (both concurrent reader and initiating reader)", () => using(async ({ host, pages, connection }, root) => {
  const frontId = "host-tab-slow-front";
  const bgShowId = "host-tab-slow-show";
  const bgInitId = "host-tab-slow-init";
  await writeFile(path.join(root, "tabs.json"), JSON.stringify({
    generation: 5,
    active_tab_id: frontId,
    tabs: [
      { tab_id: frontId, url: "https://front.example/home", title: "Front" },
      { tab_id: bgShowId, url: "https://slow-show.example/page", title: "Slow Show" },
      { tab_id: bgInitId, url: "https://slow-init.example/page", title: "Slow Init" },
    ],
  }));

  await host.start();
  host.deferredCommitWaitMs = 40;
  const state = await host.request({ op: "state" });
  let snapCount = 0;
  const origSnap = host.browser.snapshot.bind(host.browser);
  host.browser.snapshot = async binding => { snapCount++; return origSnap(binding); };

  // Case 1: show_tab starts a slow restored page whose server has not committed yet (page stays about:blank until late commit).
  const showTarget = host.tabs.get(bgShowId).target_id;
  const origSend = connection.send.bind(connection);
  connection.send = async (method, params, session) => {
    if (method === "Page.navigate" && params?.url === "https://slow-show.example/page") {
      return { frameId: "frame-slow", loaderId: pages.get(showTarget)?.document_id };
    }
    return origSend(method, params, session);
  };
  let resolveMove;
  host.browser.whenDocumentMoves = () => ({ promise: new Promise(resolve => { resolveMove = resolve; }), cancel() {} });
  await host.request({ op: "show_tab", tab_id: bgShowId, generation: state.generation });
  const blankDoc = host.deferredRestoreTabs.get(bgShowId)?.blankDocId;
  assert.ok(blankDoc, "slow show_tab records blankDocId while commit is pending");
  host.browser.documentIdsByTarget ??= new Map();
  host.browser.documentIdsByTarget.set(showTarget, blankDoc);

  await assert.rejects(
    host.request({ op: "snapshot", tab_id: bgShowId, generation: state.generation, _agent_input: true }),
    error => error?.code === "browser_cdp_timeout",
    "concurrent snapshot after commit-wait expiry must fail with browser_cdp_timeout instead of reading about:blank",
  );
  assert.equal(snapCount, 0, "snapshot must never execute against uncommitted about:blank");

  // Once the slow server finally commits, a follow-up snapshot succeeds against the committed document.
  const committedDoc = `${blankDoc}-late-commit`;
  pages.get(showTarget).url = "https://slow-show.example/page";
  pages.get(showTarget).document_id = committedDoc;
  host.browser.documentIdsByTarget.set(showTarget, committedDoc);
  resolveMove?.();
  await host.request({ op: "snapshot", tab_id: bgShowId, generation: state.generation, _agent_input: true });
  assert.equal(snapCount, 1);

  // Case 2: initiating waitForCommit resume (snapshot directly on unvisited tab) times out as still_loading.
  const origNav = host.browser.navigate.bind(host.browser);
  host.browser.navigate = async () => {
    throw Object.assign(new Error("browser CDP method Page.navigate timed out after 5000ms"), { code: "browser_cdp_timeout" });
  };
  try {
    await assert.rejects(
      host.request({ op: "snapshot", tab_id: bgInitId, generation: state.generation, _agent_input: true }),
      error => error?.code === "browser_cdp_timeout",
      "initiating snapshot whose deferred navigate timed out must not proceed against about:blank",
    );
    assert.equal(snapCount, 1, "initiating snapshot must not execute against uncommitted about:blank");
    assert.equal(host.deferredRestoreTabs.get(bgInitId)?.navigated, true, "in-flight load stays marked navigated for later reads");
  } finally {
    host.browser.navigate = origNav;
  }
}));

test("v7 hidden-tabs-rest: agent wait re-acquires holdBackground on a background tab after idle release", () => using(async ({ host, sent }) => {
  const fg = await host.request({ op: "open", url: "https://example.com/fg" });
  const bg = await host.request({ op: "open", url: "https://example.com/bg", focused_agent: true });
  const targetBg = host.tabs.get(bg.tab_id).target_id;
  host.activeTarget = host.tabs.get(fg.tab_id).target_id;
  host.browser.inputCapture = new BrowserInputCapture();

  await host.releaseBackground(targetBg);
  assert.equal(host.backgroundHolds.has(targetBg), false, "precondition: background hold expired");
  const screencastsBefore = sent.filter(call => call.method === "Page.startScreencast").length;

  const reply = await host.request({
    op: "wait",
    tab_id: bg.tab_id,
    generation: host.generation,
    url_contains: "/bg",
    timeout_ms: 500,
    focused_agent: true,
  });
  assert.equal(reply.matched, true);
  assert.equal(host.backgroundHolds.has(targetBg), true, "agent wait acquires holdBackground for background tab");
  assert.ok(sent.filter(call => call.method === "Page.startScreencast").length > screencastsBefore, "background wait starts renderer capture");
}));

test("v7 hidden-tabs-rest: whole-page display_subscribe and display_park unpark hold a background tab while watched", () => using(async ({ host, sent }) => {
  const previousDisplay = process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;
  process.env.CHARIOX_KERNEL_BROWSER_DISPLAY = "1";
  try {
    const bg = await host.request({ op: "open", url: "https://example.com/bg" });
    const fg = await host.request({ op: "open", url: "https://example.com/fg" });
    const targetBg = host.tabs.get(bg.tab_id).target_id;
    host.activeTarget = host.tabs.get(fg.tab_id).target_id;
    host.browser.inputCapture = new BrowserInputCapture();

    assert.equal(host.backgroundHolds.has(targetBg), false, "ordinary hidden person tab has no background hold");
    const sub = await host.request({
      op: "display_subscribe",
      tab_id: bg.tab_id,
      generation: host.generation,
      codecs: ["png"],
      bitrate: 1_000_000,
      device_scale_factor: 1,
    }, { observed_by: "terminal:viewer" });
    await host.backgroundHolds.get(targetBg)?.pending;
    assert.equal(host.backgroundHolds.has(targetBg), true, "whole-page display_subscribe holds background tab");

    await host.request({ op: "display_park", subscription_id: sub.subscription_id, generation: host.generation, parked: true }, { observed_by: "terminal:viewer" });
    assert.equal(host.backgroundHolds.has(targetBg), false, "parking display releases background hold immediately");

    await host.request({ op: "display_park", subscription_id: sub.subscription_id, generation: host.generation, parked: false }, { observed_by: "terminal:viewer" });
    await host.backgroundHolds.get(targetBg)?.pending;
    assert.equal(host.backgroundHolds.has(targetBg), true, "unparking display re-acquires background hold");

    await host.request({ op: "unsubscribe", subscription_id: sub.subscription_id, generation: host.generation }, { observed_by: "terminal:viewer" });
    assert.equal(host.backgroundHolds.has(targetBg), false, "unsubscribe releases background hold immediately");
  } finally {
    if (previousDisplay === undefined) delete process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;
    else process.env.CHARIOX_KERNEL_BROWSER_DISPLAY = previousDisplay;
  }
}, { backgroundIdleMs: 30_000 }));

test("v7 hidden-tabs-rest: keepBackground retains hold while a background tab has an active download", () => using(async ({ host }) => {
  const fg = await host.request({ op: "open", url: "https://example.com/fg" });
  const bg = await host.request({ op: "open", url: "https://example.com/bg", focused_agent: true });
  const targetBg = host.tabs.get(bg.tab_id).target_id;
  host.activeTarget = host.tabs.get(fg.tab_id).target_id;
  host.browser.inputCapture = new BrowserInputCapture();

  await host.holdBackground(host.tabs.get(bg.tab_id));
  host.downloads.records.set("dl-1", { download_id: "dl-1", tab_id: bg.tab_id, session: "agent", state: "in_progress" });
  await new Promise(resolve => setTimeout(resolve, 120));
  await host.keepBackground();
  assert.equal(host.backgroundHolds.has(targetBg), true, "in-progress download retains background hold past idle linger");

  host.downloads.records.get("dl-1").state = "done";
  await new Promise(resolve => setTimeout(resolve, 120));
  await host.keepBackground();
  assert.equal(host.backgroundHolds.has(targetBg), false, "completed download allows idle background hold to release");
}, { backgroundIdleMs: 60 }));

test("v7 hidden-tabs-rest review P2-2: agent wait on an arriving background tab does not stall on holdBackground and honors signal abort", () => using(async ({ host }) => {
  const fg = await host.request({ op: "open", url: "https://example.com/fg" });
  const bg = await host.request({ op: "open", url: "https://example.com/bg", focused_agent: true });
  const targetBg = host.tabs.get(bg.tab_id).target_id;
  host.activeTarget = host.tabs.get(fg.tab_id).target_id;

  let releaseHold;
  const blockedHold = new Promise(resolve => { releaseHold = resolve; });
  let holdCalls = 0;
  host.holdBackground = async () => { holdCalls++; await blockedHold; };

  // Arriving background tab must not block op:"wait" on holdBackground.
  host.browser.arrivingTargets = new Set([targetBg]);
  host.browser.suspendedPageFrames = new Map();
  host.browser.pageFramesByTarget = new Map([[targetBg, { frame: { url: "https://example.com/bg" } }]]);
  const t0 = Date.now();
  const arrivingReply = await host.request({
    op: "wait",
    tab_id: bg.tab_id,
    generation: host.generation,
    url_contains: "/bg",
    timeout_ms: 80,
    focused_agent: true,
  });
  assert.equal(holdCalls, 1, "arriving wait still starts holdBackground asynchronously");
  assert.ok(Date.now() - t0 < 500, "arriving wait does not block on stalled holdBackground");
  assert.equal(typeof arrivingReply.matched, "boolean");

  // Non-arriving background tab awaiting holdBackground must abort immediately when signal cancels.
  host.browser.arrivingTargets.delete(targetBg);
  const controller = new AbortController();
  setTimeout(() => controller.abort(), 30);
  const tAbort = Date.now();
  await assert.rejects(
    host.request({
      op: "wait",
      tab_id: bg.tab_id,
      generation: host.generation,
      url_contains: "/never",
      timeout_ms: 5000,
      focused_agent: true,
    }, { signal: controller.signal }),
    { code: "browser_action_cancelled" },
  );
  assert.ok(Date.now() - tAbort < 500, "wait cancels promptly while awaiting holdBackground");
  releaseHold();
}));

test("v7 hidden-tabs-rest review P2-3: display_resume acquires holdBackground only after authorized unparked resume and display_park checks stream.parked", () => using(async ({ host }) => {
  const previousDisplay = process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;
  process.env.CHARIOX_KERNEL_BROWSER_DISPLAY = "1";
  try {
    const bg = await host.request({ op: "open", url: "https://example.com/bg" });
    const fg = await host.request({ op: "open", url: "https://example.com/fg" });
    const targetBg = host.tabs.get(bg.tab_id).target_id;
    host.activeTarget = host.tabs.get(fg.tab_id).target_id;
    host.browser.inputCapture = new BrowserInputCapture();

    const sub = await host.request({
      op: "display_subscribe",
      tab_id: bg.tab_id,
      generation: host.generation,
      codecs: ["png"],
      bitrate: 1_000_000,
      device_scale_factor: 1,
      observed_by: "terminal:viewer",
    });
    await host.backgroundHolds.get(targetBg)?.pending;
    const stream = host.displays.get(sub.subscription_id);
    stream.document_id = host.tabs.get(bg.tab_id).document_id;

    // Park both holders (watch + view): clearing only one keeps stream.parked === true and must NOT acquire holdBackground.
    await host.request({ op: "display_park", subscription_id: sub.subscription_id, generation: host.generation, parked: true, watch: true, observed_by: "terminal:viewer" });
    await host.request({ op: "display_park", subscription_id: sub.subscription_id, generation: host.generation, parked: true, watch: false, observed_by: "terminal:viewer" });
    assert.equal(host.backgroundHolds.has(targetBg), false);
    await host.request({ op: "display_park", subscription_id: sub.subscription_id, generation: host.generation, parked: false, watch: true, observed_by: "terminal:viewer" });
    assert.equal(stream.parked, true, "stream stays parked while view holder remains");
    assert.equal(host.backgroundHolds.has(targetBg), false, "partial unpark must not acquire holdBackground while stream.parked is true");

    // Clear remaining park holder, then suspend and test unauthorized vs authorized display_resume.
    await host.request({ op: "display_park", subscription_id: sub.subscription_id, generation: host.generation, parked: false, watch: false, observed_by: "terminal:viewer" });
    await host.backgroundHolds.get(targetBg)?.pending;
    assert.equal(host.backgroundHolds.has(targetBg), true);

    await host.request({ op: "display_suspend", subscription_id: sub.subscription_id, generation: host.generation, observed_by: "terminal:viewer" });
    assert.equal(host.backgroundHolds.has(targetBg), false);

    // Unauthorized display_resume must fail without acquiring holdBackground.
    await assert.rejects(
      host.request({ op: "display_resume", subscription_id: sub.subscription_id, generation: host.generation, observed_by: "terminal:intruder" }),
      { code: "user_domain_not_granted" },
    );
    assert.equal(host.backgroundHolds.has(targetBg), false, "rejected display_resume must not acquire holdBackground");

    let subId = sub.subscription_id;
    // Authorized resume of a suspended+parked display must NOT acquire holdBackground.
    subId = (await host.request({ op: "display_resume", subscription_id: subId, generation: host.generation, observed_by: "terminal:viewer" })).subscription_id;
    await host.request({ op: "display_park", subscription_id: subId, generation: host.generation, parked: true, observed_by: "terminal:viewer" });
    await host.request({ op: "display_suspend", subscription_id: subId, generation: host.generation, observed_by: "terminal:viewer" });
    subId = (await host.request({ op: "display_resume", subscription_id: subId, generation: host.generation, observed_by: "terminal:viewer" })).subscription_id;
    assert.equal(host.backgroundHolds.has(targetBg), false, "resuming a parked display must not acquire holdBackground");

    // Authorized resume of an unparked background display acquires holdBackground only after suspended is cleared.
    await host.request({ op: "display_park", subscription_id: subId, generation: host.generation, parked: false, observed_by: "terminal:viewer" });
    await host.request({ op: "display_suspend", subscription_id: subId, generation: host.generation, observed_by: "terminal:viewer" });
    let heldWhileSuspended = null;
    const origHold = host.holdBackground.bind(host);
    host.holdBackground = async (tab, opts) => {
      if (tab.target_id === targetBg) heldWhileSuspended = stream.suspended;
      return origHold(tab, opts);
    };
    await host.request({ op: "display_resume", subscription_id: subId, generation: host.generation, observed_by: "terminal:viewer" });
    await host.backgroundHolds.get(targetBg)?.pending;
    assert.equal(heldWhileSuspended, false, "display_resume acquires holdBackground only after stream.suspended is cleared");
    assert.equal(host.backgroundHolds.has(targetBg), true, "authorized unparked display_resume holds background tab");
  } finally {
    if (previousDisplay === undefined) delete process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;
    else process.env.CHARIOX_KERNEL_BROWSER_DISPLAY = previousDisplay;
  }
}, { backgroundIdleMs: 30_000 }));

test("v7 hidden-tabs-rest review P3-4: holdWatchedBackground holds a transferring foreground tab moving to background and releases when done", () => using(async ({ host }) => {
  const tabA = await host.request({ op: "open", url: "https://example.com/a" });
  const tabB = await host.request({ op: "open", url: "https://example.com/b" });
  const targetA = host.tabs.get(tabA.tab_id).target_id;
  const targetB = host.tabs.get(tabB.tab_id).target_id;
  host.browser.inputCapture = new BrowserInputCapture();

  host.downloads.records.set("dl-fg", { download_id: "dl-fg", tab_id: tabA.tab_id, session: "browser-viewer", state: "in_progress" });
  host.activeTarget = targetB;
  host.holdWatchedBackground(targetA);
  await host.backgroundHolds.get(targetA)?.pending;
  assert.equal(host.backgroundHolds.has(targetA), true, "foreground tab with active transfer acquires background hold when moving behind");

  await host.keepBackground();
  assert.equal(host.backgroundHolds.has(targetA), true, "background hold stays alive while transfer is in progress");

  host.downloads.records.get("dl-fg").state = "done";
  await host.keepBackground();
  assert.equal(host.backgroundHolds.has(targetA), false, "transfer-only background hold releases immediately after transfer completes");
}, { backgroundIdleMs: 60 }));

test("Row 2339: reconcile keeps previous active tab when tabGroups.active() transiently returns null", () => using(async ({ host }) => {
  const first = await host.request({ op: "open", url: "https://example.com/first" });
  const second = await host.request({ op: "open", url: "https://example.com/second", background: true });
  const firstTarget = host.tabs.get(first.tab_id).target_id;
  const secondTarget = host.tabs.get(second.tab_id).target_id;
  let nativeActive = firstTarget;
  let retired = 0;
  let heldBg = 0;
  host.tabGroups = { active: async () => nativeActive };
  host.activeTarget = firstTarget;
  const origRetire = host.retireNativeForeground.bind(host);
  const origHold = host.holdWatchedBackground.bind(host);
  host.retireNativeForeground = async (...args) => { retired++; return origRetire(...args); };
  host.holdWatchedBackground = (...args) => { heldBg++; return origHold(...args); };

  // 1. Transient null from tabGroups.active() while previous tab is still alive preserves activeTarget & active_tab_id.
  nativeActive = null;
  const transient = await host.reconcile();
  assert.equal(host.activeTarget, firstTarget, "transient null native active must keep previous live target");
  assert.equal(transient.active_tab_id, first.tab_id, "transient null native active must not report active_tab_id: null");
  assert.equal(retired, 0, "keeping previous active target must not retire native foreground");
  assert.equal(heldBg, 0, "keeping previous active target must not hold previous tab as background");

  // 2. Real native switch to another tab still updates active_tab_id.
  nativeActive = secondTarget;
  const switched = await host.reconcile();
  assert.equal(host.activeTarget, secondTarget);
  assert.equal(switched.active_tab_id, second.tab_id);

  // 3. Unmanaged native target (non-null) still supersedes previous managed tab and reports active_tab_id: null.
  nativeActive = "unmanaged-chrome-target";
  const unmanaged = await host.reconcile();
  assert.equal(host.activeTarget, "unmanaged-chrome-target");
  assert.equal(unmanaged.active_tab_id, null);

  // 4. Closing the previously active tab while tabGroups.active() returns null drops activeTarget to null.
  nativeActive = secondTarget;
  await host.reconcile();
  nativeActive = null;
  await host.request({ op: "close", tab_id: second.tab_id, generation: second.generation });
  assert.equal(host.activeTarget, null, "closing the active tab while native active is null must not retain a closed target");
}));

test("Row 2339: activeMirrorFront mirror middle-click clears its pendingActive and keeps active_tab_id", () => using(async ({ host, connection }) => {
  const opener = await host.request({ op: "open", url: "https://example.com/opener" });
  const openerTarget = host.tabs.get(opener.tab_id).target_id;
  host.tabGroups = {
    active: async () => openerTarget,
    cachedActive: () => openerTarget,
  };
  host.activeTarget = openerTarget;
  const send = connection.send.bind(connection);
  host.mirror.resolveInput = async (_tab, input) => ({
    fenced: false,
    perform: async () => {
      if (input.action?.kind === "click" && input.action?.button === "middle") {
        await send("Target.createTarget", { url: "https://example.com/bg-mirror" });
      }
    },
  });

  const middleReply = await host.request({
    op: "input",
    tab_id: opener.tab_id,
    generation: opener.generation,
    document_id: host.tabs.get(opener.tab_id).document_id,
    input: { kind: "mirror", action: { kind: "click", node_id: "n1", x: 10, y: 10, button: "middle" } },
  });
  assert.equal(middleReply.active_tab_id, opener.tab_id, "activeMirrorFront middle-click reply must keep active_tab_id");
  assert.equal(host.pendingActive, null, "activeMirrorFront middle-click must not leak pendingActive");

  const keyReply = await host.request({
    op: "input",
    tab_id: opener.tab_id,
    generation: opener.generation,
    document_id: host.tabs.get(opener.tab_id).document_id,
    input: { kind: "mirror", action: { kind: "key", key: "a" } },
  });
  assert.equal(keyReply.active_tab_id, opener.tab_id, "activeMirrorFront key reply must keep active_tab_id");
  assert.equal(host.pendingActive, null, "activeMirrorFront key must not leak pendingActive");
}));

test("Row 2339: overlapping reconcile during input on already-active tab does not flash active_tab_id: null", () => using(async ({ host }) => {
  const opener = await host.request({ op: "open", url: "https://example.com/opener" });
  const openerTarget = host.tabs.get(opener.tab_id).target_id;
  const gates = [Promise.withResolvers(), Promise.withResolvers()];
  let activeCalls = 0;
  host.tabGroups = {
    active: async () => {
      const idx = activeCalls++;
      if (idx < gates.length) await gates[idx].promise;
      return openerTarget;
    },
  };
  host.activeTarget = openerTarget;
  // Simulate rememberSelection() having recorded input intent on the already-active tab.
  host.pendingActive = { tab_id: opener.tab_id, until: Date.now(), known: new Set([openerTarget]) };

  const first = host.reconcile({ readOnly: true });
  while (activeCalls < 1) await new Promise(setImmediate);
  const second = host.reconcile({ readOnly: true });
  while (activeCalls < 2) await new Promise(setImmediate);

  // Release first reconcile so it hits `if (observation < this.observed) return this.tabState()` while second is still pending.
  gates[0].resolve();
  const firstState = await first;
  assert.equal(firstState.active_tab_id, opener.tab_id, "overlapping reconcile must not flash active_tab_id: null for an already-active tab");

  gates[1].resolve();
  const secondState = await second;
  assert.equal(secondState.active_tab_id, opener.tab_id);
  assert.equal(host.pendingActive, null);

  // Restore intent pointing at another tab still hides active_tab_id until settled.
  const other = await host.request({ op: "open", url: "https://example.com/other", background: true });
  host.pendingActive = { tab_id: other.tab_id, until: Date.now() + 30_000 };
  assert.equal(host.tabState().active_tab_id, null, "cross-tab restore pendingActive still reports null until settled");
}));

test("Row 2339: with tabGroups enabled, late Chrome switch answers never leave the old tab active", () => using(async ({ host }) => {
  const first = await host.request({ op: "open", url: "https://example.com/first" });
  const second = await host.request({ op: "open", url: "https://example.com/second", background: true });
  const firstTarget = host.tabs.get(first.tab_id).target_id;
  const secondTarget = host.tabs.get(second.tab_id).target_id;
  const retiredTargets = [];
  const origRetire = host.retireNativeForeground.bind(host);
  host.retireNativeForeground = async target => { retiredTargets.push(target); return origRetire(target); };

  // 1. Transient null while switching, followed by a late answer naming the new tab: switches cleanly to second and retires first.
  const lateSwitch = Promise.withResolvers();
  let calls = 0;
  host.tabGroups = {
    active: async () => {
      const idx = calls++;
      if (idx === 0) return null;
      if (idx === 1) return lateSwitch.promise;
      return secondTarget;
    },
  };
  host.activeTarget = firstTarget;

  const duringNull = await host.reconcile();
  assert.equal(duringNull.active_tab_id, first.tab_id);
  const lateReconcile = host.reconcile();
  while (calls < 2) await new Promise(setImmediate);
  lateSwitch.resolve(secondTarget);
  const afterSwitch = await lateReconcile;
  assert.equal(host.activeTarget, secondTarget);
  assert.equal(afterSwitch.active_tab_id, second.tab_id, "late native switch answer must move active_tab_id to the new tab");
  assert.deepEqual(retiredTargets, [secondTarget], "switching to the new tab must retire the old foreground");

  // 2. An older reconcile that resolves late with null (after a newer reconcile already saw secondTarget) never reverts to first.
  const staleGate = Promise.withResolvers();
  const freshGate = Promise.withResolvers();
  let overlapCalls = 0;
  host.activeTarget = firstTarget;
  host.tabGroups = {
    active: async () => {
      const idx = overlapCalls++;
      if (idx === 0) return staleGate.promise;
      return freshGate.promise;
    },
  };
  const older = host.reconcile();
  while (overlapCalls < 1) await new Promise(setImmediate);
  const newer = host.reconcile();
  while (overlapCalls < 2) await new Promise(setImmediate);
  freshGate.resolve(secondTarget);
  const newerState = await newer;
  assert.equal(newerState.active_tab_id, second.tab_id);
  staleGate.resolve(null);
  const olderState = await older;
  assert.equal(host.activeTarget, secondTarget, "late older reconcile returning null must not revert activeTarget to the old tab");
  assert.equal(olderState.active_tab_id, second.tab_id);

  // 3. Late switch to an unmanaged Chrome tab drops active_tab_id to null (never keeps the old managed tab active).
  const unmanagedGate = Promise.withResolvers();
  let unmanagedCalls = 0;
  host.tabGroups = {
    active: async () => (unmanagedCalls++ === 0 ? null : unmanagedGate.promise),
  };
  await host.reconcile();
  const lateUnmanaged = host.reconcile();
  while (unmanagedCalls < 2) await new Promise(setImmediate);
  unmanagedGate.resolve("unmanaged-settings-target");
  const unmanagedState = await lateUnmanaged;
  assert.equal(host.activeTarget, "unmanaged-settings-target");
  assert.equal(unmanagedState.active_tab_id, null, "late unmanaged switch must clear active_tab_id instead of keeping the old tab");
}));

test("Row 2406: cold start with saved window_layout sizes the active front tab before first load, keeps background tabs asleep (#4260), and skips screenshot wait only for restore", () => using(async ({ host, chromium, connection }, root) => {
  await writeFile(path.join(root, "tabs.json"), JSON.stringify({
    generation: 2,
    active_tab_id: "host-tab-front1",
    groups: [],
    tabs: [
      { tab_id: "host-tab-bg0", url: "https://example.com/bg-zero", title: "Background Zero" },
      { tab_id: "host-tab-front1", url: "https://example.com/front-one", title: "Front One" },
    ],
    card_frames: [],
    window_layout: { width: 390, height: 704 },
  }));

  const send = connection.send;
  const bounds = { width: 1280, height: 888, windowState: "normal" };
  const keepaliveBounds = { width: 1280, height: 921, windowState: "normal" };
  let activeTargetId = null;
  const events = [];
  const startCalls = [];
  const origStart = chromium.start.bind(chromium);
  chromium.start = async options => {
    startCalls.push(options);
    return origStart(options);
  };
  connection.send = async (method, params, session) => {
    if (method === "Target.activateTarget") activeTargetId = params.targetId;
    if (method === "Browser.getWindowForTarget") {
      if (!fixture.popups.includes(params.targetId)) events.push({ kind: "getWindow", targetId: params.targetId });
      return fixture.popups.includes(params.targetId)
        ? { windowId: 8, bounds: { ...keepaliveBounds } }
        : { windowId: 7, bounds: { ...bounds } };
    }
    if (method === "Browser.setWindowBounds") {
      if (params.windowId === 8) { Object.assign(keepaliveBounds, params.bounds); return {}; }
      events.push({ kind: "setWindowBounds", bounds: { ...params.bounds } });
      Object.assign(bounds, params.bounds);
      return {};
    }
    if (method === "Emulation.setDeviceMetricsOverride") {
      events.push({ kind: "setMetrics", session, width: params.width, height: params.height });
    }
    if (method === "Page.navigate") {
      events.push({ kind: "navigate", session, url: params.url });
    }
    if (method === "Page.captureScreenshot") {
      events.push({ kind: "captureScreenshot", session });
    }
    if (method === "Page.getLayoutMetrics") {
      return { cssVisualViewport: { scale: 1, zoom: 1, pageX: 0, pageY: 0 }, cssLayoutViewport: { clientWidth: bounds.width, clientHeight: bounds.height - 88 } };
    }
    return send(method, params, session);
  };
  const reconcile = host.reconcile.bind(host);
  host.reconcile = async options => {
    host.tabGroups = { active: async () => activeTargetId, sync: async () => true, close() {}, keepalive: async () => {}, viewport: () => null };
    return reconcile(options);
  };

  const recovered = await host.request({ op: "start" });
  assert.equal(recovered.active_tab_id, "host-tab-front1", "front tab stays active after restart");
  assert.deepEqual(startCalls.at(-1)?.windowLayout, { width: 390, height: 704 }, "saved windowLayout is passed before Chrome launch");
  assert.deepEqual(host.pageSize("host-tab-front1"), { width: 390, height: 704 });
  assert.equal(host.deferredRestoreTabs.has("host-tab-bg0"), true, "background tab stays asleep under #4260 lazy restore");
  assert.equal(host.deferredRestoreTabs.has("host-tab-front1"), false, "front tab is not deferred");

  const frontTarget = host.tabs.get("host-tab-front1").target_id;
  const bgTarget = host.tabs.get("host-tab-bg0").target_id;
  const resizeGetWindow = events.filter(e => e.kind === "getWindow");
  assert.equal(resizeGetWindow[0]?.targetId, frontTarget, "restoreWindowLayout must target the active front tab, not tab 0");
  assert.notEqual(resizeGetWindow[0]?.targetId, bgTarget);

  const boundsIdx = events.findIndex(e => e.kind === "setWindowBounds");
  const navEvents = events.filter(e => e.kind === "navigate");
  const firstNavIdx = events.findIndex(e => e.kind === "navigate");
  assert(boundsIdx >= 0 && firstNavIdx > boundsIdx, "Browser.setWindowBounds runs before front tab Page.navigate");
  const metricsBeforeNav = events.slice(0, firstNavIdx).filter(e => e.kind === "setMetrics" && e.width === 390 && e.height === 704);
  assert(metricsBeforeNav.length >= 1, `front tab laid out at 390x704 before first navigate (got ${metricsBeforeNav.length})`);
  assert.deepEqual(navEvents.map(e => e.url), ["https://example.com/front-one"], "only the front page navigates at cold start, and only once");
  assert(!events.some(e => e.kind === "captureScreenshot"), "no Page.captureScreenshot during cold-start restore");

  const persisted = JSON.parse(await readFile(path.join(root, "tabs.json"), "utf8"));
  assert.deepEqual(persisted.tabs.map(t => t.url), ["https://example.com/bg-zero", "https://example.com/front-one"]);
  assert.deepEqual(persisted.window_layout, { width: 390, height: 704 });
  assert.equal(persisted.active_tab_id, "host-tab-front1");
}, { realCdp: true }));

test("Row 2406: cold start with no saved layout at all restores tabs directly at default geometry without window resize", () => using(async ({ host, chromium, connection }, root) => {
  await host.request({ op: "open", url: "https://example.com/one" });
  const second = await host.request({ op: "open", url: "https://example.com/two" });
  assert.equal(JSON.parse(await readFile(path.join(root, "tabs.json"), "utf8")).window_layout, null);

  const send = connection.send;
  const moves = [];
  const startCalls = [];
  const origStart = chromium.start.bind(chromium);
  chromium.start = async options => {
    startCalls.push(options);
    return origStart(options);
  };
  connection.send = async (method, params, session) => {
    if (method === "Browser.setWindowBounds" && params.windowId === 7) moves.push(params.bounds);
    return send(method, params, session);
  };

  chromium.child.exitCode = 1;
  const recovered = await host.request({ op: "start" });
  assert.equal(startCalls.at(-1)?.windowLayout, null);
  assert.deepEqual(moves, []);
  assert.equal(host.windowLayout, null);
  assert.equal(host.resizeSettled, null);
  assert.equal(recovered.active_tab_id, second.active_tab_id);
  assert.deepEqual(recovered.tabs.map(t => t.url), ["https://example.com/one", "https://example.com/two"]);
}));

test("Row 2406: an agent opening a page with nobody looking inherits restored windowLayout without stealing foreground", () => using(async ({ host, chromium, connection }) => {
  const first = await host.request({ op: "open", url: "https://example.com/person" });
  const send = connection.send;
  const bounds = { width: 1280, height: 888, windowState: "normal" };
  const keepaliveBounds = { width: 1280, height: 921, windowState: "normal" };
  let screenshots = 0;
  connection.send = async (method, params, session) => {
    if (method === "Browser.getWindowForTarget") return fixture.popups.includes(params.targetId)
      ? { windowId: 8, bounds: { ...keepaliveBounds } }
      : { windowId: 7, bounds: { ...bounds } };
    if (method === "Browser.setWindowBounds") {
      if (params.windowId === 8) { Object.assign(keepaliveBounds, params.bounds); return {}; }
      Object.assign(bounds, params.bounds);
      return {};
    }
    if (method === "Page.captureScreenshot") screenshots++;
    return send(method, params, session);
  };
  await host.request({ op: "resize", tab_id: first.tab_id, generation: first.generation, width: 900, height: 600 });
  Object.assign(bounds, { width: 1280, height: 888 });
  chromium.child.exitCode = 1;
  const recovered = await host.request({ op: "start" });
  const agentOpened = await host.request({ op: "open", url: "https://example.com/agent-page", _agent_input: true });
  assert.equal(agentOpened.active_tab_id, recovered.active_tab_id, "agent open stays in background");
  assert.deepEqual(host.pageSize(agentOpened.tab_id), { width: 900, height: 600 }, "agent page inherits restored windowLayout");
  assert.equal(screenshots, 0, "no screenshot frame wait during restore or open");
}));

test("Row 2407: reconcile announces personSelection before activating the restored active tab so tab-groups fold cannot pull focus back to tab 0", () => using(async ({ host, connection }) => {
  const first = await host.request({ op: "open", url: "https://example.com/bg-zero" });
  const second = await host.request({ op: "open", url: "https://example.com/front-one" });
  const firstTarget = host.tabs.get(first.tab_id).target_id;
  const secondTarget = host.tabs.get(second.tab_id).target_id;
  const order = [];
  const origSend = connection.send.bind(connection);
  connection.send = async (method, params, session) => {
    if (method === "Target.activateTarget") order.push(["activate", params.targetId]);
    return origSend(method, params, session);
  };
  host.tabGroups = {
    active: async () => firstTarget,
    personSelection: async () => { order.push(["personSelection"]); },
    close() {},
  };
  host.pendingActive = { tab_id: second.tab_id, until: Date.now() + 30_000 };
  const state = await host.reconcile({ readOnly: true, focusWindow: true });
  assert.equal(state.active_tab_id, second.tab_id);
  const psIdx = order.findIndex(([kind]) => kind === "personSelection");
  const actIdx = order.findIndex(([kind, target]) => kind === "activate" && target === secondTarget);
  assert.ok(psIdx >= 0 && actIdx > psIdx, `personSelection must precede Target.activateTarget for restored active tab: ${JSON.stringify(order)}`);
}));

const makeVideoPage = async (videos) => {
  const vm = await import("node:vm");
  const nodes = videos.map((init) => ({
    paused: Boolean(init.paused),
    ended: Boolean(init.ended),
    muted: init.muted ?? true,
    volume: init.volume ?? 1,
    currentTime: init.currentTime ?? 0,
    ...(init.played !== undefined ? { played: init.played } : {}),
    ...(init.webkitAudioDecodedByteCount !== undefined ? { webkitAudioDecodedByteCount: init.webkitAudioDecodedByteCount } : {}),
    ...(init.webkitDecodedFrameCount !== undefined ? { webkitDecodedFrameCount: init.webkitDecodedFrameCount } : {}),
    ...(init.audioTracks !== undefined ? { audioTracks: init.audioTracks } : {}),
    isConnected: init.isConnected ?? true,
    srcObject: null,
    playCalls: 0,
    pauseCalls: 0,
    pause() { this.pauseCalls++; this.paused = true; },
    play() { this.playCalls++; this.paused = false; return Promise.resolve(); },
  }));
  const doc = {
    querySelectorAll(sel) {
      if (sel === "video") return nodes;
      return [];
    },
  };
  const ctx = vm.createContext({ document: doc, setTimeout });
  ctx.globalThis = ctx;
  return {
    videos: nodes,
    evalExpr(expression) { return vm.runInContext(expression, ctx); },
  };
};

test("pauseMedia timeout: pause runs in page but replies after 600 ms still resumes on viewer return", () => using(async ({ host, connection }) => {
  const opened = await host.request({ op: "open", url: "https://video.example/timeout" });
  const tabId = opened.tab_id;
  const tab = host.tabs.get(tabId);
  const targetId = tab.target_id;
  host.activeTarget = targetId;
  const page = await makeVideoPage([{ paused: false }]);
  let resumeEvals = 0;

  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sessionId) => {
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("querySelectorAll('video')")) {
      const value = page.evalExpr(params.expression);
      await new Promise(resolve => setTimeout(resolve, 680));
      return { result: { value } };
    }
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("delete globalThis[key]")) {
      resumeEvals++;
      return { result: { value: page.evalExpr(params.expression) } };
    }
    return origSend(method, params, sessionId);
  };

  const stream = { id: "m-timeout", tab_id: tabId, hiddenAt: 1, left: true };
  host.mirror.streams.set(stream.id, stream);
  host.tabUnwatchedAt.set(tabId, Date.now() - 1_000);
  await host.pauseUnwatchedMedia();

  assert.equal(page.videos[0].paused, true, "page paused the playing video before CDP timed out");
  assert.equal(host.pausedMedia.has(targetId), true, "host still remembers session after browser_cdp_timeout");

  stream.hiddenAt = undefined;
  stream.left = false;
  await host.wakeForViewer(targetId);
  assert.equal(resumeEvals, 1, "returning viewer runs RESUME_VIDEO_EXPRESSION");
  assert.equal(page.videos[0].paused, false, "timed-out paused video resumes on viewer return");
  assert.equal(page.videos[0].playCalls, 1);
}, { shownIdleMs: 60_000, unwatchedMediaPauseMs: 20 }));

test("pauseMedia retry: second try finds videos already paused and remembers them via rememberedCount", () => using(async ({ host, connection }) => {
  const opened = await host.request({ op: "open", url: "https://video.example/retry" });
  const tabId = opened.tab_id;
  const targetId = host.tabs.get(tabId).target_id;
  host.activeTarget = targetId;
  const page = await makeVideoPage([{ paused: false }]);

  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sessionId) => {
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && (params.expression.includes("querySelectorAll('video')") || params.expression.includes("delete globalThis[key]"))) {
      return { result: { value: page.evalExpr(params.expression) } };
    }
    return origSend(method, params, sessionId);
  };

  // First pause pauses the video in page; simulate pausedMedia having been missed (cleared) before retry.
  const first = await host.pauseMedia(targetId, connection, `session-${targetId}`);
  assert.equal(first.pausedCount, 1);
  assert.equal(page.videos[0].paused, true);
  host.pausedMedia.clear();

  // Second try sees paused === 0 because video is already paused, but remembered === 1.
  const second = await host.pauseMedia(targetId, connection, `session-${targetId}`);
  assert.equal(second.pausedCount, 0);
  assert.equal(second.rememberedCount, 1, "second try reports remembered videos already paused by host");
  assert.equal(host.pausedMedia.has(targetId), true, "second try still remembers session for viewer return");

  await host.wakeForViewer(targetId);
  assert.equal(page.videos[0].paused, false, "viewer return resumes video remembered on second try");
  assert.equal(page.videos[0].playCalls, 1);
}));

test("pauseMedia in-flight return: viewer back while pause is under way resumes on both slow reply and timeout", () => using(async ({ host, connection }) => {
  const opened = await host.request({ op: "open", url: "https://video.example/inflight" });
  const tabId = opened.tab_id;
  const targetId = host.tabs.get(tabId).target_id;
  host.activeTarget = targetId;
  const page = await makeVideoPage([{ paused: false }]);
  let mode = "slow";
  let releaseSlow;
  let resumeEvals = 0;

  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sessionId) => {
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("querySelectorAll('video')")) {
      const value = page.evalExpr(params.expression);
      if (mode === "slow") {
        await new Promise(resolve => { releaseSlow = resolve; });
      } else {
        await new Promise(resolve => setTimeout(resolve, 680));
      }
      return { result: { value } };
    }
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("delete globalThis[key]")) {
      resumeEvals++;
      return { result: { value: page.evalExpr(params.expression) } };
    }
    return origSend(method, params, sessionId);
  };

  // Sub-case A: viewer comes back while a slow (non-timing-out) pauseMedia is in flight.
  const stream = { id: "m-inflight", tab_id: tabId, hiddenAt: 1, left: true };
  host.mirror.streams.set(stream.id, stream);
  const inFlightSlow = host.pauseMedia(targetId, connection, `session-${targetId}`);
  await new Promise(resolve => setTimeout(resolve, 20));
  assert.equal(page.videos[0].paused, true);
  stream.hiddenAt = undefined;
  stream.left = false;
  releaseSlow();
  await inFlightSlow;
  await new Promise(resolve => setTimeout(resolve, 10));
  assert.equal(page.videos[0].paused, false, "slow in-flight pause immediately resumes when viewer already returned");
  assert.equal(resumeEvals, 1);

  // Sub-case B: viewer comes back while a >600 ms timing-out pauseMedia is in flight.
  mode = "timeout";
  stream.hiddenAt = 1;
  stream.left = true;
  const inFlightTimeout = host.pauseMedia(targetId, connection, `session-${targetId}`);
  await new Promise(resolve => setTimeout(resolve, 30));
  assert.equal(page.videos[0].paused, true);
  stream.hiddenAt = undefined;
  stream.left = false;
  await inFlightTimeout;
  await new Promise(resolve => setTimeout(resolve, 10));
  assert.equal(page.videos[0].paused, false, "timed-out in-flight pause immediately resumes when viewer already returned");
  assert.equal(resumeEvals, 2);
}));

test("pauseMedia timeout: a video paused by the person is never started on viewer return", () => using(async ({ host, connection }) => {
  const mixed = await host.request({ op: "open", url: "https://video.example/mixed" });
  const onlyUser = await host.request({ op: "open", url: "https://video.example/user-paused" });
  const mixedTarget = host.tabs.get(mixed.tab_id).target_id;
  const onlyUserTarget = host.tabs.get(onlyUser.tab_id).target_id;
  const pages = new Map([
    [`session-${mixedTarget}`, await makeVideoPage([{ paused: false }, { paused: true }])],
    [`session-${onlyUserTarget}`, await makeVideoPage([{ paused: true }])],
  ]);

  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sessionId) => {
    const page = pages.get(sessionId);
    if (page && method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("querySelectorAll('video')")) {
      const value = page.evalExpr(params.expression);
      await new Promise(resolve => setTimeout(resolve, 680));
      return { result: { value } };
    }
    if (page && method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("delete globalThis[key]")) {
      return { result: { value: page.evalExpr(params.expression) } };
    }
    return origSend(method, params, sessionId);
  };

  await host.pauseMedia(mixedTarget, connection, `session-${mixedTarget}`);
  await host.pauseMedia(onlyUserTarget, connection, `session-${onlyUserTarget}`);
  await host.wakeForViewer(mixedTarget);
  await host.wakeForViewer(onlyUserTarget);

  const mixedPage = pages.get(`session-${mixedTarget}`);
  assert.equal(mixedPage.videos[0].paused, false, "host-paused video resumes after timeout");
  assert.equal(mixedPage.videos[0].playCalls, 1);
  assert.equal(mixedPage.videos[1].paused, true, "person-paused sibling video is never started");
  assert.equal(mixedPage.videos[1].playCalls, 0);

  const userPage = pages.get(`session-${onlyUserTarget}`);
  assert.equal(userPage.videos[0].paused, true, "tab with only person-paused video stays paused after timeout");
  assert.equal(userPage.videos[0].playCalls, 0);
}));

test("pauseMedia navigation: page navigated while paused or while pause is in flight never starts anything old", () => using(async ({ host, connection }) => {
  const opened = await host.request({ op: "open", url: "https://video.example/page-a" });
  const tabId = opened.tab_id;
  const tab = host.tabs.get(tabId);
  const targetId = tab.target_id;
  const pageA = await makeVideoPage([{ paused: false }]);
  const pageB = await makeVideoPage([{ paused: true }]);
  let activePage = pageA;

  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sessionId) => {
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("querySelectorAll('video')")) {
      const value = activePage.evalExpr(params.expression);
      await new Promise(resolve => setTimeout(resolve, 680));
      return { result: { value } };
    }
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("delete globalThis[key]")) {
      return { result: { value: activePage.evalExpr(params.expression) } };
    }
    return origSend(method, params, sessionId);
  };

  // Cross-document navigation: new page has its own globalThis with a paused video; nothing is started.
  await host.pauseMedia(targetId, connection, `session-${targetId}`);
  assert.equal(pageA.videos[0].paused, true);
  activePage = pageB;
  await host.wakeForViewer(targetId);
  assert.equal(pageB.videos[0].paused, true, "new page's paused video is never started");
  assert.equal(pageB.videos[0].playCalls, 0);
  assert.equal(pageA.videos[0].playCalls, 0, "old page's video is never started");

  // Same-document SPA navigation: old video detached (isConnected=false) is never started.
  activePage = pageA;
  pageA.videos[0].paused = false;
  await host.pauseMedia(targetId, connection, `session-${targetId}`);
  pageA.videos[0].isConnected = false;
  await host.wakeForViewer(targetId);
  assert.equal(pageA.videos[0].paused, true, "detached old video is never started");
  assert.equal(pageA.videos[0].playCalls, 0);
}));

test("pauseMedia stale document_id: stored id catching up while covered or mid-pause still resumes and drains the page list (GD1-GD4)", () => using(async ({ host, connection }) => {
  const opened = await host.request({ op: "open", url: "https://video.example/stale-doc" });
  const tabId = opened.tab_id;
  const tab = host.tabs.get(tabId);
  const targetId = tab.target_id;
  const page = await makeVideoPage([{ paused: false }]);
  let delayMs = 0;

  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sessionId) => {
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("querySelectorAll('video')")) {
      const value = page.evalExpr(params.expression);
      if (delayMs > 0) await new Promise(resolve => setTimeout(resolve, delayMs));
      return { result: { value } };
    }
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("delete globalThis[key]")) {
      return { result: { value: page.evalExpr(params.expression) } };
    }
    return origSend(method, params, sessionId);
  };

  // GD1: pause answers in time (0 ms), state read corrects stale tab.document_id while covered, uncover resumes.
  tab.document_id = "stale-doc-1";
  delayMs = 0;
  await host.pauseMedia(targetId, connection, `session-${targetId}`);
  tab.document_id = "real-doc-1";
  await host.wakeForViewer(targetId);
  assert.equal(page.videos[0].paused, false, "GD1: resumes when stale document_id catches up while covered (0 ms)");
  assert.equal(page.videos[0].playCalls, 1);

  // GD2: pause answers after 680 ms timeout, state read corrects stale tab.document_id while covered, uncover resumes.
  tab.document_id = "stale-doc-2";
  delayMs = 680;
  await host.pauseMedia(targetId, connection, `session-${targetId}`);
  tab.document_id = "real-doc-2";
  await host.wakeForViewer(targetId);
  assert.equal(page.videos[0].paused, false, "GD2: resumes when stale document_id catches up while covered (680 ms timeout)");
  assert.equal(page.videos[0].playCalls, 2);

  // GD3: tab.document_id is corrected while pauseMedia is still under way -> uncover still resumes.
  tab.document_id = "stale-doc-3";
  delayMs = 80;
  const inFlight = host.pauseMedia(targetId, connection, `session-${targetId}`);
  await new Promise(resolve => setTimeout(resolve, 20));
  tab.document_id = "real-doc-3";
  await inFlight;
  await host.wakeForViewer(targetId);
  assert.equal(page.videos[0].paused, false, "GD3: resumes when stale document_id catches up mid-pause");
  assert.equal(page.videos[0].playCalls, 3);

  // GD4: after GD1-GD3 drained the page's remembered list, person pauses the video themselves; cover + uncover must NOT restart it.
  page.videos[0].paused = true;
  delayMs = 0;
  const second = await host.pauseMedia(targetId, connection, `session-${targetId}`);
  assert.equal(second.pausedCount, 0);
  assert.equal(second.rememberedCount, 0, "GD4: page list stayed drained after prior wake");
  await host.wakeForViewer(targetId);
  assert.equal(page.videos[0].paused, true, "GD4: person-paused video is never restarted");
  assert.equal(page.videos[0].playCalls, 3);
}));

// Row 2701: the stored Tab follows the page from its commit on.
const committing = ({ host, connection, handlers, pages }) => {
  const emit = event => { for (const fn of handlers) fn(event); };
  const commit = (target, loaderId, url) => {
    if (pages.has(target)) pages.set(target, { ...pages.get(target), document_id: loaderId, url, title: `Title of ${loaderId}` });
    emit({ method: "Page.frameNavigated", sessionId: `session-${target}`, params: { frame: { id: "frame", loaderId, url } } });
  };
  return { commit, targetOf: tab => host.tabs.get(tab.tab_id).target_id, connection };
};

const answering = (context, answer, arrive) => {
  const { connection } = context, send = connection.send.bind(connection);
  connection.send = async (method, params, session) => {
    if (method !== "Page.navigate" || !session) return send(method, params, session);
    await send(method, params, session);
    arrive?.(session.replace("session-", ""), params.url);
    return answer;
  };
};
for (const delay of [0, 40]) test(`row 2701: an agent acts with the id of the open reply when Chrome names the shown page ${delay} ms after its answer`, () => using(async context => {
  const { host } = context, { commit } = committing(context);
  await host.request({ op: "start" });
  answering(context, { frameId: "frame", loaderId: "doc-arrived" }, (target, url) => setTimeout(() => commit(target, "doc-arrived", url), delay));
  const scope = { observed_by: "agent:a", _agent_input: true };
  const opened = await host.request({ op: "open", url: "https://form.example.test/", ...scope });
  assert.equal(opened.tabs.find(tab => tab.tab_id === opened.tab_id).document_id, "doc-arrived", "the reply names the page that is there");
  assert.equal(host.observedDocuments.get("agent:a").get(opened.tab_id), "doc-arrived", "and so does the id kept for an input without one");
  const target = host.tabs.get(opened.tab_id).target_id;
  assert.equal(host.browser.documentIdsByTarget.get(target), "doc-arrived", "the browser has heard of it, so the first input is not refused");
  const shown = await host.displayTarget({ tab_id: opened.tab_id, generation: host.generation, document_id: "doc-arrived" });
  assert.equal(shown.document_id, "doc-arrived");
}, { realCdp: true }));

test("row 2701: an open that ends in a download does not wait for a page, and one whose page is never named answers with the shown one", () => using(async context => {
  const { host } = context, scope = { observed_by: "agent:a", _agent_input: true };
  await host.request({ op: "start" });
  let began;
  answering(context, { frameId: "frame", loaderId: "doc-file", isDownload: true, errorText: "net::ERR_ABORTED" }, () => { began = Date.now(); });
  const file = await host.request({ op: "open", url: "https://files.example.test/a.zip", ...scope });
  assert(Date.now() - began < 400, "no wait");
  assert.notEqual(host.tabs.get(file.tab_id).document_id, "doc-file");
  answering(context, { frameId: "frame", loaderId: "doc-never" });
  const other = await host.request({ op: "open", url: "https://slow.example.test/", ...scope });
  assert.equal(host.tabs.get(other.tab_id).document_id, host.browser.documentIdsByTarget.get(host.tabs.get(other.tab_id).target_id));
  assert.equal(host.browser.commitWaiters.size, 0, "nothing is left waiting");
}, { realCdp: true }));

test("row 2701: every reader of the stored Tab sees the committed page without a state read", () => using(async context => {
  const { host } = context, { commit, targetOf } = committing(context);
  await host.request({ op: "start" });
  const opened = await host.request({ op: "open", url: "https://one.example.test/" }), target = targetOf(opened);
  const before = host.tabs.get(opened.tab_id), other = { ...before };
  commit(target, "doc-two", "https://two.example.test/");
  assert.equal(host.tabs.get(opened.tab_id).document_id, "doc-two");
  assert.equal(host.tabs.get(opened.tab_id).url, "https://two.example.test/", "the address never belongs to another page than the id");
  assert.deepEqual(before, other, "a request that holds the old record keeps the old page");
  assert.deepEqual([...host.tabs.keys()], [opened.tab_id], "same Tab, same place");
  commit(target, "doc-empty", "about:blank");
  assert.equal(host.tabs.get(opened.tab_id).url, "https://two.example.test/", "an empty page does not take the waiting address");
  commit("no-such-target", "doc-x", "https://x.example.test/");
  assert.equal(host.tabs.get(opened.tab_id).document_id, "doc-empty");
}, { realCdp: true }));

test("row 2701: a page that commits during a secret read never becomes the page that is read", () => using(async context => {
  const { host } = context, { commit, targetOf } = committing(context);
  await host.request({ op: "start" });
  const opened = await host.request({ op: "open", url: "https://bank.example.test/" }), target = targetOf(opened);
  const state = await host.request({ op: "state" }), document_id = state.tabs.find(tab => tab.tab_id === opened.tab_id).document_id;
  const asked = [], wake = host.wakeTarget.bind(host);
  host.wakeTarget = async (...args) => { await wake(...args); commit(target, "doc-other-site", "https://other.example.test/"); };
  host.browser.captureValue = async request => { asked.push(request.document_id); return "value"; };
  await host.captureSecret({ tab_id: opened.tab_id, generation: host.generation, document_id, node_id: "n1" }, {}).catch(() => {});
  assert.equal(host.tabs.get(opened.tab_id).document_id, "doc-other-site");
  assert.deepEqual(asked, [document_id], "the read still names the page it was allowed on, so the browser refuses it on the new one");
}, { realCdp: true }));

test("row 2701: title and saving still follow the commit, once", () => using(async context => {
  const { host, sent } = context, { commit, targetOf } = committing(context);
  await host.request({ op: "start" });
  const opened = await host.request({ op: "open", url: "https://one.example.test/" }), target = targetOf(opened);
  await host.request({ op: "state" });
  commit(target, "doc-two", "https://two.example.test/");
  let saves = 0; const save = host.save.bind(host); host.save = async () => { saves++; return save(); };
  const looked = () => sent.filter(call => call.method === "Target.getTargetInfo" && call.params?.targetId === target).length, before = looked();
  const command = { tab_id: opened.tab_id, generation: host.generation };
  assert.equal((await host.displayTarget(command)).title, "Title of doc-two");
  assert.equal((await host.displayTarget(command)).document_id, "doc-two");
  assert.equal(looked() - before, 1, "one look for the title");
  assert.equal(saves, 1, "one save");
}, { realCdp: true }));

test("row 2701: a state read that began before the commit does not bring the old page back", () => using(async context => {
  const { host } = context, { commit, targetOf } = committing(context);
  await host.request({ op: "start" });
  const opened = await host.request({ op: "open", url: "https://one.example.test/" }), target = targetOf(opened);
  const read = host.browser.reconcile.bind(host.browser);
  host.browser.reconcile = async (...args) => { const seen = await read(...args); commit(target, "doc-two", "https://two.example.test/"); return seen; };
  await host.reconcile();
  assert.equal(host.tabs.get(opened.tab_id).document_id, "doc-two");
  assert.equal(host.tabs.get(opened.tab_id).url, "https://two.example.test/");
}, { realCdp: true }));

test("row 2285: computer other-tab, closed/narrow window, and agent-only tabs keep main idle/pause/freeze limits while phone-viewed tabs use short phone limits", () => using(async ({ host, connection }) => {
  assert.equal(SHOWN_IDLE_MS, 120_000, "default SHOWN_IDLE_MS matches main (120s)");
  assert.equal(UNWATCHED_MEDIA_PAUSE_MS, 5_000, "default UNWATCHED_MEDIA_PAUSE_MS matches main (5s)");
  assert.equal(BACKGROUND_FREEZE_MS, 30_000, "default BACKGROUND_FREEZE_MS matches main (30s)");

  const prevMirror = process.env.CHARIOX_KERNEL_BROWSER_MIRROR;
  process.env.CHARIOX_KERNEL_BROWSER_MIRROR = "1";
  try {
    const tabAgent = await host.request({ op: "open", url: "https://agent.example/" });
    const tabCompBg = await host.request({ op: "open", url: "https://comp-bg.example/" });
    const tabCompFg = await host.request({ op: "open", url: "https://comp-fg.example/" });
    const tabPhoneBg = await host.request({ op: "open", url: "https://phone-bg.example/" });
    const tabPhoneFg = await host.request({ op: "open", url: "https://phone-fg.example/" });
    const fgTarget = host.tabs.get(tabCompFg.tab_id).target_id;
    host.activeTarget = fgTarget;

    // Mock Mirror2.next so we exercise real MirrorService.streams, noteMirrorViewer, noteHidden, drop, expire, and host timers.
    const makeStream = (id, tabId, scope) => {
      const s = host.mirror.v2.stream({ id, scope, audience: "viewer", tab_id: tabId, expires: Date.now() + 60_000, policy: null, releaseRender: async () => {}, initialDocument: null, density: 1 });
      host.mirror.streams.set(id, s);
      return s;
    };
    const sendMirrorNext = (stream, command) => {
      // Run the exact viewer-kind + hidden/asked logic of Mirror2.next without needing real DOM snapshot capture.
      if (command.flush || command.left !== true) {
        const isPhone = typeof command.left === "boolean";
        stream.phone = isPhone;
        host.noteMirrorViewer?.(stream.tab_id, isPhone);
      }
      if (command.flush) host.mirror.v2.noteHidden(stream, { left: command.left === true });
      else if (command.left !== true && stream.hiddenAt !== undefined) host.mirror.v2.noteAsked(stream);
    };

    const origSend = connection.send.bind(connection);
    const frozenLog = [];
    const pauseLog = [];
    connection.send = async (method, params, session) => {
      if (method === "Runtime.evaluate" && params?.expression?.includes("chariox.unwatchedPausedVideos")) {
        pauseLog.push(session);
        return { result: { value: { paused: 0, pausedAudible: 0, audioPlaying: 0, liveStreamPlaying: 0, remembered: 0 } } };
      }
      if (method === "Page.setWebLifecycleState" && params?.state === "frozen") {
        frozenLog.push(session);
        return {};
      }
      return origSend(method, params, session);
    };

    // 1. Agent-only tab (no viewer ever): main's limits (120s / 5s / 30s), never frozen within phone grace.
    assert.equal(host.shownIdleMsFor(tabAgent.tab_id), 120_000);
    assert.equal(host.unwatchedMediaPauseMsFor(tabAgent.tab_id), 5_000);
    assert.equal(host.backgroundFreezeMsFor(tabAgent.tab_id), 30_000);
    host.noteTabUnwatched(tabAgent.tab_id);

    const closeMirror = (stream) => host.request({ op: "mirror_close", subscription_id: stream.id, generation: host.generation, observed_by: stream.scope });

    // 2. Computer views tabCompBg (left omitted), then switches to another tab (mirror_close).
    const sCompBg = makeStream("sub-comp-bg", tabCompBg.tab_id, "viewer:desktop");
    sendMirrorNext(sCompBg, { after_sequence: 0, wait_ms: 0 });
    await closeMirror(sCompBg);
    assert.equal(host.isTabLastViewedByPhone(tabCompBg.tab_id), false);
    assert.equal(host.backgroundFreezeMsFor(tabCompBg.tab_id), 30_000);
    assert.equal(host.unwatchedMediaPauseMsFor(tabCompBg.tab_id), 5_000);

    // 3. Narrow computer window covered on active tab (closes stream immediately): main's 120s shownIdleMs.
    const sCompFg = makeStream("sub-comp-fg", tabCompFg.tab_id, "viewer:desktop-narrow");
    sendMirrorNext(sCompFg, { after_sequence: 0, wait_ms: 0 });
    await closeMirror(sCompFg);
    assert.equal(host.isTabLastViewedByPhone(tabCompFg.tab_id), false);
    assert.equal(host.shownIdleMsFor(tabCompFg.tab_id), 120_000);

    // 4. Phone views tabPhoneBg (left:false), then switches to another tab (mirror_close without left:true, as when suspended).
    const sPhoneBg = makeStream("sub-phone-bg", tabPhoneBg.tab_id, "viewer:phone");
    sendMirrorNext(sPhoneBg, { after_sequence: 0, wait_ms: 0, left: false });
    await closeMirror(sPhoneBg);
    assert.equal(host.isTabLastViewedByPhone(tabPhoneBg.tab_id), true);
    assert.equal(host.unwatchedMediaPauseMsFor(tabPhoneBg.tab_id), 15);
    assert.equal(host.backgroundFreezeMsFor(tabPhoneBg.tab_id), 30);

    // Wait 120ms: phone background tab must pause + freeze; computer tabs and agent-only tab must stay completely untouched!
    await new Promise(r => setTimeout(r, 120));
    await host.freezeIdleShown();
    assert.equal(host.frozenTargets.has(host.tabs.get(tabPhoneBg.tab_id).target_id), true, "phone other-tab freezes after short phone grace");
    assert.equal(host.frozenTargets.has(host.tabs.get(tabCompBg.tab_id).target_id), false, "computer other-tab stays alive (30s main grace, not 5s)");
    assert.equal(host.frozenTargets.has(host.tabs.get(tabCompFg.tab_id).target_id), false, "narrow/closed computer active tab stays alive (120s main grace, not 5s)");
    assert.equal(host.frozenTargets.has(host.tabs.get(tabAgent.tab_id).target_id), false, "agent-only tab stays alive (30s/120s main grace)");
    assert.equal(pauseLog.includes(`session-${host.tabs.get(tabCompBg.tab_id).target_id}`), false, "computer other-tab video not paused at 250ms");

    // 5. Phone active tab: Home / lit lock (flush:true, left:true) freezes after short phoneShownIdleMs (30ms).
    host.activeTarget = host.tabs.get(tabPhoneFg.tab_id).target_id;
    const sPhoneFg = makeStream("sub-phone-fg", tabPhoneFg.tab_id, "viewer:phone");
    sendMirrorNext(sPhoneFg, { after_sequence: 0, wait_ms: 0, left: false });
    sendMirrorNext(sPhoneFg, { after_sequence: 1, wait_ms: 0, flush: true, left: true });
    assert.equal(host.isTabWatched(tabPhoneFg.tab_id), false);
    assert.equal(host.shownIdleMsFor(tabPhoneFg.tab_id), 30);
    await new Promise(r => setTimeout(r, 120));
    await host.freezeIdleShown();
    assert.equal(host.frozenTargets.has(host.tabs.get(tabPhoneFg.tab_id).target_id), true, "phone Home/lit-lock freezes active tab after short phone grace");

    // 6. Phone stream expires without goodbye (network drop): still freezes with phone limits!
    await host.wakeTarget(host.tabs.get(tabPhoneFg.tab_id).target_id);
    host.mirror.streams.delete(sPhoneFg.id);
    const sPhoneDrop = makeStream("sub-phone-drop", tabPhoneFg.tab_id, "viewer:phone");
    sendMirrorNext(sPhoneDrop, { after_sequence: 0, wait_ms: 0, left: false });
    sPhoneDrop.expires = Date.now() - 1;
    host.mirror.expire();
    assert.equal(host.isTabLastViewedByPhone(tabPhoneFg.tab_id), true, "expired phone stream preserves phone limit");
    assert.equal(host.tabUnwatchedAt.has(tabPhoneFg.tab_id), true, "expired phone stream starts unwatched clock");
    await new Promise(r => setTimeout(r, 120));
    await host.freezeIdleShown();
    assert.equal(host.frozenTargets.has(host.tabs.get(tabPhoneFg.tab_id).target_id), true, "expired phone stream freezes after short phone grace");

    // 7. Handoffs & simultaneous viewers:
    // 7a. Computer after phone -> main limits; phone after computer -> phone limits.
    const sCompAfter = makeStream("sub-comp-after", tabPhoneBg.tab_id, "viewer:desktop");
    sendMirrorNext(sCompAfter, { after_sequence: 0, wait_ms: 0 });
    await closeMirror(sCompAfter);
    assert.equal(host.isTabLastViewedByPhone(tabPhoneBg.tab_id), false, "computer after phone restores main limits");

    const sPhoneAfter = makeStream("sub-phone-after", tabPhoneBg.tab_id, "viewer:phone");
    sendMirrorNext(sPhoneAfter, { after_sequence: 0, wait_ms: 0, left: false });
    await closeMirror(sPhoneAfter);
    assert.equal(host.isTabLastViewedByPhone(tabPhoneBg.tab_id), true, "phone after computer restores phone limits");

    // 7b. Both at once: computer leaves first, phone leaves last -> phone limits!
    const sBothPhone1 = makeStream("sub-both-p1", tabPhoneBg.tab_id, "viewer:phone");
    sendMirrorNext(sBothPhone1, { after_sequence: 0, wait_ms: 0, left: false });
    const sBothComp1 = makeStream("sub-both-c1", tabPhoneBg.tab_id, "viewer:desktop");
    sendMirrorNext(sBothComp1, { after_sequence: 0, wait_ms: 0 });
    await closeMirror(sBothComp1);
    assert.equal(host.isTabWatched(tabPhoneBg.tab_id), true, "phone still watching after computer left");
    await closeMirror(sBothPhone1);
    assert.equal(host.isTabLastViewedByPhone(tabPhoneBg.tab_id), true, "last viewer leaving was phone -> phone limits");

    // 7c. Both at once: phone leaves first, computer leaves last -> main limits!
    const sBothComp2 = makeStream("sub-both-c2", tabPhoneBg.tab_id, "viewer:desktop");
    sendMirrorNext(sBothComp2, { after_sequence: 0, wait_ms: 0 });
    const sBothPhone2 = makeStream("sub-both-p2", tabPhoneBg.tab_id, "viewer:phone");
    sendMirrorNext(sBothPhone2, { after_sequence: 0, wait_ms: 0, left: false });
    await closeMirror(sBothPhone2);
    assert.equal(host.isTabWatched(tabPhoneBg.tab_id), true, "computer still watching after phone left");
    await closeMirror(sBothComp2);
    assert.equal(host.isTabLastViewedByPhone(tabPhoneBg.tab_id), false, "last viewer leaving was computer -> main limits");
  } finally {
    if (prevMirror === undefined) delete process.env.CHARIOX_KERNEL_BROWSER_MIRROR;
    else process.env.CHARIOX_KERNEL_BROWSER_MIRROR = prevMirror;
  }
}, { shownIdleMs: 120_000, unwatchedMediaPauseMs: 5_000, backgroundFreezeMs: 30_000, phoneShownIdleMs: 30, phoneUnwatchedMediaPauseMs: 15, phoneBackgroundFreezeMs: 30 }));

const lkUse = (fn) => using(async c => {
  const { host } = c; const prev = process.env.CHARIOX_KERNEL_BROWSER_MIRROR; process.env.CHARIOX_KERNEL_BROWSER_MIRROR = "1";
  try {
    const a = await host.request({ op: "open", url: "https://a.example/" });
    const b = await host.request({ op: "open", url: "https://b.example/" });
    const make = (id, tab, scope) => { const s = host.mirror.v2.stream({ id, scope, audience: "viewer", tab_id: tab, expires: Date.now() + 60_000, policy: null, releaseRender: async () => {}, initialDocument: null, density: 1 }); host.mirror.streams.set(id, s); return s; };
    // the real poll: its bookkeeping runs at once, the picture itself is not needed here
    const poll = async (s, cmd) => { await Promise.race([host.mirror.v2.next(s, { subscription_id: s.id, generation: host.generation, wait_ms: 0, after_sequence: 0, ...cmd }, s.scope).catch(() => {}), new Promise(r => setTimeout(r, 30))]); };
    const end = s => host.request({ op: "mirror_close", subscription_id: s.id, generation: host.generation, observed_by: s.scope });
    await fn({ host, a: a.tab_id, b: b.tab_id, make, poll, end, front: id => { host.activeTarget = host.tabs.get(id).target_id; } });
  } finally { if (prev === undefined) delete process.env.CHARIOX_KERNEL_BROWSER_MIRROR; else process.env.CHARIOX_KERNEL_BROWSER_MIRROR = prev; }
});
test("LK1 the real poll records who looks", () => lkUse(async t => {
  const p = t.make("p", t.a, "viewer:phone"); await t.poll(p, { left: false }); assert.equal(p.phone, true); await t.end(p); assert.equal(t.host.isTabLastViewedByPhone(t.a), true);
  const d = t.make("d", t.a, "viewer:pc"); await t.poll(d, {}); assert.equal(d.phone, false); await t.end(d); assert.equal(t.host.isTabLastViewedByPhone(t.a), false);
}));
test("LK2 a phone stream at rest that ends after a computer looked does not give the computer short limits", () => lkUse(async t => {
  t.front(t.b);
  const p = t.make("p", t.a, "viewer:phone"); await t.poll(p, { left: false }); await t.poll(p, { flush: true, left: true });
  const d = t.make("d", t.a, "viewer:pc"); await t.poll(d, {}); await t.end(d);
  assert.equal(t.host.unwatchedMediaPauseMsFor(t.a), 5000, "right after the computer");
  p.expires = Date.now() - 1; t.host.mirror.expire();
  assert.equal(t.host.unwatchedMediaPauseMsFor(t.a), 5000, "after the old phone stream ended");
}));
test("LK3 a covered computer stream that ends after the phone looked does not take the phone's limits", () => lkUse(async t => {
  t.front(t.a);
  const d = t.make("d", t.a, "viewer:pc"); await t.poll(d, {}); await t.poll(d, { flush: true });
  const p = t.make("p", t.a, "viewer:phone"); await t.poll(p, { left: false }); await t.end(p);
  await t.end(d);
  assert.equal(t.host.isTabLastViewedByPhone(t.a), true);
}));
test("LK4 the host's own first question does not say who looks", () => lkUse(async t => {
  const p = t.make("p", t.a, "viewer:phone"); await t.poll(p, { left: false }); await t.poll(p, { _early: true }); await t.end(p);
  assert.equal(t.host.isTabLastViewedByPhone(t.a), true);
}));
test("LK5 dark phone, then the call or lock clears and the stream ends", () => lkUse(async t => {
  t.front(t.a);
  const p = t.make("p", t.a, "viewer:phone"); await t.poll(p, { left: false }); await t.poll(p, { flush: true, left: false });
  assert.equal(t.host.isTabWatched(t.a), true, "dark stays watched"); await t.end(p);
  assert.equal(t.host.isTabLastViewedByPhone(t.a), true);
}));
test("LK6 both look, computer covered first, phone closes without a word; and the other way round", () => lkUse(async t => {
  t.front(t.b);
  let d = t.make("d", t.a, "viewer:pc"), p = t.make("p", t.a, "viewer:phone");
  await t.poll(p, { left: false }); await t.poll(d, {}); await t.poll(d, { flush: true }); await t.end(p);
  assert.equal(t.host.isTabLastViewedByPhone(t.a), true, "phone last"); await t.end(d); assert.equal(t.host.isTabLastViewedByPhone(t.a), true, "phone still last");
  d = t.make("d2", t.a, "viewer:pc"); p = t.make("p2", t.a, "viewer:phone");
  await t.poll(d, {}); await t.poll(p, { left: false }); await t.poll(p, { flush: true, left: true }); await t.end(d);
  assert.equal(t.host.isTabLastViewedByPhone(t.a), false, "computer last"); await t.end(p); assert.equal(t.host.isTabLastViewedByPhone(t.a), false, "computer still last");
}));

test("audible video on phone Home: audible video keeps playing unfrozen while muted video on the same page pauses and resumes", () => using(async ({ host, connection }) => {
  const opened = await host.request({ op: "open", url: "https://video.example/both" });
  const tabId = opened.tab_id;
  const targetId = host.tabs.get(tabId).target_id;
  host.activeTarget = targetId;
  const page = await makeVideoPage([
    { paused: false, muted: false, volume: 1 },
    { paused: false, muted: true, volume: 1 },
    { paused: false, muted: false, volume: 0 },
  ]);

  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sessionId) => {
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && (params.expression.includes("querySelectorAll('video')") || params.expression.includes("delete globalThis[key]"))) {
      return { result: { value: page.evalExpr(params.expression) } };
    }
    return origSend(method, params, sessionId);
  };

  const stream = { id: "m-phone-both", tab_id: tabId, hiddenAt: 1, left: true, phone: true };
  host.mirror.streams.set(stream.id, stream);
  host.noteMirrorHidden(tabId, stream);
  await new Promise(r => setTimeout(r, 80));
  await host.freezeIdleShown();

  assert.equal(page.videos[0].paused, false, "audible video is passed over on phone Home");
  assert.equal(page.videos[0].pauseCalls, 0);
  assert.equal(page.videos[1].paused, true, "muted video on same page still pauses");
  assert.equal(page.videos[2].paused, true, "zero-volume video on same page still pauses");
  assert.equal(host.audioPlayingTargets.has(targetId), true, "audible video keeps page protected in audioPlayingTargets");
  assert.equal(host.frozenTargets.has(targetId), false, "page with audible video is not frozen");

  stream.hiddenAt = undefined;
  stream.left = false;
  await host.wakeForViewer(targetId);
  assert.equal(page.videos[0].paused, false);
  assert.equal(page.videos[0].playCalls, 0, "audible video was never paused so never needed play()");
  assert.equal(page.videos[1].paused, false, "muted video resumes on return");
  assert.equal(page.videos[1].playCalls, 1);
  assert.equal(page.videos[2].paused, false, "zero-volume video resumes on return");
  assert.equal(page.videos[2].playCalls, 1);
}, { shownIdleMs: 120_000, unwatchedMediaPauseMs: 5_000, backgroundFreezeMs: 30_000, phoneShownIdleMs: 40, phoneUnwatchedMediaPauseMs: 15, phoneBackgroundFreezeMs: 40 }));

test("audible video on phone background tab: keeps playing unfrozen like Home", () => using(async ({ host, connection }) => {
  const bg = await host.request({ op: "open", url: "https://video.example/bg-sound" });
  const fg = await host.request({ op: "open", url: "https://video.example/fg-other" });
  const bgId = bg.tab_id;
  const bgTarget = host.tabs.get(bgId).target_id;
  host.activeTarget = host.tabs.get(fg.tab_id).target_id;
  const page = await makeVideoPage([{ paused: false, muted: false, volume: 1 }]);

  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sessionId) => {
    if (sessionId === `session-${bgTarget}` && method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("querySelectorAll('video')")) {
      return { result: { value: page.evalExpr(params.expression) } };
    }
    return origSend(method, params, sessionId);
  };

  host.noteMirrorViewer(bgId, true);
  host.noteTabUnwatched(bgId);
  await new Promise(r => setTimeout(r, 90));
  await host.freezeIdleShown();

  assert.equal(page.videos[0].paused, false, "audible video in phone background tab keeps playing");
  assert.equal(host.audioPlayingTargets.has(bgTarget), true);
  assert.equal(host.frozenTargets.has(bgTarget), false, "phone background tab with audible video stays unfrozen");
}, { shownIdleMs: 120_000, unwatchedMediaPauseMs: 5_000, backgroundFreezeMs: 30_000, phoneShownIdleMs: 40, phoneUnwatchedMediaPauseMs: 15, phoneBackgroundFreezeMs: 40 }));

test("audible video ends, pauses, or mutes while at Home: usual phone idle grace counts from then before freezing", () => using(async ({ host, connection }) => {
  for (const stopMode of ["ended", "paused", "muted"]) {
    const opened = await host.request({ op: "open", url: `https://video.example/stop-${stopMode}` });
    const tabId = opened.tab_id;
    const tab = host.tabs.get(tabId);
    const targetId = tab.target_id;
    host.activeTarget = targetId;
    tab.audible = true;
    const page = await makeVideoPage([{ paused: false, muted: false, volume: 1 }]);
    let nativeAudible = [targetId];
    host.tabGroups = { audibleTargets: async () => nativeAudible };

    const origSend = connection.send.bind(connection);
    connection.send = async (method, params = {}, sessionId) => {
      if (sessionId === `session-${targetId}` && method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("querySelectorAll('video')")) {
        return { result: { value: page.evalExpr(params.expression) } };
      }
      return origSend(method, params, sessionId);
    };

    const stream = { id: `m-stop-${stopMode}`, tab_id: tabId, hiddenAt: 1, left: true, phone: true };
    host.mirror.streams.set(stream.id, stream);
    host.noteMirrorHidden(tabId, stream);
    await new Promise(r => setTimeout(r, 160));
    await host.freezeIdleShown();
    assert.equal(host.frozenTargets.has(targetId), false, `${stopMode}: stays unfrozen while playing`);
    assert.equal(host.audioPlayingTargets.has(targetId), true);

    if (stopMode === "ended") { page.videos[0].ended = true; page.videos[0].paused = true; }
    else if (stopMode === "paused") { page.videos[0].paused = true; }
    else if (stopMode === "muted") { page.videos[0].muted = true; }
    nativeAudible = [];

    await host.freezeIdleShown();
    assert.equal(host.audioPlayingTargets.has(targetId), false, `${stopMode}: audio protection drops once silent`);
    assert.equal(host.frozenTargets.has(targetId), false, `${stopMode}: does not freeze immediately when audio ends; counts grace from then`);
    if (stopMode === "muted") {
      assert.equal(page.videos[0].paused, true, "muted: newly muted video is paused right away");
    }

    await new Promise(r => setTimeout(r, 160));
    await host.freezeIdleShown();
    assert.equal(host.frozenTargets.has(targetId), true, `${stopMode}: freezes once phone idle grace elapses after audio stopped`);

    host.mirror.streams.delete(stream.id);
    await host.request({ op: "close", tab_id: tabId, generation: host.generation });
  }
}, { shownIdleMs: 120_000, unwatchedMediaPauseMs: 5_000, backgroundFreezeMs: 30_000, phoneShownIdleMs: 120, phoneUnwatchedMediaPauseMs: 15, phoneBackgroundFreezeMs: 120 }));

test("audible video inside a muted tab (tab.muted=true) still pauses and freezes on phone Home", () => using(async ({ host, connection }) => {
  const opened = await host.request({ op: "open", url: "https://video.example/tab-muted" });
  const tabId = opened.tab_id;
  const tab = host.tabs.get(tabId);
  const targetId = tab.target_id;
  host.activeTarget = targetId;
  tab.muted = true;
  const page = await makeVideoPage([{ paused: false, muted: false, volume: 1 }]);

  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sessionId) => {
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("querySelectorAll('video')")) {
      return { result: { value: page.evalExpr(params.expression) } };
    }
    return origSend(method, params, sessionId);
  };

  const stream = { id: "m-tab-muted", tab_id: tabId, hiddenAt: 1, left: true, phone: true };
  host.mirror.streams.set(stream.id, stream);
  host.noteMirrorHidden(tabId, stream);
  await new Promise(r => setTimeout(r, 90));
  await host.freezeIdleShown();

  assert.equal(page.videos[0].paused, true, "video in muted tab is paused");
  assert.equal(host.frozenTargets.has(targetId), true, "muted tab freezes");
}, { shownIdleMs: 120_000, unwatchedMediaPauseMs: 5_000, backgroundFreezeMs: 30_000, phoneShownIdleMs: 40, phoneUnwatchedMediaPauseMs: 15, phoneBackgroundFreezeMs: 40 }));

test("audible video without a sound track: unmuted trackless video pauses and freezes on phone Home and resumes on return", () => using(async ({ host, connection }) => {
  const opened = await host.request({ op: "open", url: "https://video.example/no-audio-track" });
  const tabId = opened.tab_id;
  const targetId = host.tabs.get(tabId).target_id;
  host.activeTarget = targetId;
  const playedRanges = (start, end) => ({ length: 1, start: () => start, end: () => end });
  // Unmuted autoplay hero video with no audio track: >= 1 s really played, > 5 frames decoded, 0 decoded audio bytes, tab not audible.
  const page = await makeVideoPage([
    { paused: false, muted: false, volume: 1, currentTime: 1.4, played: playedRanges(0, 1.4), webkitAudioDecodedByteCount: 0, webkitDecodedFrameCount: 34 },
  ]);

  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sessionId) => {
    if (method === "Runtime.evaluate" && typeof params.expression === "string" && (params.expression.includes("querySelectorAll('video')") || params.expression.includes("delete globalThis[key]"))) {
      return { result: { value: page.evalExpr(params.expression) } };
    }
    return origSend(method, params, sessionId);
  };

  const stream = { id: "m-no-audio", tab_id: tabId, hiddenAt: 1, left: true, phone: true };
  host.mirror.streams.set(stream.id, stream);
  host.noteMirrorHidden(tabId, stream);
  await new Promise(r => setTimeout(r, 90));
  await host.freezeIdleShown();

  assert.equal(page.videos[0].paused, true, "unmuted video without audio track pauses on phone Home");
  assert.equal(host.audioPlayingTargets.has(targetId), false, "trackless video must not count as background audio");
  assert.equal(host.frozenTargets.has(targetId), true, "tab with only trackless video freezes on phone Home");

  stream.hiddenAt = undefined;
  stream.left = false;
  await host.wakeForViewer(targetId);
  assert.equal(page.videos[0].paused, false, "trackless video resumes on return");
}, { shownIdleMs: 120_000, unwatchedMediaPauseMs: 5_000, backgroundFreezeMs: 30_000, phoneShownIdleMs: 40, phoneUnwatchedMediaPauseMs: 15, phoneBackgroundFreezeMs: 40 }));

test("audible video resumed at 10:00, just started at 0.3 s, or empty audioTracks with decoded sound keeps playing on phone Home", () => using(async ({ host, connection }) => {
  const emptyPlayed = { length: 0, start: () => 0, end: () => 0 };
  const playedRanges = (start, end) => ({ length: 1, start: () => start, end: () => end });
  const cases = [
    ["resumed-at-10min", { paused: false, muted: false, volume: 1, currentTime: 600, played: emptyPlayed, webkitAudioDecodedByteCount: 0, webkitDecodedFrameCount: 0 }],
    ["just-started-03s", { paused: false, muted: false, volume: 1, currentTime: 0.3, played: playedRanges(0, 0.3), webkitAudioDecodedByteCount: 0, webkitDecodedFrameCount: 9 }],
    ["silent-intro", { paused: false, muted: false, volume: 1, currentTime: 2.0, played: playedRanges(0, 2.0), webkitAudioDecodedByteCount: 8192, webkitDecodedFrameCount: 60 }],
    ["empty-audiotracks-decoded", { paused: false, muted: false, volume: 1, currentTime: 5.0, played: playedRanges(0, 5.0), audioTracks: { length: 0 }, webkitAudioDecodedByteCount: 40_000, webkitDecodedFrameCount: 150 }],
  ];
  for (const [label, videoInit] of cases) {
    const opened = await host.request({ op: "open", url: `https://video.example/${label}` });
    const tabId = opened.tab_id;
    const targetId = host.tabs.get(tabId).target_id;
    host.activeTarget = targetId;
    const page = await makeVideoPage([videoInit]);

    const origSend = connection.send.bind(connection);
    connection.send = async (method, params = {}, sessionId) => {
      if (sessionId === `session-${targetId}` && method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("querySelectorAll('video')")) {
        return { result: { value: page.evalExpr(params.expression) } };
      }
      return origSend(method, params, sessionId);
    };

    const stream = { id: `m-${label}`, tab_id: tabId, hiddenAt: 1, left: true, phone: true };
    host.mirror.streams.set(stream.id, stream);
    host.noteMirrorHidden(tabId, stream);
    await new Promise(r => setTimeout(r, 90));
    await host.freezeIdleShown();

    assert.equal(page.videos[0].paused, false, `${label}: must not be paused prematurely`);
    assert.equal(host.frozenTargets.has(targetId), false, `${label}: tab stays unfrozen`);

    host.mirror.streams.delete(stream.id);
    connection.send = origSend;
    await host.request({ op: "close", tab_id: tabId, generation: host.generation });
  }
}, { shownIdleMs: 120_000, unwatchedMediaPauseMs: 5_000, backgroundFreezeMs: 30_000, phoneShownIdleMs: 40, phoneUnwatchedMediaPauseMs: 15, phoneBackgroundFreezeMs: 40 }));

test("unseen music (WebAudio / detached Audio) with a quiet gap keeps running; rests only after silentMediaMs", () => using(async ({ host, connection }) => {
  for (const phone of [true, false]) {
    const label = phone ? "phone" : "computer";
    const bg = await host.request({ op: "open", url: `https://music.example/gap-${label}` });
    const fg = await host.request({ op: "open", url: `https://music.example/fg-${label}` });
    const tab = host.tabs.get(bg.tab_id);
    const id = tab.target_id;
    host.activeTarget = host.tabs.get(fg.tab_id).target_id;
    let sound = true;
    tab.audible = true;
    host.tabGroups = { audibleTargets: async () => (sound ? [id] : []) };
    const page = await makeVideoPage([]);

    const origSend = connection.send.bind(connection);
    connection.send = async (method, params = {}, sessionId) => {
      if (sessionId === `session-${id}` && method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("querySelectorAll('video')")) {
        return { result: { value: page.evalExpr(params.expression) } };
      }
      return origSend(method, params, sessionId);
    };

    host.noteMirrorViewer(bg.tab_id, phone);
    host.noteTabUnwatched(bg.tab_id);
    await new Promise(r => setTimeout(r, 60));
    await host.freezeIdleShown();
    assert.equal(host.frozenTargets.has(id), false, `${label}: runs while music plays`);

    // One quiet look between songs (< silentMediaMs): tab.audible stays true, tab does not freeze.
    sound = false;
    await new Promise(r => setTimeout(r, 30));
    await host.freezeIdleShown();
    assert.equal(tab.audible, true, `${label}: single quiet look must not clear tab.audible`);
    assert.equal(host.frozenTargets.has(id), false, `${label}: quiet gap between songs does not freeze`);

    // Music returns within silentMediaMs -> silentSince resets and tab stays unfrozen across many checks.
    sound = true;
    for (let i = 0; i < 4; i++) {
      await new Promise(r => setTimeout(r, 40));
      await host.freezeIdleShown();
    }
    assert.equal(tab.audible, true, `${label}: sound returning keeps tab.audible true`);
    assert.equal(host.silentSince?.has(id), false, `${label}: sound returning clears silentSince`);
    assert.equal(host.frozenTargets.has(id), false, `${label}: music continues unfrozen after quiet gap`);

    // Sustained silence past silentMediaMs (140 ms) drops tab.audible and lets idle grace freeze the tab.
    sound = false;
    await host.freezeIdleShown();
    assert.equal(tab.audible, true, `${label}: fresh quiet window still protected`);
    await new Promise(r => setTimeout(r, 160));
    await host.freezeIdleShown();
    assert.equal(tab.audible, false, `${label}: sustained silence past silentMediaMs clears tab.audible`);
    assert.equal(host.audioPlayingTargets.has(id), false, `${label}: audio protection drops after sustained silence`);
    await new Promise(r => setTimeout(r, 110));
    await host.freezeIdleShown();
    assert.equal(host.frozenTargets.has(id), true, `${label}: freezes after idle grace once sustained silence drops audio`);

    connection.send = origSend;
    await host.request({ op: "close", tab_id: bg.tab_id, generation: host.generation });
    await host.request({ op: "close", tab_id: fg.tab_id, generation: host.generation });
  }
}, { shownIdleMs: 120, unwatchedMediaPauseMs: 30, backgroundFreezeMs: 80, phoneShownIdleMs: 60, phoneUnwatchedMediaPauseMs: 15, phoneBackgroundFreezeMs: 60, silentMediaMs: 140 }));

test("audible video on a computer (last viewer not phone): pauses and freezes as in v0.1.2, resumes on return, and stays alive while remote audio listener is connected", () => using(async ({ host, connection }) => {
  const bg = await host.request({ op: "open", url: "https://video.example/comp-sound" });
  const fg = await host.request({ op: "open", url: "https://video.example/comp-fg" });
  const bgId = bg.tab_id;
  const bgTab = host.tabs.get(bgId);
  const bgTarget = bgTab.target_id;
  host.activeTarget = host.tabs.get(fg.tab_id).target_id;
  bgTab.audible = true;
  host.tabGroups = { audibleTargets: async () => [bgTarget], startAudioCapture: async () => ({ codec: "opus", sample_rate_hz: 48_000, channels: 2, frame_duration_us: 20_000 }), stopAudioCapture: async () => {} };
  const playedRanges = (start, end) => ({ length: 1, start: () => start, end: () => end });
  const page = await makeVideoPage([{ paused: false, muted: false, volume: 1, currentTime: 5.0, played: playedRanges(0, 5.0), webkitAudioDecodedByteCount: 20_000, webkitDecodedFrameCount: 150 }]);

  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sessionId) => {
    if (sessionId === `session-${bgTarget}` && method === "Runtime.evaluate" && typeof params.expression === "string" && (params.expression.includes("querySelectorAll('video')") || params.expression.includes("delete globalThis[key]"))) {
      return { result: { value: page.evalExpr(params.expression) } };
    }
    return origSend(method, params, sessionId);
  };

  // Remote audio listener connected -> computer tab stays watched and playing.
  const sub = await host.audio.subscribe({ tab_id: bgId, target_id: bgTarget, generation: host.generation, speaker: false });
  host.noteMirrorViewer(bgId, false);
  host.noteTabUnwatched(bgId);
  await new Promise(r => setTimeout(r, 120));
  await host.freezeIdleShown();
  assert.equal(page.videos[0].paused, false, "remote audio listener keeps computer video playing");
  assert.equal(host.frozenTargets.has(bgTarget), false, "remote audio listener keeps computer tab unfrozen");

  // Last listener leaves -> unwatched computer sounding <video> pauses and freezes just as in v0.1.2.
  await host.audio.unsubscribe(sub.subscription_id);
  host.noteTabUnwatched(bgId);
  await new Promise(r => setTimeout(r, 120));
  await host.freezeIdleShown();
  assert.equal(page.videos[0].paused, true, "computer pauses unwatched video with sound just as in v0.1.2");
  assert.equal(host.audioPlayingTargets.has(bgTarget), false);
  assert.equal(host.frozenTargets.has(bgTarget), true, "computer freezes unwatched video tab just as in v0.1.2");

  // Viewer returns -> wakes and resumes where it was.
  await host.wakeForViewer(bgTarget);
  assert.equal(page.videos[0].paused, false, "computer video resumes on viewer return");
}, { shownIdleMs: 120, unwatchedMediaPauseMs: 40, backgroundFreezeMs: 80, phoneShownIdleMs: 40, phoneUnwatchedMediaPauseMs: 15, phoneBackgroundFreezeMs: 40 }));

test("computer pause during active upload clears tab.audible immediately and freezes once transfer ends", () => using(async ({ host, connection }) => {
  const opened = await host.request({ op: "open", url: "https://video.example/comp-upload-race" });
  const tabId = opened.tab_id;
  const tab = host.tabs.get(tabId);
  const targetId = tab.target_id;
  host.activeTarget = targetId;
  tab.audible = true;
  let audibleCalls = 0;
  host.tabGroups = { audibleTargets: async () => { audibleCalls++; return []; } };
  const page = await makeVideoPage([{ paused: false, muted: false, volume: 1, currentTime: 3.0, webkitAudioDecodedByteCount: 20_000, webkitDecodedFrameCount: 90 }]);

  const origSend = connection.send.bind(connection);
  connection.send = async (method, params = {}, sessionId) => {
    if (sessionId === `session-${targetId}` && method === "Runtime.evaluate" && typeof params.expression === "string" && params.expression.includes("querySelectorAll('video')")) {
      const value = page.evalExpr(params.expression);
      // Simulate a page's `pause` handler starting an in-flight POST upload right as video.pause() runs.
      if (value.paused > 0) host.activeUploads.add(tabId);
      return { result: { value } };
    }
    return origSend(method, params, sessionId);
  };

  host.noteMirrorViewer(tabId, false);
  host.noteTabUnwatched(tabId);
  await new Promise(r => setTimeout(r, 80));
  await host.freezeIdleShown();

  assert.equal(page.videos[0].paused, true, "computer pauses unwatched video even if onpause starts a POST");
  assert.equal(audibleCalls, 0, "skip extra audibleTargets() round-trip when pauseMedia already paused an audible video");
  assert.equal(tab.audible, false, "tab.audible clears immediately when audible video is paused, even while upload defers freeze");
  assert.equal(host.audioPlayingTargets.has(targetId), false);
  assert.equal(host.frozenTargets.has(targetId), false, "freeze waits while upload is active");

  // Upload finishes -> next idle check must NOT misclassify as keepsAudio=true, and freezes once idle grace elapses.
  host.activeUploads.delete(tabId);
  await host.freezeIdleShown();
  assert.equal(host.audioPlayingTargets.has(targetId), false, "paused tab must never flip back to audioPlayingTargets after upload finishes");
  await new Promise(r => setTimeout(r, 150));
  await host.freezeIdleShown();
  assert.equal(host.frozenTargets.has(targetId), true, "tab freezes cleanly once upload ends and idle grace elapses");
}, { shownIdleMs: 120, unwatchedMediaPauseMs: 40, backgroundFreezeMs: 80, phoneShownIdleMs: 40, phoneUnwatchedMediaPauseMs: 15, phoneBackgroundFreezeMs: 40 }));

test("passive state_wait read after freezing does not wake frozen tab or evaluate inside frozen renderer; explicit state still wakes", () => using(async ({ host, sent }) => {
  const shown = await host.request({ op: "open", url: "https://example.com/frozen-state-wait" });
  const targetId = host.tabs.get(shown.tab_id).target_id;
  host.activeTarget = targetId;
  const states = () => sent.filter(call => call.method === "Page.setWebLifecycleState").map(call => call.params.state);
  const reconcileOpts = [];
  const origReconcile = host.browser.reconcile.bind(host.browser);
  host.browser.reconcile = async (viewport, options) => {
    reconcileOpts.push(options);
    return origReconcile(viewport, options);
  };

  await new Promise(resolve => setTimeout(resolve, 80));
  await host.freezeIdleShown();
  assert.deepEqual(states(), ["frozen"], "shown tab freezes when unwatched");
  const usedBefore = host.usedAt;

  // Passive background state_wait refresh (sent by the kernel after stateSignal.notify()) must NOT wake the frozen tab.
  const passive = await host.handle({ id: 701, method: "host.browser", params: { op: "state", state_wait: true } });
  assert.equal(passive.ok, true);
  assert.deepEqual(states(), ["frozen"], "passive state_wait must not send Page.setWebLifecycleState(active)");
  assert.equal(host.frozenTargets.has(targetId), true, "frozenTargets retains frozen tab across passive state_wait");
  assert.equal(host.usedAt, usedBefore, "passive state_wait must not extend usedAt");
  assert.equal(reconcileOpts.at(-1)?.frozenTargetIds?.has(targetId), true, "reconcile receives frozenTargetIds so frozen renderers are not evaluated");

  // Explicit op: "state" (without state_wait: true) still wakes the shown tab.
  const explicit = await host.handle({ id: 702, method: "host.browser", params: { op: "state" } });
  assert.equal(explicit.ok, true);
  assert.deepEqual(states(), ["frozen", "active"], "explicit op:state still wakes the frozen tab");
}, { shownIdleMs: 50 }));

test("Row 3011: visible mirror_subscribe and display_subscribe resume non-foreground deferred tabs without stealing activeTarget, while untouched siblings stay unloaded", () => using(async ({ host, sent }, root) => {
  const prevDisplay = process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;
  const prevMirror = process.env.CHARIOX_KERNEL_BROWSER_MIRROR;
  process.env.CHARIOX_KERNEL_BROWSER_DISPLAY = "1";
  process.env.CHARIOX_KERNEL_BROWSER_MIRROR = "1";
  try {
    const tFront = "host-tab-row3011-front";
    const tBgMirror = "host-tab-row3011-bg-mirror";
    const tBgDisplay = "host-tab-row3011-bg-display";
    const tBgUntouched = "host-tab-row3011-bg-untouched";
    await writeFile(path.join(root, "tabs.json"), JSON.stringify({
      generation: 3,
      active_tab_id: tFront,
      tabs: [
        { tab_id: tFront, url: "https://front.example/", title: "Front" },
        { tab_id: tBgMirror, url: "https://mirror.example/", title: "Mirror Tab" },
        { tab_id: tBgDisplay, url: "https://display.example/", title: "Display Tab" },
        { tab_id: tBgUntouched, url: "https://untouched.example/", title: "Untouched Tab" },
      ],
    }));

    const state = await host.request({ op: "start" });
    const frontTarget = host.tabs.get(tFront).target_id;
    assert.equal(host.activeTarget, frontTarget);
    assert.equal(host.isDeferredUnloaded(tBgMirror), true);
    assert.equal(host.isDeferredUnloaded(tBgDisplay), true);
    assert.equal(host.isDeferredUnloaded(tBgUntouched), true);

    sent.length = 0;
    const mSub = await host.request({
      op: "mirror_subscribe",
      tab_id: tBgMirror,
      generation: state.generation,
      device_scale_factor: 1,
      wire: 2,
    });
    assert.ok(mSub.subscription_id);
    assert.equal(sent.some(m => m.method === "Page.navigate" && m.params?.url === "https://mirror.example/"), true, "visible mirror_subscribe must resume non-foreground deferred tab");
    assert.equal(host.activeTarget, frontTarget, "visible mirror_subscribe must not steal activeTarget");
    assert.equal(sent.some(m => m.method === "Target.activateTarget"), false, "visible mirror_subscribe must not activate target");
    assert.equal(host.isDeferredUnloaded(tBgUntouched), true, "untouched sibling must stay deferred unloaded");
    assert.equal(sent.some(m => m.method === "Page.navigate" && m.params?.url === "https://untouched.example/"), false);

    sent.length = 0;
    const dSub = await host.request({
      op: "display_subscribe",
      tab_id: tBgDisplay,
      generation: state.generation,
      codecs: ["png"],
      bitrate: 1_000_000,
      device_scale_factor: 1,
    });
    assert.ok(dSub.subscription_id);
    assert.equal(sent.some(m => m.method === "Page.navigate" && m.params?.url === "https://display.example/"), true, "visible display_subscribe must resume non-foreground deferred tab");
    assert.equal(host.activeTarget, frontTarget, "visible display_subscribe must not steal activeTarget");
    assert.equal(sent.some(m => m.method === "Target.activateTarget"), false, "visible display_subscribe must not activate target");
    assert.equal(host.isDeferredUnloaded(tBgUntouched), true, "untouched sibling still stays deferred unloaded");
    assert.equal(state.tabs.find(t => t.tab_id === tBgMirror)?.deferred, true);
    assert.equal(state.tabs.find(t => t.tab_id === tFront)?.deferred, undefined);

    await host.request({ op: "mirror_close", subscription_id: mSub.subscription_id, generation: state.generation });
    await host.request({ op: "unsubscribe", subscription_id: dSub.subscription_id, generation: state.generation });
  } finally {
    if (prevDisplay === undefined) delete process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;
    else process.env.CHARIOX_KERNEL_BROWSER_DISPLAY = prevDisplay;
    if (prevMirror === undefined) delete process.env.CHARIOX_KERNEL_BROWSER_MIRROR;
    else process.env.CHARIOX_KERNEL_BROWSER_MIRROR = prevMirror;
  }
}));

test("Row 3011: prefetch mirror_subscribe and display_subscribe never wake, attach CDP, navigate, mirror, or clear deferred state", () => using(async ({ host, sent }, root) => {
  const prevDisplay = process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;
  const prevMirror = process.env.CHARIOX_KERNEL_BROWSER_MIRROR;
  process.env.CHARIOX_KERNEL_BROWSER_DISPLAY = "1";
  process.env.CHARIOX_KERNEL_BROWSER_MIRROR = "1";
  try {
    const tFront = "host-tab-row3011-pre-front";
    const tBg = "host-tab-row3011-pre-bg";
    await writeFile(path.join(root, "tabs.json"), JSON.stringify({
      generation: 4,
      active_tab_id: tFront,
      tabs: [
        { tab_id: tFront, url: "https://front.example/", title: "Front" },
        { tab_id: tBg, url: "https://deferred.example/", title: "Deferred" },
      ],
    }));
    const state = await host.request({ op: "start" });
    const bgTab = host.tabs.get(tBg);
    let wakes = 0, attaches = 0;
    const origWake = host.wakeTarget.bind(host);
    host.wakeTarget = async tid => { if (tid === bgTab.target_id) wakes++; return origWake(tid); };
    const origResolve = host.browser.resolvePageTarget.bind(host.browser);
    host.browser.resolvePageTarget = async tid => { if (tid === bgTab.target_id) attaches++; return origResolve(tid); };
    const origEnsure = host.browser.ensureTargetSession.bind(host.browser);
    host.browser.ensureTargetSession = async (conn, tid, opts) => { if (tid === bgTab.target_id) attaches++; return origEnsure(conn, tid, opts); };
    sent.length = 0;

    await assert.rejects(
      host.request({ op: "mirror_subscribe", tab_id: tBg, generation: state.generation, device_scale_factor: 1, wire: 2, prefetch: true }),
      error => error?.race === "deferred_tab",
      "prefetch mirror_subscribe on deferred tab must be refused",
    );
    await assert.rejects(
      host.request({ op: "display_subscribe", tab_id: tBg, generation: state.generation, codecs: ["png"], bitrate: 1_000_000, device_scale_factor: 1, prefetch: true }),
      error => error?.race === "deferred_tab",
      "prefetch display_subscribe on deferred tab must be refused",
    );

    assert.equal(wakes, 0, "prefetch must not wake deferred tab");
    assert.equal(attaches, 0, "prefetch must not attach CDP session to deferred tab");
    assert.equal(sent.some(m => m.method === "Page.navigate" && m.params?.url === "https://deferred.example/"), false, "prefetch must not navigate deferred tab");
    assert.equal(host.mirror.streams.size, 0, "prefetch must not create a mirror stream");
    assert.equal(host.displays.size, 0, "prefetch must not create a display stream");
    assert.equal(host.isDeferredUnloaded(tBg), true, "prefetch must keep deferredRestoreTabs intact");

    // Stale generation or agent-scoped subscribe without prefetch:true must fail before waking or navigating deferred tab.
    await assert.rejects(
      host.request({ op: "mirror_subscribe", tab_id: tBg, generation: state.generation + 1, device_scale_factor: 1, wire: 2 }),
      error => error?.code === "user_domain_stale_epoch",
      "stale-generation mirror_subscribe must fail with user_domain_stale_epoch before resuming deferred tab",
    );
    await assert.rejects(
      host.request({ op: "display_subscribe", tab_id: tBg, generation: state.generation + 1, codecs: ["png"], bitrate: 1_000_000, device_scale_factor: 1 }),
      error => error?.code === "user_domain_stale_epoch",
      "stale-generation display_subscribe must fail with user_domain_stale_epoch before resuming deferred tab",
    );
    await assert.rejects(
      host.request({ op: "mirror_subscribe", tab_id: tBg, generation: state.generation, device_scale_factor: 1, wire: 2, prefetch: "yes" }),
      /mirror prefetch negotiation/,
      "non-boolean mirror_subscribe prefetch must be rejected",
    );
    assert.equal(wakes, 0, "stale-generation subscribes must not wake deferred tab");
    assert.equal(attaches, 0, "stale-generation subscribes must not attach CDP session");
    assert.equal(sent.some(m => m.method === "Page.navigate" && m.params?.url === "https://deferred.example/"), false, "stale-generation subscribes must not navigate deferred tab");
    assert.equal(host.isDeferredUnloaded(tBg), true, "stale-generation subscribes must keep deferredRestoreTabs intact");

    // Missing tab with prefetch:true on mirror_subscribe reports mirror_retired (not display_retired).
    host.deferredRestoreTabs.set("host-tab-missing-3011", { url: "https://gone.example/", title: "Gone", blankDocId: "doc-gone" });
    await assert.rejects(
      host.request({ op: "mirror_subscribe", tab_id: "host-tab-missing-3011", generation: state.generation, device_scale_factor: 1, wire: 2, prefetch: true }),
      error => error?.code === "user_domain_stale_reference" && error?.race === "mirror_retired",
      "prefetch mirror_subscribe for missing tab must throw mirror_retired",
    );
    host.deferredRestoreTabs.delete("host-tab-missing-3011");

    // Explicit prefetch: false on mirror_subscribe is accepted consistently with display_subscribe and visibly opens the deferred tab.
    const sub = await host.request({ op: "mirror_subscribe", tab_id: tBg, generation: state.generation, device_scale_factor: 1, wire: 2, prefetch: false });
    assert.ok(sub?.subscription_id, "mirror_subscribe with explicit prefetch:false must succeed");
    await host.request({ op: "mirror_close", subscription_id: sub.subscription_id, generation: state.generation });
  } finally {
    if (prevDisplay === undefined) delete process.env.CHARIOX_KERNEL_BROWSER_DISPLAY;
    else process.env.CHARIOX_KERNEL_BROWSER_DISPLAY = prevDisplay;
    if (prevMirror === undefined) delete process.env.CHARIOX_KERNEL_BROWSER_MIRROR;
    else process.env.CHARIOX_KERNEL_BROWSER_MIRROR = prevMirror;
  }
}));

test("Row 3011: deferred tab with saved form draft stays unattached until visibly opened and restores its draft after resume", () => using(async ({ host, connection }, root) => {
  const prevMirror = process.env.CHARIOX_KERNEL_BROWSER_MIRROR;
  process.env.CHARIOX_KERNEL_BROWSER_MIRROR = "1";
  try {
    const tFront = "host-tab-row3011-draft-front";
    const tDraft = "host-tab-row3011-draft-bg";
    const draftUrl = "https://draft.example/form";
    await writeFile(path.join(root, "tabs.json"), JSON.stringify({
      generation: 5,
      active_tab_id: tFront,
      tabs: [
        { tab_id: tFront, url: "https://front.example/", title: "Front" },
        {
          tab_id: tDraft,
          url: draftUrl,
          title: "Draft Page",
          form_draft: {
            url: draftUrl,
            fields: [{ tag: "textarea", id: "note", name: "note", value: "keep-me-3011" }],
          },
        },
      ],
    }));

    let draftEvalCallsBeforeOpen = 0;
    let draftOpened = false;
    let restoredDrafts = 0;
    const origSend = connection.send.bind(connection);
    connection.send = async (method, params, sessionId) => {
      if (method === "Runtime.evaluate" && typeof params?.expression === "string" && params.expression.includes("keep-me-3011")) {
        if (!draftOpened) {
          draftEvalCallsBeforeOpen++;
          return { result: { value: { status: "url_mismatch", currentUrl: "about:blank" } } };
        }
        restoredDrafts++;
        return { result: { value: { status: "applied" } } };
      }
      return origSend(method, params, sessionId);
    };

    const state = await host.request({ op: "start" });
    await new Promise(resolve => setTimeout(resolve, 120));
    assert.equal(draftEvalCallsBeforeOpen, 0, "unloaded deferred tab must not evaluate form draft restore at startup");
    assert.ok(host.formDrafts.pendingFor(tDraft), "pending form draft must remain intact while tab is deferred");

    draftOpened = true;
    const sub = await host.request({ op: "mirror_subscribe", tab_id: tDraft, generation: state.generation, device_scale_factor: 1, wire: 2 });
    for (let i = 0; i < 40 && restoredDrafts === 0; i++) await new Promise(resolve => setTimeout(resolve, 25));
    assert.equal(restoredDrafts, 1, "form draft must restore once deferred tab is visibly resumed");
    await host.request({ op: "mirror_close", subscription_id: sub.subscription_id, generation: state.generation });
  } finally {
    if (prevMirror === undefined) delete process.env.CHARIOX_KERNEL_BROWSER_MIRROR;
    else process.env.CHARIOX_KERNEL_BROWSER_MIRROR = prevMirror;
  }
}));

