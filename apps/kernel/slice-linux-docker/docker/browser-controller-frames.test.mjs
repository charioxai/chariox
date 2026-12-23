import assert from "node:assert/strict";
import test from "node:test";
import { BrowserFrameSessions, BrowserFrameTargets, registerBrowserFrameTargets, withBrowserFrames } from "./browser-controller-frames.mjs";

const tree = (id, parentId, childFrames = []) => ({ frame: { id, parentId }, childFrames });

test("isolated listeners observe late descendants and close their owned sessions", async () => {
  const registry = new BrowserFrameTargets();
  registry.replace("tab", [tree("root")]);
  const listener = new BrowserFrameSessions(registry, (session) => session === "root-session" ? "tab" : undefined);
  const connection = frameConnection();
  assert.equal(listener.observe(attached("child", "root-session"), connection), true);
  await settle();
  assert.equal(registry.get("child"), "tab");
  assert.equal(listener.observe(attached("grandchild", "child"), connection), true);
  await settle();
  listener.observe({ method: "Page.frameAttached", sessionId: "grandchild", params: { frameId: "late", parentFrameId: "grandchild" } }, connection);
  assert.equal(registry.get("late"), "tab");
  const start = connection.calls.length;
  await listener.close();
  for (const id of ["child", "grandchild"]) {
    const cleanup = connection.calls.slice(start);
    assert.ok(cleanup.some((call) => call.method === "Runtime.runIfWaitingForDebugger" && call.sessionId === id));
    assert.ok(cleanup.some((call) => call.method === "Target.detachFromTarget" && call.params.sessionId === id));
    assert.equal(listener.observe({ method: "Page.frameAttached", sessionId: id, params: {} }, connection), false);
  }
  assert.equal(registry.get("root"), "tab");
});

test("failed or removed frame initialization resumes the child without retaining it", async () => {
  for (const failure of ["enable", "removed"]) {
    const registry = new BrowserFrameTargets();
    const listener = new BrowserFrameSessions(registry, () => "tab");
    let unblock;
    const gate = new Promise((resolve) => { unblock = resolve; });
    const connection = frameConnection(async (method) => {
      if (failure === "enable" && method === "Page.enable") throw new Error("disconnected");
      if (failure === "removed" && method === "Page.getFrameTree") await gate;
    });
    listener.observe(attached("child", "root-session"), connection);
    await settle();
    if (failure === "removed") { listener.clear(); unblock(); await settle(); }
    assert.equal(registry.get("child"), undefined);
    assert.ok(connection.calls.some((call) => call.method === "Runtime.runIfWaitingForDebugger"));
    assert.ok(connection.calls.some((call) => call.method === "Target.detachFromTarget"));
    assert.equal(listener.observe({ method: "Page.frameAttached", sessionId: "child", params: {} }, connection), false);
  }
});

test("detaching a parent frame drops descendant sessions without dropping another tab", async () => {
  const listener = new BrowserFrameSessions(new BrowserFrameTargets(), (id) => ({ root: "a", other: "b" })[id]);
  const connection = frameConnection();
  listener.observe(attached("child", "root"), connection);
  listener.observe(attached("other-child", "other"), connection);
  await settle();
  listener.observe(attached("grandchild", "child"), connection);
  await settle();
  listener.observe({ method: "Target.detachedFromTarget", params: { sessionId: "child" } }, connection);
  await settle();
  assert.equal(listener.observe({ method: "Page.frameAttached", sessionId: "grandchild", params: {} }, connection), false);
  assert.equal(listener.observe({ method: "Page.frameAttached", sessionId: "other-child", params: {} }, connection), true);
  await listener.close();
});

test("isolated session admission resumes overflow without opening another listener", async () => {
  const listener = new BrowserFrameSessions(new BrowserFrameTargets(), () => "tab");
  const connection = frameConnection();
  for (let i = 0; i < 65; i++) listener.observe(attached(`child-${i}`, "root"), connection);
  await settle();
  assert.equal(connection.calls.filter((call) => call.method === "Page.enable").length, 64);
  assert.ok(connection.calls.some((call) => call.method === "Runtime.runIfWaitingForDebugger" && call.sessionId === "child-64"));
  assert.ok(connection.calls.some((call) => call.method === "Target.detachFromTarget" && call.params.sessionId === "child-64"));
  await listener.close();
});

