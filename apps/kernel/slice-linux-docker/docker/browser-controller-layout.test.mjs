import assert from "node:assert/strict";
import test from "node:test";
import { BrowserCdpClient, CdpConnection, setMetrics } from "./browser-controller-cdp.mjs";

const canonical = { css_width: 1280, css_height: 800, device_scale_factor: 2, desktop_pixel_width: 2560, desktop_pixel_height: 1600 };

function client() {
  const sent = [];
  const connection = { async send(method, params, sessionId) { sent.push({ method, params, sessionId }); return {}; } };
  const proto = BrowserCdpClient.prototype;
  const self = { connection, canonical, sent, layoutByTarget: new Map(), viewportByTarget: new Map(), layoutQueue: new Map(),
    ensureTargetSession: async (_c, targetId) => `s-${targetId}`,
    setPageMetrics: proto.setPageMetrics, layoutMetrics: proto.layoutMetrics, layoutViewport: proto.layoutViewport, queueLayout: proto.queueLayout };
  self.setLayout = proto.setLayout.bind(self);
  self.applyLayout = proto.applyLayout.bind(self);
  self.clearViewport = proto.clearViewport.bind(self);
  return self;
}

test("the person's display sets one Tab's layout size and null restores the canonical page", async () => {
  const c = client();
  await c.setLayout("t1", { width: 400, height: 760 });
  const [first] = c.sent;
  assert.equal(first.method, "Emulation.setDeviceMetricsOverride");
  assert.equal(first.sessionId, "s-t1");
  assert.deepEqual([first.params.width, first.params.height, first.params.deviceScaleFactor], [400, 760, 2]);
  // Same layout again: no second override. The Tab keeps its size across a canonical reconcile (metrics key).
  await c.setLayout("t1", { width: 400, height: 760 });
  assert.equal(c.sent.length, 1);
  assert.deepEqual(c.layoutViewport("t1", canonical), { ...canonical, css_width: 400, css_height: 760 });
  assert.equal(c.layoutViewport("t2", canonical), canonical);
  await c.setLayout("t1", null);
  assert.deepEqual([c.sent[1].params.width, c.sent[1].params.height], [1280, 800]);
  assert.equal(c.layoutByTarget.size, 0);
});

test('MP-08/MP-10/MP-11: a native release retires the viewport cache before a desktop reattach', async () => {
  const c=client();await c.setLayout('t1',null);
  let release;
  const gate=new Promise(resolve=>{release=resolve}),send=c.connection.send;
  c.connection.send=async(method,...args)=>{if(method==='Emulation.clearDeviceMetricsOverride')await gate;return send(method,...args);};
  const cleared=c.clearViewport('t1');await new Promise(setImmediate);
  const restored=c.setLayout('t1',null);release();await Promise.all([cleared,restored]);
  assert.deepEqual(c.sent.map(s=>s.method),['Emulation.setDeviceMetricsOverride','Emulation.clearDeviceMetricsOverride','Emulation.setDeviceMetricsOverride']);
  assert.equal(c.viewportByTarget.get('t1')?.key,JSON.stringify(c.layoutMetrics('t1',canonical)));
});

test("a restore that arrives while a layout override is in flight still ends on the canonical page", async () => {
  const c = client();
  let release;
  const gate = new Promise(resolve => { release = resolve; });
  const send = c.connection.send;
  c.connection.send = async (method, params, sessionId) => { await gate; return send(method, params, sessionId); };
  // The canonical metrics are the configured state before the phone's layout arrives.
  c.viewportByTarget.set("t1", { key: JSON.stringify(c.layoutMetrics("t1", canonical)) });
  const narrow = c.setLayout("t1", { width: 400, height: 760 });
  await new Promise(resolve => setImmediate(resolve));
  const restore = c.setLayout("t1", null);
  release();
  await Promise.all([narrow, restore]);
  const last = c.sent.at(-1).params;
  assert.deepEqual([last.width, last.height], [1280, 800], "the Tab ends canonical, as the layout owner left");
  assert.equal(c.viewportByTarget.get("t1")?.key, JSON.stringify(c.layoutMetrics("t1", canonical)));
});

test("row 1742: a size set while Chrome takes a still is set once more after it, and only the newest one", async () => {
  const sent = [], socket = { readyState: 1, listeners: {}, addEventListener(type, fn) { this.listeners[type] = fn; }, close() {}, send(text) {
    const message = JSON.parse(text); sent.push(message);
    if (message.method !== "Page.captureScreenshot") queueMicrotask(() => answer(message.id));
  } };
  const answer = id => socket.listeners.message({ data: JSON.stringify({ id, result: {} }) }), settle = () => new Promise(resolve => setImmediate(resolve));
  const connection = new CdpConnection(socket, 1000), widths = () => sent.filter(m => m.method === "Emulation.setDeviceMetricsOverride").map(m => m.params.width);
  const size = (width, session = "s") => setMetrics(connection, session, () => connection.send("Emulation.setDeviceMetricsOverride", { width }, session));
  const still = session => { const shot = connection.send("Page.captureScreenshot", {}, session).catch(() => {}); return { id: sent.at(-1).id, shot }; };
  await size(1066); assert.deepEqual(widths(), [1066], "no still, no second time");
  const one = still("s");
  await size(528); await settle(); assert.deepEqual(widths(), [1066, 528], "set at once, not held back");
  answer(one.id); await one.shot; await settle(); assert.deepEqual(widths(), [1066, 528, 528]);
  // A newer size during the same still is the only one that comes again; another page's still is no reason.
  const two = still("s"), other = still("t"); await size(400); await size(300); answer(two.id); await settle(); await settle();
  assert.deepEqual(widths().slice(3), [400, 300, 300]);
  await size(200); answer(other.id); await settle(); assert.deepEqual(widths().slice(6), [200]);
  // A still that Chrome never answers does not stop the repeat after the next one, and a new document ends it.
  still("s"); const four = still("s"); await size(100); answer(four.id); await settle(); await settle();
  assert.deepEqual(widths().slice(7), [100, 100]);
  socket.listeners.message({ data: JSON.stringify({ method: "Page.frameNavigated", sessionId: "s", params: { frame: { id: "f" } } }) }); await settle(); await settle();
  assert.equal(connection.stillsRunning("s"), null); assert.equal(connection.metricsTurns.size, 0); assert.equal(widths().at(-1), 100);
  await connection.close();
});
