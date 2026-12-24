// MP-08/MP-11: private dispatch evidence; these fixtures supplement live drills.
import test from "node:test";
import assert from "node:assert/strict";
import { BrowserPopupEvidence } from "./kernel-browser-popup-evidence.mjs";

function fixture(limit) {
  const handlers = new Set();
  const connection = { send:async method=>method==='Page.getFrameTree'?{frameTree:{frame:{id:'frame'}}}:method==='Page.createIsolatedWorld'?{executionContextId:1}:{}, subscribe: handler => { handlers.add(handler); return () => handlers.delete(handler); } };
  return { evidence: new BrowserPopupEvidence(limit), handlers,
    browser: { ensureConnection: async () => connection,ensureTargetSession:async(_connection,target)=>target },
    create(targetId, openerId) {
      for (const handler of handlers) handler({method:"Target.targetCreated",params:{targetInfo:{type:"page",targetId,openerId}}});
    } };
}

test("MP-08 only the source's actual CDP dispatch window binds a creation", async () => {
  const {evidence,browser,handlers,create} = fixture();
  await evidence.capture(browser, {target_id:"source"}, "first-action", async dispatch => {
    create("before-input", "source");
    const end = dispatch();
    create("popup", "source");
    create("other-page", "other");
    end();
    create("native-after-input", "source");
  });
  assert.equal(handlers.size, 1);
  // Creation can precede the inventory that first adopts its target.
  assert.deepEqual(evidence.inventory([]), {});
  const tabs = ["popup", "before-input", "other-page", "native-after-input"].map(id => ({target_id:id,tab_id:id}));
  assert.deepEqual(evidence.inventory(tabs), {popup:"first-action"});
  await evidence.capture(browser, {target_id:"source"}, "second-action", async dispatch => {
    const end = dispatch(); create("second-popup", "source"); end();
  });
  assert.deepEqual(evidence.inventory([...tabs,{target_id:"second-popup",tab_id:"second"}]), {popup:"first-action",second:"second-action"});
  assert.deepEqual(evidence.inventory([]), {});
  assert.equal(evidence.targets.size, 0);
});

test("MP-08 concurrent source dispatches keep distinct creation identities", async () => {
  const {evidence,browser,create} = fixture();
  let ready,release;
  const started = new Promise(resolve => { ready=resolve; });
  const held = new Promise(resolve => { release=resolve; });
  const a = evidence.capture(browser, {target_id:"a"}, "action-a", async dispatch => {
    const end=dispatch();ready();await held;end();
  });
  await started;
  await evidence.capture(browser, {target_id:"b"}, "action-b", async dispatch => {
    const end=dispatch();create("popup-a","a");create("popup-b","b");end();
  });
  release();await a;
  assert.deepEqual(evidence.inventory([{target_id:"popup-a",tab_id:"a"},{target_id:"popup-b",tab_id:"b"}]), {a:"action-a",b:"action-b"});
});

test("MP-11 failed dispatch, bounded pending evidence and restart cannot retain a stale actor", async () => {
  const {evidence,browser,handlers,create} = fixture(2);
  await assert.rejects(evidence.capture(browser, {target_id:"source"}, "failed", async dispatch => {
    dispatch();create("failed-popup","source");throw Error("cancelled");
  }), /cancelled/);
  assert.equal(evidence.targets.size, 0);
  assert.equal(handlers.size, 1);
  await evidence.capture(browser, {target_id:"source"}, "completed", async dispatch => {
    const end=dispatch();for(const id of ["one","two","three"])create(id,"source");end();
  });
  assert.equal(evidence.targets.size, 2);
  evidence.clear();assert.equal(evidence.targets.size, 0);assert.equal(handlers.size,0);
});

test('MP-08 delayed creation follows the input reply, while later native input cancels activation evidence',async()=>{
 const {evidence,browser,create,handlers}=fixture();
 await evidence.capture(browser,{target_id:'source'},'async-agent',async dispatch=>{const end=dispatch();end()});
 for(const fn of handlers)fn({method:'Page.windowOpen',sessionId:'source',params:{url:'https://public.example/popup',userGesture:true}});
 create('delayed-popup','source');
 assert.deepEqual(evidence.inventory([{target_id:'delayed-popup',tab_id:'delayed'}]),{delayed:'async-agent'});
 for(const fn of handlers)fn({method:'Runtime.bindingCalled',sessionId:'source',params:{name:'charioxPopupNativeInput',payload:''}});
 for(const fn of handlers)fn({method:'Page.windowOpen',sessionId:'source',params:{url:'https://public.example/human',userGesture:true}});
 create('human-popup','source');
 assert.deepEqual(evidence.inventory([{target_id:'delayed-popup',tab_id:'delayed'},{target_id:'human-popup',tab_id:'human'}]),{delayed:'async-agent'});
 evidence.clear();assert.equal(handlers.size,0);
});