test("a dedicated worker the page starts is resumed at once and stays attachable", async () => {
  const listener = new BrowserFrameSessions(new BrowserFrameTargets(), () => "tab");
  const connection = frameConnection();
  await listener.start(connection, "root");
  const filter = connection.calls[0].params.filter;
  assert.ok(filter.some((entry) => entry.type === "worker" && !entry.exclude), "workers must be reported so a paused one can be resumed");
  const worker = { method: "Target.attachedToTarget", sessionId: "root", params: { sessionId: "worker-1", waitingForDebugger: true, targetInfo: { type: "worker" } } };
  assert.equal(listener.observe(worker, connection), true);
  await settle();
  assert.deepEqual(connection.calls.slice(1).map((call) => [call.method, call.sessionId ?? call.params.sessionId]),
    [["Runtime.runIfWaitingForDebugger", "worker-1"]], "resumed, never detached: a detached worker cannot be attached again");
  assert.equal(listener.observe({ method: "Page.frameAttached", sessionId: "worker-1", params: {} }, connection), false);
  assert.equal(listener.observe({ method: "Target.detachedFromTarget", params: { sessionId: "worker-1", targetId: "worker-target" } }, connection), true, "the detach of a worker is not a page detach");
  assert.equal(listener.observe({ method: "Target.detachedFromTarget", params: { sessionId: "worker-1" } }, connection), false);
  await listener.close();
});

function attached(sessionId, parent) {
  return { method: "Target.attachedToTarget", sessionId: parent, params: { sessionId, targetInfo: { type: "iframe" } } };
}

test("an orphaned paused attachment is resumed but manual frame attachments stay caller-owned", async () => {
  const listener = new BrowserFrameSessions(new BrowserFrameTargets(), () => undefined);
  const connection = frameConnection();
  const paused = attached("orphan", "removed-root");
  paused.params.waitingForDebugger = true;
  assert.equal(listener.observe(paused, connection), true);
  await settle();
  assert.deepEqual(connection.calls.map((call) => call.method), ["Runtime.runIfWaitingForDebugger", "Target.detachFromTarget"]);
  assert.equal(listener.observe(attached("manual", undefined), connection), false);
  assert.equal(connection.calls.length, 2);
});

function frameConnection(beforeSend = async () => {}) {
  return {
    calls: [],
    async send(method, params = {}, sessionId) {
      this.calls.push({ method, params, sessionId });
      await beforeSend(method);
      return method === "Page.getFrameTree" ? { frameTree: tree(sessionId, "root") } : {};
    },
  };
}

function settle() { return new Promise((resolve) => setImmediate(resolve)); }

test("frame ownership covers isolated trees and removes descendants without losing other tabs", () => {
  const registry = new BrowserFrameTargets();
  registry.replace("a", [tree("root-a", undefined, [tree("child-a", "root-a")]), tree("isolated-a", "child-a", [tree("grandchild-a", "isolated-a")])]);
  registry.replace("b", [tree("root-b")]);
  for (const id of ["root-a", "child-a", "isolated-a", "grandchild-a"]) assert.equal(registry.get(id), "a");
  registry.record({ method: "Page.frameDetached", params: { frameId: "child-a", reason: "swap" } }, "a");
  assert.equal(registry.get("grandchild-a"), "a", "renderer swaps preserve logical frame ownership");
  registry.record({ method: "Page.frameDetached", params: { frameId: "child-a", reason: "remove" } }, "a");
  for (const id of ["child-a", "isolated-a", "grandchild-a"]) assert.equal(registry.get(id), undefined);
  assert.equal(registry.get("root-a"), "a");
  assert.equal(registry.get("root-b"), "b");
  registry.removeTarget("a");
  assert.equal(registry.get("root-a"), undefined);
  assert.equal(registry.get("root-b"), "b");
  registry.clear();
  assert.equal(registry.get("root-b"), undefined);
});

test("late frame events update ownership while root navigation replaces the old tree", () => {
  const registry = new BrowserFrameTargets();
  registry.replace("a", [tree("root-a")]);
  registry.record({ method: "Page.frameAttached", params: { frameId: "late", parentFrameId: "root-a" } }, "a");
  registry.record({ method: "Page.frameNavigated", params: { frame: { id: "late", parentId: "root-a" } } }, "a");
  assert.equal(registry.get("late"), "a");
  registry.record({ method: "Page.frameNavigated", params: { frame: { id: "root-a" } } }, "a");
  assert.equal(registry.get("late"), undefined);
  assert.equal(registry.get("root-a"), "a");
});