test('Row 1449: overlapping captures on the same tab preserve sibling dispatch windows and end() is idempotent', async () => {
  const { evidence, browser, create, handlers } = fixture();
  let releaseA, releaseB, readyA, readyB;
  const gateA = new Promise(r => { releaseA = r; }), gateB = new Promise(r => { releaseB = r; });
  const aStarted = new Promise(r => { readyA = r; }), bStarted = new Promise(r => { readyB = r; });

  const capA = evidence.capture(browser, { target_id: 'same-tab' }, 'act-a', async dispatch => {
    const end = dispatch();
    readyA();
    await gateA;
    end(); end();
  });
  await aStarted;

  const capB = evidence.capture(browser, { target_id: 'same-tab' }, 'act-b', async dispatch => {
    const end = dispatch();
    readyB();
    await gateB;
    for (const fn of handlers) fn({ method: 'Runtime.bindingCalled', sessionId: 'same-tab', params: { name: 'charioxPopupNativeInput', payload: '' } });
    create('popup-b', 'same-tab');
    end();
  });
  await bStarted;

  releaseA();
  await capA;

  releaseB();
  await capB;

  assert.deepEqual(evidence.inventory([{ target_id: 'popup-b', tab_id: 'popup-b' }]), { 'popup-b': 'act-b' });
  evidence.clear();
});

test('Row 1449: concurrent source() calls share one install and clear() mid-install does not re-insert stale source', async () => {
  const handlers = new Set();
  let releaseFrameTree, addBindingCalls = 0;
  const frameTreeGate = new Promise(r => { releaseFrameTree = r; });
  const connection = {
    send: async method => {
      if (method === 'Page.getFrameTree') { await frameTreeGate; return { frameTree: { frame: { id: 'f1' } } }; }
      if (method === 'Runtime.addBinding') { addBindingCalls++; return {}; }
      if (method === 'Page.createIsolatedWorld') return { executionContextId: 1 };
      return {};
    },
    subscribe: handler => { handlers.add(handler); return () => handlers.delete(handler); },
  };
  const browser = { ensureConnection: async () => connection, ensureTargetSession: async (_c, t) => t };
  const evidence = new BrowserPopupEvidence();

  const p1 = evidence.source(browser, { target_id: 't1' });
  const p2 = evidence.source(browser, { target_id: 't1' });
  await new Promise(r => setImmediate(r));
  releaseFrameTree();
  const [s1, s2] = await Promise.all([p1, p2]);
  assert.equal(s1, s2, 'concurrent source() returns the exact same source record');
  assert.equal(addBindingCalls, 1, 'observer binding installed only once per session');

  let releaseSecond;
  const secondGate = new Promise(r => { releaseSecond = r; });
  const connection2 = {
    send: async method => {
      if (method === 'Page.getFrameTree') { await secondGate; return { frameTree: { frame: { id: 'f2' } } }; }
      if (method === 'Page.createIsolatedWorld') return { executionContextId: 2 };
      return {};
    },
    subscribe: handler => { handlers.add(handler); return () => handlers.delete(handler); },
  };
  const browser2 = { ensureConnection: async () => connection2, ensureTargetSession: async (_c, t) => t };
  const p3 = evidence.source(browser2, { target_id: 't2' });
  await new Promise(r => setImmediate(r));
  evidence.clear();
  releaseSecond();
  await p3;
  assert.equal(evidence.sources.size, 0, 'clear() during install leaves no stale source entry');
});

test('Row 1449: browser disconnect clears popup evidence state and unsubscribes stale connection', async () => {
  const { evidence, browser, create, handlers } = fixture();
  await evidence.capture(browser, { target_id: 'source' }, 'act-1', async dispatch => {
    const end = dispatch();
    create('popup-1', 'source');
    end();
  });
  assert.equal(evidence.sources.size, 1);
  assert.equal(evidence.targets.size, 1);
  for (const fn of handlers) fn({ method: 'Chariox.browserDisconnected', params: {} });
  assert.equal(evidence.sources.size, 0);
  assert.equal(evidence.targets.size, 0);
  assert.equal(handlers.size, 0);
});

test("MP-08 a prepared source sends the first input without another page round trip; a failed preparation is made up for", async () => {
  const {evidence,browser,create} = fixture();
  const connection = await browser.ensureConnection(), send = connection.send, sent = [];
  let fail = true;
  connection.send = async (method, ...rest) => { sent.push(method); if (fail && method === "Page.createIsolatedWorld") throw new Error("navigated"); return send(method, ...rest); };
  await evidence.prepare(browser, {target_id:"source"});
  assert.ok(sent.includes("Page.createIsolatedWorld"), "the preparation reached the page");
  fail = false; sent.length = 0;
  await evidence.prepare(browser, {target_id:"source"});
  assert.ok(sent.includes("Runtime.evaluate"), "a failed preparation is repeated");
  sent.length = 0;
  await evidence.capture(browser, {target_id:"source"}, "first-action", async dispatch => { const end = dispatch(); create("popup", "source"); end(); });
  assert.deepEqual(sent, [], "the first input waits for no page round trip");
  assert.deepEqual(evidence.inventory([{target_id:"popup",tab_id:"popup"}]), {popup:"first-action"});
});