test("frame retention has a per-tab bound and releases capacity on removal", () => {
  const registry = new BrowserFrameTargets();
  registry.replace("a", [tree("root-a")]);
  for (let i = 0; i < 1_000; i++) registry.record({ method: "Page.frameAttached", params: { frameId: `child-${i}`, parentFrameId: "root-a" } }, "a");
  assert.equal(registry.get("child-62"), "a");
  assert.equal(registry.get("child-63"), undefined);
  registry.record({ method: "Page.frameDetached", params: { frameId: "child-0", reason: "remove" } }, "a");
  registry.record({ method: "Page.frameAttached", params: { frameId: "new", parentFrameId: "root-a" } }, "a");
  assert.equal(registry.get("new"), "a");
  registry.replace("b", [tree("root-b")]);
  assert.equal(registry.get("root-b"), "b");
});

// MP-08/MP-10/MP-11: BBC advertising frames must not turn state/input preflight
// into a structured snapshot or grant unbounded download attribution.
test('ordinary frame registration stays bounded and preserves live isolated descendants without global snapshot admission',async()=>{
 const registry=new BrowserFrameTargets();registry.replace('tab',[tree('root',undefined,[tree('isolated','root')])]);registry.merge('tab',[tree('isolated','root',[tree('nested','isolated')])]);registry.replace('other',[tree('foreign')]);
 const root={frame:{id:'root',loaderId:'doc'},childFrames:[tree('isolated','root'),...Array.from({length:80},(_,i)=>tree('ad-'+i,'root'))]};const calls=[];
 const connection={async send(method){calls.push(method);if(method==='Page.getFrameTree')return {frameTree:root};if(method==='Target.getTargets')return {targetInfos:Array.from({length:80},(_,i)=>({type:'iframe',targetId:'foreign-'+i}))};throw Error('registration must not attach foreign targets')}};
 await registerBrowserFrameTargets(connection,'session','tab','doc',registry);
 assert.equal(registry.get('nested'),'tab');assert.equal(registry.get('foreign'),'other');assert.equal([...registry.frames.values()].filter(f=>f.targetId==='tab').length,64);assert.deepEqual(calls,['Page.getFrameTree']);
 registry.record({method:'Page.frameDetached',params:{frameId:'isolated',reason:'remove'}},'tab');assert.equal(registry.get('nested'),undefined);
 await assert.rejects(registerBrowserFrameTargets(connection,'session','tab','old-doc',registry),{code:'stale_document_reference'});
 await assert.rejects(withBrowserFrames(connection,'session','tab','doc',registry=>registry,{strict:true}),{code:'snapshot_frame_limit'},'a strict (protection) read refuses a page above the frame bound');
})

// browserfix: a page's frames are found from its own top frame, not from every iframe target the browser holds.
function frameBrowser({ rootTree, targets, trees = {} }) {
  const calls = [];
  const sessions = new Map();
  return { calls, async send(method, params, sessionId) {
    calls.push({ method, params, sessionId });
    if (method === "Page.getFrameTree") return { frameTree: sessionId === "page" ? rootTree : trees[sessions.get(sessionId)] };
    if (method === "Target.getTargets") return { targetInfos: targets };
    if (method === "Target.attachToTarget") { const id = "s-" + params.targetId; sessions.set(id, params.targetId); return { sessionId: id }; }
    return {};
  } };
}
const loaded = (id, parentId, childFrames = []) => ({ frame: { id, parentId, loaderId: "doc-" + id }, childFrames });

test("a small page in a browser holding 70 foreign iframe targets reads normally and attaches none of them", async () => {
  const connection = frameBrowser({ rootTree: loaded("root", undefined), targets: Array.from({ length: 70 }, (_, i) => ({ type: "iframe", targetId: "foreign-" + i, parentFrameId: "other-tab-frame-" + i })) });
  const seen = await withBrowserFrames(connection, "page", "tab", "doc-root", async (frames, info) => ({ count: frames.length, truncated: info.truncated }));
  assert.deepEqual(seen, { count: 1, truncated: false });
  assert.ok(!connection.calls.some((call) => call.method === "Target.attachToTarget"), "no foreign frame is attached");
});

test("isolated frames are followed down from the top frame, nested ones included", async () => {
  const connection = frameBrowser({
    rootTree: loaded("root", undefined, [loaded("ad", "root")]),
    targets: [{ type: "iframe", targetId: "t-ad", parentFrameId: "root" }, { type: "iframe", targetId: "t-inner", parentFrameId: "ad" }, { type: "iframe", targetId: "t-foreign", parentFrameId: "elsewhere" }],
    trees: { "t-ad": loaded("ad", "root", [loaded("inner", "ad")]), "t-inner": loaded("inner", "ad") },
  });
  const frames = await withBrowserFrames(connection, "page", "tab", "doc-root", async (entries) => entries.map((entry) => [entry.frame.id, entry.parent?.frame.id ?? null]));
  assert.deepEqual(frames, [["root", null], ["ad", "root"], ["inner", "ad"]]);
  assert.deepEqual(connection.calls.filter((call) => call.method === "Target.attachToTarget").map((call) => call.params.targetId), ["t-ad", "t-inner"]);
});

test("a page owning more than 64 frames is read up to the bound and reported truncated, not refused", async () => {
  const connection = frameBrowser({ rootTree: loaded("root", undefined, Array.from({ length: 70 }, (_, i) => loaded("f" + i, "root"))), targets: [] });
  const seen = await withBrowserFrames(connection, "page", "tab", "doc-root", async (frames, info) => ({ count: frames.length, truncated: info.truncated }));
  assert.deepEqual(seen, { count: 1, truncated: true });
  await assert.rejects(withBrowserFrames(connection, "page", "tab", "doc-root", (frames) => frames, { strict: true }), { code: "snapshot_frame_limit" });
});

test("Row 1449: BrowserFrameSessions clear() and close() drop tracked workerSessions", async () => {
  const worker = (sessionId) => ({
    method: "Target.attachedToTarget",
    sessionId: "root",
    params: { sessionId, waitingForDebugger: true, targetInfo: { type: "worker" } },
  });
  const connection = frameConnection();

  const onClear = new BrowserFrameSessions(new BrowserFrameTargets(), () => "tab");
  onClear.observe(worker("w-clear"), connection);
  assert.equal(onClear.workerSessions.size, 1);
  onClear.clear();
  assert.equal(onClear.workerSessions.size, 0, "clear() must reset workerSessions");
  assert.equal(onClear.observe({ method: "Target.detachedFromTarget", params: { sessionId: "w-clear" } }, connection), false);

  const onClose = new BrowserFrameSessions(new BrowserFrameTargets(), () => "tab");
  onClose.observe(worker("w-close"), connection);
  assert.equal(onClose.workerSessions.size, 1);
  await onClose.close();
  assert.equal(onClose.workerSessions.size, 0, "close() must reset workerSessions");
  assert.equal(onClose.observe({ method: "Target.detachedFromTarget", params: { sessionId: "w-close" } }, connection), false);
});

test("Row 1449: BrowserFrameSessions initialize() skips remaining CDP calls when removed mid-enable or mid-onSessionInit", async () => {
  // Removed while Page.enable is in flight: must not call Page.getFrameTree or Target.setAutoAttach.
  {
    let unblockEnable;
    const enableGate = new Promise((resolve) => { unblockEnable = resolve; });
    const connection = frameConnection(async (method) => {
      if (method === "Page.enable") await enableGate;
    });
    const listener = new BrowserFrameSessions(new BrowserFrameTargets(), () => "tab");
    listener.observe(attached("child-enable", "root"), connection);
    await settle();
    listener.clear();
    unblockEnable();
    await settle();
    await settle();
    assert.ok(!connection.calls.some((c) => c.method === "Page.getFrameTree"), "must skip Page.getFrameTree after removal during Page.enable");
    assert.ok(!connection.calls.some((c) => c.method === "Target.setAutoAttach"), "must skip Target.setAutoAttach after removal during Page.enable");
    assert.ok(connection.calls.some((c) => c.method === "Runtime.runIfWaitingForDebugger" && c.sessionId === "child-enable"));
    assert.ok(connection.calls.some((c) => c.method === "Target.detachFromTarget" && c.params.sessionId === "child-enable"));
  }

  // Removed while onSessionInit is in flight: must not call Target.setAutoAttach.
  {
    let unblockInit;
    const initGate = new Promise((resolve) => { unblockInit = resolve; });
    const connection = frameConnection();
    const listener = new BrowserFrameSessions(new BrowserFrameTargets(), () => "tab", async () => {
      await initGate;
    });
    listener.observe(attached("child-init", "root"), connection);
    await settle();
    await settle();
    await listener.close();
    unblockInit();
    await settle();
    await settle();
    assert.ok(!connection.calls.some((c) => c.method === "Target.setAutoAttach"), "must skip Target.setAutoAttach after removal during onSessionInit");
  }
});
