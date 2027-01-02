// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11: DOM mirror v2 observer and service on real Chromium
// (credential-free local fixtures, the real host controller and CDP).
import test from "node:test";
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { inflateRawSync, deflateSync, constants as zlib } from "node:zlib";
import { createHash } from "node:crypto";
import { mkdtemp, rm, readFile } from "node:fs/promises";
import { readFileSync } from "node:fs";
import path from "node:path";
import { KernelBrowserHost } from "./kernel-browser-host.mjs";
import { hostViewport } from "./kernel-browser-geometry.mjs";
import { HostChromium } from "./kernel-browser-process.mjs";
import { hostFailureMessage } from "./kernel-browser-error-label.mjs";
import { encodePng } from "./kernel-browser-pixels.mjs";

assert(process.env.CHARIOX_MDACCESS_DRILL_ROOT, "MP-11: explicit disposable drill root required");


// mirrorregion: the lease a viewer would open for the page's first opaque (tile) region at this packet.
async function regionLease({ host, subscription_id, generation }, sequence) {
  const stream = host.mirror.streams.get(subscription_id);
  const region_id = [...stream.regionRecords].find(([, r]) => r.kind === "tile")[0];
  return host.mirror.v2.regions.resolve({ mirror_subscription_id: subscription_id, generation, document_id: stream.document_id, sequence, region_id }, stream.scope);
}
const settle = ms => new Promise(resolve => setTimeout(resolve, ms));
async function stayDom(next, ms, label) { const until = Date.now() + ms; let packet, tiles = 0; while (Date.now() < until) { packet = await next(300); tiles += packet.tiles.length; assert.equal(packet.fallback, undefined, label); } return { ...packet, tiles: packet.tiles, seenTiles: tiles }; }

async function mirrored(html, run, routes = {}, initialOptions = {}, environment = process.env) {
  const root = await mkdtemp(path.join(process.env.CHARIOX_MDACCESS_DRILL_ROOT, "mirror2-")), requested = [];
  const server = createServer((request, response) => {
    requested.push(request.url);
    const port = String(server.address().port), spec = routes[request.url];
    const own = typeof spec === "function" ? spec(request) : spec;
    // A route with `cookie` answers `denied` to a request without that cookie (an image behind the page's sign-in);
    // one with `referer` answers `denied` to a request whose Referer is not that path (an image only its own page may load).
    const refused = own?.cookie && !(request.headers.cookie ?? "").split(/;\s*/).includes(own.cookie) || own?.referer && new URL(request.headers.referer ?? "http://none/").pathname !== own.referer;
    const route = refused ? own.denied : own;
    if (route) { if (route.status) response.statusCode = route.status; response.setHeader("Content-Type", route.type); for (const [name, value] of Object.entries(route.headers ?? {})) response.setHeader(name, value); const send = () => response.end(route.binary ?? route.body.replaceAll("PORT", port)); if (route.delay_ms) setTimeout(send, route.delay_ms); else send(); return; }
    response.setHeader("Content-Type", "text/html"); response.end(`<!doctype html>${html.replaceAll("PORT", port)}`);
  });
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  const apps = await mkdtemp(path.join(process.env.CHARIOX_MDACCESS_DRILL_ROOT, "apps-")); // a managed-policy browser requires a WASM App storage root outside its temporary directory
  const host = new KernelBrowserHost(root, { appStorageRoot: apps, chromium: new HostChromium(root, { appStorageRoot: apps, environment }) });
  // People see a Linux page on the owned desktop, at 1x. Headless has no desktop and would open it at 2x.
  if (process.platform === "linux") { host.chromium.scale = 1; host.viewport = () => hostViewport(false); }
  try {
    const opened = await host.request({ op: "open", url: `http://127.0.0.1:${server.address().port}/` });
    const evaluate = async expression => {
      const { connection, sessionId } = await host.browser.resolvePageTarget(host.tabs.get(opened.tab_id).target_id);
      const reply = await connection.send("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true }, sessionId);
      assert(!reply.exceptionDetails, `MP-10: credential-free fixture evaluation failed: ${reply.exceptionDetails?.exception?.description}`);
      return reply.result.value;
    };
    // about:blank is "complete" too: wait for the fixture document itself.
    for (let i = 0; i < 400 && await evaluate("location.protocol === 'http:' && document.readyState === 'complete'").catch(() => false) !== true; i++) await new Promise(resolve => setTimeout(resolve, 25));
    await host.request({ op: "state" });
    const subscribe = async (extra = {}) => {
      const { subscription_id } = await host.request({ op: "mirror_subscribe", tab_id: opened.tab_id, generation: opened.generation, device_scale_factor: 1, wire: 2, ...extra });
      // Protocol 489: bodies may be deflated in the subscription's context (in order, fresh per reset).
      let applied = 0, context = Buffer.alloc(0);
      const next = async (wait_ms = 0, reset = false, extra = {}) => {
        let packet = await host.request({ op: "mirror_next", subscription_id, generation: opened.generation, after_sequence: reset ? 0 : applied, drift_nodes: [], wait_ms, ...extra }); applied = packet.sequence;
        if (packet.reset) context = Buffer.alloc(0);
        if (packet.encoding === "deflate") { context = Buffer.concat([context, Buffer.from(packet.packet_base64, "base64")]); const out = inflateRawSync(context, { finishFlush: zlib.Z_SYNC_FLUSH }); packet = { ...JSON.parse(out.subarray(out.length - packet.packet_bytes)), resources: packet.resources ?? [], tiles: packet.tiles ?? [] }; }
        return { ops: [], resources: [], tiles: [], ...packet };
      };
      const input = async (sequence, action) => host.request({ op: "input", tab_id: opened.tab_id, generation: opened.generation, document_id: host.tabs.get(opened.tab_id).document_id, input: { kind: "mirror", subscription_id, sequence, action } });
      return { next, input, subscription_id, generation: opened.generation };
    };
    const { next, input, subscription_id, generation } = await subscribe(initialOptions);
    await run({ next, evaluate, host, input, subscribe, subscription_id, generation, tab_id: opened.tab_id, requested });
  } finally {
    await host.stop();
    if (host.chromium.browserUser) await rm(host.chromium.browserUser.root, { recursive: true, force: true });
    await new Promise(resolve => server.close(resolve));
    await rm(root, { recursive: true, force: true });
    await rm(apps, { recursive: true, force: true });
  }
}

// Row 2059: Chrome answers nothing about a page that is being left for a slow address. Without a display every read of the state
// asked it and ended in an error after 5 s, for all Tabs.
for (const [name, two] of [["shown", false], ["behind another Tab", true]]) test(`Row 2059: the state stays readable while a page is being left for a slow one (${name})`, () => mirrored('<title>first</title><a id="go" href="/slow">go</a>', async ({ next, host, evaluate, requested, tab_id }) => {
  await next(); const shown = host.tabs.get(tab_id), origin = new URL(shown.url).origin, pause = ms => new Promise(resolve => setTimeout(resolve, ms));
  const other = two && await host.request({ op: "open", url: `${origin}/other` });
  // The open answers while the page still loads: its title follows with the state signal.
  for (let i = 0; two && i < 200 && (await host.request({ op: "state" })).tabs.find(tab => tab.tab_id === other.tab_id)?.title !== "other"; i++) await pause(10);
  await evaluate("setTimeout(() => document.querySelector('#go').click(), 0)"); for (let i = 0; i < 300 && !requested.includes("/slow"); i++) await pause(10);
  for (let read = 0; read < 2; read++) {
    const at = performance.now(), state = await host.request({ op: "state" }), ms = performance.now() - at;
    assert.ok(ms < 2000, `the state was read in ${ms} ms`); assert.equal(state.tabs.length, two ? 2 : 1);
    const left = state.tabs.find(tab => tab.tab_id === tab_id); assert.equal(left.document_id, shown.document_id, "it still shows its last document"); assert.equal(left.title, "first");
    if (two) assert.equal(state.tabs.find(tab => tab.tab_id === other.tab_id).title, "other");
  }
  for (let i = 0; i < 160 && (await host.request({ op: "state" })).tabs.find(tab => tab.tab_id === tab_id).title !== "next"; i++) await pause(100);
  const arrived = (await host.request({ op: "state" })).tabs.find(tab => tab.tab_id === tab_id); assert.equal(arrived.title, "next"); assert.notEqual(arrived.document_id, shown.document_id);
}, { "/slow": { type: "text/html", body: "<!doctype html><title>next</title>", delay_ms: 9000 }, "/other": { type: "text/html", body: "<!doctype html><title>other</title><p>other" } }));

// T1: Chrome reports no target change when a page retitles itself (only URL changes reach Target.targetInfoChanged), so a
// parked state read showing the Browser tab strip waited out its whole wait. The mirror's drain sees the new title.
test("T1: a page retitling itself wakes a parked state read within one mirror drain", () => mirrored("<title>one</title><p>retitle</p>", async ({ next, evaluate, host }) => {
  await next();
  const before = host.stateSignal.count, started = Date.now();
  const parked = host.stateSignal.wait(before, 4000);
  await evaluate("document.title = 'two'");
  await next(1500);
  assert.notEqual(await parked, before, "the title change woke the parked state read");
  assert.ok(Date.now() - started < 3000, `woke in ${Date.now() - started} ms`);
  assert.equal((await host.request({ op: "state" })).tabs[0].title, "two");
}));
// T1 review: a recovery or layout reset that first sees the new title wakes the parked state read too (it used to take the change
// silently, so no later drain saw a difference).
test("T1: a reset that first sees a retitled page wakes a parked state read", () => mirrored("<title>one</title><p>retitle</p>", async ({ next, evaluate, host }) => {
  await next();
  const before = host.stateSignal.count, started = Date.now();
  const parked = host.stateSignal.wait(before, 4000);
  await evaluate("document.title = 'two'");
  await next(0, true);
  assert.notEqual(await parked, before, "the reset's title change woke the parked state read");
  assert.ok(Date.now() - started < 3000, `woke in ${Date.now() - started} ms`);
}));
test("MP-10: a focused unchanged field does not answer every credit (no form-op busy loop)", () => mirrored(
  '<input id="q" autofocus value="query"><p>page</p>', async ({ next, evaluate }) => {
    await evaluate("document.querySelector('#q').focus()");
    assert.equal((await next()).reset, true);
    const started = Date.now(), packet = await next(600);
    assert.deepEqual(packet.ops.map(op => op.op), [], "MP-10: nothing changed, the credit long-polls");
    assert(Date.now() - started >= 500, "MP-10: the credit waited for a change");
    // A real change still travels at once, exactly once.
    await evaluate("document.querySelector('#q').value='query2';document.querySelector('#q').dispatchEvent(new Event('input',{bubbles:true}))");
    const changed = await next(600);
    assert.deepEqual(changed.ops.filter(op => op.op === "form").map(op => op.form.value), ["query2"]);
  }));

// Typeahead shape (Wikipedia portal): the page rebuilds its suggestion list with innerHTML on every keystroke.
const typeahead = '<input id="q"><div id="s"></div><script>window.render=items=>{document.querySelector("#s").innerHTML=items.map(t=>`<a class="link" href="/wiki/${t}" style="display:block;height:20px"><h3 class="title"><em>${t[0]}</em>${t.slice(1)}</h3><p class="desc">about ${t}</p></a>`).join("")}</script>';
test("MP-10: a rebuilt subtree of the same shape travels as text/attribute diffs, not re-serialized nodes", () => mirrored(typeahead, async ({ next, evaluate, input }) => {
  assert.equal((await next()).reset, true);
  await evaluate("render(['Ada','Adams'])");
  const first = await next(600);
  assert.equal(first.ops.filter(op => op.op === "children").reduce((n, op) => n + op.nodes.length, 0), 2 * 7, "MP-10: the first list is serialized once");
  const linkId = first.ops.find(op => op.op === "children").children[0];
  await evaluate("render(['Ada Lovelace','Adam Smith'])");
  const second = await next(600);
  // No sheet selects on the links' href values, so none travels (r11): only the text changes.
  assert.deepEqual([...new Set(second.ops.map(op => op.op))].sort(), ["text"], JSON.stringify(second.ops));
  assert.deepEqual(second.ops.map(op => op.text).sort(), ["about Ada Lovelace", "about Adam Smith", "da Lovelace", "dam Smith"]);
  assert(JSON.stringify(second).length < 1500, "MP-10: one keystroke-sized delta");
  // One more item: only that item's records travel.
  await evaluate("render(['Ada','Adams','Adobe'])");
  const third = await next(600), added = third.ops.filter(op => op.op === "children");
  assert.equal(added.length, 1); assert.equal(added[0].nodes.length, 7);
  // A viewer that clicked the old node (before the morph reached it) is refused.
  await assert.rejects(input(first.sequence, { kind: "click", node_id: linkId, x: 5, y: 5 }), /changed mirror input target/);
}));

// github.com re-sets its "Go to file" input's type (and name) to the same value on every render.
test("MP-10: an input whose type is re-set to the same value keeps its node; a new type re-serializes", () => mirrored(
  '<input id="q" type="text" name="q"><button id="b">b</button>', async ({ next, evaluate }) => {
    const snapshot = await next(); assert.equal(snapshot.reset, true);
    const children = packet => packet.ops.filter(op => op.op === "children").reduce((n, op) => n + op.nodes.length, 0);
    for (let i = 0; i < 3; i++) {
      await evaluate("q.setAttribute('type','text');q.setAttribute('name','q');q.setAttribute('aria-expanded',String(" + (i % 2 === 0) + "))");
      const packet = await next(600);
      assert.equal(children(packet), 0, "MP-10: the same input stays the viewer's node: " + JSON.stringify(packet.ops));
    }
    await evaluate("q.setAttribute('type','search')");
    assert(children(await next(600)) > 0, "MP-10: a new input type still re-serializes the control");
  }));

test("MP-10: a reset carries the page's document mode, so the viewer frame lays out as the page does", async () => {
  const table = "<table><tr><td>Hacker News</td></tr></table>";
  for (const [doctype, mode] of [["", "quirks"], ['<!DOCTYPE html PUBLIC "-//W3C//DTD HTML 4.01 Transitional//EN">', "quirks"],
    ['<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Transitional//EN" "http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd">', "limited-quirks"],
    ['<!DOCTYPE html PUBLIC "-//W3C//DTD HTML 4.01 Transitional//EN" "http://www.w3.org/TR/html4/loose.dtd">', "limited-quirks"], ["<!doctype html>", undefined]])
    await mirrored("", async ({ next }) => {
      const packet = await next();
      assert.equal(packet.reset, true); assert.equal(packet.document_mode, mode, doctype || "no doctype");
      assert.equal((await next(300)).document_mode, undefined, "a delta keeps the reset's mode");
    }, { "/": { type: "text/html", body: doctype + table } });
});
test("MP-08/MP-10: the kernel reports the cursor the page shows at a point (for a page shown as video)", () => mirrored(
  `<body style="margin:0;font:16px/20px sans-serif"><a href="/x" style="position:absolute;left:0;top:0;width:200px;height:20px;display:block">link</a>
   <p style="position:absolute;left:0;top:40px;margin:0">plain text</p>
   <input style="position:absolute;left:0;top:80px;width:200px;height:20px">
   <button style="position:absolute;left:0;top:120px;width:200px;height:20px;cursor:not-allowed">no</button>
   <div style="position:absolute;left:0;top:160px;width:200px;height:20px;cursor:url(/c.png) 2 2,move"></div>
   <p style="position:absolute;left:0;top:200px;margin:0;user-select:none">unselectable</p>
   <div style="position:absolute;left:0;top:240px;width:200px;height:20px;cursor:ew-resize"><iframe srcdoc="<html style='cursor:zoom-in'><body style='margin:0'>" style="border:0;width:100px;height:20px"></iframe></div></body>`,
  async ({ host, tab_id, generation }) => {
    const at = async (x, y) => (await host.request({ op: "pointer_cursor", tab_id, generation, x, y })).cursor;
    assert.deepEqual([await at(10, 10), await at(10, 50), await at(10, 90), await at(10, 130), await at(10, 170), await at(10, 210), await at(10, 250), await at(150, 250), await at(600, 600)],
      ["pointer", "text", "text", "not-allowed", "move", "default", "zoom-in", "ew-resize", "default"]);
    await assert.rejects(host.request({ op: "pointer_cursor", tab_id, generation, x: 100000, y: 0 }), /outside the page/);
  }));
test("MP-08/MP-10: the cursor inside a cross-origin frame (and a frame it hosts) is the frame's own", () => mirrored(
  `<body style="margin:0"><iframe src="http://localhost:PORT/outer" style="position:absolute;left:10px;top:300px;border:0;width:300px;height:120px"></iframe></body>`,
  async ({ host, tab_id, generation }) => {
    await new Promise(resolve => setTimeout(resolve, 1000));
    const at = async (x, y) => (await host.request({ op: "pointer_cursor", tab_id, generation, x, y })).cursor;
    // Outer frame: a zoom-in band (0-40), a line of text (40-60), then a frame of its own (60-120) that asks for `help`.
    assert.deepEqual([await at(20, 320), await at(20, 350), await at(20, 380), await at(20, 100)], ["zoom-in", "text", "help", "default"]);
  }, {
    "/outer": { type: "text/html", body: '<!doctype html><body style="margin:0;font:16px/20px sans-serif"><div style="height:40px;cursor:zoom-in"></div><p style="margin:0;height:20px">inner text</p><iframe src="http://127.0.0.1:PORT/deep" style="border:0;width:200px;height:60px;display:block"></iframe>' },
    "/deep": { type: "text/html", body: '<!doctype html><html style="cursor:help"><body style="margin:0;height:60px">' },
  }));
// A frame scaled by CSS shows its document at that scale: a point of the visible frame is the scaled point of its document.
test("MP-08/MP-10: the cursor inside a CSS-scaled frame (same-origin and cross-origin) is read at the scaled point", () => mirrored(
  `<body style="margin:0"><iframe srcdoc="<body style='margin:0;display:flex'><div style='width:100px;height:40px;cursor:zoom-in'></div><div style='width:100px;height:40px;cursor:help'></div>" style="position:absolute;left:0;top:300px;border:0;width:200px;height:40px;transform:scale(2);transform-origin:top left"></iframe>
   <iframe src="http://localhost:PORT/halves" style="position:absolute;left:0;top:500px;border:0;width:200px;height:40px;padding:10px;transform:scale(2);transform-origin:top left"></iframe></body>`,
  async ({ host, tab_id, generation }) => {
    await new Promise(resolve => setTimeout(resolve, 1000));
    const at = async (x, y) => (await host.request({ op: "pointer_cursor", tab_id, generation, x, y })).cursor;
    // Visible x 100 is document x 50 and visible x 300 is document x 150; the second frame's 10px padding is scaled too.
    assert.deepEqual([await at(100, 320), await at(300, 320), await at(100, 540), await at(300, 540)], ["zoom-in", "help", "zoom-in", "help"]);
  }, {
    "/halves": { type: "text/html", body: '<!doctype html><body style="margin:0;display:flex"><div style="width:100px;height:40px;cursor:zoom-in"></div><div style="width:100px;height:40px;cursor:help"></div>' },
  }));
test("MP-08/MP-10 Row 1449: pointer_cursor resolves slotted shadow text cursors, user-select:none, and vertical writing-mode text", () => mirrored(
  `<body style="margin:0;font:16px/20px sans-serif">
    <my-link id="ml" style="position:absolute;left:20px;top:20px;display:inline-block;cursor:move">Open Article</my-link>
    <my-nested id="mn" style="position:absolute;left:20px;top:70px;display:inline-block">Nested Grab</my-nested>
    <my-noselect id="mns" style="position:absolute;left:20px;top:120px;display:inline-block">No Select</my-noselect>
    <div id="vtext" style="position:absolute;left:20px;top:170px;writing-mode:vertical-rl;height:120px">Vertical</div>
    <script>
      const ml = document.getElementById('ml');
      ml.attachShadow({ mode: 'open' }).innerHTML = '<a href="/x" style="display:inline-block;padding:8px"><slot></slot></a>';
      const mn = document.getElementById('mn');
      const sr1 = mn.attachShadow({ mode: 'open' });
      sr1.innerHTML = '<my-inner><slot></slot></my-inner>';
      sr1.querySelector('my-inner').attachShadow({ mode: 'open' }).innerHTML = '<div style="cursor:grab;padding:8px"><slot></slot></div>';
      const mns = document.getElementById('mns');
      mns.attachShadow({ mode: 'open' }).innerHTML = '<div style="user-select:none;padding:8px"><slot></slot></div>';
    </script>
  </body>`,
  async ({ host, tab_id, generation }) => {
    const at = async (x, y) => (await host.request({ op: "pointer_cursor", tab_id, generation, x, y })).cursor;
    assert.deepEqual(
      [await at(40, 36), await at(40, 86), await at(40, 136), await at(30, 195)],
      ["pointer", "grab", "default", "vertical-text"],
    );
  }));
test("MP-10: a node added and removed before the drain sends no children op", () => mirrored("<p>page</p>", async ({ next, evaluate }) => {
  assert.equal((await next()).reset, true);
  await evaluate("const t=document.createElement('div');document.body.append(t);t.remove();true");
  const started = Date.now(), packet = await next(600);
  assert.deepEqual(packet.ops, []); assert(Date.now() - started >= 500);
}));

// Compact snapshot rows: [idDelta, parentBack, tag | kindCode, ...]; kind code 0 = text (4th item).
const texts = packet => { const out = new Map(); let id = 0; for (const row of packet.nodes) { id += row[0]; if (row[2] === 0) out.set(row[3], `n${id}`); } return out; };
test("MP-10/MP-11: two viewers of one tab keep independent snapshots and deltas (one resets)", () => mirrored('<p id="x">one</p><p id="y">two</p>', async ({ evaluate, subscribe }) => {
  const a = await subscribe(), b = await subscribe();
  const idsA = texts(await a.next()), idsB = texts(await b.next());
  await evaluate("document.querySelector('#x').firstChild.data='uno';true");
  const textOps = packet => packet.ops.filter(op => op.op === "text").map(op => [op.id, op.text]);
  assert.deepEqual(textOps(await a.next(600)), [[idsA.get("one"), "uno"]], "MP-10: viewer A gets the change under its own ids");
  assert.deepEqual(textOps(await b.next(600)), [[idsB.get("one"), "uno"]], "MP-10: viewer B gets the same change under its own ids");
  // Only B resets; A's next delta still names A's nodes.
  const idsB2 = texts(await b.next(0, true));
  await evaluate("document.querySelector('#y').firstChild.data='dos';true");
  assert.deepEqual(textOps(await a.next(600)), [[idsA.get("two"), "dos"]]);
  assert.deepEqual(textOps(await b.next(600)), [[idsB2.get("two"), "dos"]]);
}));

// A cross-origin child frame (localhost vs 127.0.0.1: an isolated frame) whose own
// stylesheet is cross-origin to it: its CSSOM cannot read the rules.
test("MP-10: a child frame's unreadable cross-origin stylesheet reaches the viewer", () => mirrored(
  '<p>top</p><iframe src="http://localhost:PORT/frame" style="width:300px;height:100px"></iframe>', async ({ next }) => {
    await new Promise(resolve => setTimeout(resolve, 500));
    const packet = await next();
    assert.equal(packet.reset, true);
    const css = JSON.stringify([...packet.ops, ...packet.nodes]);
    assert.match(css, /rgb\(1, 2, 3\)/, "MP-10: the frame's sheet text is in the snapshot packet");
  }, {
    "/frame": { type: "text/html", body: '<!doctype html><link rel="stylesheet" href="http://127.0.0.1:PORT/frame.css"><p class="mark">framed</p>' },
    "/frame.css": { type: "text/css", body: ".mark { color: rgb(1, 2, 3); }" },
  }));

// Row 486 review P1 (#1717): a cross-origin child frame's drains carry media_playing too. They must keep the child attached:
// its changes arrive as ordinary ops on the same ids, never as a re-mounted document on every credit.
test("Row 486: a cross-origin child frame stays attached across drains (no re-mount per credit)", () => mirrored(
  '<p>top</p><iframe src="http://localhost:PORT/ticker" style="width:300px;height:100px"></iframe>', async ({ next }) => {
    await new Promise(resolve => setTimeout(resolve, 800));
    const first = await next();
    assert.equal(first.reset, true);
    let texts = 0, remounts = 0;
    for (let i = 0; i < 6; i++) { const p = await next(400); for (const op of p.ops) { if (op.op === "text") texts++; if (op.op === "children") remounts++; } }
    assert(texts >= 3, `the child's text changes arrive as text ops (${texts})`);
    assert.equal(remounts, 0, "no child document is re-mounted");
  }, {
    "/ticker": { type: "text/html", body: '<!doctype html><p id="t">0</p><script>let i=0;setInterval(()=>{document.getElementById("t").textContent=String(++i)},200)</script>' },
  }));

// A cross-site navigation moves the page to a new renderer, where execution context ids start over: the new document's
// mirror world can carry the old one's number. A call the old document's credit made late (its long poll, issued as the
// page moved) must not reach the new document's observer, or it takes a change (here the main sheet loading) that no
// packet ever carries and the viewer keeps that sheet empty.
test("MP-10: a late call for the previous document's world does not consume the next document's changes", () => mirrored(
  "<p>start</p>", async ({ next, evaluate, host, subscription_id, tab_id, generation }) => {
    // A third site (127.0.0.2) puts the second document in a fresh renderer too, as the first one is; its sheet loads
    // only after the snapshot.
    const third = createServer((request, response) => {
      if (request.url === "/late.css") { response.setHeader("Content-Type", "text/css"); setTimeout(() => response.end("#t { color: rgb(1, 2, 3); }"), 4000); return; }
      response.setHeader("Content-Type", "text/html"); response.end('<!doctype html><link rel="stylesheet" href="/late.css"><p id="t">second</p>');
    });
    await new Promise(resolve => third.listen(0, "127.0.0.2", resolve));
    try {
      const port = new URL(await evaluate("location.href")).port;
      const reach = async (url, text) => {
        host.request({ op: "navigate", tab_id, generation, url }).catch(() => {});
        let packet;
        for (let i = 0; i < 40 && !JSON.stringify(packet?.nodes ?? []).includes(text); i++) packet = await next(250);
        assert(packet.reset && JSON.stringify(packet.nodes).includes(text), `the ${text} document is snapshotted`);
      };
      await next();
      await reach(`http://localhost:${port}/first`, "first");
      const stream = host.mirror.streams.get(subscription_id), previous = stream.world;
      await reach(`http://127.0.0.2:${third.address().port}/second`, "second");
      assert.equal(stream.world.contextId, previous.contextId, "fixture: the new renderer reuses the mirror world's context id");
      assert.notEqual(stream.world.uniqueContextId ?? null, previous.uniqueContextId ?? null, "each document's mirror world has its own unique context id");
      for (let i = 0; i < 200 && await evaluate("document.styleSheets[0]?.cssRules?.length ?? 0").catch(() => 0) === 0; i++) await settle(25);
      const late = await host.mirror.v2.evaluate(previous, `${previous.ref}.drain()`, false, 5000, true).then(() => "drained", error => error);
      let css = "";
      for (let i = 0; i < 12 && !css.includes("rgb(1, 2, 3)"); i++) css += JSON.stringify((await next(250)).ops.filter(op => op.op === "css"));
      assert.match(css, /rgb\(1, 2, 3\)/, "the second document's main sheet reaches the viewer once it loads");
      assert(late instanceof Error, "the previous document's world is gone: its late call fails");
    } finally { third.closeAllConnections(); await new Promise(resolve => third.close(resolve)); }
  }, { "/first": { type: "text/html", body: "<!doctype html><p>first</p>" } }));

// Protocol 981: the viewer lays a frame document out in the document mode of its source (an image grid in a
// quirks-mode frame would otherwise stretch its rows). No-quirks is the default; only the other two are named.
test("MP-08/MP-10: protocol 981 a quirks or limited-quirks frame document (same- or cross-origin) names its mode, a standards one does not", () => mirrored(
  '<iframe src="http://localhost:PORT/quirks" style="width:300px;height:100px"></iframe><iframe src="http://localhost:PORT/standards" style="width:300px;height:100px"></iframe><iframe src="/quirks-same" style="width:300px;height:100px"></iframe><iframe src="http://localhost:PORT/limited" style="width:300px;height:100px"></iframe>', async ({ next }) => {
    await new Promise(resolve => setTimeout(resolve, 800));
    let wire = "";
    for (let i = 0; i < 6; i++) { const packet = await next(i ? 500 : 0); wire += JSON.stringify([packet.nodes, packet.ops]); if (packet.snapshot_complete && (wire.match(/"document_mode":/g) ?? []).length >= 3) break; }
    assert.equal((wire.match(/"document_mode":"quirks"/g) ?? []).length, 2, "MP-08: exactly the two quirks frame documents are named");
    assert.equal((wire.match(/"document_mode":"limited-quirks"/g) ?? []).length, 1, "MP-08: the limited-quirks frame document is named");
    assert.doesNotMatch(wire, /"document_mode":"no-quirks"/, "MP-08: the default is never sent");
  }, {
    "/quirks": { type: "text/html", body: "<p>quirks cross-origin</p>" },
    "/standards": { type: "text/html", body: "<!doctype html><p>standards</p>" },
    "/quirks-same": { type: "text/html", body: "<p>quirks same-origin</p>" },
    "/limited": { type: "text/html", body: '<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Transitional//EN" "http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd"><p>limited</p>' },
  }));

test("MP-10: adopted stylesheet edits with an unchanged rule count reach the viewer (document and shadow root)", () => mirrored(
  '<p>doc</p><div id="h"></div><script>window.sheet=new CSSStyleSheet();sheet.replaceSync("p{color:rgb(255,0,0)}");document.adoptedStyleSheets=[sheet];const r=document.querySelector("#h").attachShadow({mode:"open"});r.innerHTML="<p>shadow</p>";window.inner=new CSSStyleSheet();inner.replaceSync("p{color:rgb(0,128,0)}");r.adoptedStyleSheets=[inner]</script>', async ({ next, evaluate }) => {
    assert.equal((await next()).reset, true);
    await evaluate("sheet.replaceSync('p{color:rgb(0,0,255)}');inner.cssRules[0].style.color='rgb(7,7,7)';true");
    let ops = [];
    for (let i = 0; i < 3 && ops.length < 2; i++) ops.push(...(await next(2000)).ops.filter(op => op.op === "adopted"));
    const text = JSON.stringify(ops);
    assert.match(text, /rgb\(0, 0, 255\)/, "MP-10: document sheet replaced");
    assert.match(text, /rgb\(7, 7, 7\)/, "MP-10: shadow sheet rule edited");
  }));

// Compact rows -> [id, tag] for element rows (kind codes are numbers).
const elements = packet => { const out = []; let id = 0; for (const row of packet.nodes) { id += row[0]; if (typeof row[2] === "string") out.push([`n${id}`, row[2], row[3] || {}]); } return out; };
test("MP-08/MP-11: typing reaches a field inside a mirrored cross-origin frame, password field included", () => mirrored(
  '<p>top</p><iframe src="http://localhost:PORT/form" style="width:400px;height:120px"></iframe>', async ({ next, input }) => {
    await new Promise(resolve => setTimeout(resolve, 500));
    const snapshot = await next();
    const fields = elements(snapshot).filter(([id, tag]) => tag === "input" && Number(id.slice(1)) >= 1e9);
    const [field] = fields.find(([, , attrs]) => attrs.id === "f") ?? [], [secret] = fields.find(([, , attrs]) => attrs.id === "p") ?? [];
    assert(field && secret, "MP-10: the frame's inputs are mirrored");
    await input(snapshot.sequence, { kind: "text", node_id: field, text: "hi" });
    const changed = await next(1000);
    assert.deepEqual(changed.ops.filter(op => op.op === "form").map(op => [op.id, op.form.value]), [[field, "hi"]]);
    // UX-first: what a person types is delivered to every field, a password field too.
    await input(changed.sequence, { kind: "text", node_id: secret, text: "x" });
    const typed = await next(1000);
    // The mirror shows the typed character masked ("•"), as it does for every password field.
    assert.deepEqual(typed.ops.filter(op => op.op === "form").map(op => [op.id, op.form.value]), [[secret, "\u2022"]]);
  }, {
    "/form": { type: "text/html", body: '<!doctype html><input id="f" type="text"><input id="p" type="password">' },
  }));

// Stripe Elements styles its card frame `transform: translate(0px)`: a translation moves nothing, so the owner's typing is
// admitted (a scaled or rotated frame would put the mirrored coordinates in the wrong place and stays refused).
for (const transform of ["translate(0px)", "translateZ(0)"]) {
  test(`MP-08/MP-11: typing into a cross-origin frame styled transform:${transform} reaches its field`, () => mirrored(
    `<p>top</p><iframe src="http://localhost:PORT/form" style="width:400px;height:120px;transform:${transform}"></iframe>`, async ({ next, input }) => {
      await new Promise(resolve => setTimeout(resolve, 500));
      const snapshot = await next();
      const [field] = elements(snapshot).filter(([id, tag, attrs]) => tag === "input" && Number(id.slice(1)) >= 1e9 && attrs.id === "f")[0] ?? [];
      assert(field, "MP-10: the frame's input is mirrored");
      await input(snapshot.sequence, { kind: "text", node_id: field, text: "hi" });
      const changed = await next(1000);
      assert.deepEqual(changed.ops.filter(op => op.op === "form").map(op => [op.id, op.form.value]), [[field, "hi"]]);
    }, { "/form": { type: "text/html", body: '<!doctype html><input id="f" type="text">' } }));
}

// A page may shrink its Resource Timing buffer (Chrome keeps 250 entries by default): bytes the
// page loads afterwards (here a CSS image applied after load) must still reach the viewer.
const svg = color => `<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40"><rect width="40" height="40" fill="${color}"/></svg>`;
test("MP-10: a CSS image the page loads after its Resource Timing buffer is full still reaches the viewer", () => mirrored(
  '<script>performance.setResourceTimingBufferSize(1)</script><style>.late{width:40px;height:40px;background-image:url(/late.svg)}</style><img src="/early.svg"><div id="box"></div>', async ({ next, evaluate }) => {
    await new Promise(resolve => setTimeout(resolve, 500));
    assert.equal((await next()).reset, true);
    // The page loads the image itself (a preload) once its buffer is full, then uses it.
    await evaluate("new Promise(resolve=>{const image=new Image();image.onload=()=>resolve(true);image.src='/late.svg'}).then(()=>{document.getElementById('box').className='late';return true})");
    const delivered = [];
    for (let i = 0; i < 8 && !delivered.some(r => Buffer.from(r.data_base64, "base64").toString().includes("#0a0b0c")); i++) delivered.push(...(await next(1000)).resources);
    assert(delivered.some(r => r.mime_type === "image/svg+xml" && Buffer.from(r.data_base64, "base64").toString().includes("#0a0b0c")), `MP-10: the late CSS image arrived (${delivered.map(r => r.key)})`);
  }, {
    "/early.svg": { type: "image/svg+xml", body: svg("#010203") },
    "/late.svg": { type: "image/svg+xml", body: svg("#0a0b0c") },
  }));

test("MP-10: review #941-3 an imported sheet's url() resolves against the imported sheet, not the importer", () => mirrored(
  '<link rel="stylesheet" href="/css/main.css"><div class="x" style="width:20px;height:20px">a</div>', async ({ next }) => {
    await new Promise(resolve => setTimeout(resolve, 500));
    const delivered = [...(await next()).resources];
    const image = () => delivered.some(r => Buffer.from(r.data_base64, "base64").toString().includes("#0d0e0f")), font = () => delivered.some(r => r.mime_type === "font/woff2");
    for (let i = 0; i < 6 && !(image() && font()); i++) delivered.push(...(await next(1000)).resources);
    assert(image(), `MP-10: the imported sheet's image arrived (${delivered.map(r => r.key)})`);
    assert(font(), `MP-10: the imported sheet's font arrived (${delivered.map(r => r.mime_type)})`);
  }, {
    "/css/main.css": { type: "text/css", body: '@import url("/themes/dark/theme.css");' },
    "/themes/dark/theme.css": { type: "text/css", body: '@font-face{font-family:T;src:url(t.woff2) format("woff2")}.x{background-image:url(icon.svg);font-family:T}' },
    "/themes/dark/t.woff2": { type: "font/woff2", body: "wOF2" + "\u0001".repeat(60) },
    "/themes/dark/icon.svg": { type: "image/svg+xml", body: svg("#0d0e0f") },
  }));

test("MP-10: review #941-6 CSSOM sheet.disabled toggles reach the viewer (disable and enable)", () => mirrored(
  '<style id="a">p{color:rgb(1,2,3)}</style><style id="b">p{background:rgb(4,5,6)}</style><p>t</p><script>document.getElementById("b").sheet.disabled=true</script>', async ({ next, evaluate }) => {
    const snapshot = await next(); let id = 0; const styles = [];
    for (const row of snapshot.nodes) { id += row[0]; if (row[2] === "style") styles.push([`n${id}`, row[3]?.media ?? null]); }
    assert.deepEqual(styles.map(([, media]) => media), [null, "not all"], "MP-10: the snapshot carries the disabled sheet as media=not all");
    await evaluate("document.getElementById('a').sheet.disabled=true;document.getElementById('b').sheet.disabled=false;true");
    const ops = [];
    for (let i = 0; i < 4 && ops.length < 2; i++) ops.push(...(await next(1500)).ops.filter(op => op.op === "attr" && op.name === "media"));
    assert.deepEqual(ops.map(op => [op.id, op.value]).sort(), [[styles[0][0], "not all"], [styles[1][0], null]].sort());
  }));

test("MP-10: review #941-1 attributes referenced only by a CDP-read cross-origin sheet survive the snapshot (top level and child frame)", () => mirrored(
  '<link rel="stylesheet" href="http://localhost:PORT/cdn.css"><div id="top" data-state="open">top</div><iframe src="http://localhost:PORT/child" style="width:300px;height:100px"></iframe>', async ({ next, evaluate }) => {
    await new Promise(resolve => setTimeout(resolve, 800));
    const snapshot = await next();
    const divs = elements(snapshot).filter(([, tag]) => tag === "div");
    const top = divs.find(([id]) => Number(id.slice(1)) < 1e9), child = divs.find(([id]) => Number(id.slice(1)) >= 1e9);
    assert.equal(top?.[2]["data-state"], "open", `MP-10: top-level attribute kept (${JSON.stringify(divs)})`);
    assert.equal(child?.[2]["data-state"], "open", `MP-10: child-frame attribute kept (${JSON.stringify(divs)})`);
    await evaluate("document.getElementById('top').dataset.state='closed';true");
    const ops = []; for (let i = 0; i < 3 && !ops.length; i++) ops.push(...(await next(1000)).ops.filter(op => op.op === "attr" && op.name === "data-state"));
    assert.deepEqual(ops.map(op => [op.id, op.value]), [[top[0], "closed"]], "MP-10: a later change of that attribute travels");
  }, {
    "/cdn.css": { type: "text/css", body: '[data-state="open"]{outline:1px solid red}' },
    "/child": { type: "text/html", body: '<!doctype html><link rel="stylesheet" href="http://127.0.0.1:PORT/cdn.css"><div data-state="open">child</div>' },
  }));

test("MP-10: review #941-2 a cross-origin frame's window scroll reaches every viewer (another viewer's scroll_to, page script)", () => mirrored(
  '<p>top</p><iframe src="http://localhost:PORT/long" style="width:300px;height:100px"></iframe>', async ({ next, subscribe }) => {
    await new Promise(resolve => setTimeout(resolve, 800));
    const a = { next }, b = await subscribe();
    const snapA = await a.next(), snapB = await b.next();
    const documentOf = snapshot => { let id = 0; for (const row of snapshot.nodes) { id += row[0]; if (row[2] === 1 && id >= 1e9) return `n${id}`; } return null; };
    const docA = documentOf(snapA), docB = documentOf(snapB);
    assert(docA && docB, "MP-10: both viewers mirror the frame document");
    // Viewer B scrolls the frame; viewer A must follow.
    await b.input(snapB.sequence, { kind: "scroll_to", node_id: docB, x: 0, y: 300 });
    const scrolls = []; for (let i = 0; i < 4 && !scrolls.length; i++) scrolls.push(...(await a.next(1000)).ops.filter(op => op.op === "scroll" && op.id === docA));
    assert.deepEqual(scrolls.map(op => op.scroll), [[0, 300]], "MP-10: viewer A follows the frame's new position");
    // The frame's own script scrolls it: both viewers follow.
    for (const [viewer, doc] of [[a, docA], [b, docB]]) {
      const seen = []; for (let i = 0; i < 8 && !seen.some(op => op.scroll[1] === 600); i++) seen.push(...(await viewer.next(1000)).ops.filter(op => op.op === "scroll" && op.id === doc));
      assert(seen.some(op => op.scroll[1] === 600), `MP-10: page-script frame scroll reaches the viewer (${JSON.stringify(seen)})`);
    }
  }, {
    "/long": { type: "text/html", body: '<!doctype html><div style="height:2000px">long</div><script>setTimeout(()=>scrollTo(0,600),3500)</script>' },
  }));

// Wikipedia "Web browser" shape: a video poster (opaque region, lossless still) beside the controls the viewer clicks.
const opaque = '<canvas id="c" width="320" height="180"></canvas><p id="x">day</p><script>const g=document.querySelector("#c").getContext("2d");window.paint=c=>{g.fillStyle=c;g.fillRect(0,0,320,180)};paint("#3a6")</script>';
test("MP-10: opaque-region stills never ride on a DOM-change packet and an unchanged still is not sent again", () => mirrored(opaque, async ({ next, evaluate }) => {
  const first = await next();
  assert.equal(first.reset, true); assert.equal(first.tiles.length, 1, "MP-10: the snapshot carries the still");
  await new Promise(resolve => setTimeout(resolve, 1100));
  await evaluate("document.querySelector('#x').className='night'");
  const change = await next(600);
  assert.deepEqual(change.ops.map(op => op.op), ["attr"]);
  assert.equal(change.tiles.length, 0, "MP-10: the echo does not queue behind a still refresh");
  // Unchanged pixels: refresh packets carry no still; changed pixels travel once.
  for (let i = 0; i < 2; i++) { await new Promise(resolve => setTimeout(resolve, 1100)); assert.equal((await next(600)).tiles.length, 0, "MP-10: unchanged still not re-sent"); }
  await evaluate("paint('#a36')");
  await new Promise(resolve => setTimeout(resolve, 1100));
  let changed = []; for (let i = 0; i < 4 && !changed.length; i++) changed = (await next(600)).tiles;
  assert.equal(changed.length, 1, "MP-10: a changed still reaches the viewer");
}));

// browserfidelity r3 (vimeo): a headless browser (the kernel's on macOS and in headless Linux) keeps the still of a video
// over most of the viewport, and its lossless pixels made the reply larger than one relay reply (MAX_REPLY_BYTES,
// daemon_requests.rs): the relay refused that credit on every retry and the viewer stayed on an old frame. Noise pixels
// do not compress, the worst still a page can show. A cross-origin image taints the canvas: its still is a screenshot.
const noise = tainted => `<style>body{margin:0}canvas{display:block;width:100vw;height:100vh}</style><canvas id="c"></canvas><script>const c=document.querySelector("#c");c.width=innerWidth*devicePixelRatio;c.height=innerHeight*devicePixelRatio;const g=c.getContext("2d"),d=g.createImageData(c.width,c.height);for(let i=0;i<d.data.length;i++)d.data[i]=i%4===3?255:Math.random()*256|0;g.putImageData(d,0,0);${tainted ? 'const i=new Image();i.onload=()=>g.drawImage(i,0,0);i.src="http://localhost:PORT/dot.png"' : ''}</script>`;
const dot = { type: "image/png", binary: Buffer.from(encodePng(1, 1, Buffer.from([0, 0, 0, 255])), "base64") };
for (const tainted of [false, true]) for (const device_scale_factor of [1, 2]) test(`MP-10: every mirror packet fits one relay reply and the still of a full-viewport ${tainted ? "tainted " : ""}canvas still arrives (DPR${device_scale_factor})`, () => mirrored(noise(tainted), async ({ host, subscribe, evaluate }) => {
  if (tainted) for (let i = 0; i < 200 && await evaluate('(()=>{try{document.querySelector("#c").getContext("2d").getImageData(0,0,1,1);return false}catch{return true}})()') !== true; i++) await settle(25);
  const { subscription_id, generation } = await subscribe({ device_scale_factor });
  let applied = 0, tiles = 0;
  for (let i = 0; i < 6 && !tiles; i++) {
    const packet = await host.request({ op: "mirror_next", subscription_id, generation, after_sequence: applied, drift_nodes: [], wait_ms: 1100 }); applied = packet.sequence;
    assert(Buffer.byteLength(JSON.stringify(packet)) < 1024 * 1024, `MP-10: packet ${packet.sequence} fits one relay reply`);
    tiles += packet.tiles?.length ?? 0;
  }
  assert.equal(tiles, 1, "MP-10: the canvas still reaches the viewer");
}, { "/dot.png": dot }, {}, { ...process.env, CHARIOX_KERNEL_BROWSER_HEADLESS: "1" }));

// T3 (subvysion, browserfidelity r21): a still over the budget travels at the density its measured size predicts, not at half
// again and again: a frame that missed the budget by a little arrived at a quarter of its density. Noise does not compress, so
// its PNG size follows its area: the still keeps more than a quarter of the canvas's width and still fits the budget.
for (const device_scale_factor of [1, 2]) test(`T3: the still of a canvas over the still budget keeps the density that fits it, not a quarter (DPR${device_scale_factor})`, () => mirrored(noise(false), async ({ subscribe, evaluate }) => {
  const canvasWidth = await evaluate('document.querySelector("#c").width');
  const { next } = await subscribe({ device_scale_factor });
  let still = null;
  for (let i = 0; i < 6 && !still; i++) still = (await next(1100)).tiles[0] ?? null;
  assert(still, "the canvas still reaches the viewer");
  assert(still.data_base64.length <= 512 * 1024, `the still fits the packet's still budget (${still.data_base64.length})`);
  const share = Buffer.from(still.data_base64, "base64").readUInt32BE(16) / canvasWidth;
  assert(share > 0.27 && share < 0.5, `the still keeps the density that fits (width share ${share.toFixed(3)}; halving gave 0.25)`);
}, {}, {}, { ...process.env, CHARIOX_KERNEL_BROWSER_HEADLESS: "1" }));

// T3 (subvysion): two stills over one packet's budget share it: the first (there, a hidden video under the canvas that paints
// it) cannot leave the second at a lower density. Two noise canvases side by side arrive in one packet at about the same density.
const noisePair = `<style>body{margin:0;display:flex}canvas{display:block;width:50vw;height:100vh}</style><canvas id="a"></canvas><canvas id="b"></canvas><script>for(const c of document.querySelectorAll("canvas")){c.width=innerWidth/2*devicePixelRatio;c.height=innerHeight*devicePixelRatio;const g=c.getContext("2d"),d=g.createImageData(c.width,c.height);for(let i=0;i<d.data.length;i++)d.data[i]=i%4===3?255:Math.random()*256|0;g.putImageData(d,0,0)}</script>`;
for (const device_scale_factor of [1, 2]) test(`T3: two stills over the budget share it evenly (DPR${device_scale_factor})`, () => mirrored(noisePair, async ({ subscribe, evaluate }) => {
  const canvasWidth = await evaluate('document.querySelector("#a").width');
  const { next } = await subscribe({ device_scale_factor });
  let tiles = [];
  for (let i = 0; i < 6 && tiles.length < 2; i++) tiles = (await next(1100)).tiles;
  assert.equal(tiles.length, 2, "both stills arrive in one packet");
  assert(tiles.reduce((n, t) => n + t.data_base64.length, 0) <= 512 * 1024, "together within the still budget");
  const shares = tiles.map(t => Buffer.from(t.data_base64, "base64").readUInt32BE(16) / canvasWidth).sort();
  assert(shares[0] > 0.8 * shares[1] && shares[0] > 0.27, `about the same density, above a quarter (${shares.map(v => v.toFixed(3))})`);
}, {}, {}, { ...process.env, CHARIOX_KERNEL_BROWSER_HEADLESS: "1" }));

// T3 (subvysion): a still another region's opaque still covers from above is never seen; the one on top takes the whole budget.
// Guards: a half-transparent cover, a cover with a hole and a smaller cover cover nothing, and both stills still travel.
// Review guards: a cover inside a half-transparent (or alpha-filtered) wrapper, a cover whose pixels do not fill its box
// (object-fit: contain of a square bitmap, padding), and an alpha-changing filter on the cover itself.
const noiseStack = ({ top = "", bottom = "", hole = false, small = false, wrap = "", square = false, strip = false } = {}) => `<style>body{margin:0}canvas{position:absolute;left:0;top:0;width:100vw;height:100vh;box-sizing:border-box}#t{z-index:1;${top}}#b{${bottom}}${small ? "#t{width:90vw}" : ""}${wrap ? `#w{position:absolute;inset:0;z-index:1;${wrap}}` : ""}</style><canvas id="b"></canvas>${wrap ? '<div id="w"><canvas id="t"></canvas></div>' : '<canvas id="t"></canvas>'}<script>for(const c of document.querySelectorAll("canvas")){c.width=innerWidth*devicePixelRatio;c.height=innerHeight*devicePixelRatio;${square ? 'if(c.id==="t")c.width=c.height;' : ''}${strip ? 'if(c.id==="t"){c.width=4096;c.height=800}' : ''}const g=c.getContext("2d"),d=g.createImageData(c.width,c.height);for(let i=0;i<d.data.length;i++)d.data[i]=i%4===3?255:Math.random()*256|0;g.putImageData(d,0,0)}${strip ? 'document.querySelector("#t").getContext("2d").clearRect(2060,0,2,800);' : ''}${hole ? 'document.querySelector("#t").getContext("2d").clearRect(innerWidth*devicePixelRatio/2-40,innerHeight*devicePixelRatio/2-40,80,80)' : ''}</script>`;
const stackStills = async ({ subscribe, evaluate }, device_scale_factor) => {
  const canvasWidth = await evaluate('document.querySelector("#b").width'), { next } = await subscribe({ device_scale_factor });
  let tiles = [];
  for (let i = 0; i < 6 && !tiles.length; i++) tiles = (await next(1100)).tiles;
  // A second refresh shows whether the covered still follows later (it must not while its cover's still stands).
  await new Promise(resolve => setTimeout(resolve, 1100)); for (let i = 0; i < 2; i++) tiles = [...tiles, ...(await next(1100)).tiles];
  return { tiles, shares: tiles.map(t => Buffer.from(t.data_base64, "base64").readUInt32BE(16) / canvasWidth), bytes: tiles.reduce((n, t) => n + t.data_base64.length, 0) };
};
for (const device_scale_factor of [1, 2]) {
  test(`T3: a still an opaque still covers from above is skipped; the one on top takes the budget (DPR${device_scale_factor})`, () => mirrored(noiseStack(), async (page) => {
    const { tiles, shares } = await stackStills(page, device_scale_factor);
    assert.equal(new Set(tiles.map(t => t.node_id)).size, 1, `only the covering still travels (${tiles.length} stills)`);
    assert(tiles[0].data_base64.length <= 512 * 1024 && shares[0] > 0.27, `the cover keeps the whole budget's density (a lone canvas's) (${shares[0].toFixed(3)})`);
  }, {}, {}, { ...process.env, CHARIOX_KERNEL_BROWSER_HEADLESS: "1" }));
  // subvysion's canvas: a colour-only filter (brightness) keeps the cover opaque; so does an opaque wrapper.
  for (const [name, options] of [["a brightness filter", { top: "filter:brightness(.8)" }], ["an opaque wrapper", { wrap: "opacity:1" }]]) test(`T3: a cover with ${name} still skips the still it covers (DPR${device_scale_factor})`, () => mirrored(noiseStack(options), async (page) => {
    const { tiles } = await stackStills(page, device_scale_factor);
    assert.equal(new Set(tiles.map(t => t.node_id)).size, 1, `only the covering still travels (${tiles.length} stills)`);
  }, {}, {}, { ...process.env, CHARIOX_KERNEL_BROWSER_HEADLESS: "1" }));
  // subvysion's own shape: the covered one cannot be hit (pointer-events:none) and paints at z-index -1 in the root context.
  test(`T3: an unhittable still at a negative z-index under an opaque still is skipped (DPR${device_scale_factor})`, () => mirrored(noiseStack({ bottom: "pointer-events:none;z-index:-1", top: "transform:translateX(0)" }), async (page) => {
    const { tiles } = await stackStills(page, device_scale_factor);
    assert.equal(new Set(tiles.map(t => t.node_id)).size, 1, `only the covering still travels (${tiles.length} stills)`);
  }, {}, {}, { ...process.env, CHARIOX_KERNEL_BROWSER_HEADLESS: "1" }));
  for (const [name, options] of [["a half-transparent cover", { top: "opacity:.5" }], ["a cover with a hole", { hole: true }], ["a smaller cover", { small: true }], ["an unhittable still that paints above", { bottom: "pointer-events:none;z-index:2" }], ["a rotated cover", { top: "transform:rotate(1deg)" }], ["a cover in a half-transparent wrapper", { wrap: "opacity:.5" }], ["a cover in a wrapper with an alpha filter", { wrap: "filter:opacity(.5)" }], ["a blurred cover", { top: "filter:blur(4px)" }], ["a square cover drawn with object-fit:contain", { square: true, top: "object-fit:contain" }], ["a padded cover", { top: "padding:20px" }], ["a large cover with a narrow transparent strip", { strip: true }]]) test(`T3: under ${name} both stills still travel (DPR${device_scale_factor})`, () => mirrored(noiseStack(options), async (page) => {
    const { tiles } = await stackStills(page, device_scale_factor);
    assert.equal(new Set(tiles.map(t => t.node_id)).size, 2, "both stills reach the viewer");
  }, {}, {}, { ...process.env, CHARIOX_KERNEL_BROWSER_HEADLESS: "1" }));
}

// T3 review 3: a video can carry transparency (VP9 with alpha): a ready video over a canvas covers it only when its frame's alpha
// is proven opaque, as a canvas cover's is. A fully transparent 64x64 VP9 clip stretched over a noise canvas: both stills travel.
const alphaWebm = { type: "video/webm", binary: Buffer.from("GkXfo59ChoEBQveBAULygQRC84EIQoKEd2VibUKHgQJChYECGFOAZwEAAAAAAAPyEU2bdLpNu4tTq4QVSalmU6yBoU27i1OrhBZUrmtTrIHWTbuMU6uEElTDZ1OsggEnTbuMU6uEHFO7a1OsggPc7AEAAAAAAABZAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAVSalmsCrXsYMPQkBNgIxMYXZmNjIuMy4xMDBXQYxMYXZmNjIuMy4xMDBEiYhAj0AAAAAAABZUrmvMrgEAAAAAAABD14EBc8WINszwV3Jcik6cgQAitZyDdW5kiIEAhoVWX1ZQOYOBASPjg4QF9eEA4JSwgUC6gUCagQJTwIEBVbCEVbmBARJUw2dAf3Nzn2PAgGfImUWjh0VOQ09ERVJEh4xMYXZmNjIuMy4xMDBzc9pjwItjxYg2zPBXclyKTmfIpUWjh0VOQ09ERVJEh5hMYXZjNjIuMTEuMTAwIGxpYnZweC12cDlnyKFFo4hEVVJBVElPTkSHkzAwOjAwOjAxLjAwMDAwMDAwMAAfQ7Z1QirngQCg2qGvgQAAAIJJg0IAA/AD9gA4JBwYQgAAMGAAAGc///5plf////6Za/////9imB1EwAB1oaampO6BAaWfgkmDQgAD8AP2ADgkHBhCAAAwYAAAZz///18RYTuzAKCxoZOBAGQAhgBAkpwASUAAAyAAAFRwdaGWppTugQGlj4YAQJKcAElAAAMgAABUcPuBnKCxoZOBAMgAhgBAkpwASsAAAyAAAFRwdaGWppTugQGlj4YAQJKcAErAAAMgAABUcPuBnKCxoZOBASwAhgBAkpwAScAAAyAAAFRwdaGWppTugQGlj4YAQJKcAEnAAAMgAABUcPuBnKCxoZOBAZAAhgBAkpwASKAAAyAAAFRwdaGWppTugQGlj4YAQJKcAEigAAMgAABUcPuBnKCxoZOBAfQAhgBAkpwAR4AAAyAAAFRwdaGWppTugQGlj4YAQJKcAEeAAAMgAABUcPuBnKCxoZOBAlgAhgBAkpwARuAAAyAAAFRwdaGWppTugQGlj4YAQJKcAEbgAAMgAABUcPuBnKCxoZOBArwAhgBAkpwARkAAAyAAAFRwdaGWppTugQGlj4YAQJKcAEZAAAMgAABUcPuBnKCxoZOBAyAAhgBAkpwARcAAAyAAAFRwdaGWppTugQGlj4YAQJKcAEXAAAMgAABUcPuBnKCxoZOBA4QAhgBAkpwARUAAAyAAAFRwdaGWppTugQGlj4YAQJKcAEVAAAMgAABUcPuBnBxTu2uRu4+zgQC3iveBAfGCAazwgQM=", "base64") };
const videoOver = `<style>body{margin:0}canvas,video{position:absolute;left:0;top:0;width:100vw;height:100vh}video{z-index:1;object-fit:fill}</style><canvas id="b"></canvas><video id="t" src="/alpha.webm" autoplay muted loop playsinline></video><script>const c=document.querySelector("#b");c.width=innerWidth*devicePixelRatio;c.height=innerHeight*devicePixelRatio;const g=c.getContext("2d"),d=g.createImageData(c.width,c.height);for(let i=0;i<d.data.length;i++)d.data[i]=i%4===3?255:Math.random()*256|0;g.putImageData(d,0,0)</script>`;
for (const device_scale_factor of [1, 2]) test(`T3: under a transparent video both stills still travel (DPR${device_scale_factor})`, () => mirrored(videoOver, async (page) => {
  for (let i = 0; i < 40 && await page.evaluate('document.querySelector("#t").readyState') < 2; i++) await settle(50);
  assert(await page.evaluate('document.querySelector("#t").readyState') >= 2, "fixture: the transparent video has a frame");
  const { tiles } = await stackStills(page, device_scale_factor);
  assert.equal(new Set(tiles.map(t => t.node_id)).size, 2, `both stills reach the viewer (${tiles.length} stills)`);
}, { "/alpha.webm": alphaWebm }, {}, { ...process.env, CHARIOX_KERNEL_BROWSER_HEADLESS: "1" }));

// Row 448: a transparent full-page video over a patterned background must preserve alpha in its still at DPR 1 and DPR 2
// (never opaque black), keep the patterned canvas visible underneath, and on a headed browser must not flood empty mirror
// packets on every credit (which retired region video leases and left the pane black).
const alphaPattern = `<style>body{margin:0}canvas,video{position:absolute;left:0;top:0;width:100vw;height:100vh}video{z-index:1;object-fit:fill}</style><canvas id="b"></canvas><video id="t" src="/alpha.webm" autoplay muted loop playsinline></video><script>const c=document.querySelector("#b");c.width=innerWidth*devicePixelRatio;c.height=innerHeight*devicePixelRatio;const g=c.getContext("2d"),d=g.createImageData(c.width,c.height);for(let y=0;y<c.height;y++)for(let x=0;x<c.width;x++){const i=(y*c.width+x)*4;d.data[i]=(x*7)&255;d.data[i+1]=(y*5)&255;d.data[i+2]=((x^y)*3)&255;d.data[i+3]=255;}g.putImageData(d,0,0)</script>`;
const alphaCssPattern = `<style>body{margin:0;width:100vw;height:100vh;background:repeating-linear-gradient(45deg,#2563eb 0 24px,#f59e0b 24px 48px)}video{position:absolute;left:0;top:0;width:100vw;height:100vh;z-index:1;object-fit:fill}</style><video id="t" src="/alpha.webm" autoplay muted loop playsinline></video>`;
for (const device_scale_factor of [1, 2]) {
  test(`Row 448: transparent full-page video over patterned canvas preserves alpha and non-black pattern (headless DPR${device_scale_factor})`, () => mirrored(alphaPattern, async (page) => {
    for (let i = 0; i < 40 && await page.evaluate('document.querySelector("#t").readyState') < 2; i++) await settle(50);
    assert(await page.evaluate('document.querySelector("#t").readyState') >= 2, "fixture: the transparent video has a frame");
    const { next } = await page.subscribe({ device_scale_factor });
    const stills = new Map();
    for (let i = 0; i < 6 && stills.size < 2; i++) for (const tile of (await next(1100)).tiles) stills.set(tile.node_id, tile);
    assert.equal(stills.size, 2, "both canvas and transparent video stills reach the viewer");
    const decoded = [...stills.values()].map(t => decodePng(t.data_base64, 1));
    const clearStills = decoded.filter(p => p.pixels.every((v, i) => i % 4 !== 3 || v === 0));
    const patternStills = decoded.filter(p => p.pixels.every((v, i) => i % 4 !== 3 || v === 255));
    assert.equal(clearStills.length, 1, "transparent video still stays fully transparent (never opaque black)");
    assert.equal(patternStills.length, 1, "patterned canvas still stays opaque underneath");
    let nonBlack = 0;
    const px = patternStills[0].pixels;
    for (let i = 0; i < px.length; i += 4) if (px[i] > 16 || px[i + 1] > 16 || px[i + 2] > 16) nonBlack++;
    assert(nonBlack / (px.length / 4) > 0.95, `patterned canvas pixels remain visible (${(nonBlack / (px.length / 4)).toFixed(4)})`);
  }, { "/alpha.webm": alphaWebm }, {}, { ...process.env, CHARIOX_KERNEL_BROWSER_HEADLESS: "1" }));

  test(`Row 448: transparent full-page video over CSS pattern stays transparent (headless DPR${device_scale_factor})`, () => mirrored(alphaCssPattern, async (page) => {
    for (let i = 0; i < 40 && await page.evaluate('document.querySelector("#t").readyState') < 2; i++) await settle(50);
    assert(await page.evaluate('document.querySelector("#t").readyState') >= 2, "fixture: the transparent video has a frame");
    const { next } = await page.subscribe({ device_scale_factor });
    let still = null;
    for (let i = 0; i < 6 && !still; i++) still = (await next(1100)).tiles[0] ?? null;
    assert(still, "transparent video still reaches the viewer");
    const decoded = decodePng(still.data_base64, 1);
    assert(decoded.pixels.every((v, i) => i % 4 !== 3 || v === 0), "transparent video over CSS pattern keeps full alpha");
  }, { "/alpha.webm": alphaWebm }, {}, { ...process.env, CHARIOX_KERNEL_BROWSER_HEADLESS: "1" }));

  test(`Row 448: headed full-page transparent video over patterned canvas does not flood mirror credits (DPR${device_scale_factor})`, async (t) => {
    if (process.platform !== "linux" || process.env.CHARIOX_KERNEL_BROWSER_HEADLESS === "1") {
      return t.skip("headed Linux owned desktop required");
    }
    await mirrored(alphaPattern, async (page) => {
      for (let i = 0; i < 40 && await page.evaluate('document.querySelector("#t").readyState') < 2; i++) await settle(50);
      assert(await page.evaluate('document.querySelector("#t").readyState') >= 2, "fixture: the transparent video has a frame");
      const { next } = await page.subscribe({ device_scale_factor });
      const first = await next(1200);
      assert.equal(first.reset, true);
      assert.equal(first.tiles.length, 0, "headed over-budget regions travel via region leases, not stills");
      const started = Date.now();
      let packets = 0, resets = 0;
      while (Date.now() - started < 1200) {
        const pkt = await next(800);
        packets++;
        if (pkt.reset) resets++;
      }
      assert.equal(resets, 0, "no mirror reset churn");
      assert(packets <= 4, `mirror long-poll waited instead of flooding (${packets} packets in 1.2s)`);
    }, { "/alpha.webm": alphaWebm });
  });
}

// YM-C1 review: a WebGL canvas's buffer reads clear once composited (preserveDrawingBuffer false, the default), exactly as if
// the page had cleared it. A transformed WebGL canvas whose pixels read clear after a real still keeps that still (its
// content may still show natively); a 2D canvas the page cleared reads clear for real and shows the page through it.
const glCleared = '<style>body{margin:0}canvas{display:block;width:240px;height:120px;transform:rotate(3deg);margin:20px}</style><canvas id="g" width="240" height="120"></canvas><canvas id="k" width="240" height="120"></canvas><script>const g=document.querySelector("#g").getContext("webgl",{preserveDrawingBuffer:true});g.clearColor(1,0,0,1);g.clear(g.COLOR_BUFFER_BIT);const k=document.querySelector("#k").getContext("2d");k.fillStyle="#f00";k.fillRect(0,0,240,120);window.wipe=()=>{g.clearColor(0,0,0,0);g.clear(g.COLOR_BUFFER_BIT);k.clearRect(0,0,240,120);return true}</script>';
test("YM-C1: a transformed WebGL canvas that read real pixels keeps its still when it reads clear; a cleared 2D canvas goes clear", () => mirrored(glCleared, async ({ subscribe, evaluate }) => {
  const { next } = await subscribe({ device_scale_factor: 1 });
  const clearOf = still => decodePng(still.data_base64, 1).pixels.every((v, i) => i % 4 !== 3 || v === 0);
  const first = new Map();
  for (let i = 0; i < 8 && first.size < 2; i++) for (const tile of (await next(1100)).tiles) first.set(tile.node_id, tile);
  assert.equal(first.size, 2, "both canvases' stills reach the viewer");
  // Document order: the WebGL canvas, then the 2D one.
  const [gl, flat] = [...first.keys()].sort((a, b) => Number(a.slice(1)) - Number(b.slice(1)));
  assert(![...first.values()].some(clearOf), "the first stills hold the red pixels");
  await evaluate("wipe()");
  const later = new Map();
  for (let i = 0; i < 4; i++) for (const tile of (await next(1100)).tiles) later.set(tile.node_id, tile);
  assert(later.has(flat) && clearOf(later.get(flat)), "the cleared 2D canvas shows the page through it");
  assert(!later.has(gl), "the WebGL canvas keeps its still");
}, {}, {}, { ...process.env, CHARIOX_KERNEL_BROWSER_HEADLESS: "1" }));

// YM-C1 review 2: a default WebGL canvas (preserveDrawingBuffer false) reads clear from the start; untransformed, its still comes
// from the rendered page (a real picture). Transformed later, its clear readback must not replace that still with a clear one.
const glFallback = '<style>body{margin:0;background:#f0f}canvas{display:block;width:240px;height:120px;margin:20px}</style><canvas id="g" width="240" height="120"></canvas><script>const g=document.querySelector("#g").getContext("webgl");const draw=()=>{g.clearColor(1,0,0,1);g.clear(g.COLOR_BUFFER_BIT);requestAnimationFrame(draw)};draw();window.turn=()=>{document.querySelector("#g").style.transform="rotate(3deg)";return true}</script>';
test("YM-C1: a default WebGL canvas whose still came from the rendered page keeps it once transformed", () => mirrored(glFallback, async ({ subscribe, evaluate }) => {
  const { next } = await subscribe({ device_scale_factor: 1 });
  const clearOf = still => decodePng(still.data_base64, 1).pixels.every((v, i) => i % 4 !== 3 || v === 0);
  let first = null;
  for (let i = 0; i < 8 && !first; i++) first = (await next(1100)).tiles[0] ?? null;
  assert(first && !clearOf(first), "the untransformed canvas gets a real still (rendered page)");
  await evaluate("turn()");
  const later = [];
  for (let i = 0; i < 4; i++) later.push(...(await next(1100)).tiles.filter(t => t.node_id === first.node_id));
  assert(!later.some(clearOf), `the transformed canvas keeps its still (${later.length} later stills, ${later.filter(clearOf).length} clear)`);
}, {}, {}, { ...process.env, CHARIOX_KERNEL_BROWSER_HEADLESS: "1" }));

// YM-C1 review 3/4: a faded canvas over an authored CSS gradient. Undrawn, and again once a drawn picture is cleared, it travels as
// the clear still (a 1x1 transparent PNG), which the viewer paints as nothing, so the gradient shows (renderer test); the red
// still of its drawn state never stays after the clear.
const fadedGradient = '<style>body{margin:0}canvas{display:block;width:240px;height:120px;margin:20px;opacity:.5;background-image:linear-gradient(red,blue)}</style><canvas id="g" width="240" height="120"></canvas><script>const g=document.getElementById("g").getContext("2d");function paint(){g.fillStyle="#f00";g.fillRect(0,0,240,120)}function wipe(){g.clearRect(0,0,240,120)}</script>';
test("YM-C1: a faded canvas over an authored gradient travels as the clear still when undrawn and again once cleared", () => mirrored(fadedGradient, async ({ subscribe, evaluate }) => {
  const { next } = await subscribe({ device_scale_factor: 1 });
  const isClear = t => t.data_base64 === encodePng(1, 1, Buffer.alloc(4));
  const lastOf = async (rounds, want) => { let last = null; for (let i = 0; i < rounds && !(last && want(last)); i++) for (const t of (await next(1100)).tiles) last = t; return last; };
  const undrawn = await lastOf(4, isClear);
  assert(undrawn && isClear(undrawn), "undrawn: the clear still");
  await evaluate("paint()");
  const painted = await lastOf(4, t => !isClear(t));
  assert(painted && !isClear(painted), "drawn: a real still");
  await evaluate("wipe()");
  const cleared = await lastOf(4, isClear);
  assert(cleared && isClear(cleared), "cleared: the clear still replaces the drawn one");
}, {}, {}, { ...process.env, CHARIOX_KERNEL_BROWSER_HEADLESS: "1" }));

// browserfidelity r16 (YC sites, three.js): an opaque WebGL canvas (alpha:false, three.js's default) read after
// compositing is opaque black, not transparent, so its own-pixels still was black. Its still must show what the page
// shows; a 2D canvas the page fills black stays black.
const glOpaque = '<style>body{margin:0}canvas{display:block;width:240px;height:120px}</style><canvas id="g" width="240" height="120"></canvas><canvas id="k" width="240" height="120"></canvas><script>const g=document.querySelector("#g").getContext("webgl",{alpha:false});g.clearColor(0.1,0.5,0.8,1);g.clear(g.COLOR_BUFFER_BIT);const k=document.querySelector("#k").getContext("2d");k.fillStyle="#000";k.fillRect(0,0,240,120)</script>';
for (const device_scale_factor of [1, 2]) test(`MP-10: the still of an opaque WebGL canvas shows its pixels, a black 2D canvas stays black (DPR${device_scale_factor})`, () => mirrored(glOpaque, async ({ subscribe, evaluate }) => {
  assert.equal(await evaluate('!!document.querySelector("#g").getContext("webgl")'), true, "fixture: the browser has WebGL");
  const { next } = await subscribe({ device_scale_factor });
  const stills = new Map();
  for (let i = 0; i < 8 && stills.size < 2; i++) for (const tile of (await next(1100)).tiles) stills.set(tile.node_id, tile);
  assert.equal(stills.size, 2, "both canvases' stills reach the viewer");
  const centre = (still) => { const p = decodePng(still.data_base64, device_scale_factor), x = p.width >> 1, y = p.height >> 1; return [...p.pixels.subarray((y * p.width + x) * 4, (y * p.width + x) * 4 + 3)].join(","); };
  // The WebGL canvas's still holds its clear colour, not black; the black 2D canvas's still stays black.
  assert.deepEqual([...stills.values()].map(centre).sort(), ["0,0,0", "26,128,204"]);
}, {}, {}, { ...process.env, CHARIOX_KERNEL_BROWSER_HEADLESS: "1" }));

// B3/B4 (browserfidelity r16): a viewer's hover move reaches the page (mouseover, :hover reveals a submenu whose item
// then takes the click), and a right click reaches it as the right button (mousedown 2, contextmenu) with Chrome's own
// menu cancelled after the page's listeners ran.
const hover = '<style>body{margin:0}#m{width:200px;height:40px;background:#ccc}#sub{display:none;width:200px;height:40px;background:#9c9}#m:hover #sub{display:block}</style><div id="m">menu<div id="sub"><a id="item" href="#item">item</a></div></div><p id="r" style="margin-top:100px;width:200px;height:40px;background:#c99">right</p><script>window.ev=[];m.addEventListener("mouseover",()=>ev.push("over"));item.addEventListener("click",()=>ev.push("item"));r.addEventListener("mousedown",e=>ev.push("down"+e.button));r.addEventListener("contextmenu",e=>ev.push("ctx:"+e.defaultPrevented))</script>';
test("B3/B4: a hover move opens a :hover submenu whose item takes the click; a right click is the page's", () => mirrored(hover, async ({ next, evaluate, input }) => {
  const first = await next(), ids = Object.fromEntries(elements(first).filter(([, , attrs]) => attrs.id).map(([id, , attrs]) => [attrs.id, id]));
  assert(ids.m && ids.r && ids.item, "menu, item and right-click target are in the snapshot");
  await input(first.sequence, { kind: "move", node_id: ids.m, x: 20, y: 10 });
  for (let i = 0; i < 40 && await evaluate("getComputedStyle(sub).display") !== "block"; i++) await settle(25);
  assert.equal(await evaluate("getComputedStyle(sub).display"), "block", "the kernel page hovers the menu");
  assert((await evaluate("ev")).includes("over"));
  let packet = first; for (let i = 0; i < 4; i++) packet = await next(300);
  await input(packet.sequence, { kind: "click", node_id: ids.item, x: 5, y: 5 });
  for (let i = 0; i < 40 && !(await evaluate("ev.includes('item')")); i++) await settle(25);
  assert((await evaluate("ev")).includes("item"), "the revealed item takes the click");
  await input(packet.sequence, { kind: "click", node_id: ids.r, x: 10, y: 10, button: "right" });
  for (let i = 0; i < 40 && !(await evaluate("ev.some(e=>e.startsWith('ctx'))")); i++) await settle(25);
  const events = await evaluate("ev");
  assert(events.includes("down2"), `right button down reaches the page (${events})`);
  assert(events.includes("ctx:false"), `the page sees its contextmenu uncancelled (${events})`);
}));

// B3 review: the viewer's pointer leaving the page leaves the kernel page too: mouseleave runs and :hover ends.
test("B3: a leave after a hover move ends the page's hover (mouseleave, :hover off)", () => mirrored(hover.replace('m.addEventListener("mouseover",()=>ev.push("over"));', 'm.addEventListener("mouseover",()=>ev.push("over"));m.addEventListener("mouseleave",()=>ev.push("leave"));'), async ({ next, evaluate, input }) => {
  const first = await next(), ids = Object.fromEntries(elements(first).filter(([, , attrs]) => attrs.id).map(([id, , attrs]) => [attrs.id, id]));
  await input(first.sequence, { kind: "move", node_id: ids.m, x: 20, y: 10 });
  for (let i = 0; i < 40 && await evaluate("getComputedStyle(sub).display") !== "block"; i++) await settle(25);
  assert.equal(await evaluate("getComputedStyle(sub).display"), "block", "the kernel page hovers the menu");
  await input(first.sequence, { kind: "leave" });
  for (let i = 0; i < 40 && await evaluate("getComputedStyle(sub).display") !== "none"; i++) await settle(25);
  assert.equal(await evaluate("getComputedStyle(sub).display"), "none", "the hover ended with the leave");
  assert((await evaluate("ev")).includes("leave"), "the page's mouseleave ran");
}));

// B3 review 2: a hover inside a mirrored cross-origin frame reaches that frame's page (a JS menu opens on mouseenter), and the
// item it reveals takes the click.
const frameHover = '<!doctype html><body style="margin:0"><div id="m" style="width:200px;height:30px;background:#ccc">menu</div><a id="item" href="#item" style="display:none;width:200px;height:30px">item</a><script>m.addEventListener("mouseenter",()=>{item.style.display="block";parent.postMessage("open","*")});item.addEventListener("click",e=>{e.preventDefault();parent.postMessage("item","*")})</script>';
test("B3: a hover move inside a mirrored cross-origin frame opens its JS menu, whose item takes the click", () => mirrored(
  `<body style="margin:0"><iframe id="cross" src="http://localhost:PORT/menu" style="position:absolute;left:10px;top:20px;width:220px;height:100px;border:0"></iframe><script>window.got=[];addEventListener("message",e=>got.push(e.data))</script></body>`, async ({ next, evaluate, input }) => {
    await settle(700);
    const snapshot = await next(600), framed = tag => elements(snapshot).find(([id, t, attrs]) => attrs.id === tag && Number(id.slice(1)) >= 1e9)?.[0];
    const menu = framed("m");
    assert(menu, "the frame's menu is mirrored");
    await input(snapshot.sequence, { kind: "move", node_id: menu, x: 20, y: 10 });
    for (let i = 0; i < 40 && !(await evaluate("got")).includes("open"); i++) await settle(25);
    assert((await evaluate("got")).includes("open"), "the frame's page hovers its menu");
    // The item (hidden until the hover) is in the snapshot already; its style change since then needs a newer packet to aim at.
    const item = framed("item"); assert(item, "the item is mirrored");
    let packet = snapshot; for (let i = 0; i < 4; i++) packet = await next(300);
    await input(packet.sequence, { kind: "click", node_id: item, x: 5, y: 5 });
    for (let i = 0; i < 40 && !(await evaluate("got")).includes("item"); i++) await settle(25);
    assert((await evaluate("got")).includes("item"), "the revealed item takes the click");
  }, {
    "/menu": { type: "text/html", body: frameHover },
  }));

// B4 review: a right click inside a frame (same-origin or mirrored cross-origin) cancels Chrome's menu in that frame's
// own window (a frame's contextmenu never reaches its parent), after the page's listeners saw it uncancelled.
const frameMenu = '<!doctype html><body style="margin:0"><button id="r" style="width:80px;height:30px">r</button><script>window.ev=[];r.addEventListener("contextmenu",e=>{ev.push("ctx:"+e.defaultPrevented);setTimeout(()=>{ev.push("final:"+e.defaultPrevented);parent.postMessage(ev.join(),"*")})})</script>';
test("B4: a right click inside a same-origin and a cross-origin frame leaves no native menu (contextmenu cancelled in the frame)", () => mirrored(
  `<body style="margin:0"><iframe id="same" srcdoc='${frameMenu}' style="position:absolute;left:10px;top:10px;width:200px;height:60px;border:0"></iframe><iframe id="cross" src="http://localhost:PORT/menu" style="position:absolute;left:10px;top:200px;width:200px;height:60px;border:0"></iframe><script>window.got=[];addEventListener("message",e=>got.push(e.data))</script></body>`, async ({ next, evaluate, input }) => {
    await settle(600);
    const snapshot = await next(600), buttons = elements(snapshot).filter(([, tag, attrs]) => tag === "button" && attrs.id === "r").map(([id]) => id);
    const same = buttons.find(id => Number(id.slice(1)) < 1e9), cross = buttons.find(id => Number(id.slice(1)) >= 1e9);
    assert(same && cross, `both frames' buttons are mirrored (${buttons})`);
    for (const node_id of [same, cross]) await input(snapshot.sequence, { kind: "click", node_id, x: 10, y: 10, button: "right" });
    for (let i = 0; i < 40 && (await evaluate("got")).length < 2; i++) await settle(25);
    assert.deepEqual((await evaluate("got")).toSorted(), ["ctx:false,final:true", "ctx:false,final:true"], "each frame's page saw its contextmenu, then it was cancelled");
  }, {
    "/menu": { type: "text/html", body: frameMenu },
  }));

// browserfidelity r4 (vimeo): a consent banner lives in a closed root whose host has no box of its own (0x0, the content is
// position: fixed). The region's still covers what the closed content paints, placed relative to the host, and a click
// on it reaches the content.
const banner = '<style>body{margin:0;height:3000px}</style><p>page</p><div style="height:2000px"></div><div id="h" style="position:fixed;z-index:9"></div><script>document.querySelector("#h").attachShadow({mode:"closed"}).innerHTML=\'<div style="position:fixed;left:100px;top:200px;width:300px;height:120px;background:rgb(255,0,0)"><b onclick="window.top.clicked=1" style="display:block;width:40px;height:20px;background:rgb(0,0,255)"></b></div>\'</script>';
for (const device_scale_factor of [1, 2]) test(`MP-10: the still of a closed root with no box of its own covers its fixed content (DPR${device_scale_factor})`, () => mirrored(banner, async ({ subscribe, evaluate }) => {
  const { next, input } = await subscribe({ device_scale_factor });
  const at = await evaluate('(()=>{const r=document.querySelector("#h").getBoundingClientRect();return [r.x,r.y,r.width,r.height]})()');
  assert.deepEqual(at.slice(2), [0, 0], "fixture: the host has no box of its own");
  // The closed host is the page's only opaque region.
  let closed = null, still = null, packet;
  for (let i = 0; i < 8 && !still; i++) {
    packet = await next(1100);
    closed ??= [...packet.nodes ?? [], ...packet.ops.flatMap(op => op.op === "children" ? op.nodes : [])].find(n => n[4]?.reason === "closed_shadow");
    still = packet.tiles[0] ?? null;
  }
  assert(closed, "the closed host is an opaque region");
  assert(still, "the closed content's still reaches the viewer");
  // The host sits at the document's end, which the viewer's document need not match: both sides anchor it at the viewport origin.
  assert(at[1] >= 2000, `fixture: the host sits far below the viewport (${at[1]})`);
  assert.match(closed[3]?.style ?? "", /position:fixed!important;inset:0 auto auto 0!important$/, "the viewer's host is anchored at the viewport origin");
  assert.deepEqual([still.x, still.y, still.width, still.height], [100, 200, 300, 120], "the still covers the fixed content, at its viewport place");
  const pixels = decodePng(still.data_base64, 2), pixel = (x, y) => [...pixels.pixels.subarray((y * pixels.width + x) * 4, (y * pixels.width + x) * 4 + 3)];
  assert.equal(pixels.width / 300, pixels.height / 120, "the still keeps the content's shape at the browser's own density");
  assert.deepEqual(pixel(pixels.width - 2, pixels.height - 2), [255, 0, 0], "banner pixels");
  assert.deepEqual(pixel(2, 2), [0, 0, 255], "banner content pixels");
  await input(packet.sequence, { kind: "click", node_id: still.node_id, x: still.x + 10, y: still.y + 10 });
  for (let i = 0; i < 40 && await evaluate("window.clicked === 1") !== true; i++) await settle(25);
  assert.equal(await evaluate("window.clicked === 1"), true, "a click on the still reaches the closed content");
}, {}, {}, { ...process.env, CHARIOX_KERNEL_BROWSER_HEADLESS: "1" }));

// Row 1449 (datadoghq.com): cropped Page.captureScreenshot stills must offset viewport boxes by scrollX/scrollY so
// both fixed closed-shadow overlays and scrolled-into-view opaque tiles capture their real pixels instead of blank/wrong areas.
const scrolledClosedFixture = '<style>html,body{margin:0;width:2400px;height:3600px;background:rgb(16,32,48)}</style><div style="height:2400px"></div><div id="flow" style="position:absolute;left:280px;top:1380px;width:200px;height:100px"></div><div id="h" style="position:fixed;z-index:9"></div><script>document.querySelector("#h").attachShadow({mode:"closed"}).innerHTML=\'<div style="position:fixed;left:100px;top:400px;width:300px;height:120px;background:rgb(255,0,0)"><b style="display:block;width:40px;height:20px;background:rgb(0,0,255)"></b></div>\';document.querySelector("#flow").attachShadow({mode:"closed"}).innerHTML=\'<div style="width:200px;height:100px;background:rgb(17,170,68)"></div>\';</script>';
test("Row 1449: scrolled fixed and below-the-fold closed-shadow stills capture real viewport pixels at DPR2", () => mirrored(scrolledClosedFixture, async ({ subscribe, evaluate }) => {
  await evaluate("window.scrollTo(220.5, 1200.5); true");
  await settle(150);
  const { next } = await subscribe({ device_scale_factor: 2 });
  const ids = new Map();
  const stills = new Map();
  const collectIds = rows => {
    let cid = 0;
    for (const row of rows ?? []) {
      cid += row[0];
      if (row[4]?.reason === "closed_shadow" && (row[3]?.id === "h" || row[3]?.id === "flow")) ids.set(row[3].id, `n${cid}`);
    }
  };
  for (let i = 0; i < 8 && stills.size < 2; i++) {
    const packet = await next(1100);
    collectIds(packet.nodes);
    for (const op of packet.ops ?? []) if (op.op === "children") collectIds(op.nodes);
    for (const t of packet.tiles ?? []) stills.set(t.node_id, t);
  }
  const fixedStill = stills.get(ids.get("h"));
  const flowStill = stills.get(ids.get("flow"));
  assert(fixedStill, "fixed closed-shadow still reaches the viewer while scrolled");
  assert(flowStill, "below-the-fold closed-shadow still reaches the viewer after scrolling into view");
  const sample = (still, fx, fy) => {
    const p = decodePng(still.data_base64, 2);
    const x = Math.min(p.width - 1, Math.max(0, Math.round(fx * (p.width - 1))));
    const y = Math.min(p.height - 1, Math.max(0, Math.round(fy * (p.height - 1))));
    return [...p.pixels.subarray((y * p.width + x) * 4, (y * p.width + x) * 4 + 3)];
  };
  assert.deepEqual(sample(fixedStill, 0.5, 0.5), [255, 0, 0], "scrolled fixed closed-shadow still has red pixels, not document y=400 background");
  assert.deepEqual(sample(fixedStill, 0.05, 0.05), [0, 0, 255], "scrolled fixed closed-shadow inner badge has blue pixels");
  assert.deepEqual(sample(flowStill, 0.5, 0.5), [17, 170, 68], "scrolled below-the-fold closed-shadow still has green pixels");
}, {}, {}, { ...process.env, CHARIOX_KERNEL_BROWSER_HEADLESS: "1" }));

// Row 1449 (figma.com): visible cross-origin child frames must deliver their images ahead of off-screen main-doc
// NEAR_PX images and off-screen carousel child frames.
test("Row 1449: in-viewport cross-origin child iframe images materialize ahead of off-screen images and off-screen iframes", () => {
  const bigSvg = (fill, pad) => `<svg xmlns="http://www.w3.org/2000/svg" width="200" height="200"><rect width="200" height="200" fill="${fill}"/><!--${pad.repeat(110000)}--></svg>`;
  const smallSvg = fill => `<svg xmlns="http://www.w3.org/2000/svg" width="120" height="120"><rect width="120" height="120" fill="${fill}"/></svg>`;
  const docHtml = `<style>body{margin:0;width:3000px;height:2000px}</style>
    <img src="/off1.svg" style="position:absolute;left:0;top:1050px;width:200px;height:200px">
    <img src="/off2.svg" style="position:absolute;left:220px;top:1050px;width:200px;height:200px">
    <iframe src="http://localhost:PORT/off-frame" style="position:absolute;left:2200px;top:10px;width:300px;height:300px;border:0"></iframe>
    <iframe src="http://localhost:PORT/vis-frame" style="position:absolute;left:20px;top:20px;width:300px;height:300px;border:0"></iframe>`;
  return mirrored(docHtml, async ({ next, host, subscription_id }) => {
    await settle(600);
    const stream = host.mirror.streams.get(subscription_id);
    let visSlot = null, visResKey = null, firstImgPkt = null;
    for (let i = 0; i < 6 && !firstImgPkt; i++) {
      const p = await next(1000);
      if (!visSlot) {
        for (const [slot, entry] of stream.frameSlots) {
          if (entry.child?.frame?.url?.includes('/vis-frame')) visSlot = slot;
        }
      }
      for (const [k, e] of stream.resources) {
        if (e.slot === visSlot && e.kind === 'image') visResKey = k;
      }
      if ((p.resources ?? []).some(r => r.mime_type?.startsWith('image/'))) firstImgPkt = p;
    }
    assert(visSlot && visResKey, "visible cross-origin iframe image resource registered");
    assert(firstImgPkt, "received first image packet");
    const delivered = (firstImgPkt.resources ?? []).find(r => r.key === visResKey);
    assert(delivered, `visible child iframe image (${visResKey}) must arrive in the very first image packet, got ${JSON.stringify((firstImgPkt.resources ?? []).map(r => r.key))}`);
  }, {
    "/off1.svg": { type: "image/svg+xml", body: bigSvg("#111111", "a") },
    "/off2.svg": { type: "image/svg+xml", body: bigSvg("#222222", "b") },
    "/off-frame": { type: "text/html", body: '<!doctype html><body style="margin:0"><img src="/off-frame.svg" width="200" height="200"></body>' },
    "/off-frame.svg": { type: "image/svg+xml", body: bigSvg("#333333", "c") },
    "/vis-frame": { type: "text/html", body: '<!doctype html><body style="margin:0"><img src="/vis-frame.svg" width="120" height="120"></body>' },
    "/vis-frame.svg": { type: "image/svg+xml", body: smallSvg("#11aa44") },
  }, {}, { ...process.env, CHARIOX_KERNEL_BROWSER_HEADLESS: "1" });
});

test("MP-08/MP-10/MP-11: user keys follow a page-created editor before its mirror packet arrives", () => mirrored(
  '<input id="a"><p id="x">page</p>', async ({ next, evaluate, input }) => {
    const snapshot = await next();
    await input(snapshot.sequence, { kind: "focus", node_id: elements(snapshot).find(([, tag, attrs]) => tag === "input" && attrs.id === "a")[0] });
    await evaluate("const b=document.createElement('input');b.id='b';document.body.append(b);b.focus()");
    const unseen = await next(600);
    assert(unseen.ops.some(op => op.op === "children"));
    // Input is the person's choice, not model-visible observation. A page-created
    // editor must accept keys while its DOM packet is still crossing the relay.
    await input(snapshot.sequence, { kind: "text", text: "label" });
    await input(snapshot.sequence, { kind: "key", key: "Enter" });
    assert.equal(await evaluate("document.querySelector('#b').value"), "label");
    await evaluate("document.querySelector('#b').type='search'");
    await next(600);
    await input(unseen.sequence, { kind: "text", text: "!" });
    assert.equal(await evaluate("document.querySelector('#b').value"), "label!");
  }));

test("MP-10: review #941-2 a resource whose final packet the viewer never applied is sent again after its reset (applied ones are not)", () => mirrored(
  '<img src="/one.svg">', async ({ next }) => {
    await new Promise(resolve => setTimeout(resolve, 500));
    assert.equal((await next()).reset, true);
    const wanted = r => r.mime_type === "image/svg+xml" && Buffer.from(r.data_base64, "base64").toString().includes("#0d0e0f");
    const until = async () => { for (let i = 0; i < 8; i++) { const packet = await next(1000); if (packet.resources.some(wanted)) return packet; } return null; };
    assert(await until(), "MP-10: the image is delivered once");
    // That packet was lost (or a gap blocked it): the viewer resets having applied only the snapshot.
    assert.equal((await next(0, true)).reset, true);
    assert(await until(), "MP-10: the unapplied image is sent again");
    await next(600); // the viewer acknowledges it (its next credit names that sequence)
    assert.equal((await next(0, true)).reset, true);
    for (let i = 0; i < 3; i++) assert(!(await next(600)).resources.some(wanted), "MP-10: an applied image is not re-sent");
  }, { "/one.svg": { type: "image/svg+xml", body: svg("#0d0e0f") } }));

const shadowForm = '<x-box></x-box><script>customElements.define("x-box",class extends HTMLElement{constructor(){super();this.attachShadow({mode:"open"}).innerHTML="<input id=s><input id=c type=checkbox>"}})</script>';
test("MP-10: review #941-3 typing and checkbox changes inside an open shadow root echo as form ops", () => mirrored(shadowForm, async ({ next, input }) => {
  const snapshot = await next();
  const [field] = elements(snapshot).find(([, tag, attrs]) => tag === "input" && attrs.id === "s") ?? [], [box] = elements(snapshot).find(([, tag, attrs]) => tag === "input" && attrs.id === "c") ?? [];
  assert(field && box, "MP-10: the shadow controls are mirrored");
  await input(snapshot.sequence, { kind: "text", node_id: field, text: "hi" });
  await input(snapshot.sequence, { kind: "click", node_id: box, x: 5, y: 5 });
  const forms = new Map();
  for (let i = 0; i < 4 && forms.size < 2; i++) for (const op of (await next(1000)).ops) if (op.op === "form") forms.set(op.id, { ...forms.get(op.id), ...op.form });
  assert.equal(forms.get(field)?.value, "hi"); assert.equal(forms.get(box)?.checked, true);
}));

// UX-first (r72): a person's click is delivered where they clicked; the native page decides who receives it (as in Chrome).
// Row 662 review: a right click there reports the overlay's menu context, never the covered link's URL or field.
test("MP-11: a click on a node the native page covers with an overlay lands on the overlay, not a refusal", () => mirrored(
  '<button id="b" style="position:absolute;left:10px;top:10px;width:80px;height:30px">b</button><a id="l" href="/covered" style="position:absolute;left:10px;top:60px;width:80px;height:30px">l</a><input id="t" value="covered text" style="position:absolute;left:10px;top:110px;width:120px"><div id="o" style="position:fixed;inset:0"></div><script>window.hits=[];addEventListener("click",e=>hits.push(e.target.id),true);addEventListener("contextmenu",e=>hits.push("ctx:"+e.target.id),true)</script>', async ({ next, evaluate, input }) => {
    const snapshot = await next(), id = name => elements(snapshot).find(([, , attrs]) => attrs.id === name)?.[0];
    await input(snapshot.sequence, { kind: "click", node_id: id("b"), x: 5, y: 5 });
    assert.deepEqual(await evaluate("hits"), ["o"]);
    const onLink = await input(snapshot.sequence, { kind: "click", node_id: id("l"), x: 5, y: 5, button: "right" });
    assert.deepEqual(onLink.context_menu, { handled: false, editable: false }, "the covered link's URL is not offered");
    await evaluate('(()=>{t.focus();t.setSelectionRange(0,7)})()');
    const onField = await input(snapshot.sequence, { kind: "click", node_id: id("t"), x: 5, y: 5, button: "right" });
    assert.deepEqual(onField.context_menu, { handled: false, editable: false }, "the covered field's editing and selection are not offered");
    assert.deepEqual(await evaluate("hits"), ["o", "ctx:o", "ctx:o"]);
  }));

test("MP-11: a click inside a transformed same-origin frame is delivered at the frame's bounding box", () => mirrored(
  '<iframe id="f" style="position:absolute;left:20px;top:20px;width:200px;height:100px;border:0;transform:translate(7px,3px)" srcdoc="<button id=b style=\'width:80px;height:30px\' onclick=hit=(window.hit||0)+1>b</button>"></iframe>', async ({ next, evaluate, input }) => {
    await evaluate("new Promise(resolve => f.contentDocument?.getElementById('b') ? resolve(true) : f.addEventListener('load', () => resolve(true)))");
    const snapshot = await next(600), [button] = elements(snapshot).find(([, tag, attrs]) => tag === "button" && attrs.id === "b") ?? [];
    assert(button, "the frame's button is mirrored");
    await input(snapshot.sequence, { kind: "click", node_id: button, x: 5, y: 5 });
    assert.equal(await evaluate("f.contentWindow.hit"), 1);
  }));

test("MP-11 review r72-1: a click inside a scaled same-origin frame is mapped through the frame's scale", () => mirrored(
  '<iframe id="f" style="position:absolute;left:20px;top:20px;width:200px;height:100px;border:0;transform-origin:0 0;transform:scale(2)" srcdoc="<button id=b style=\'width:80px;height:30px\' onclick=hit=(window.hit||0)+1>b</button>"></iframe>', async ({ next, evaluate, input }) => {
    await evaluate("new Promise(resolve => f.contentDocument?.getElementById('b') ? resolve(true) : f.addEventListener('load', () => resolve(true)))");
    const snapshot = await next(600), [button] = elements(snapshot).find(([, tag, attrs]) => tag === "button" && attrs.id === "b") ?? [];
    assert(button, "the frame's button is mirrored");
    await input(snapshot.sequence, { kind: "click", node_id: button, x: 5, y: 5 });
    assert.equal(await evaluate("f.contentWindow.hit"), 1);
  }));

test("MP-11 review r72-2: a click on a node clipped by a native scroll pane (viewer scrolled ahead) reveals it in the pane and lands", () => mirrored(
  '<div id="pane" style="position:absolute;left:10px;top:50px;width:300px;height:100px;overflow:auto"><div style="height:300px"></div><button id="b" style="width:80px;height:30px">b</button></div><div id="under" style="position:absolute;left:10px;top:340px;width:300px;height:60px">under</div><script>window.hits=[];addEventListener("click",e=>hits.push(e.target.id),true)</script>', async ({ next, evaluate, input }) => {
    const snapshot = await next(), [button] = elements(snapshot).find(([, , attrs]) => attrs.id === "b");
    await input(snapshot.sequence, { kind: "click", node_id: button, x: 5, y: 5 });
    assert.deepEqual(await evaluate("hits"), ["b"]);
    assert(await evaluate("pane.scrollTop") > 0, "the pane scrolled the button into view");
  }));

test("MP-11 review r72-2: a click on a node below its own frame's viewport reveals it in the frame and lands", () => mirrored(
  '<iframe id="f" style="position:absolute;left:20px;top:20px;width:200px;height:100px;border:0" srcdoc="<div style=\'height:500px\'></div><button id=b style=\'width:80px;height:30px\' onclick=hit=(window.hit||0)+1>b</button>"></iframe><div id="under" style="position:absolute;left:20px;top:300px;width:300px;height:60px">under</div>', async ({ next, evaluate, input }) => {
    await evaluate("new Promise(resolve => f.contentDocument?.getElementById('b') ? resolve(true) : f.addEventListener('load', () => resolve(true)))");
    const snapshot = await next(600), [button] = elements(snapshot).find(([, tag, attrs]) => tag === "button" && attrs.id === "b") ?? [];
    assert(button, "the frame's button is mirrored");
    await input(snapshot.sequence, { kind: "click", node_id: button, x: 5, y: 5 });
    assert.equal(await evaluate("f.contentWindow.hit"), 1);
  }));

test("MP-11 review r74-1: a button already visible in a scaled, bordered scroll pane lands without scrolling the pane", () => mirrored(
  '<div id="pane" style="position:absolute;left:10px;top:50px;width:300px;height:100px;border:4px solid #888;overflow:auto;transform-origin:0 0;transform:scale(2)"><button id="b" style="position:absolute;left:200px;top:10px;width:60px;height:30px">b</button></div><script>window.hits=[];addEventListener("click",e=>hits.push(e.target.id),true)</script>', async ({ next, evaluate, input }) => {
    const snapshot = await next(), [button] = elements(snapshot).find(([, , attrs]) => attrs.id === "b");
    await input(snapshot.sequence, { kind: "click", node_id: button, x: 5, y: 5 });
    assert.deepEqual(await evaluate("hits"), ["b"]);
    assert.equal(await evaluate("pane.scrollTop + pane.scrollLeft"), 0, "an already visible control is not scrolled");
  }));

test("MP-11 review r74-1: a click on a frame's button while the frame sits below its scroll pane's visible part reveals the frame and lands in it", () => mirrored(
  '<div id="pane" style="position:absolute;left:20px;top:50px;width:300px;height:100px;overflow:auto"><div style="height:300px"></div><iframe id="f" style="width:200px;height:100px;border:0" srcdoc="<button id=b style=\'width:80px;height:30px\' onclick=hit=(window.hit||0)+1>b</button>"></iframe></div><div style="position:absolute;left:20px;top:340px;width:300px;height:80px" id="under">under</div><script>window.hits=[];addEventListener("click",e=>hits.push(e.target.id),true)</script>', async ({ next, evaluate, input }) => {
    await evaluate("new Promise(resolve => f.contentDocument?.getElementById('b') ? resolve(true) : f.addEventListener('load', () => resolve(true)))");
    const snapshot = await next(600), [button] = elements(snapshot).find(([, tag, attrs]) => tag === "button" && attrs.id === "b") ?? [];
    assert(button, "the frame's button is mirrored");
    await input(snapshot.sequence, { kind: "click", node_id: button, x: 5, y: 5 });
    assert.deepEqual(await evaluate("hits"), [], "nothing under the clipped frame is clicked");
    assert.equal(await evaluate("f.contentWindow.hit"), 1);
    assert(await evaluate("pane.scrollTop") > 0, "the pane scrolled the frame into view");
  }));

test("MP-11 review r74-1: a click inside a separately mirrored frame clipped by its scroll pane reveals the frame, never lands on content under it", () => mirrored(
  '<div id="pane" style="position:absolute;left:20px;top:50px;width:300px;height:100px;overflow:auto"><div style="height:300px"></div><iframe id="f" src="http://localhost:PORT/btn" style="width:200px;height:100px;border:0"></iframe></div><div style="position:absolute;left:20px;top:340px;width:300px;height:80px" id="under">under</div><script>window.hits=[];addEventListener("click",e=>hits.push(e.target.id),true)</script>', async ({ next, evaluate, input }) => {
    await new Promise(resolve => setTimeout(resolve, 500));
    const snapshot = await next(600), [button] = elements(snapshot).find(([id, tag, attrs]) => tag === "button" && attrs.id === "b" && Number(id.slice(1)) >= 1e9) ?? [];
    assert(button, "the frame's button is mirrored");
    await input(snapshot.sequence, { kind: "click", node_id: button, x: 5, y: 5 });
    assert.deepEqual(await evaluate("hits"), [], "nothing under the clipped frame is clicked");
    assert(await evaluate("pane.scrollTop") > 0, "the pane scrolled the frame into view");
  }, {
    "/btn": { type: "text/html", body: '<!doctype html><button id="b" style="width:80px;height:30px">b</button>' },
  }));

test("MP-11: a click on a node that lost its box since the viewer's frame lands on its nearest boxed ancestor", () => mirrored(
  '<div id="p" style="position:absolute;left:200px;top:100px;width:100px;height:40px;background:#ccc">box<span id="z" style="display:contents"></span></div><script>window.hits=[];addEventListener("click",e=>hits.push(e.target.id),true)</script>', async ({ next, evaluate, input }) => {
    const snapshot = await next(), [collapsed] = elements(snapshot).find(([, , attrs]) => attrs.id === "z");
    await input(snapshot.sequence, { kind: "click", node_id: collapsed, x: 1, y: 1 });
    assert.deepEqual(await evaluate("hits"), ["p"]);
  }));

test("MP-10: a click on a node below the native viewport (the viewer scrolled ahead) reveals it natively and lands, not a refusal", () => mirrored(
  '<div style="height:3000px"></div><button id="b" style="width:80px;height:30px">b</button><script>window.hits=[];addEventListener("click",e=>hits.push(e.target.id),true)</script>', async ({ next, evaluate, input }) => {
    const snapshot = await next(), [button] = elements(snapshot).find(([, , attrs]) => attrs.id === "b");
    assert.equal(await evaluate("scrollY"), 0);
    await input(snapshot.sequence, { kind: "click", node_id: button, x: 5, y: 5 });
    assert.deepEqual(await evaluate("hits"), ["b"]);
  }));

// The viewer aims a wheel step at the node under its pointer; earlier steps may already have moved the native page past it.
// The step goes to the page where it is now (a click reveals its node, a wheel would take the earlier steps back).
test("MP-10: a wheel step aimed at a node the native page has scrolled past scrolls the page from where it is", () => mirrored(
  '<div id="a" style="height:600px"></div><div style="height:6000px"></div>', async ({ next, evaluate, input }) => {
    const snapshot = await next(), [node] = elements(snapshot).find(([, , attrs]) => attrs.id === "a");
    await evaluate("scrollTo(0, 2000), true");
    const started = Date.now();
    await input(snapshot.sequence, { kind: "scroll", node_id: node, x: 40, y: 100, delta_x: 0, delta_y: 300 });
    for (let i = 0; i < 40 && await evaluate("scrollY") === 2000; i++) await settle(25);
    assert.equal(await evaluate("scrollY"), 2300, "MP-10: the page scrolled on from where it was, not back to the node");
    assert(Date.now() - started < 1000, "MP-10: the step is not held behind the offscreen retries");
  }));

// The step stays inside the scrolling pane that holds the node: when the pane has moved the node out of its own view, the
// step goes to the pane's nearest visible point, not to the page behind it.
test("MP-10: a wheel step aimed at a node scrolled out of its pane keeps scrolling the pane, not the page", () => mirrored(
  '<div style="height:300px"></div><div id="pane" style="height:200px;overflow:auto"><div id="a" style="height:100px"></div><div style="height:5000px"></div></div><div style="height:3000px"></div>', async ({ next, evaluate, input }) => {
    const snapshot = await next(), [node] = elements(snapshot).find(([, , attrs]) => attrs.id === "a");
    await evaluate("pane.scrollTop = 400, true");
    await input(snapshot.sequence, { kind: "scroll", node_id: node, x: 40, y: 50, delta_x: 0, delta_y: 300 });
    for (let i = 0; i < 40 && await evaluate("pane.scrollTop") === 400; i++) await settle(25);
    assert.equal(await evaluate("pane.scrollTop"), 700, "MP-10: the pane scrolled on from where it was");
    assert.equal(await evaluate("scrollY"), 0, "MP-10: the page behind the pane stayed where it was");
  }));

// The same inside an attached cross-origin frame: the step goes on from where the frame is, and no reveal takes it back.
test("MP-10: a wheel step aimed at a node of a cross-origin frame that has scrolled past it scrolls the frame from where it is", () => mirrored(
  '<script>window.fy=0;addEventListener("message",e=>{window.fy=e.data})</script><iframe src="http://localhost:PORT/long" style="width:300px;height:100px;border:0"></iframe>', async ({ next, evaluate, input }) => {
    await new Promise(resolve => setTimeout(resolve, 800));
    const snapshot = await next(), documentOf = () => { let id = 0; for (const row of snapshot.nodes) { id += row[0]; if (row[2] === 1 && id >= 1e9) return `n${id}`; } return null; };
    const [node] = elements(snapshot).find(([id, , attrs]) => attrs.id === "a" && Number(id.slice(1)) >= 1e9) ?? [];
    assert(node && documentOf(), "the frame's first child is mirrored");
    await input(snapshot.sequence, { kind: "scroll_to", node_id: documentOf(), x: 0, y: 2000 });
    for (let i = 0; i < 40 && await evaluate("fy") !== 2000; i++) await settle(25);
    assert.equal(await evaluate("fy"), 2000);
    const started = Date.now();
    await input(snapshot.sequence, { kind: "scroll", node_id: node, x: 40, y: 50, delta_x: 0, delta_y: 300 });
    for (let i = 0; i < 40 && await evaluate("fy") === 2000; i++) await settle(25);
    assert.equal(await evaluate("fy"), 2300, "MP-10: the frame scrolled on from where it was, not back to the node");
    assert(Date.now() - started < 1000, "MP-10: the step is not held behind the offscreen retries");
  }, {
    "/long": { type: "text/html", body: '<!doctype html><body style="margin:0"><div id="a" style="height:600px"></div><div style="height:6000px"></div><script>addEventListener("scroll",()=>parent.postMessage(scrollY,"*"))</script>' },
  }));

test("MP-10: review #941-4 property-only changes of unfocused controls reach the viewer (value, checked, radio group, select, form reset)", () => mirrored(
  '<form id="f"><input id="q" value="a"><input id="c" type="checkbox"><input type="radio" name="t" id="r1" checked><input type="radio" name="t" id="r2"><select id="s"><option>x</option><option>y</option></select></form><button id="b">b</button>', async ({ next, evaluate }) => {
    const snapshot = await next();
    const id = name => elements(snapshot).find(([, , attrs]) => attrs.id === name)[0];
    await evaluate("document.querySelector('#b').focus();q.value='updated';c.checked=true;r2.checked=true;s.selectedIndex=1;true");
    const collect = async want => { const forms = new Map(); for (let i = 0; i < 6 && !want(forms); i++) for (const op of (await next(1000)).ops) if (op.op === "form") forms.set(op.id, { ...forms.get(op.id), ...op.form }); return forms; };
    let forms = await collect(f => f.size >= 5);
    assert.equal(forms.get(id("q"))?.value, "updated"); assert.equal(forms.get(id("c"))?.checked, true);
    assert.equal(forms.get(id("r2"))?.checked, true); assert.equal(forms.get(id("r1"))?.checked, false, "MP-10: the unchecked radio of the group");
    assert.equal(forms.get(id("s"))?.selected_index, 1);
    await evaluate("f.reset();true");
    forms = await collect(f => f.get(id("q"))?.value === "a" && f.get(id("s"))?.selected_index === 0);
    assert.equal(forms.get(id("q"))?.value, "a"); assert.equal(forms.get(id("s"))?.selected_index, 0); assert.equal(forms.get(id("c"))?.checked, false);
    // Unchanged controls stay silent.
    for (let i = 0; i < 3; i++) assert.deepEqual((await next(1900)).ops.filter(op => op.op === "form"), []);
  }));

test("MP-10: review #941-5 CSSOM edits through a readable linked stylesheet with an unchanged rule count reach the viewer", () => mirrored(
  '<link rel="stylesheet" href="/a.css"><p>text</p>', async ({ next, evaluate }) => {
    await new Promise(resolve => setTimeout(resolve, 300));
    assert.equal((await next()).reset, true);
    const css = async needle => { for (let i = 0; i < 5; i++) for (const op of (await next(1000)).ops) if (op.op === "css" && op.css.includes(needle)) return true; return false; };
    await evaluate("document.styleSheets[0].cssRules[0].style.color='rgb(1, 2, 3)';true");
    assert(await css("rgb(1, 2, 3)"), "MP-10: a declaration edit reaches the viewer");
    await evaluate("const s=document.styleSheets[0];s.deleteRule(0);s.insertRule('p{color:rgb(4, 5, 6)}',0);true");
    assert(await css("rgb(4, 5, 6)"), "MP-10: a replaced rule reaches the viewer");
  }, { "/a.css": { type: "text/css", body: "p{color:rgb(9, 9, 9)}" } }));

// A noisy PNG (previews of it cannot compress below the input-time packet budget).
const noisePng = (w, h, seed) => {
  const crc = buf => { let c = ~0; for (const b of buf) { c ^= b; for (let k = 0; k < 8; k++) c = c >>> 1 ^ 0xedb88320 & -(c & 1); } return ~c >>> 0; };
  const chunk = (type, data) => { const out = Buffer.alloc(12 + data.length); out.writeUInt32BE(data.length); out.write(type, 4); data.copy(out, 8); out.writeUInt32BE(crc(out.subarray(4, 8 + data.length)), 8 + data.length); return out; };
  const raw = Buffer.alloc((w * 3 + 1) * h); let x = seed; for (let i = 0; i < raw.length; i++) raw[i] = i % (w * 3 + 1) ? (x = x * 1103515245 + 12345 >>> 0) >>> 24 : 0;
  const ihdr = Buffer.alloc(13); ihdr.writeUInt32BE(w); ihdr.writeUInt32BE(h, 4); ihdr[8] = 8; ihdr[9] = 2;
  return Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), chunk("IHDR", ihdr), chunk("IDAT", deflateSync(raw)), chunk("IEND", Buffer.alloc(0))]).toString("base64");
};
test("MP-10: review #941-6 previews respect the packet budget while the viewer moves (oversized preview, preview after another resource)", () => mirrored(
  `<img src="data:image/png;base64,${noisePng(320, 320, 1)}" style="display:block;width:1900px;height:1900px"><img src="data:image/png;base64,${noisePng(320, 320, 2)}" style="display:block;width:1900px;height:1900px">`, async ({ next, input }) => {
    const snapshot = await next();
    const sizes = [];
    for (let i = 0; i < 6; i++) {
      await input((await next(0)).sequence, { kind: "scroll_to", node_id: null, x: 0, y: 100 + i * 50 });
      const packet = await next(200);
      sizes.push(packet.resources.reduce((n, r) => n + r.data_base64.length, 0));
    }
    assert(sizes.every(n => n <= 64 * 1024), `MP-10: every packet within 1 s of input stays within 64 KB of media (${sizes})`);
  }));

// Typeahead inside a cross-origin frame: the top page asks it (postMessage) to rebuild its list with the same shape.
const frameTypeahead = '<!doctype html><div id="s"></div><script>const render=items=>{document.querySelector("#s").innerHTML=items.map(t=>`<a href="#x" style="display:block;height:20px"><b>${t}</b></a>`).join("")};render(["Ada","Adams"]);onmessage=e=>{render(e.data);document.querySelector("a").focus()}</script>';
test("MP-11: review #941-1(P1) a morphed child-frame node keeps click identity while user keys follow live focus", () => mirrored(
  '<p>top</p><iframe src="http://localhost:PORT/list" style="width:300px;height:100px"></iframe>', async ({ next, evaluate, input }) => {
    await new Promise(resolve => setTimeout(resolve, 800));
    const snapshot = await next();
    const [link] = elements(snapshot).find(([id, tag]) => tag === "a" && Number(id.slice(1)) >= 1e9) ?? [];
    assert(link, "MP-10: the frame's links are mirrored");
    await input(snapshot.sequence, { kind: "focus", node_id: link });
    await evaluate("frames[0].postMessage(['Bob','Bobby'],'*');true");
    let morphed = null; for (let i = 0; i < 4 && !morphed; i++) { const packet = await next(1000); if (packet.ops.some(op => op.op === "text" && op.text === "Bob")) morphed = packet; }
    assert(morphed && !morphed.ops.some(op => op.op === "children" && op.nodes.length), "MP-10: the rebuilt list travels as a morph (same ids, new text)");
    await assert.rejects(input(snapshot.sequence, { kind: "click", node_id: link, x: 5, y: 5 }), /changed mirror input target/);
    await input(snapshot.sequence, { kind: "key", key: "Enter" });
    // Once the viewer applied the morph, the same target is admitted.
    await input(morphed.sequence, { kind: "key", key: "Enter" });
  }, { "/list": { type: "text/html", body: frameTypeahead } }));

const shadowScroller = '<x-s></x-s><script>customElements.define("x-s",class extends HTMLElement{constructor(){super();this.attachShadow({mode:"open"}).innerHTML=\'<div id="sc" style="height:100px;overflow:auto"><div style="height:2000px">long</div></div>\'}})</script>';
test("MP-10: review #941-2 scrolling inside an open shadow root reaches every viewer (page script, another viewer's scroll_to)", () => mirrored(shadowScroller, async ({ next, evaluate, subscribe }) => {
  const a = { next }, b = await subscribe();
  const snapA = await a.next(), snapB = await b.next();
  const scroller = snapshot => elements(snapshot).find(([, , attrs]) => attrs.id === "sc")?.[0];
  const [idA, idB] = [scroller(snapA), scroller(snapB)];
  assert(idA && idB, "MP-10: the shadow scroller is mirrored");
  const scrolls = async (viewer, id, y) => { const seen = []; for (let i = 0; i < 4 && !seen.some(s => s[1] === y); i++) seen.push(...(await viewer.next(1000)).ops.filter(op => op.op === "scroll" && op.id === id).map(op => op.scroll)); return seen; };
  await evaluate("document.querySelector('x-s').shadowRoot.getElementById('sc').scrollTop=300;true");
  assert.deepEqual(await scrolls(a, idA, 300), [[0, 300]], "MP-10: viewer A follows the page's shadow scroll");
  assert.deepEqual(await scrolls(b, idB, 300), [[0, 300]], "MP-10: viewer B follows the page's shadow scroll");
  await b.input((await b.next(0)).sequence, { kind: "scroll_to", node_id: idB, x: 0, y: 600 });
  assert.deepEqual(await scrolls(a, idA, 600), [[0, 600]], "MP-10: viewer A follows viewer B's shadow scroll");
}));

test("MP-08: review #941-3 focus inside an attached cross-origin frame names the frame's leaf (focus, native Tab, programmatic, leaving)", () => mirrored(
  '<input id="top"><iframe src="http://localhost:PORT/two" style="width:300px;height:100px"></iframe>', async ({ next, evaluate, input }) => {
    await new Promise(resolve => setTimeout(resolve, 800));
    const snapshot = await next();
    const id = name => elements(snapshot).find(([, , attrs]) => attrs.id === name)?.[0];
    const [a, b, top] = [id("a"), id("b"), id("top")];
    assert(a && b && Number(a.slice(1)) >= 1e9, "MP-10: the frame's inputs are mirrored");
    let focused = snapshot.focused, sequence = snapshot.sequence;
    const focusOf = async want => { for (let i = 0; i < 4 && focused !== want; i++) { const packet = await next(1000); sequence = packet.sequence; if (Object.hasOwn(packet, "focused")) focused = packet.focused; } return focused; };
    await input(sequence, { kind: "focus", node_id: a });
    assert.equal(await focusOf(a), a, "MP-08: the viewer is told the child field has focus, not the iframe");
    await input(sequence, { kind: "key", key: "Tab" });
    assert.equal(await focusOf(b), b, "MP-08: native Tab inside the frame moves the viewer's focus");
    await evaluate("frames[0].postMessage('a','*');true");
    assert.equal(await focusOf(a), a, "MP-08: programmatic focus inside the frame reaches the viewer");
    await evaluate("document.querySelector('#top').focus();true");
    assert.equal(await focusOf(top), top, "MP-08: focus leaving the frame reaches the viewer");
  }, { "/two": { type: "text/html", body: '<!doctype html><input id="a"><input id="b"><script>onmessage=e=>document.getElementById(e.data).focus()</script>' } }));

// browserfidelity r14 (F7): the viewer draws a focus ring only where the page's browser does. A mouse press focuses
// without one, a key (also one after the press, which moves no focus) turns it on; inside a cross-origin frame too.
test("MP-08: the header says whether the page's focus draws its ring (:focus-visible): a press no, a key yes, in a frame too", () => mirrored(
  '<button id="one" style="width:120px;height:30px">one</button><button id="two">two</button><iframe src="http://localhost:PORT/inner" style="width:300px;height:100px"></iframe>', async ({ next, input }) => {
    await new Promise(resolve => setTimeout(resolve, 800));
    const snapshot = await next();
    const id = name => elements(snapshot).find(([, , attrs]) => attrs.id === name)?.[0];
    const [one, two, three] = [id("one"), id("two"), id("three")];
    assert(three && Number(three.slice(1)) >= 1e9, "MP-10: the frame's button is mirrored");
    assert.equal(snapshot.focus_visible, false, "MP-08: nothing focused draws no ring");
    let focused = snapshot.focused, ring = snapshot.focus_visible, sequence = snapshot.sequence;
    const stateOf = async want => { for (let i = 0; i < 6 && JSON.stringify([focused, ring]) !== JSON.stringify(want); i++) { const packet = await next(1000); sequence = packet.sequence; if (Object.hasOwn(packet, "focused")) focused = packet.focused; if (Object.hasOwn(packet, "focus_visible")) ring = packet.focus_visible; } return [focused, ring]; };
    await input(sequence, { kind: "click", node_id: one, x: 10, y: 10 });
    assert.deepEqual(await stateOf([one, false]), [one, false], "MP-08: a mouse press focuses the button without a ring");
    await input(sequence, { kind: "key", key: "ArrowDown" });
    assert.deepEqual(await stateOf([one, true]), [one, true], "MP-08: a key after the press turns the ring on without moving the focus");
    await input(sequence, { kind: "key", key: "Tab" });
    assert.deepEqual(await stateOf([two, true]), [two, true], "MP-08: Tab moves the focus with its ring");
    await input(sequence, { kind: "click", node_id: three, x: 10, y: 10 });
    assert.deepEqual(await stateOf([three, false]), [three, false], "MP-08: a press inside the frame focuses its button without a ring");
    await input(sequence, { kind: "key", key: "ArrowDown" });
    assert.deepEqual(await stateOf([three, true]), [three, true], "MP-08: a key inside the frame turns its ring on");
  }, { "/inner": { type: "text/html", body: '<!doctype html><button id="three" style="width:120px;height:30px">three</button>' } }));

// browserfidelity r18 (Y3-C1a): a page whose own script takes the wheel (a smooth-scroll or full-page library: a non-passive
// wheel listener on window, document, html or body) must get every wheel; the header says so, and stops saying so when it goes.
test("Y3-C1a: the header says whether the page's own script takes the wheel, on a snapshot and after the page changes it", () => mirrored(
  '<div id="a" style="height:3000px">a</div><script>window.take = e => e.preventDefault(); window.count = () => {}</script>', async ({ next, evaluate, input }) => {
    await new Promise(resolve => setTimeout(resolve, 800));
    const snapshot = await next();
    assert.equal(snapshot.page_wheel, false, "Y3-C1a: a page without wheel listeners scrolls in the viewer");
    let wheel = snapshot.page_wheel;
    const over = elements(snapshot).find(([, , attrs]) => attrs.id === "a")[0];
    const after = async (script, want) => {
      await evaluate(`${script}; document.getElementById('a').textContent = String(Math.random())`);
      const end = Date.now() + 4000;
      while (wheel !== want && Date.now() < end) { await input(snapshot.sequence, { kind: "move", node_id: over, x: 20, y: 10 }); const packet = await next(1000); if (Object.hasOwn(packet, "page_wheel")) wheel = packet.page_wheel; }
      return wheel;
    };
    assert.equal(await after("addEventListener('wheel', take, { passive: false })", true), true, "Y3-C1a: a non-passive window listener added later takes the wheel");
    assert.equal(await after("removeEventListener('wheel', take, { passive: false })", false), false, "Y3-C1a: removing it gives the wheel back to the viewer");
    assert.equal(await after("document.addEventListener('wheel', count, { passive: true }); document.body.addEventListener('wheel', count)", false), false, "Y3-C1a: passive listeners (root listeners are passive by default) never take it");
    assert.equal(await after("document.getElementById('a').addEventListener('wheel', take, { passive: false })", false), false, "Y3-C1a: an inner element's listener does not take the document's wheel");
    assert.equal(await after("document.body.addEventListener('mousewheel', take, { passive: false })", true), true, "Y3-C1a: a non-passive mousewheel listener on body takes it");
    assert.equal(await after("document.body.removeEventListener('mousewheel', take, { passive: false }); document.documentElement.addEventListener('wheel', take, { passive: false })", true), true, "Y3-C1a: so does one on html");
    assert.equal((await next(0, true)).page_wheel, true, "Y3-C1a: a snapshot carries it");
  }));

// A first copy of a busy page goes out before the page has answered who takes the wheel. Until then the view scrolls its own
// copy; that position holds on a page that takes the wheel itself, and the next step goes on from it.
test("Y3-C1a: a scroll made before the wheel answer is in reaches its place, and the page's own steps go on from there", () => mirrored(
  `<div id="a" style="height:3000px">a</div><script>addEventListener('wheel', event => { event.preventDefault(); scrollBy(0, event.deltaY); }, { passive: false });
addEventListener('load', () => { const until = Date.now() + 4000; (function busy() { for (const end = performance.now() + 150; performance.now() < end;); if (Date.now() < until) setTimeout(busy); })(); })</script>`, async ({ next, evaluate, input }) => {
    let packet = await next(0, true), wheel = packet.page_wheel, { sequence } = packet; const [node] = elements(packet).find(([, , attrs]) => attrs.id === "a");
    await input(sequence, { kind: "scroll_to", node_id: null, x: 0, y: 360 });
    for (const end = Date.now() + 6000; wheel !== true && Date.now() < end;) { packet = await next(1000); if (Object.hasOwn(packet, "page_wheel")) wheel = packet.page_wheel; if (Object.hasOwn(packet, "scroll")) assert.deepEqual(packet.scroll, [0, 360]); ({ sequence } = packet); }
    assert.equal(wheel, true); assert.equal(await evaluate("scrollY"), 360, "the view's position reached the page");
    await input(sequence, { kind: "scroll", node_id: node, x: 40, y: 100, delta_x: 0, delta_y: 120 });
    for (let i = 0; i < 80 && await evaluate("scrollY") === 360; i++) await settle(25);
    assert.equal(await evaluate("scrollY"), 480, "the page's own step goes on from there");
  }));

// Y3-C1a review: adding or removing a wheel listener changes no DOM; a page that sets its handler up later (a timer, no
// mutation) or drops it is asked again while a mouse moves over it, so the header follows within a few seconds.
test("Y3-C1a: a wheel listener added or removed without any DOM change still reaches the header", () => mirrored(
  '<div id="a" style="height:3000px">a</div><script>window.take = e => e.preventDefault()</script>', async ({ next, evaluate, input }) => {
    await new Promise(resolve => setTimeout(resolve, 800));
    const snapshot = await next(), over = elements(snapshot).find(([, , attrs]) => attrs.id === "a")[0];
    let wheel = snapshot.page_wheel;
    assert.equal(wheel, false);
    const after = async (script, want) => {
      await evaluate(script);
      const end = Date.now() + 6000;
      while (wheel !== want && Date.now() < end) { await input(snapshot.sequence, { kind: "move", node_id: over, x: 20, y: 10 }); const packet = await next(1000); if (Object.hasOwn(packet, "page_wheel")) wheel = packet.page_wheel; }
      return wheel;
    };
    assert.equal(await after("addEventListener('wheel', take, { passive: false })", true), true, "a listener added with no mutation takes the wheel");
    assert.equal(await after("removeEventListener('wheel', take, { passive: false })", false), false, "removing it with no mutation gives the wheel back");
  }));

// Row 2271 (YouTube on the phone): the wheel question goes over the pipe that also carries the page's video, every one to two
// seconds. Chrome must not add the source text of every listener function to the answer.
test("row 2271: the wheel question over a page with many large listener functions gets a small answer and still finds its element", () => mirrored(
  `<div id="map" style="height:300px">map</div><script>const text = "x".repeat(4000); for (let i = 0; i < 300; i++) { const b = document.body.appendChild(document.createElement("i")); b.addEventListener("click", new Function("/*" + i + text + "*/")); }
  document.getElementById("map").addEventListener("wheel", e => e.preventDefault(), { passive: false });</script>`, async ({ next, host, subscription_id }) => {
    const connection = await host.browser.ensureConnection(), send = connection.send, answers = [];
    connection.send = async function (method, ...rest) { const reply = await send.call(this, method, ...rest); if (method === "DOMDebugger.getEventListeners") answers.push({ listeners: reply.listeners.length, bytes: JSON.stringify(reply).length }); return reply; };
    try {
      await next(0, true);
      for (const end = Date.now() + 5000; Date.now() < end && !answers.some(a => a.listeners > 300);) await next(300);
      const whole = answers.filter(a => a.listeners > 300);
      assert(whole.length, `the whole page was asked (${JSON.stringify(answers)})`);
      assert(Math.max(...whole.map(a => a.bytes)) < 200 * 1024, `301 listeners with 4 KB of source each answer without their source (${JSON.stringify(whole)})`);
      const stream = host.mirror.streams.get(subscription_id);
      for (const end = Date.now() + 5000; Date.now() < end && stream.wheelNodes?.size !== 1;) await next(300);
      assert.equal(stream.wheelNodes?.size, 1, "the one element that takes the wheel is still found"); assert.equal(stream.pageWheel, false);
    } finally { connection.send = send; }
  }));

// Row 2271: nobody at the mouse, nothing asked, however much the page changes. A page that takes the wheel while the mouse rests
// on it is found with the first step of the next scroll; the time until the viewer knows is printed.
const wheelQuestions = async host => {
  const connection = await host.browser.ensureConnection(), send = connection.send, seen = { asked: 0, stop: () => { connection.send = send; } };
  connection.send = function (method, params, ...rest) { if (method === "Runtime.evaluate" && params.expression === "globalThis") seen.asked++; return send.call(this, method, params, ...rest); };
  return seen;
};
test("row 2271: a changing page is not asked about the wheel until the mouse moves or scrolls, and then the viewer soon knows", () => mirrored(
  '<div id="a" style="height:3000px">a</div><script>window.take = e => e.preventDefault(); setInterval(() => { document.getElementById("a").title = String(Math.random()); }, 100)</script>', async ({ next, evaluate, host, input }) => {
    await new Promise(resolve => setTimeout(resolve, 800));
    const snapshot = await next(0, true), over = elements(snapshot).find(([, , attrs]) => attrs.id === "a")[0], root = `n${snapshot.nodes[0][0]}`;
    const seen = await wheelQuestions(host), rest = async ms => { for (const end = Date.now() + ms; Date.now() < end;) await next(200); };
    try {
      await rest(500); seen.asked = 0; await rest(5000);
      assert.equal(seen.asked, 0, "five seconds of a changing page with nobody at the mouse");
      const packet = await next(200); await input(packet.sequence, { kind: "scroll_to", node_id: root, x: 0, y: 20 }); await rest(1500);
      assert.equal(seen.asked, 0, "a finger's scroll (no mouse was ever here)");
      await input(snapshot.sequence, { kind: "move", node_id: over, x: 20, y: 60 }); await rest(300);
      assert.equal(seen.asked, 1, "the mouse asks once");
      await evaluate("addEventListener('wheel', take, { passive: false })"); await rest(2500);
      assert.equal(seen.asked, 1, "a resting mouse does not");
      const from = Date.now(); let knew = null; await input((await next(0)).sequence, { kind: "scroll_to", node_id: root, x: 0, y: 40 });
      while (knew === null && Date.now() < from + 4000) if ((await next(200)).page_wheel === true) knew = Date.now() - from;
      console.log(`the viewer knew of the page's wheel handler after ${knew} ms`);
      assert(knew !== null && knew < 1000, `the first step of a scroll finds the page's own wheel handler (${knew} ms)`);
    } finally { seen.stop(); }
  }));
test("row 2271: a map and an inner list that take the wheel are marked for the viewer, also when the page puts new ones in place under a resting mouse", () => mirrored(
  '<div id="box"><canvas id="map" width="300" height="200"></canvas><ul id="list" style="height:100px;overflow:auto"><li style="height:900px">one</li></ul></div><p style="height:3000px">text</p><script>window.arm = () => { for (const id of ["map", "list"]) document.getElementById(id).addEventListener("wheel", e => e.preventDefault(), { passive: false }); }; arm()</script>', async ({ next, evaluate, input, host, subscription_id }) => {
    await new Promise(resolve => setTimeout(resolve, 800));
    const snapshot = await next(0, true), at = tag => elements(snapshot).find(([, t]) => t === tag)[0], text = at("p");
    const sent = () => [...host.mirror.streams.get(subscription_id).sentWheelNodes ?? []]; let last = snapshot.sequence;
    const rest = async (ms, done = () => false) => { for (const end = Date.now() + ms; Date.now() < end && !done();) last = (await next(200)).sequence; };
    await rest(3000, () => sent().length === 2);
    const old = sent(); assert(old.length === 2 && old.includes(at("ul")), `map and list are marked with the first copy, before any mouse (${old})`);
    await input(last, { kind: "move", node_id: text, x: 20, y: 10 }); await rest(1200);
    await evaluate('document.getElementById("box").innerHTML = document.getElementById("box").innerHTML; arm()'); await rest(1200);
    const fresh = () => { const now = sent(); return now.length === 2 && !now.some(id => old.includes(id)); };
    const early = fresh(), from = Date.now(); await input(last, { kind: "move", node_id: text, x: 21, y: 11 }); await rest(4000, fresh);
    console.log(`the new map and list were marked ${Date.now() - from} ms after the mouse moved${early ? " (already before)" : ""}`);
    assert(fresh(), "the new map and list are marked once the mouse moves");
  }));

// browserfidelity r19 W0-T1 (tldraw): icons drawn as CSS masks into an "SVG stack" by fragment (only the :target element
// shows). The viewer has the bytes without the fragment, so each fragment's resource pins its own element.
test("W0-T1: an SVG stack named by fragment arrives with its own element shown, per fragment", () => mirrored(
  '<div style="width:30px;height:30px;background:#000;mask:url(/s/stack.svg#b)"></div><div style="width:30px;height:30px;background-image:url(/s/stack.svg#a)"></div>', async ({ next }) => {
    await new Promise(resolve => setTimeout(resolve, 800));
    const delivered = [...(await next()).resources];
    const svg = () => delivered.filter(r => r.mime_type === "image/svg+xml" && r.data_base64).map(r => Buffer.from(r.data_base64, "base64").toString());
    for (let i = 0; i < 6 && svg().length < 2; i++) delivered.push(...(await next(1000)).resources);
    const texts = svg();
    assert(texts.some(t => t.includes('svg>[id][id="b"]{display:inline}')), `W0-T1: the mask's resource shows #b (${texts.map(t => t.slice(0, 160))})`);
    assert(texts.some(t => t.includes('svg>[id][id="a"]{display:inline}')), "W0-T1: the background's resource shows #a (the file loaded once, under the mask's fragment)");
  }, { "/s/stack.svg": { type: "image/svg+xml", body: '<svg xmlns="http://www.w3.org/2000/svg" width="30" height="30"><style>svg>[id]{display:none}svg>[id]:target{display:inline}</style><circle id="a" cx="15" cy="15" r="12"/><rect id="b" width="30" height="30"/></svg>' } }));
// browserfidelity r19 Y3-R1 (6thsense, tensr): the viewer moved its copy the page's own way (smooth); the kernel page must be
// where the viewer is as soon as the input is done, or its start position comes back to the viewer as the page's.
test("Y3-R1: the kernel page lands where the viewer scrolled at once, whatever scroll-behavior the page asks for", () => mirrored(
  '<style>html{scroll-behavior:smooth}</style><div style="height:6000px">a</div>', async ({ next, input, evaluate }) => {
    const snapshot = await next();
    await input(snapshot.sequence, { kind: "scroll_to", node_id: null, x: 0, y: 1200 });
    assert.equal(await evaluate("scrollY"), 1200, "Y3-R1: the page stands at the viewer's position when the scroll input is done");
  }));

// browserfidelity r19 (F5, tldraw): faces a page makes by script (new FontFace + document.fonts.add) have no stylesheet rule;
// the mirror carries them as @font-face rules of the document's last adopted sheet, from a URL or from bytes, and the page
// still sees Chromium's own FontFace and FontFaceSet.
test("F5: faces the page makes by script reach the viewer as @font-face rules, and FontFace still looks native to the page", () => mirrored(
  `<p style="font-family:JsUrl">a</p><p style="font-family:JsBytes">b</p><script>
    document.fonts.add(new FontFace("JsUrl", "url(/f/u.woff2) format('woff2')", { weight: "700", style: "italic" }));
    document.fonts.add(new FontFace("JsBytes", new Uint8Array([119, 79, 70, 50, 1, 2, 3, 4]).buffer));
    const gone = new FontFace("Gone", "url(/f/g.woff2)"); document.fonts.add(gone); document.fonts.delete(gone);
    new FontFace("NotAdded", "url(/f/n.woff2)");
  </script>`, async ({ next, evaluate }) => {
    await new Promise(resolve => setTimeout(resolve, 800));
    const fontsCss = packet => JSON.stringify([packet.nodes ?? [], packet.ops.filter(op => op.op === "adopted")]); // snapshot records are compact: their text is searched
    const css = fontsCss(await next());
    assert.match(css, /@font-face ?\{[^}]*font-family: ?\\?"JsUrl\\?"[^}]*\}/, `F5: the face made from a URL (${css.slice(0, 1500)})`);
    assert.match(css, /@font-face ?\{[^}]*JsUrl[^}]*font-style: ?italic[^}]*font-weight: ?700/, "F5: with its descriptors");
    assert.match(css, /@font-face ?\{[^}]*JsBytes[^}]*\}/, "F5: the face made from bytes");
    assert.doesNotMatch(css, /Gone|NotAdded/, "F5: a face deleted from the set, or never added, is not carried");
    await evaluate(`document.fonts.add(new FontFace("Later", "url(/f/l.woff2)")); document.body.append("c")`);
    let later = "";
    for (let i = 0; i < 8 && !later.includes("Later"); i++) later = fontsCss(await next(1000));
    assert.match(later, /@font-face ?\{[^}]*Later/, "F5: a face added later reaches the viewer as a change of the document's sheets");
    const identity = await evaluate(`(() => { class Sub extends FontFace {} const face = new FontFace("x", "url(/f/x.woff2)"), d = Object.getOwnPropertyDescriptor(window, "FontFace");
      return { source: FontFace.toString(), call: Function.prototype.toString.call(FontFace), name: FontFace.name, length: FontFace.length, instance: face instanceof FontFace,
        proto: Object.getPrototypeOf(face) === FontFace.prototype, ctor: FontFace.prototype.constructor === FontFace, sub: new Sub("y", "url(/f/y.woff2)") instanceof Sub,
        flags: [d.writable, d.enumerable, d.configurable], add: [document.fonts.add.toString(), document.fonts.add.name, document.fonts.add.length, Object.hasOwn(document.fonts.add, "prototype")],
        deleteSource: document.fonts.delete.toString(), toStringSource: Function.prototype.toString.toString(), binding: "__charioxScriptFonts" in window,
        detect: "FontFace" in window && typeof FontFace === "function" && typeof document.fonts.check === "function", plain: (() => { try { FontFace("z", "url(a)"); return "called"; } catch (e) { return e.constructor.name; } })() }; })()`);
    assert.deepEqual(identity, { source: "function FontFace() { [native code] }", call: "function FontFace() { [native code] }", name: "FontFace", length: 2, instance: true, proto: true, ctor: true, sub: true,
      flags: [true, false, true], add: ["function add() { [native code] }", "add", 1, false], deleteSource: "function delete() { [native code] }", toStringSource: "function toString() { [native code] }",
      binding: false, detect: true, plain: "TypeError" }, "F5: the page sees Chromium's own shapes");
  }, { "/f/u.woff2": { type: "font/woff2", body: "wOF2" + "\u0001".repeat(60) }, "/f/l.woff2": { type: "font/woff2", body: "wOF2" + "\u0001".repeat(60) } }));

// #1617 review: a face's src can be a data: URL (its ';' and ',' sit inside the URL), and a page can change a face's descriptors
// after it is in the set, with no other set operation; the viewer's rule follows both.
const scriptFontsCss = packet => JSON.stringify([packet.nodes ?? [], packet.ops.filter(op => op.op === "adopted")]);
// #1617 review 2: a face's metric overrides (ascent, descent, line gap, size adjust) set the baseline and line height the page
// shows; the viewer's rule carries them, including a change made after the face is in the set.
test("F5-R2: a script-made face carries its metric overrides, also when changed later", () => mirrored(
  `<p style="font-family:Metric">a</p><script>
    window.face = new FontFace("Metric", "url(/f/u.woff2) format('woff2')", { ascentOverride: "90%", descentOverride: "10%", lineGapOverride: "0%", sizeAdjust: "110%" }); document.fonts.add(face);
  </script>`, async ({ next, evaluate }) => {
    await new Promise(resolve => setTimeout(resolve, 800));
    const css = scriptFontsCss(await next());
    assert.match(css, /@font-face ?\{[^}]*Metric[^}]*ascent-override: ?90%[^}]*descent-override: ?10%[^}]*line-gap-override: ?0%[^}]*size-adjust: ?110%/, `F5: the overrides travel (${css.slice(0, 1200)})`);
    await evaluate(`face.lineGapOverride = "5%"`);
    let later = "";
    for (let i = 0; i < 8 && !/line-gap-override: ?5%/.test(later); i++) later = scriptFontsCss(await next(1000));
    assert.match(later, /@font-face ?\{[^}]*Metric[^}]*line-gap-override: ?5%/, "F5: a later override change reaches the viewer");
  }, { "/f/u.woff2": { type: "font/woff2", body: "wOF2" + "\u0001".repeat(60) } }));

test("F5-R1a: a script-made face from a data: URL reaches the viewer", () => mirrored(
  `<p style="font-family:Embedded">a</p><script>
    document.fonts.add(new FontFace("Embedded", "url(data:font/woff2;base64,d09GMgABAAAAAA==) format('woff2')"));
  </script>`, async ({ next }) => {
    await new Promise(resolve => setTimeout(resolve, 800));
    const css = scriptFontsCss(await next());
    assert.match(css, /@font-face ?\{[^}]*Embedded[^}]*src: ?url\([^}]*format\(\\?"woff2\\?"\)/, `F5-R1a: the face made from a data: URL (${css.slice(0, 1500)})`);
  }));

test("Row 1449: an element keeps its style when the pictures written into it make it longer than 64 KB (atlassian.com)", () => mirrored(
  `<h1 id="big">heading</h1><script>
    const picture = shade => 'url("data:image/svg+xml,' + encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg"><desc>' + 'x'.repeat(40000) + '</desc><rect width="9" height="9" fill="' + shade + '"/></svg>') + '")';
    document.getElementById("big").setAttribute("style", "--align:center;text-align:var(--align);--one:" + picture("#010203") + ";--two:" + picture("#040506") + ";background:var(--two)");
  </script>`, async ({ next, evaluate }) => {
    await new Promise(resolve => setTimeout(resolve, 500));
    const first = await next(), text = JSON.stringify([...first.ops, ...first.nodes]);
    assert.match(text, /--align: ?center/, "the heading's style arrives");
    assert(text.length < 20000, `its pictures travel as resources, not in it (${text.length})`);
    await evaluate(`setTimeout(() => document.getElementById("big").style.setProperty("--align", "right"), 0)`);
    let later = "";
    for (let i = 0; i < 6 && !/--align: ?right/.test(later); i++) later = JSON.stringify((await next(1000)).ops);
    assert.match(later, /--align: ?right/, "and so does a change of it");
  }));

test("F5-R1b: a script-made face whose descriptors change later reaches the viewer as changed; the setters look native", () => mirrored(
  `<p style="font-family:Renamed">b</p><script>
    window.moving = new FontFace("Moving", "url(/f/m.woff2)", { weight: "700" }); document.fonts.add(window.moving);
  </script>`, async ({ next, evaluate }) => {
    await new Promise(resolve => setTimeout(resolve, 800));
    assert.match(scriptFontsCss(await next()), /@font-face ?\{[^}]*Moving[^}]*font-weight: ?700/, "F5-R1b: the face before its change");
    await evaluate(`setTimeout(() => { window.moving.family = "Renamed"; window.moving.weight = "300"; }, 0)`);
    let later = "";
    for (let i = 0; i < 8 && !/Renamed/.test(later); i++) later = scriptFontsCss(await next(1000));
    assert.match(later, /@font-face ?\{[^}]*Renamed[^}]*font-weight: ?300/, `F5-R1b: the face's new family and weight reach the viewer (${later.slice(0, 800)})`);
    assert.doesNotMatch(later, /Moving/, "F5-R1b: the old family is gone");
    const setter = await evaluate(`(() => { const d = Object.getOwnPropertyDescriptor(FontFace.prototype, "family"), set = d.set; return [set.toString(), set.name, set.length, Object.hasOwn(set, "prototype"), Function.prototype.toString.call(set), d.enumerable, d.configurable, d.get.name]; })()`);
    assert.deepEqual(setter, ["function set family() { [native code] }", "set family", 1, false, "function set family() { [native code] }", true, true, "get family"], "F5-R1b: the descriptor setters look native");
  }, { "/f/m.woff2": { type: "font/woff2", body: "wOF2" + "\u0001".repeat(60) } }));

test("Row 1449: script-made FontFace preserves variationSettings, variant, and live width/variationSettings setter updates", () => mirrored(
  `<p style="font-family:VarFace">v</p><script>
    window.vf = new FontFace("VarFace", "url(/f/v.woff2) format('woff2')", { variationSettings: '"wght" 600', variant: "small-caps" });
    document.fonts.add(window.vf);
  </script>`, async ({ next, evaluate }) => {
    await new Promise(resolve => setTimeout(resolve, 800));
    const initial = scriptFontsCss(await next());
    assert.match(initial, /@font-face ?\{[^}]*VarFace[^}]*font-variation-settings: ?\\?"wght\\?" 600/, `initial variationSettings (${initial.slice(0, 800)})`);
    assert.match(initial, /@font-face ?\{[^}]*VarFace[^}]*font-variant: ?small-caps/, `initial variant (${initial.slice(0, 800)})`);
    await evaluate(`setTimeout(() => { window.vf.variationSettings = '"wght" 800'; window.vf.width = '75%'; }, 0)`);
    let later = "";
    for (let i = 0; i < 10 && !/800/.test(later); i++) later = scriptFontsCss(await next(1000).catch(() => ({})));
    assert.match(later, /@font-face ?\{[^}]*VarFace[^}]*font-variation-settings: ?\\?"wght\\?" 800/, `updated variationSettings (${later.slice(0, 800)})`);
    assert.match(later, /@font-face ?\{[^}]*VarFace[^}]*font-stretch: ?75%/, `updated width->stretch (${later.slice(0, 800)})`);
  }, { "/f/v.woff2": { type: "font/woff2", body: "wOF2" + "\u0001".repeat(60) } }));

test("MP-10: review #941-4 a CDP-read cross-origin sheet keeps its already-loaded imports (own base, media condition, images and fonts)", () => mirrored(
  '<link rel="stylesheet" href="http://localhost:PORT/cdn/main.css"><div class="x" style="width:20px;height:20px">a</div>', async ({ next }) => {
    await new Promise(resolve => setTimeout(resolve, 800));
    const snapshot = await next(), delivered = [...snapshot.resources];
    const css = JSON.stringify([...snapshot.ops, ...snapshot.nodes]);
    assert.match(css, /rgb\(1, 1, 1\)/, "MP-10: the importing sheet's own rules");
    assert.match(css, /@media screen ?\{[^{}]*(?:\{[^{}]*\}[^{}]*)*\.x ?\{[^}]*rgb\(3, 1, 4\)/, `MP-10: the imported rules under their media condition (${css.slice(0, 2000)})`);
    const image = () => delivered.some(r => Buffer.from(r.data_base64, "base64").toString().includes("#030104")), font = () => delivered.some(r => r.mime_type === "font/woff2");
    for (let i = 0; i < 6 && !(image() && font()); i++) delivered.push(...(await next(1000)).resources);
    assert(image(), `MP-10: the imported sheet's image (own base) arrived (${delivered.map(r => r.key)})`);
    assert(font(), `MP-10: the imported sheet's font (own base) arrived (${delivered.map(r => r.mime_type)})`);
  }, {
    "/cdn/main.css": { type: "text/css", body: '@import url("../themes/theme.css") screen;\n.y{color:rgb(1,1,1)}' },
    "/themes/theme.css": { type: "text/css", body: '@font-face{font-family:T;src:url(t.woff2) format("woff2")}.x{background-image:url(icon.svg);font-family:T;color:rgb(3,1,4)}' },
    "/themes/t.woff2": { type: "font/woff2", headers: { "Access-Control-Allow-Origin": "*" }, body: "wOF2" + "\u0001".repeat(60) },
    "/themes/icon.svg": { type: "image/svg+xml", body: svg("#030104") },
  }));

test("Row 1449: CDP-read cross-origin sheet inlines minified @charset/@import strings and packed layer/supports/media conditions", () => mirrored(
  '<link rel="stylesheet" href="http://localhost:PORT/cdn/min.css"><div class="m">ok</div>', async ({ next }) => {
    await new Promise(resolve => setTimeout(resolve, 600));
    const snapshot = await next();
    const css = JSON.stringify([...snapshot.ops, ...snapshot.nodes]);
    assert.match(css, /rgb\(7, 8, 9\)/, `importing minified sheet own rules (${css.slice(0, 1200)})`);
    assert.match(css, /rgb\(11, 22, 33\)/, `minified @import"..." under packed layer/supports/media must be inlined (${css.slice(0, 1200)})`);
  }, {
    "/cdn/min.css": { type: "text/css", body: '@charset"utf-8";@layer base;@import"../themes/packed.css"layer(base)supports(display:grid)(min-width:1px);.y{color:rgb(7,8,9)}' },
    "/themes/packed.css": { type: "text/css", body: '.m{color:rgb(11,22,33)}' },
  }));

test("MP-10: review #941-5 property-only changes of controls beyond the first reconciliation batch reach the viewer; unchanged ones stay silent", () => mirrored(
  '<button id="f">f</button>' + Array.from({ length: 2100 }, (_, i) => `<input type="checkbox" id="c${i}">`).join(""), async ({ next, evaluate }) => {
    const snapshot = await next();
    const late = elements(snapshot).find(([, , attrs]) => attrs.id === "c2050")[0];
    await evaluate("document.querySelector('#f').focus();document.querySelector('#c2050').checked=true;true");
    const forms = []; for (let i = 0; i < 4 && !forms.length; i++) forms.push(...(await next(1900)).ops.filter(op => op.op === "form"));
    assert.deepEqual(forms.map(op => [op.id, op.form]), [[late, { checked: true }]]);
    for (let i = 0; i < 2; i++) assert.deepEqual((await next(1900)).ops.filter(op => op.op === "form"), [], "MP-10: unchanged controls stay silent");
  }));

test("MP-08: review #941-2 Shift+Arrow/Home/End extend the kernel selection, so typing replaces the range (input and textarea)", () => mirrored(
  '<input id="i" value="hello world"><textarea id="t">one two\nthree</textarea>', async ({ next, evaluate, input }) => {
    await next();
    for (const [selector, keys, typed, expected] of [["#i", ["Shift+ArrowLeft", "Shift+ArrowLeft", "Shift+ArrowLeft", "Shift+ArrowLeft", "Shift+ArrowLeft"], "there", "hello there"], ["#i", ["Home", "Shift+End"], "new", "new"], ["#t", ["Shift+ArrowUp", "Shift+Home"], "1", "1"], ["#t", ["Shift+ArrowLeft", "Shift+Home", "Shift+ArrowRight"], "ab", "1ab"]]) {
      await evaluate(`(()=>{const e=document.querySelector(${JSON.stringify(selector)});e.focus();e.setSelectionRange(e.value.length,e.value.length);return true})()`);
      const focused = await next(600);
      for (const key of keys) await input(focused.sequence, { kind: "key", key });
      await input(focused.sequence, { kind: "text", text: typed });
      assert.equal(await evaluate(`document.querySelector(${JSON.stringify(selector)}).value`), expected, `MP-08: ${keys.join(" ")} then "${typed}"`);
    }
  }));

// The mirrored sheets in document order (snapshot style records, then css ops replacing their text),
// and the colors they give `ids` in a fresh document of the source browser, beside the source's own.
const mirroredCss = packets => { const css = new Map(); for (const packet of packets) { let id = 0; for (const row of packet.nodes ?? []) { id += row[0]; if (row[2] === "style") css.set(`n${id}`, row[4]?.css ?? ""); } for (const op of packet.ops) if (op.op === "css") css.set(op.id, op.css); } return [...css.values()].join("\n"); };
const colors = async (evaluate, ids, css) => {
  const read = `${JSON.stringify(ids)}.map(id=>getComputedStyle(d.getElementById(id)).color)`;
  const source = await evaluate(`(()=>{const d=document;return ${read}})()`);
  const mirror = await evaluate(`new Promise(resolve=>{const f=document.createElement("iframe");f.srcdoc="<!doctype html>"+${JSON.stringify(ids.map(id => `<p id="${id}">${id}</p>`).join(""))};f.onload=()=>{const d=f.contentDocument,s=d.createElement("style");s.textContent=${JSON.stringify(css)};d.head.append(s);resolve(${read});f.remove()};document.body.append(f)})`);
  return { source, mirror };
};
const layered = '<link rel="stylesheet" href="/css/main.css"><p id="q">q</p><p id="r">r</p><p id="s">s</p><p id="u">u</p>';
const layeredSheets = (prefix = "") => ({
  [`${prefix}/css/main.css`]: { type: "text/css", headers: { "Access-Control-Allow-Origin": "*" }, body: '@import url("t/theme.css") layer(theme);\n@import url("t/anon.css") layer;\n@import url("t/sup.css") layer(x.y) supports(display: grid) screen;\np{color:rgb(0, 0, 255)}' },
  [`${prefix}/css/t/theme.css`]: { type: "text/css", headers: { "Access-Control-Allow-Origin": "*" }, body: "#q{color:rgb(255, 0, 0)}" },
  [`${prefix}/css/t/anon.css`]: { type: "text/css", headers: { "Access-Control-Allow-Origin": "*" }, body: "#r{color:rgb(255, 0, 0)}" },
  [`${prefix}/css/t/sup.css`]: { type: "text/css", headers: { "Access-Control-Allow-Origin": "*" }, body: "#s{color:rgb(255, 0, 0)}#u{color:rgb(0, 128, 0) !important}" },
});
test("MP-10: review #941-3 readable @import keeps its cascade layer (named, anonymous) and supports/media conditions: viewer colors match the source", () => mirrored(
  layered, async ({ next, evaluate }) => {
    await new Promise(resolve => setTimeout(resolve, 300));
    const { source, mirror } = await colors(evaluate, ["q", "r", "s", "u"], mirroredCss([await next()]));
    assert.deepEqual(source, ["rgb(0, 0, 255)", "rgb(0, 0, 255)", "rgb(0, 0, 255)", "rgb(0, 128, 0)"], "MP-10: the fixture's layered rules lose to the unlayered one");
    assert.deepEqual(mirror, source, "MP-10: the mirrored CSS gives the same colors");
  }, layeredSheets()));

test("MP-10: review #941-4 a CDP-read cross-origin sheet keeps its declared layer order ahead of its imports (and their layers): viewer colors match the source", () => mirrored(
  '<link rel="stylesheet" href="http://localhost:PORT/cdn/main.css"><p id="q">q</p><p id="r">r</p>', async ({ next, evaluate }) => {
    await new Promise(resolve => setTimeout(resolve, 800));
    const packets = [await next()]; for (let i = 0; i < 4 && !mirroredCss(packets).includes("#r"); i++) packets.push(await next(1000));
    const { source, mirror } = await colors(evaluate, ["q", "r"], mirroredCss(packets));
    assert.deepEqual(source, ["rgb(0, 0, 255)", "rgb(0, 128, 0)"], "MP-10: the declared order a, b, c decides (not import order)");
    assert.deepEqual(mirror, source, "MP-10: the mirrored CSS gives the same colors");
  }, {
    "/cdn/main.css": { type: "text/css", body: '@layer a, b;\n@import url("b.css") layer(b);\n@import url("a.css") layer(a);\n@import url("c.css") layer(c);\n@layer d;\n@import url("d.css");' }, // Chrome ignores an @import after a later @layer statement
    "/cdn/d.css": { type: "text/css", body: "#q{color:rgb(255, 0, 0) !important}" },
    "/cdn/a.css": { type: "text/css", body: "#q{color:rgb(255, 0, 0)}#r{color:rgb(255, 0, 0)}" },
    "/cdn/b.css": { type: "text/css", body: "#q{color:rgb(0, 0, 255)}" },
    "/cdn/c.css": { type: "text/css", body: "#r{color:rgb(0, 128, 0)}" },
  }));

test("MP-10: review #941-5 CSSOM sheet.disabled toggles of unreadable cross-origin sheets reach the viewer (disable and enable)", () => mirrored(
  '<link id="a" rel="stylesheet" href="http://localhost:PORT/a.css"><link id="b" rel="stylesheet" href="http://localhost:PORT/b.css" onload="this.sheet.disabled=true"><p>t</p>', async ({ next, evaluate }) => {
    // The sheet disables itself on load, before the stream subscribes and takes its snapshot.
    const snapshot = await next(); let id = 0; const styles = [];
    for (const row of snapshot.nodes) { id += row[0]; if (row[2] === "style") styles.push([`n${id}`, row[3]?.media ?? null]); }
    assert.deepEqual(styles.map(([, media]) => media), [null, "not all"], "MP-10: the snapshot carries the disabled sheet as media=not all");
    await evaluate("document.getElementById('a').sheet.disabled=true;document.getElementById('b').sheet.disabled=false;true");
    const ops = [];
    for (let i = 0; i < 4 && ops.length < 2; i++) ops.push(...(await next(1500)).ops.filter(op => op.op === "attr" && op.name === "media"));
    assert.deepEqual(ops.map(op => [op.id, op.value]).sort(), [[styles[0][0], "not all"], [styles[1][0], null]].sort());
  }, { "/a.css": { type: "text/css", body: "p{color:rgb(1,2,3)}" }, "/b.css": { type: "text/css", body: "p{background:rgb(4,5,6)}" } }));

// Adopted sheets per root (document, shadow) from snapshot rows and adopted ops; their colors in a fresh document of the source browser.
const adoptedRoots = packet => { const out = new Map(); let id = 0; for (const row of packet.nodes) { id += row[0]; if (row[2] === 1 || row[2] === 2) out.set(`n${id}`, row[4]?.adopted ?? []); } return out; };
const adoptedColors = (evaluate, [documentSheets, shadowSheets]) => evaluate(`new Promise(resolve=>{const f=document.createElement("iframe");f.srcdoc='<!doctype html><p id="d">d</p><div id="h"></div>';f.onload=()=>{const d=f.contentDocument,w=f.contentWindow,sheets=texts=>texts.map(t=>{const s=new w.CSSStyleSheet();s.replaceSync(t);return s}),r=d.getElementById("h").attachShadow({mode:"open"});r.innerHTML="<p>s</p>";d.adoptedStyleSheets=sheets(${JSON.stringify(documentSheets)});r.adoptedStyleSheets=sheets(${JSON.stringify(shadowSheets)});resolve([getComputedStyle(d.getElementById("d")).color,getComputedStyle(r.firstChild).color]);f.remove()};document.body.append(f)})`);
test("MP-10: review #941-3 a disabled adopted stylesheet stays inactive in the viewer (snapshot, disable, enable; document and shadow root): viewer colors match the source", () => mirrored(
  '<p id="d">doc</p><div id="h"></div><script>const mk=t=>{const s=new CSSStyleSheet();s.replaceSync(t);return s};window.base=mk("p{color:rgb(0, 0, 255)}");window.theme=mk("p{color:rgb(255, 0, 0)}");theme.disabled=true;document.adoptedStyleSheets=[base,theme];const r=document.getElementById("h").attachShadow({mode:"open"});r.innerHTML="<p>s</p>";window.ibase=mk("p{color:rgb(0, 128, 0)}");window.itheme=mk("p{color:rgb(255, 0, 0)}");itheme.disabled=true;r.adoptedStyleSheets=[ibase,itheme]</script>', async ({ next, evaluate }) => {
    const roots = adoptedRoots(await next());
    const source = () => evaluate('[getComputedStyle(document.getElementById("d")).color,getComputedStyle(document.getElementById("h").shadowRoot.firstChild).color]');
    assert.deepEqual(await source(), ["rgb(0, 0, 255)", "rgb(0, 128, 0)"]);
    assert.deepEqual(await adoptedColors(evaluate, [...roots.values()]), await source(), "MP-10: sheets disabled before the snapshot are inactive in the viewer");
    // The page enables both themes and disables the shadow root's base sheet.
    await evaluate("theme.disabled=false;ibase.disabled=true;itheme.disabled=false;true");
    const ops = [];
    for (let i = 0; i < 4 && ops.length < 2; i++) ops.push(...(await next(1500)).ops.filter(op => op.op === "adopted"));
    for (const op of ops) roots.set(op.id, op.sheets);
    assert.deepEqual(await source(), ["rgb(255, 0, 0)", "rgb(255, 0, 0)"]);
    assert.deepEqual(await adoptedColors(evaluate, [...roots.values()]), await source(), "MP-10: disable and enable toggles reach the viewer");
  }));

// Compact element rows -> { id, tag, attrs, ...extra } (snapshot nodes or a children op's nodes).
const rows = nodes => { const out = []; let id = 0; for (const row of nodes) { id += row[0]; if (typeof row[2] === "string") out.push({ id: `n${id}`, tag: row[2], attrs: row[3] || {}, ...(row[4] || {}) }); } return out; };
test("MP-10: review #941-2 every selected option of a multiple select reaches the viewer (snapshot, a secondary option changing, replaced options)", () => mirrored(
  '<select id="m" multiple><option>a</option><option selected>b</option><option selected>c</option></select><select id="one"><option>x</option><option>y</option></select><button id="b">b</button>', async ({ next, evaluate }) => {
    const all = rows((await next()).nodes), options = all.filter(r => r.tag === "option");
    assert.deepEqual(options.map(r => r.form?.checked), [false, true, true, undefined, undefined], "MP-10: each option of the multiple select carries its selectedness (single selects need none)");
    // A secondary option is deselected by script while the first selected one stays (value/selectedIndex unchanged).
    await evaluate("document.querySelector('#b').focus();m.options[2].selected=false;true");
    const forms = [];
    for (let i = 0; i < 3 && !forms.length; i++) forms.push(...(await next(1500)).ops.filter(op => op.op === "form"));
    assert.deepEqual(forms.map(op => [op.id, op.form.checked]), [[options[2].id, false]]);
    await evaluate("m.innerHTML='<option>x</option><option selected>y</option><option selected>z</option>';true");
    let children = null;
    for (let i = 0; i < 3 && !children; i++) children = (await next(1500)).ops.find(op => op.op === "children");
    assert.deepEqual(rows(children.nodes).map(r => r.form?.checked), [false, true, true], "MP-10: replaced options carry their selectedness");
  }));

test("MP-08: review #941-1 a text control's own range (select-all, a drag) set through mirror input is replaced by the next text (input and textarea, backward); out-of-range refused", () => mirrored(
  '<input id="i" value="hello world"><textarea id="t">one two\nthree</textarea>', async ({ next, evaluate, input }) => {
    const snapshot = await next(), id = name => elements(snapshot).find(([, , attrs]) => attrs.id === name)[0];
    for (const [name, anchor, focus, direction, typed, expected] of [["i", 0, 11, "forward", "x", "x"], ["t", 13, 4, "backward", "2", "one 2"]]) {
      await evaluate(`(()=>{const e=document.getElementById("${name}");e.focus();e.setSelectionRange(e.value.length,e.value.length);return true})()`);
      const focused = await next(600);
      await input(focused.sequence, { kind: "selection", anchor_id: id(name), anchor_offset: anchor, focus_id: id(name), focus_offset: focus });
      assert.deepEqual(await evaluate(`(e=>[e.selectionStart,e.selectionEnd,e.selectionDirection])(document.getElementById("${name}"))`), [Math.min(anchor, focus), Math.max(anchor, focus), direction]);
      await input(focused.sequence, { kind: "text", text: typed });
      assert.equal(await evaluate(`document.getElementById("${name}").value`), expected, `MP-08: the range of #${name} is replaced`);
    }
    await assert.rejects(input(snapshot.sequence, { kind: "selection", anchor_id: id("t"), anchor_offset: 0, focus_id: id("t"), focus_offset: 99 }), "MP-11: an offset beyond the value is refused");
  }));

test("MP-08: review #320-2 modified deletion keys edit the focused control (Ctrl+Backspace, Ctrl+Delete, line deletion; input and textarea)", () => mirrored(
  '<input id="i" value="hello big world"><textarea id="t">one two\nthree</textarea>', async ({ next, evaluate, input }) => {
    await next();
    for (const [name, at, keys, expected] of [["i", 15, ["Ctrl+Backspace"], "hello big "], ["t", 4, ["Ctrl+Delete"], "one \nthree"], ["t", 10, ["Shift+Home", "Backspace"], "one \n"]]) {
      await evaluate(`(()=>{const e=document.getElementById("${name}");e.focus();e.setSelectionRange(${at},${at});return true})()`);
      const focused = await next(600);
      for (const key of keys) await input(focused.sequence, { kind: "key", key });
      assert.equal(await evaluate(`document.getElementById("${name}").value`), expected, `MP-08: ${keys.join(" ")} in #${name}`);
    }
  }));

test("MP-10: review #941-2 a select that becomes multiple (and back) keeps every selected option in the viewer after property-only selections", () => mirrored(
  '<select id="s"><option>a</option><option>b</option><option>c</option></select><button id="b">b</button>', async ({ next, evaluate }) => {
    // What the viewer records for #s: the newest select record, its options' selectedness (multiple) or its index.
    const forms = new Map(); let select = null, options = [];
    const absorb = nodes => { let current = null; for (const r of rows(nodes)) { if (r.form) forms.set(r.id, { ...r.form }); if (r.tag === "select" && r.attrs.id === "s") { select = r; options = []; current = r; } else if (r.tag === "option" && current) options.push(r.id); else current = null; } };
    const apply = packet => { if (packet.nodes) absorb(packet.nodes); for (const op of packet.ops) { if (op.op === "children") absorb(op.nodes); if (op.op === "form") forms.set(op.id, { ...forms.get(op.id), ...op.form }); if (op.op === "attr" && select && op.id === select.id) { if (op.value === null) delete select.attrs[op.name]; else select.attrs[op.name] = op.value; } } };
    const viewer = () => Object.hasOwn(select.attrs, "multiple") ? options.map(id => forms.get(id)?.checked ?? null) : forms.get(select.id)?.selected_index;
    const source = () => evaluate("s.multiple ? [...s.options].map(o => o.selected) : s.selectedIndex");
    apply(await next());
    assert.equal(viewer(), 0);
    // Property-only writes after each switch: no input or change event.
    for (const script of ["s.multiple=true;s.options[2].selected=true", "s.multiple=false;s.selectedIndex=1", "s.multiple=true;s.options[0].selected=true"]) {
      await evaluate(`document.querySelector('#b').focus();${script};true`);
      const expected = await source();
      for (let i = 0; i < 4 && JSON.stringify(viewer()) !== JSON.stringify(expected); i++) apply(await next(1500));
      assert.deepEqual(viewer(), expected, `MP-10: the viewer matches the source after ${script}`);
    }
  }));

test("MP-10: review #941-3 an adopted stylesheet keeps its media condition (snapshot nonmatching, later matching and nonmatching; document and shadow root): viewer colors match the source", () => mirrored(
  '<p id="d">doc</p><div id="h"></div><script>const mk=(t,media)=>{const s=new CSSStyleSheet({media});s.replaceSync(t);return s};window.theme=mk("p{color:rgb(255, 0, 0)}","print");document.adoptedStyleSheets=[mk("p{color:rgb(0, 0, 255)}"),theme];const r=document.getElementById("h").attachShadow({mode:"open"});r.innerHTML="<p>s</p>";window.itheme=mk("p{color:rgb(255, 0, 0)}","print");r.adoptedStyleSheets=[mk("p{color:rgb(0, 128, 0)}"),itheme]</script>', async ({ next, evaluate }) => {
    const roots = adoptedRoots(await next());
    const source = () => evaluate('[getComputedStyle(document.getElementById("d")).color,getComputedStyle(document.getElementById("h").shadowRoot.firstChild).color]');
    assert.deepEqual(await source(), ["rgb(0, 0, 255)", "rgb(0, 128, 0)"]);
    assert.deepEqual(await adoptedColors(evaluate, [...roots.values()]), await source(), "MP-10: print-only sheets are inactive in the viewer");
    for (const [script, expected] of [["theme.media.mediaText='screen';itheme.media.appendMedium('all')", ["rgb(255, 0, 0)", "rgb(255, 0, 0)"]], ["theme.media.mediaText='print';itheme.media.mediaText='(max-width: 10px)'", ["rgb(0, 0, 255)", "rgb(0, 128, 0)"]]]) {
      await evaluate(`${script};true`);
      assert.deepEqual(await source(), expected);
      const ops = [];
      for (let i = 0; i < 4 && ops.length < 2; i++) ops.push(...(await next(1500)).ops.filter(op => op.op === "adopted"));
      for (const op of ops) roots.set(op.id, op.sheets);
      assert.deepEqual(await adoptedColors(evaluate, [...roots.values()]), expected, `MP-10: the viewer follows ${script}`);
    }
  }));

test("MP-10: review #941-4 a text selection inside a mirrored same-origin child frame reaches every viewer (another viewer's selection, page script, clearing)", () => mirrored(
  '<p id="top">top words</p><iframe id="f" src="/child"></iframe>', async ({ evaluate, subscribe }) => {
    for (let i = 0; i < 80 && !await evaluate("!!document.getElementById('f').contentDocument?.getElementById('c')"); i++) await new Promise(resolve => setTimeout(resolve, 25));
    const a = await subscribe(), b = await subscribe();
    const snapshotA = await a.next(), idsA = texts(snapshotA), child = texts(await b.next()).get("child words here");
    // Viewer B's view of the kernel selection (headers travel only when they change).
    let seen = null;
    const follow = async expected => { for (let i = 0; i < 4 && JSON.stringify(seen) !== JSON.stringify(expected); i++) { const packet = await b.next(1000); if (Object.hasOwn(packet, "selection")) seen = packet.selection; } return seen; };
    await a.input(snapshotA.sequence, { kind: "selection", anchor_id: idsA.get("child words here"), anchor_offset: 0, focus_id: idsA.get("child words here"), focus_offset: 5 });
    assert.equal(await evaluate("String(document.getElementById('f').contentDocument.getSelection())"), "child");
    const selected = { anchor_id: child, anchor_offset: 0, focus_id: child, focus_offset: 5 };
    assert.deepEqual(await follow(selected), selected, "MP-10: viewer A's selection in the child reaches viewer B");
    await evaluate("document.getElementById('f').contentDocument.getSelection().removeAllRanges();true");
    assert.equal(await follow(null), null, "MP-10: its clearing reaches viewer B");
    await evaluate("(()=>{const d=document.getElementById('f').contentDocument,t=d.getElementById('c').firstChild;d.getSelection().setBaseAndExtent(t,11,t,6);return true})()");
    const scripted = { anchor_id: child, anchor_offset: 11, focus_id: child, focus_offset: 6 };
    assert.deepEqual(await follow(scripted), scripted, "MP-10: a page script's selection in the child reaches viewer B");
  }, { "/child": { type: "text/html", body: '<p id="c">child words here</p>' } }));

test("MP-08: review #320-1 a range sent for an unfocused text control focuses it, so the next text and keys edit that control, not the one focused before", () => mirrored(
  '<input id="a" value="first field"><input id="b" value="second field"><textarea id="t">third field</textarea>', async ({ next, evaluate, input }) => {
    const snapshot = await next(), id = name => elements(snapshot).find(([, , attrs]) => attrs.id === name)[0];
    const values = () => evaluate("['a','b','t'].map(id => document.getElementById(id).value)");
    for (const [name, anchor, focus, edit, expected] of [["b", 7, 12, { kind: "text", text: "box" }, ["first field", "second box", "third field"]], ["t", 11, 5, { kind: "key", key: "Backspace" }, ["first field", "second box", "third"]]]) {
      await evaluate("document.getElementById('a').focus();document.getElementById('a').setSelectionRange(11,11);true");
      const focused = await next(600);
      await input(focused.sequence, { kind: "selection", anchor_id: id(name), anchor_offset: anchor, focus_id: id(name), focus_offset: focus });
      assert.equal(await evaluate("document.activeElement.id"), name, `MP-08: #${name} takes the kernel's focus with its range`);
      await input(focused.sequence, edit);
      assert.deepEqual(await values(), expected, `MP-08: the edit replaced the range of #${name}; #a is unchanged`);
    }
  }));

test("MP-08: review #320-2 a printable key on the focused select runs the kernel's typeahead and echoes as a form op", () => mirrored(
  '<select id="s"><option>Apple</option><option>Banana</option><option>Cherry</option></select>', async ({ next, evaluate, input }) => {
    const snapshot = await next(), id = elements(snapshot).find(([, , attrs]) => attrs.id === "s")[0];
    await evaluate("document.getElementById('s').focus();true");
    const focused = await next(600);
    await input(focused.sequence, { kind: "key", key: "b" });
    assert.equal(await evaluate("document.getElementById('s').value"), "Banana");
    const forms = [];
    for (let i = 0; i < 3 && !forms.length; i++) forms.push(...(await next(1000)).ops.filter(op => op.op === "form" && op.id === id));
    assert.equal(forms[0]?.form.selected_index, 1, "MP-08: the viewer receives the kernel's typeahead result");
  }));

// Protocol 492 (audit 2026-10-10 §4.2): committed control state and focus transitions from the viewer.
const controls = '<select id="s"><option>Apple</option><option>Banana</option></select><input id="d" type="date"><input id="c" type="color"><input id="r" type="range"><select id="m" multiple><option>a</option><option>b</option></select><input id="t" value="text"><input id="cc" type="date" autocomplete="cc-exp"><select id="cm" autocomplete="cc-exp-month"><option>01</option><option>02</option></select><select id="off" disabled><option>x</option><option>y</option></select><script>window.events=[];for(const e of document.querySelectorAll("select,input"))for(const t of ["input","change"])e.addEventListener(t,ev=>events.push(ev.target.id+":"+t))</script>';
test("MP-08: protocol 492 `set` commits a viewer-picked control state in the kernel page (select, date, color, range, multiple option) with input+change; text, disabled and out-of-range refused; payment fields are the owner's to pick", () => mirrored(controls, async ({ next, evaluate, input }) => {
  const snapshot = await next(), id = name => elements(snapshot).find(([, , attrs]) => attrs.id === name)[0];
  const option = elements(snapshot).filter(([, tag]) => tag === "option")[3][0];
  for (const action of [{ node_id: id("s"), selected_index: 1 }, { node_id: id("d"), value: "2026-10-10" }, { node_id: id("c"), value: "#ff8800" }, { node_id: id("r"), value: "70" }, { node_id: option, checked: true }]) await input(snapshot.sequence, { kind: "set", ...action });
  assert.deepEqual(await evaluate("[s.value,d.value,c.value,r.value,[...m.selectedOptions].map(o=>o.text).join()]"), ["Banana", "2026-10-10", "#ff8800", "70", "b"]);
  assert.deepEqual(await evaluate("events"), ["s:input", "s:change", "d:input", "d:change", "c:input", "c:change", "r:input", "r:change", "m:input", "m:change"], "MP-08: the page's own handlers see the commit");
  for (const action of [{ node_id: id("t"), value: "typed" }, { node_id: id("s"), selected_index: 2 }, { node_id: id("s"), value: "Apple" }, { node_id: id("off"), selected_index: 1 }, { node_id: id("d"), value: "2026-10-11", checked: true }])
    await assert.rejects(input(snapshot.sequence, { kind: "set", ...action }), /refused|unavailable|protected|failed/, JSON.stringify(action));
  assert.deepEqual(await evaluate("[t.value,s.value,off.value]"), ["text", "Banana", "x"]);
  // r67 (review #1016 @5947a7dad P2): the owner's pick in a payment picker reaches the native control; nothing Vault-filled is involved.
  for (const action of [{ node_id: id("cc"), value: "2027-01" + "-01" }, { node_id: id("cm"), selected_index: 1 }]) await input(snapshot.sequence, { kind: "set", ...action });
  assert.deepEqual(await evaluate("[cc.value,cm.value]"), ["2027-01-01", "02"]);
  // The next packet carries the kernel's committed state (the viewer stays in sync even if it differed).
  const forms = []; for (let i = 0; i < 3 && forms.length < 2; i++) forms.push(...(await next(1000)).ops.filter(op => op.op === "form" && [id("s"), id("d")].includes(op.id)));
  assert.deepEqual(forms.map(op => op.form.selected_index ?? op.form.value).sort(), [1, "2026-10-10"].sort());
}));

test("MP-08: protocol 492 `blur` leaves the kernel's focus only while the viewer's control is still the live focus", () => mirrored('<input id="a" value="one"><input id="b" value="two">', async ({ next, evaluate, input }) => {
  await evaluate("a.focus();true");
  const snapshot = await next(), id = name => elements(snapshot).find(([, , attrs]) => attrs.id === name)[0];
  assert.equal(snapshot.focused, id("a"));
  await input(snapshot.sequence, { kind: "blur", node_id: id("a") });
  assert.equal(await evaluate("document.activeElement.localName"), "body", "MP-08: the viewer's blur reached the kernel");
  const blurred = await next(600);
  assert.equal(blurred.focused, null, "MP-08: no focused node travels back");
  await evaluate("b.focus();true");
  await input(blurred.sequence, { kind: "blur", node_id: id("a") });
  assert.equal(await evaluate("document.activeElement.id"), "b", "MP-08: a stale blur never takes focus from another control");
}));

// Audit 2026-10-10 §4.5: CDP CSS events replace stylesheet polling and its caps (GitHub's main sheet
// exceeds 4000 rules; insertRule into it never mirrored).
const bigSheets = '<style id="big"></style><p class="hit">text</p><div id="h"></div><script>document.getElementById("big").textContent=Array.from({length:5000},(_,i)=>".c"+i+"{color:rgb(1,1,1)}").join("");window.k=new CSSStyleSheet();k.replaceSync(Array.from({length:5000},(_,i)=>".d"+i+"{color:rgb(2,2,2)}").join(""));document.adoptedStyleSheets=[k];const r=document.getElementById("h").attachShadow({mode:"open"});r.innerHTML="<b>shadow</b>";r.adoptedStyleSheets=[k]</script>';
test("MP-10: CSSOM edits of sheets over 4000 rules (style element, adopted in document and shadow root) reach the viewer within one credit", () => mirrored(bigSheets, async ({ next, evaluate }) => {
  assert.equal((await next()).reset, true);
  await evaluate("document.getElementById('big').sheet.insertRule('.hit{color:rgb(9,8,7)}', 5000);k.insertRule('.hit{background:rgb(6,5,4)}', 5000);true");
  const started = Date.now(), packet = await next(2000), text = JSON.stringify(packet.ops) + JSON.stringify(packet.sheets ?? {});
  assert.match(text, /rgb\(9, 8, 7\)/, "MP-10: the style element's new rule travels");
  assert.match(text, /rgb\(6, 5, 4\)/, "MP-10: the adopted sheet's new rule travels");
  assert.equal(packet.ops.filter(op => op.op === "adopted").length, 2, "MP-10: both adopting roots are updated");
  assert(Date.now() - started < 1500, "MP-10: reported by the CSS agent, not a periodic check");
  // A rule's declaration edit (no rule count change) travels too.
  await evaluate("document.getElementById('big').sheet.cssRules[5000].style.color='rgb(3,4,5)';true");
  const edited = await next(2000);
  assert.match(JSON.stringify(edited.ops) + JSON.stringify(edited.sheets ?? {}), /rgb\(3, 4, 5\)/);
}));

// Audit 2026-10-10 §4.3 (protocol 492): UA state with no attribute footprint, the fragment, custom element definitions.
const uaState = '<style>:target{color:rgb(1,2,3)} x-late:not(:defined){display:none}</style><button popovertarget="p">open</button><div popover id="p">pop</div><dialog id="d">dialog</dialog><input id="i" type="checkbox"><x-late>late</x-late><x-never>never</x-never><p id="sec">section</p>';
test("MP-10: protocol 492 popover/modal/indeterminate/definition state and the fragment reach the viewer (state records and ops, fragment header, :target marker)", () => mirrored(uaState, async ({ next, evaluate }) => {
  const snapshot = await next(), records = []; let id = 0;
  for (const row of snapshot.nodes) { id += row[0]; records.push({ id: `n${id}`, tag: row[2], attrs: row[3] || {}, extra: row[4] || {} }); }
  const of = predicate => records.find(predicate)?.id;
  assert.deepEqual(records.find(r => r.tag === "x-never").extra.state, { defined: false }, "MP-10: an undefined custom element is marked");
  assert.equal(records.find(r => r.attrs.id === "p").extra.state, undefined, "MP-10: default state travels as nothing");
  assert.match(JSON.stringify(snapshot.nodes), /\[chariox-target\] \{ color: rgb\(1, 2, 3\); \}/, "MP-10: :target follows the fragment marker");
  assert.match(JSON.stringify(snapshot.nodes), /x-late:not\(:not\(\[chariox-undefined\]\)\) \{ display: none; \}/, "MP-10: :defined follows the viewer's undefined marker (review #320@90c1195fc-2)");
  await evaluate("document.getElementById('d').showModal();document.getElementById('p').showPopover();document.getElementById('i').indeterminate=true;customElements.define('x-late',class extends HTMLElement{});location.hash='sec';true");
  const states = new Map(); let fragment;
  for (let i = 0; i < 4 && (states.size < 4 || fragment === undefined); i++) { const packet = await next(2000); for (const op of packet.ops.filter(op => op.op === "state")) states.set(op.id, { ...states.get(op.id), ...op.state }); if (packet.fragment !== undefined) fragment = packet.fragment; }
  assert.deepEqual(Object.fromEntries(states), { [of(r => r.attrs.id === "p")]: { popover_open: true }, [of(r => r.attrs.id === "d")]: { modal: true }, [of(r => r.attrs.id === "i")]: { indeterminate: true }, [of(r => r.tag === "x-late")]: { defined: true } });
  assert.equal(fragment, "sec", "MP-10: the fragment travels in the header");
  await evaluate("document.getElementById('d').close();document.getElementById('p').hidePopover();true");
  const closed = new Map(); for (let i = 0; i < 3 && closed.size < 2; i++) for (const op of (await next(2000)).ops.filter(op => op.op === "state")) closed.set(op.id, op.state);
  assert.deepEqual(Object.fromEntries(closed), { [of(r => r.attrs.id === "p")]: { popover_open: false }, [of(r => r.attrs.id === "d")]: { modal: false } });
}));

// news-arstechnica (browserfidelity r8): a link travels with href "#", so a selector on the href's value (the consent banner's
// `a[href*="cookie" i]`, MDN's `:not([href^="#"])`) matched no link or every link in the viewer, and the banner's Cookie
// Policy link left its place. The page's href value travels inert and those selectors read it.
const hrefValues = '<style>a{color:rgb(0, 0, 0)} a[href*="cookie" i]{color:rgb(1, 2, 3)} a:not([href^="#"]) b{color:rgb(4, 5, 6)} a[href^="#"] b{color:rgb(7, 8, 9)} a[href$=".pdf"]{color:rgb(10, 11, 12)} a[href]:not([href=""]) i{color:rgb(13, 14, 15)}</style><a id="c" href="/Cookie-Policy">c</a><a id="t" href="#top"><b id="tb">t</b></a><a id="p" href="/a.pdf"><b id="pb">p</b></a><a id="n" href="/plain"><i id="ni">n</i></a><p id="x" chariox-href="/cookie">x</p>';
// The viewer's document rebuilt from a snapshot's records (elements, text, style sheets), read by element id.
const rebuiltColors = (evaluate, nodes, ids) => evaluate(`new Promise(resolve=>{const rows=${JSON.stringify(nodes)},f=document.createElement("iframe");f.srcdoc="<!doctype html>";f.onload=()=>{const d=f.contentDocument,made=new Map(),ids=[];let id=0;
  rows.forEach((row,i)=>{id+=row[0];const key="n"+id;ids.push(key);const parent=row[1]?made.get(ids[i-row[1]]):null,into=parent??d.body;
   if(row[2]===0){into.append(row[3]);return}if(typeof row[2]!=="string")return;
   const e=row[2]==="html"?d.documentElement:row[2]==="head"?d.head:row[2]==="body"?d.body:d.createElement(row[2]);
   for(const [name,value] of Object.entries(row[3]||{}))e.setAttribute(name,value);if(row[2]==="style")e.textContent=row[4]?.css??"";if(!e.isConnected)into.append(e);made.set(key,e)});
  resolve(${JSON.stringify(ids)}.map(id=>getComputedStyle(d.getElementById(id)).color));f.remove()};document.body.append(f)})`);
test("MP-10: a selector on a link's href value matches in the viewer as on the page (the href travels inert)", () => mirrored(hrefValues, async ({ next, evaluate }) => {
  const ids = ["c", "t", "tb", "p", "pb", "n", "ni", "x"], snapshot = await next();
  const source = await evaluate(`${JSON.stringify(ids)}.map(id=>getComputedStyle(document.getElementById(id)).color)`);
  assert.deepEqual(await rebuiltColors(evaluate, snapshot.nodes, ids), source, "MP-10: every href value selector matches the same links");
  const links = rows(snapshot.nodes).filter(row => row.tag === "a");
  assert(links.every(row => row.attrs.href === "#"), "MP-10: a link still never navigates");
  assert.equal(rows(snapshot.nodes).find(row => row.attrs.id === "x").attrs["chariox-href"], undefined, "MP-10: a page's own chariox-href never travels");
  await evaluate("document.getElementById('n').setAttribute('href','/cookies');true");
  const id = links.find(row => row.attrs.id === "n").id;
  let op; for (let i = 0; i < 4 && !op; i++) op = (await next(2000)).ops.find(op => op.op === "attr" && op.id === id && op.name === "chariox-href");
  assert.equal(op?.value, "/cookies", "MP-10: a changed href value reaches the viewer");
}));

// Mac decision 208104: the href values cost bytes on link-heavy pages (MDN +16 KB of 40 KB deflated), so they travel only
// once a sheet of the document selects on them. A presence test (`a[href]`) and `:target` need no value.
const plainLinks = '<style>a{color:rgb(0, 0, 0)} a[href]{text-decoration:none} :target{color:rgb(1, 2, 3)}</style><a id="c" href="/Cookie-Policy">c</a><a id="n" href="/news">n</a><svg><a id="s" href="/svg-link"><text>s</text></a></svg>';
const hrefOps = packet => (packet.ops ?? []).filter(op => op.op === "attr" && op.name === "chariox-href");
test("MP-10: a page whose sheets never select on an href value sends no link's href value", () => mirrored(plainLinks, async ({ next, evaluate }) => {
  const snapshot = await next();
  assert(rows(snapshot.nodes).some(row => row.tag === "a"), "the links are mirrored");
  assert.deepEqual(rows(snapshot.nodes).filter(row => row.attrs?.["chariox-href"] !== undefined).map(row => row.attrs.id), [], "MP-10: no link carries its href value");
  await evaluate("document.getElementById('n').setAttribute('href','/cookies');document.getElementById('n').textContent='m';true");
  const later = []; for (let i = 0; i < 4 && !later.some(packet => packet.ops?.some(op => op.op === "text")); i++) later.push(await next(2000));
  assert(later.some(packet => packet.ops?.some(op => op.op === "text")), "the edit arrived");
  assert.deepEqual(later.flatMap(hrefOps), [], "MP-10: an href change sends no href value either");
}));
test("MP-10: a sheet added after first paint that selects on an href value sends the links already shown their values", () => mirrored(plainLinks, async ({ next, evaluate }) => {
  const snapshot = await next(), ids = new Map(rows(snapshot.nodes).filter(row => row.attrs?.id).map(row => [row.attrs.id, row.id]));
  assert.deepEqual(rows(snapshot.nodes).filter(row => row.attrs?.["chariox-href"] !== undefined), []);
  await evaluate(`document.head.append(Object.assign(document.createElement("style"),{textContent:'a[href*="cookie" i]{color:rgb(4, 5, 6)}'}));true`);
  const values = new Map(); for (let i = 0; i < 4 && values.size < 3; i++) for (const op of hrefOps(await next(2000))) values.set(op.id, op.value);
  assert.deepEqual(Object.fromEntries(values), { [ids.get("c")]: "/Cookie-Policy", [ids.get("n")]: "/news", [ids.get("s")]: "/svg-link" }, "MP-10: every link already sent gets its href value");
  await evaluate("const a=document.createElement('a');a.id='late';a.href='/later';document.body.append(a);true");
  let added = null; for (let i = 0; i < 4 && !added; i++) added = (await next(2000)).ops?.filter(op => op.op === "children").flatMap(op => rows(op.nodes)).find(row => row.attrs?.id === "late") ?? null;
  assert.equal(added?.attrs["chariox-href"], "/later", "MP-10: a link added afterwards carries its value");
}));

// w3.org (browserfidelity r12): the W3C logo is sized by `.head img[src*="logos/W3C"]`; the viewer's img src is a resource
// key, so the page's own src value travels inert as `chariox-src` once a sheet selects on it, and follows a change.
const srcValues = '<style>img{width:10px;height:10px} .head img[src*="logos/W3C"]{width:120px;height:120px}</style><div class="head"><img id="logo" src="/logos/W3C.svg"><img id="other" src="/x.svg"></div><iframe id="f" src="about:blank"></iframe><p id="x" chariox-src="/logos/W3C">x</p>';
const srcOps = packet => (packet.ops ?? []).filter(op => op.op === "attr" && op.name === "chariox-src");
test("MP-10: a selector on an element's src value reads the page's own src in the viewer (chariox-src), also after it changes", () => mirrored(srcValues, async ({ next, evaluate }) => {
  const snapshot = await next(), byId = new Map(rows(snapshot.nodes).filter(row => row.attrs?.id).map(row => [row.attrs.id, row]));
  assert.equal(byId.get("logo").attrs["chariox-src"], "/logos/W3C.svg", "MP-10: the logo carries its own src value");
  assert.equal(byId.get("other").attrs["chariox-src"], "/x.svg");
  assert.equal(byId.get("x").attrs["chariox-src"], undefined, "MP-10: a page's own chariox-src never travels");
  assert.equal(byId.get("logo").attrs.src, undefined, "MP-10: the src itself still never travels");
  await evaluate("document.getElementById('other').setAttribute('src','/logos/W3C-2.svg');true");
  let op; for (let i = 0; i < 4 && !op; i++) op = srcOps(await next(2000)).find(op => op.id === byId.get("other").id);
  assert.equal(op?.value, "/logos/W3C-2.svg", "MP-10: a changed src value reaches the viewer");
}));
test("MP-10: a page whose sheets never select on a src value sends no src value", () => mirrored('<style>img[src]{width:12px}</style><img id="a" src="/a.svg"><p id="t">t</p>', async ({ next, evaluate }) => {
  const snapshot = await next();
  assert.deepEqual(rows(snapshot.nodes).filter(row => row.attrs?.["chariox-src"] !== undefined), [], "MP-10: no element carries its src value");
  await evaluate("document.getElementById('a').setAttribute('src','/b.svg');document.getElementById('t').textContent='u';true");
  const later = []; for (let i = 0; i < 4 && !later.some(packet => packet.ops?.some(op => op.op === "text")); i++) later.push(await next(2000));
  assert.deepEqual(later.flatMap(srcOps), [], "MP-10: a src change sends no src value either");
}));
test("MP-10: a sheet added after first paint that selects on a src value sends the images already shown their values", () => mirrored('<img id="a" src="/logos/W3C.svg"><img id="b" src="/b.svg">', async ({ next, evaluate }) => {
  const snapshot = await next(), ids = new Map(rows(snapshot.nodes).filter(row => row.attrs?.id).map(row => [row.attrs.id, row.id]));
  assert.deepEqual(rows(snapshot.nodes).filter(row => row.attrs?.["chariox-src"] !== undefined), []);
  await evaluate(`document.head.append(Object.assign(document.createElement("style"),{textContent:'img[src*="W3C"]{width:120px}'}));true`);
  const values = new Map(); for (let i = 0; i < 4 && values.size < 2; i++) for (const op of srcOps(await next(2000))) values.set(op.id, op.value);
  assert.deepEqual(Object.fromEntries(values), { [ids.get("a")]: "/logos/W3C.svg", [ids.get("b")]: "/b.svg" }, "MP-10: every image already sent gets its src value");
}));

// Audit 2026-10-10 §4.4: attribute denylist instead of the rendered/CSS-referenced allowlist.
const attributesPage = '<x-card id="card"><h2 slot="title">Title</h2><p>body</p></x-card><form><input id="v" required pattern="[a-z]+" minlength="2" maxlength="5" step="2" list="l" data-small="ok" data-big="' + "x".repeat(2000) + '" data-csrf-token="t0k3n" csrf="t0k3n" onclick="x()"><datalist id="l"><option value="ab"></option></datalist><input id="img" type="image" alt="Go"><input id="mo" type="month"><input id="fi" type="file"></form><script>document.getElementById("card").attachShadow({mode:"open"}).innerHTML="<slot name=title></slot><slot></slot>"</script>';
test("MP-10: every attribute travels except the denied ones (named slots, constraint validation, data-*, input types); long values, credential-like names and handlers do not", () => mirrored(attributesPage, async ({ next, evaluate }) => {
  const snapshot = await next(), rows = elements(snapshot);
  const attrs = name => rows.find(([, , a]) => a.id === name)?.[2];
  assert.deepEqual(rows.find(([, tag, a]) => tag === "slot" && a.name)?.[2], { name: "title" }, "MP-10: a named slot keeps its name");
  assert.deepEqual(attrs("v"), { id: "v", required: "", pattern: "[a-z]+", minlength: "2", maxlength: "5", step: "2", list: "l", "data-small": "ok" });
  assert.deepEqual([attrs("img").type, attrs("mo").type, attrs("fi").type], ["image", "month", "file"], "MP-10: input types are kept");
  await evaluate("document.getElementById('v').setAttribute('data-state','open');document.getElementById('v').setAttribute('data-other-token','x');true");
  const ops = (await next(1000)).ops.filter(op => op.op === "attr");
  assert.deepEqual(ops.map(op => [op.name, op.value]), [["data-state", "open"]], "MP-10: attribute changes travel; credential-like names stay");
}));

// GATE-bytes r49: GitHub directory rows carry 64 KiB commit-message titles; eleven of them tripled its first paint.
test("MP-08: a long title travels as a 1 KB tooltip, in the snapshot and in later changes", () => mirrored('<a id="a" title="' + "t".repeat(65536) + '">a</a><a id="b" title="short">b</a>', async ({ next, evaluate }) => {
  const rows = elements(await next()), title = id => rows.find(([, , a]) => a.id === id)?.[2].title;
  assert.deepEqual([title("a"), title("b")], ["t".repeat(1024), "short"]);
  await evaluate("document.getElementById('b').title='u'.repeat(65536);true");
  const ops = (await next(1000)).ops.filter(op => op.op === "attr");
  assert.deepEqual(ops.map(op => [op.name, op.value]), [["title", "u".repeat(1024)]]);
}));

// Audit 2026-10-10 §4.8: packets whose replies were lost (a dropped socket) are sent again instead of a gap and a reset.
test("MP-10: a resend credit that still names an older base after a packet's reply was lost gets that packet again (original bytes, in order)", () => mirrored('<p id="x">one</p>', async ({ next, evaluate, host }) => {
  const first = await next();
  assert.equal(first.reset, true);
  const subscription_id = [...host.mirror.streams.keys()][0], generation = host.generation;
  const credit = (after, resend) => host.request({ op: "mirror_next", subscription_id, generation, after_sequence: after, drift_nodes: [], wait_ms: 1000, ...(resend ? { resend: true } : {}) });
  // Two packets are issued but their replies never reach the viewer (it still names sequence 1).
  await evaluate("x.firstChild.data='two';true"); const lost2 = await credit(first.sequence);
  await evaluate("x.firstChild.data='three';true"); const lost3 = await credit(first.sequence);
  assert.deepEqual([lost2.sequence, lost3.sequence], [2, 3]);
  await new Promise(resolve => setTimeout(resolve, 1700));
  await evaluate("x.firstChild.data='four';true");
  // Packet age never establishes loss; the viewer's explicit resend credits (protocol 501) ask for each packet after its base.
  const again = [await credit(first.sequence, true), await credit(lost2.sequence, true)];
  assert.deepEqual(again, [lost2, lost3], "MP-10: the lost packets come back byte for byte, in order");
  assert.equal((await credit(3)).sequence, 4, "MP-10: then the stream continues");
}));

// Audit 2026-10-10 §4.6: observer instance eviction and resource-key budget never leave a viewer silently stale.
test("MP-10: a subscription whose observer instance was evicted resyncs (reset with the change) instead of receiving empty deltas", () => mirrored('<p id="x">one</p>', async ({ next, evaluate, host }) => {
  assert.equal((await next()).reset, true);
  const stream = [...host.mirror.streams.values()][0];
  await host.mirror.v2.evaluate(stream.world, "(()=>{for(let i=0;i<20;i++)globalThis.__charioxMirror2.get('leaked-'+i);return true})()");
  await evaluate("x.firstChild.data='changed';true");
  let packet = await next(1000);
  for (let i = 0; i < 3 && !JSON.stringify(packet).includes("changed"); i++) packet = await next(1000);
  assert.equal(packet.reset, true, "MP-10: the evicted subscription takes a fresh snapshot");
  assert.match(JSON.stringify(packet.nodes), /changed/);
}));

// MP-08/MP-10: a lazy image far below the view has no bytes yet, but it is an image: Chromium lays it out by its
// width/height, never as its alt text. Its source travels as a key, so the viewer keeps it an image.
// Blink's lazy-load margin reaches 8000 px when offline/slow-2g (e.g. --network none containers), so keep lazy fixtures 20000 px below.
const LAZY_BELOW_VIEW = '<div style="height:20000px"></div>';
test("MP-10: a lazy image that has not loaded yet still travels with its source key", () => mirrored(
  `<p>top</p>${LAZY_BELOW_VIEW}<img id="lazy" loading="lazy" src="/lazy.png" width="30" height="40" alt="A long alternative text">`, async ({ next, evaluate }) => {
    assert.equal(await evaluate("document.getElementById('lazy').currentSrc"), "", "MP-10: the fixture image has not started loading");
    const image = (await next()).nodes.find(row => row[2] === "img");
    assert.match(image?.[4]?.res ?? "", /^r[0-9]+$/, "MP-10: the pending image has a source key");
  }));

// MP-08/MP-10: currentSrc changes on load without a src/srcset mutation.
for (const picture of [false, true]) test(`MP-10: a lazy ${picture ? 'picture' : 'srcset image'} updates its key to the selected resource`, () => mirrored(
  `<p>top</p>${LAZY_BELOW_VIEW}${picture ? '<picture><source srcset="/candidate.svg">' : ''}<img id="lazy" loading="lazy" src="/fallback.svg" ${picture ? '' : 'srcset="/candidate.svg 1x, /retina.svg 2x"'} width="30" height="40" alt="lazy">${picture ? '</picture>' : ''}`, async ({ next, evaluate }) => {
    assert.equal(await evaluate("document.getElementById('lazy').currentSrc"), "");
    const snapshot = await next(), image = rows(snapshot.nodes).find(row => row.attrs?.id === 'lazy');
    let key = image.res, delivered = [...snapshot.resources];
    await evaluate("document.getElementById('lazy').scrollIntoView(); true");
    for (let i = 0; i < 20; i++) {
      const packet = await next(500);
      for (const op of packet.ops) if (op.op === 'res' && op.id === image.id) key = op.res;
      delivered.push(...packet.resources);
      if (delivered.some(resource => resource.key === key && Buffer.from(resource.data_base64, 'base64').toString().includes('#c0ffee'))) break;
    }
    assert.match(await evaluate("document.getElementById('lazy').currentSrc"), /candidate\.svg$/);
    assert(delivered.some(resource => resource.key === key && Buffer.from(resource.data_base64, 'base64').toString().includes('#c0ffee')), 'MP-10: the mirrored image key has the selected candidate bytes');
  }, { '/candidate.svg': { type: 'image/svg+xml', body: '<svg xmlns="http://www.w3.org/2000/svg" width="30" height="40"><path fill="#c0ffee" d="M0 0h30v40H0z"/></svg>' } }));

// The kernel's page draws at density 1 (the owned desktop); a viewer at density 2 draws each image from the candidate
// the page would pick at 2, with that density (its intrinsic size), as a page on a density-2 screen.
const SVG = fill => ({ type: 'image/svg+xml', body: `<svg xmlns="http://www.w3.org/2000/svg" width="30" height="40"><path fill="#${fill}" d="M0 0h30v40H0z"/></svg>` });
const DENSITY_ROUTES = { '/one.svg': SVG('ff0000'), '/two.svg': SVG('0000ff'), '/fallback.svg': SVG('00ff00'), '/four.svg': SVG('000000') };
// The viewer's images as packets leave them: each image's id, the fill of its key's bytes (once sent) and its `chariox-density`.
const imageViews = (snapshot, ids) => {
  const images = rows(snapshot.nodes).filter(row => row.tag === 'img' && ids.includes(row.attrs.id)), delivered = [...snapshot.resources];
  const keys = new Map(images.map(row => [row.id, row.res])), densities = new Map(images.map(row => [row.id, row.attrs['chariox-density'] ?? null]));
  const color = key => { const resource = delivered.findLast(resource => resource.key === key); return resource && /fill="#(\w+)"/.exec(Buffer.from(resource.data_base64, 'base64').toString())?.[1]; };
  assert.equal(images.length, ids.length, 'MP-10: every fixture image is mirrored');
  return {
    add(packet) { for (const op of packet.ops) { if (op.op === 'res') keys.set(op.id, op.res); if (op.op === 'attr' && op.name === 'chariox-density') densities.set(op.id, op.value); } delivered.push(...packet.resources); },
    now: () => images.map(row => [row.attrs.id, color(keys.get(row.id)), densities.get(row.id)]),
  };
};
// Packets until the images look as expected (or 10 s), then the images as they are.
const settleImages = async (next, view, expected) => { for (let i = 0; i < 20 && JSON.stringify(view.now()) !== JSON.stringify(expected); i++) view.add(await next(500)); return view.now(); };
const DENSITY_IMAGES = `<img id="x" srcset="/one.svg 1x, /two.svg 2x" width="30" height="40"><img id="w" srcset="/one.svg 30w, /two.svg 60w" sizes="(max-width: 10px) 5px, calc(2 * 10px + .625em)"><picture><source srcset="/one.svg, /two.svg 2x"><img id="p" src="/fallback.svg" width="30" height="40"></picture>`;
for (const scale of [1, 2]) test(`MP-10: a density-${scale} viewer gets each srcset image's density-${scale} candidate and its density`, () => mirrored(DENSITY_IMAGES, async ({ next }) => {
    const expected = ['x', 'w', 'p'].map(id => [id, scale === 2 ? '0000ff' : 'ff0000', scale === 2 ? '2' : null]);
    assert.deepEqual(await settleImages(next, imageViews(await next(), ['x', 'w', 'p']), expected), expected);
  }, DENSITY_ROUTES, { device_scale_factor: scale }));

// Chrome picks the lowest candidate density at or above the screen's, else the highest: it no longer steps down to the
// candidate below when their geometric mean exceeds the screen's density (Chrome 155: `1.5x, 3x` at 2 draws the 3x).
test("MP-10: a density-2 viewer gets the lowest candidate at or above 2, as Chrome picks it", () => mirrored(
  `<img id="x" srcset="/one.svg 1.5x, /two.svg 3x">`, async ({ next }) => {
    const expected = [['x', '0000ff', '3']];
    assert.deepEqual(await settleImages(next, imageViews(await next(), ['x']), expected), expected);
  }, DENSITY_ROUTES, { device_scale_factor: 2 }));

// A srcset change re-picks at the viewer's density: the new candidate's key travels with its density.
test("MP-10: a srcset change at viewer density 2 sends the new density-2 candidate and its density", () => mirrored(
  `<img id="x" src="/one.svg" width="30" height="40">`, async ({ next, evaluate }) => {
    const view = imageViews(await next(), ['x']);
    assert.deepEqual(await settleImages(next, view, [['x', 'ff0000', null]]), [['x', 'ff0000', null]]);
    await evaluate("document.getElementById('x').srcset = '/one.svg 1x, /two.svg 2x'; true");
    assert.deepEqual(await settleImages(next, view, [['x', '0000ff', '2']]), [['x', '0000ff', '2']]);
  }, DENSITY_ROUTES, { device_scale_factor: 2 }));

// Image candidate states at a viewer density the page does not draw at (the PR's table; one test per row):
// the page's candidate not drawn yet -> it travels, nothing else loads; drawn, the viewer's loading -> the page's
// travels; the viewer's loaded (with the page's cookies) -> it travels with its density; the viewer's failed -> the page's stays.
test("MP-10: an image the page has not drawn yet (lazy, below the view) keeps its own candidate and loads no other", () => mirrored(
  `${LAZY_BELOW_VIEW}<img id="x" loading="lazy" src="/one.svg" srcset="/one.svg 1x, /two.svg 2x" width="30" height="40">`, async ({ next, evaluate, requested }) => {
    const view = imageViews(await next(), ['x']);
    for (let i = 0; i < 3; i++) view.add(await next(300));
    assert.equal(view.now()[0][2], null, 'MP-10: no density-2 candidate travels before the page draws the image');
    assert(!requested.includes('/two.svg'), 'MP-10: the viewer candidate does not load ahead of the page');
    await evaluate("document.getElementById('x').scrollIntoView(); true");
    assert.deepEqual(await settleImages(next, view, [['x', '0000ff', '2']]), [['x', '0000ff', '2']]);
  }, DENSITY_ROUTES, { device_scale_factor: 2 }));
test("MP-10: while the viewer's candidate loads the image keeps the page's drawn candidate", () => mirrored(
  `<img id="x" srcset="/one.svg 1x, /two.svg 2x" width="30" height="40">`, async ({ next }) => {
    const view = imageViews(await next(), ['x']);
    assert.deepEqual(await settleImages(next, view, [['x', 'ff0000', null]]), [['x', 'ff0000', null]], 'MP-10: the drawn 1x travels while the 2x loads');
    assert.deepEqual(await settleImages(next, view, [['x', '0000ff', '2']]), [['x', '0000ff', '2']], 'MP-10: then the 2x once it has loaded');
  }, { ...DENSITY_ROUTES, '/two.svg': { ...SVG('0000ff'), delay_ms: 4000 } }, { device_scale_factor: 2 }));
// The viewer's candidate on another origin (an image host) behind a cookie of that host: the page's load carries it,
// a credential-less read of the URL gets the host's sign-in answer instead. Partitioned under the page's top-level site
// (CHIPS) so Chromium with third-party cookie blocking still sends it on the page's own cross-site image load.
test("MP-10: a viewer candidate behind its host's cookie loads with that cookie, never as the cookie-less answer", () => mirrored(
  `<img id="x" srcset="/one.svg 1x, http://localhost:PORT/two.svg 2x" width="30" height="40">`, async ({ host, tab_id, subscribe }) => {
    const { connection, sessionId } = await host.browser.resolvePageTarget(host.tabs.get(tab_id).target_id), url = new URL((await connection.send('Runtime.evaluate', { expression: 'location.href', returnByValue: true }, sessionId)).result.value), port = url.port;
    const topLevelSite = `${url.protocol}//${url.hostname}`;
    assert((await connection.send('Network.setCookie', { name: 'signed', value: '1', url: `http://localhost:${port}/`, sameSite: 'None', secure: true, partitionKey: { topLevelSite, hasCrossSiteAncestor: true } }, sessionId)).success);
    const viewer = await subscribe({ device_scale_factor: 2 });
    assert.deepEqual(await settleImages(viewer.next, imageViews(await viewer.next(), ['x']), [['x', '0000ff', '2']]), [['x', '0000ff', '2']]);
    const { frameTree } = await connection.send('Page.getFrameTree', {}, sessionId);
    const { resource } = await connection.send('Network.loadNetworkResource', { frameId: frameTree.frame.id, url: `http://localhost:${port}/two.svg`, options: { disableCache: true, includeCredentials: false } }, sessionId);
    assert(resource?.success && resource.stream, 'MP-10: credential-less read returns a response stream');
    try {
      let body = '';
      for (;;) {
        const read = await connection.send('IO.read', { handle: resource.stream, size: 65536 }, sessionId);
        body += read.base64Encoded ? Buffer.from(read.data, 'base64').toString() : read.data;
        if (read.eof) break;
      }
      assert.match(body, /fill="#00ff00"/, 'MP-10: a credential-less read still gets the cookie-less denied answer');
    } finally {
      await connection.send('IO.close', { handle: resource.stream }, sessionId).catch(() => {});
    }
  }, { ...DENSITY_ROUTES, '/two.svg': { ...SVG('0000ff'), cookie: 'signed=1', denied: SVG('00ff00') } }));
test("MP-10: a viewer candidate that fails to load (not an image) leaves the image on the page's drawn candidate", () => mirrored(
  `<img id="x" srcset="/one.svg 1x, /two.svg 2x" width="30" height="40">`, async ({ next }) => {
    const view = imageViews(await next(), ['x']);
    for (let i = 0; i < 6; i++) view.add(await next(400));
    assert.deepEqual(view.now(), [['x', 'ff0000', null]]);
  }, { ...DENSITY_ROUTES, '/two.svg': { type: 'text/html', body: '<p>sign in</p>' } }, { device_scale_factor: 2 }));

// A same-origin frame's image-set() option at the viewer's density loads as that frame loads its CSS images: with the
// frame's own Referer and referrer policy, not the top document's (here no-referrer), so a Referer-gated host answers it.
test("MP-10: a same-origin frame's image-set() option at viewer density 2 loads with the frame's referrer", () => mirrored(
  '<meta name="referrer" content="no-referrer"><iframe id="f" src="/child" width="300" height="200" style="border:0"></iframe>', async ({ next }) => {
    const delivered = [], fills = () => delivered.map(resource => /fill="#(\w+)"/.exec(Buffer.from(resource.data_base64, 'base64').toString())?.[1]).filter(Boolean);
    for (let i = 0; i < 24 && !fills().includes('0000ff'); i++) delivered.push(...(await next(500)).resources);
    assert(fills().includes('0000ff'), `MP-10: the frame's 2x option arrives as the frame loads it (fills ${fills()})`);
    assert(!fills().includes('00ff00'), 'MP-10: no load of the 2x option without the frame\'s Referer');
  }, { ...DENSITY_ROUTES,
    '/child': { type: 'text/html', body: '<!doctype html><div style="width:30px;height:40px;background-image:image-set(url(/one.svg) 1x, url(/set-two.svg) 2x)"></div>' },
    '/set-two.svg': { ...SVG('0000ff'), referer: '/child', denied: SVG('00ff00') } }, { device_scale_factor: 2 }));

// A same-origin frame's images resolve viewport units, sizes and picture media in the frame (300 px wide), not the page.
const FRAME_IMAGES = '<img id="w" srcset="/one.svg 300w, /two.svg 600w, /four.svg 1200w" sizes="100vw" width="30" height="40"><picture><source media="(max-width: 400px)" srcset="/one.svg, /two.svg 2x"><img id="p" src="/fallback.svg" width="30" height="40"></picture>';
for (const scale of [1, 2]) test(`MP-10: a density-${scale} viewer picks a same-origin frame's candidates by the frame's viewport`, () => mirrored(
  '<iframe id="f" src="/frame" width="300" height="200" style="border:0"></iframe>', async ({ evaluate, subscribe }) => {
    for (let i = 0; i < 80 && !await evaluate("[...document.getElementById('f').contentDocument?.images ?? []].every(image => image.complete) && document.getElementById('f').contentDocument?.images.length === 2"); i++) await new Promise(resolve => setTimeout(resolve, 25));
    const viewer = await subscribe({ device_scale_factor: scale }), expected = ['w', 'p'].map(id => [id, scale === 2 ? '0000ff' : 'ff0000', scale === 2 ? '2' : null]);
    assert.deepEqual(await settleImages(viewer.next, imageViews(await viewer.next(), ['w', 'p']), expected), expected);
  }, { ...DENSITY_ROUTES, '/frame': { type: 'text/html', body: `<!doctype html><body style="margin:0">${FRAME_IMAGES}` } }));

test("MP-10: past the resource-key budget the least recently used URL mapping goes; new images keep getting keys", () => mirrored(
  `<div id="g"></div><script>const g=document.getElementById("g");for(let i=0;i<4200;i++){const img=document.createElement("img");img.width=1;img.height=1;img.src="data:image/gif;base64,R0lGODlhAQABAAAAACw=#"+i;g.append(img)}</script>`, async ({ next }) => {
    const snapshot = await next(), images = snapshot.nodes.filter(row => row[2] === "img");
    assert.equal(images.length, 4200);
    assert.equal(images.filter(row => typeof row[4]?.res === "string").length, 4200, "MP-10: every image has a key");
    assert.equal(new Set(images.map(row => row[4].res)).size, 4200, "MP-10: keys are never reused");
  }));

// browserperf r10: every record of a nested-generator walk passed through each enclosing level, so a deep page cost
// time in proportion to records times depth (the walk is now one explicit stack).
test("MP-08/MP-10: a snapshot of a deeply nested page costs about what a flat one does", () => mirrored(
  `<div id="deep"></div><div id="flat"></div><script>let d=document.getElementById("deep");for(let i=0;i<400;i++){const c=document.createElement("div");d.append(c);d=c}for(let i=0;i<6000;i++)d.append(document.createElement("b"));const f=document.getElementById("flat");for(let i=0;i<6000;i++)f.append(document.createElement("i"))</script>`, async ({ next, host }) => {
    assert.equal((await next()).reset, true);
    const stream = [...host.mirror.streams.values()][0], time = away => host.mirror.v2.evaluate(stream.world, `(() => { const away = document.getElementById(${JSON.stringify(away)}); away.remove(); const t = performance.now(); ${stream.world.ref}.snapshot(); const ms = performance.now() - t; document.body.append(away); return ms; })()`);
    const deep = [], flat = [];
    for (let i = 0; i < 3; i++) { flat.push(await time("deep")); deep.push(await time("flat")); }
    const median = list => list.sort((a, b) => a - b)[1];
    assert(median(deep) < 3 * median(flat) + 20, `deep ${median(deep).toFixed(1)} ms vs flat ${median(flat).toFixed(1)} ms`);
  }));

// #1073 review: a URL evicted from the key budget keeps its key reserved, so a later URL whose hash lands on it gets another.
const urlKeyNumber = url => { let n = 2166136261; for (let i = 0; i < url.length; i++) n = Math.imul(n ^ url.charCodeAt(i), 16777619); return (n >>> 0) % 999999 + 1; };
const GIF = "data:image/gif;base64,R0lGODlhAQABAAAAACw=#k";
const [evicted, colliding] = (() => { const seen = new Map(); for (let i = 0; ; i++) { const n = urlKeyNumber(GIF + i); if (seen.has(n)) return [seen.get(n), i]; seen.set(n, i); } })();
test("MP-10: a URL whose key hash matches an evicted URL's key gets its own key while the evicted image is still mirrored", () => mirrored(
  `<div id="g"></div><script>const g=document.getElementById("g"),add=k=>{const img=document.createElement("img");img.width=1;img.height=1;img.src="${GIF}"+k;g.append(img)};add(${evicted});for(let i=0;i<4200;i++)add("f"+i);add(${colliding})</script>`, async ({ next }) => {
    const snapshot = await next(), images = snapshot.nodes.filter(row => row[2] === "img");
    assert.equal(images.length, 4202);
    const [first, last] = [images[0][4].res, images.at(-1)[4].res];
    assert.notEqual(first, last, "MP-10: the evicted image's key is never handed to another URL in the same document");
  }));

// Audit 2026-10-10 §4.7: opaque regions as element pixels, not viewport screenshots (R8-3, item 15).
const { decodePng } = await import("./kernel-browser-pixels.mjs");
// Row 1449 (anthropic.com): the still of a video from another site is cut out of the screen, which already shows the dark layer the
// page lays over it; the viewer's copy draws that layer again, so the still must hold the video as it is below it.
test("Row 1449: a video's still from the screen does not hold the see-through layer above it", () => mirrored(
  `<style>body{margin:0}main{position:relative;width:320px}video{display:block;width:320px;height:180px;background:#d08040}i{position:absolute;inset:0;pointer-events:none}</style>${['', '<i style="background:rgba(20,20,60,.6);opacity:.5"></i>', '<i style="background:rgba(20,20,60,.6);left:50%"></i>', '<i style="background:rgba(20,20,60,.6);opacity:.5"></i>'].map((layer, n) => `<main${n === 3 ? ' style="height:120px;overflow:hidden"' : ''}><video id="v${n}" src="http://localhost:PORT/alpha.webm" preload="auto"></video>${layer}</main>`).join('')}`,
  async ({ next, evaluate, host, subscription_id }) => {
    await evaluate(`Promise.all([...document.querySelectorAll('video')].map(v => v.readyState >= 2 || new Promise(done => v.addEventListener('loadeddata', done, { once: true })))).then(() => true)`);
    const stills = new Map(), take = packet => { for (const tile of packet.tiles ?? []) stills.set(tile.node_id, decodePng(tile.data_base64)); };
    take(await next());
    const world = host.mirror.streams.get(subscription_id).world, ids = await host.mirror.v2.evaluate(world, `['v0','v1','v2','v3'].map(id => ${world.ref}.idOfNode.call(document.getElementById(id)))`);
    for (let i = 0; i < 12 && !ids.every(id => stills.has(id)); i++) take(await next(300));
    const at = (id, x, y) => { const { width, pixels } = stills.get(id), i = (y * width + x) * 4; return [...pixels.subarray(i, i + 3)]; }, near = (a, b) => a.every((v, i) => Math.abs(v - b[i]) <= 3);
    for (const [x, y] of [[20, 20], [160, 90], [300, 160]]) assert(near(at(ids[1], x, y), at(ids[0], x, y)), `the video below the layer (${at(ids[1], x, y)}), as without one (${at(ids[0], x, y)})`);
    assert(near(at(ids[2], 20, 20), at(ids[0], 20, 20)) && !near(at(ids[2], 300, 160), at(ids[0], 300, 160)), "a layer over only a part of the video stays in the still as it is");
    for (const [x, y] of [[20, 20], [160, 100]]) assert(near(at(ids[3], x, y), at(ids[0], x, y)), `the same under a frame that cuts the video off (${at(ids[3], x, y)})`);
    // The layer behind a cookie window (cnn.com): anywhere in the page, over all of it, half faded by its own wrapper.
    await evaluate(`document.body.insertAdjacentHTML('beforeend', '<section style="opacity:.8"><div><p style="position:fixed;inset:0;margin:0;background:rgba(0,0,0,.5);z-index:9"></p></div></section>')`);
    stills.delete(ids[0]);
    const before = [208, 128, 64];
    for (let i = 0; i < 12 && !(stills.has(ids[0]) && near(at(ids[0], 20, 20), before)); i++) take(await next(300));
    const shown = decodePng((await host.screenshot(host.tabs.get([...host.tabs.keys()][0]))).data_base64).pixels.subarray((20 * 1280 + 20) * 4, (20 * 1280 + 20) * 4 + 3);
    assert(!near([...shown], before), `the page shows the layer (${[...shown]})`);
    assert(!stills.has(ids[0]) || near(at(ids[0], 20, 20), before), `the still stays without it (${stills.has(ids[0]) && at(ids[0], 20, 20)})`);
  }, { "/alpha.webm": alphaWebm }));

// MP-08/MP-10: a video's poster travels as a resource key with its bytes, as an image's source does: a tile the kernel sends
// no still for (a transformed or cross-origin video, airbnb's category icons) shows what Chrome draws before playback.
test("MP-10: a video tile's poster travels as a resource key with its bytes; a new poster sends its key, a removed one none", () => mirrored(
  '<span style="display:inline-block;transform:scale(2);transform-origin:0 0"><video id="v" poster="/poster.svg" preload="none" playsinline style="display:block;width:36px;height:36px"></video></span>', async ({ next, evaluate }) => {
    const snapshot = await next();
    let id = 0, video; for (const row of snapshot.nodes) { id += row[0]; if (row[2] === 5 && row[3]?.id === "v") video = { id: `n${id}`, attrs: row[3], ...(row[4] ?? {}) }; }
    assert(video, "MP-10: the video is a tile");
    assert.match(video.res ?? "", /^r[0-9]+$/, "MP-10: the tile carries its poster's key");
    assert.equal(video.attrs.poster, undefined, "MP-11: the poster URL itself never travels");
    const delivered = [...snapshot.resources], bytesOf = key => delivered.filter(r => r.key === key).map(r => Buffer.from(r.data_base64, "base64").toString()).join("");
    for (let i = 0; i < 10 && !bytesOf(video.res).includes("#c0ffee"); i++) delivered.push(...(await next(500)).resources);
    assert(bytesOf(video.res).includes("#c0ffee"), "MP-10: the poster's bytes reach the viewer under its key");
    await evaluate("document.getElementById('v').poster = '/other.svg'; true");
    let key = video.res;
    for (let i = 0; i < 10 && (key === video.res || !bytesOf(key).includes("#0ff1ce")); i++) { const packet = await next(500); delivered.push(...packet.resources); for (const op of packet.ops ?? []) if (op.op === "res" && op.id === video.id) key = op.res; }
    assert.notEqual(key, video.res, "MP-10: a new poster sends its key");
    assert(bytesOf(key).includes("#0ff1ce"), "MP-10: and its bytes");
    await evaluate("document.getElementById('v').removeAttribute('poster'); true");
    for (let i = 0; i < 10 && key !== null; i++) for (const op of (await next(500)).ops ?? []) if (op.op === "res" && op.id === video.id) key = op.res;
    assert.equal(key, null, "MP-10: a removed poster sends no key");
  }, { "/poster.svg": { type: "image/svg+xml", body: '<svg xmlns="http://www.w3.org/2000/svg" width="36" height="36"><path fill="#c0ffee" d="M0 0h36v36H0z"/></svg>' },
       "/other.svg": { type: "image/svg+xml", body: '<svg xmlns="http://www.w3.org/2000/svg" width="36" height="36"><path fill="#0ff1ce" d="M0 0h36v36H0z"/></svg>' } }));

const tilePixels = tile => { const png = Buffer.from(tile.data_base64, "base64"), width = png.readUInt32BE(16), height = png.readUInt32BE(20), { pixels } = decodePng(tile.data_base64, 1, { width, height }); let red = 0, blue = 0; for (let i = 0; i < pixels.length; i += 4) { if (pixels[i] > 200 && pixels[i + 2] < 60) red++; if (pixels[i + 2] > 200 && pixels[i] < 60) blue++; } return { width, height, red, blue }; };
const canvasPage = '<div style="position:relative"><canvas id="c" width="300" height="150"></canvas><div style="position:absolute;left:0;top:0;width:300px;height:40px;background:rgb(0,0,255)">controls</div></div>' +
  '<div style="transform:scale(0.5);transform-origin:0 0;width:400px;height:200px"><canvas id="t" width="200" height="100" style="width:200px;height:100px"></canvas></div>' +
  '<script>for(const id of ["c","t"]){const g=document.getElementById(id).getContext("2d");g.fillStyle="rgb(255,0,0)";g.fillRect(0,0,400,400)}</script>';
test("MP-10: a canvas region is its own pixels: an overlay above it is not baked in, and under a scale transform it keeps its layout size", () => mirrored(canvasPage, async ({ next }) => {
  const snapshot = await next(), tiles = new Map(snapshot.tiles.map(tile => [tile.node_id, tile]));
  const records = []; let id = 0; for (const row of snapshot.nodes) { id += row[0]; if (row[2] === 5) records.push({ id: `n${id}`, ...(row[4] ?? {}), attrs: row[3] }); }
  const [overlaid, scaled] = ["c", "t"].map(name => records.find(r => r.attrs?.id === name));
  const a = tilePixels(tiles.get(overlaid.id)), b = tilePixels(tiles.get(scaled.id));
  assert.equal(a.blue, 0, "MP-10: the overlay is mirrored DOM, not pixels of the canvas");
  assert(a.red > 0.9 * a.width * a.height, "MP-10: the canvas bitmap travels");
  assert.deepEqual(scaled.size, [200, 100], "MP-10: the region keeps its layout size (the viewer applies the transform)");
  assert.deepEqual([tiles.get(scaled.id).width, tiles.get(scaled.id).height, b.red === b.width * b.height], [200, 100, true]);
}));

// Landing 18: a headed browser sends a reset's page copy first and captures its screenshot crops on the following credit.
const cropPacket = async ({ next, host }) => {
  const reset = await next();
  if (!host.chromium.display) return reset;
  assert.equal(reset.tiles.length, 0, "MP-10: headed, the reset packet carries the page copy before its crops");
  return { ...reset, tiles: (await next(1000)).tiles };
};
test("MP-10: a tainted canvas falls back to a screenshot crop; under a filter (doubly applied) the page stays DOM and the region gets a video lease", () => mirrored(
  '<div id="wrap"><canvas id="c" width="120" height="60"></canvas></div><script>const i=new Image();i.onload=()=>{document.getElementById("c").getContext("2d").drawImage(i,0,0);window.drawn=true};i.src="http://localhost:PORT/tile.svg"</script>', async ctx => {
    const { next, evaluate } = ctx;
    for (let i = 0; i < 100 && await evaluate("window.drawn === true") !== true; i++) await new Promise(resolve => setTimeout(resolve, 20));
    const plain = await cropPacket(ctx);
    assert.equal(plain.fallback, undefined); assert.equal(plain.tiles.length, 1, "MP-10: the tainted canvas still shows (screenshot crop)");
    await evaluate("document.getElementById('wrap').style.filter='grayscale(1)';true");
    await settle(1100);
    let crop = 0;
    const filtered = await next(1000); crop += filtered.tiles.length;
    const packet = await stayDom(next, 3500, "MP-10: a filtered region never hands the page to video");
    assert.equal(crop + packet.seenTiles, 0, "MP-10: a filtered region's screenshot already holds the filter, as a background it would be filtered again: no still");
    const lease = await regionLease(ctx, packet.sequence);
    assert.equal(lease.rect.width, 120); assert.equal(lease.rect.height, 60);
  }, { "/tile.svg": { type: "image/svg+xml", body: '<svg xmlns="http://www.w3.org/2000/svg" width="120" height="60"><rect width="120" height="60" fill="rgb(255,0,0)"/></svg>' } }));

test("MP-11: a Vault-filled plain field that changes its own display is re-serialized as a mask with the new display", () => mirrored('<form><input id="v" value="filled"><p>after</p></form>', async ({ next, evaluate, host }) => {
  const tab = [...host.tabs.values()][0], { connection, sessionId } = await host.browser.resolvePageTarget(tab.target_id);
  const { root } = await connection.send("DOM.getDocument", { depth: 0 }, sessionId), { nodeId } = await connection.send("DOM.querySelector", { nodeId: root.nodeId, selector: "#v" }, sessionId);
  const { node } = await connection.send("DOM.describeNode", { nodeId }, sessionId);
  await host.protect({ values: ["filled"], targets: [{ kind: "browser", target_id: tab.target_id, document_id: tab.document_id, node_ref: `backend:${node.backendNodeId}` }] });
  const masks = packet => { const out = []; let id = 0; for (const row of packet.nodes ?? []) { id += row[0]; if (row[2] === 4) out.push(row[4]); } for (const op of packet.ops ?? []) if (op.op === "children") { let at = 0; for (const row of op.nodes) { at += row[0]; if (row[2] === 4) out.push(row[4]); } } return out; };
  const first = await next(0, true);
  assert.deepEqual(masks(first).map(mask => mask.display), ["inline-block"]);
  await evaluate("document.getElementById('v').style.display='block';true");
  let packet = await next(1000); for (let i = 0; i < 3 && !masks(packet).length; i++) packet = await next(1000);
  assert.deepEqual(masks(packet).map(mask => mask.display), ["block"], "MP-11: the viewer's mask follows the field's display");
  assert.doesNotMatch(JSON.stringify(packet), /filled/, "MP-11: the protected value never travels");
}));

// Round 9 hosted finding: a focus whose page handler changes the field's attributes (aria-expanded) must not
// refuse the range sent with it (same viewer epoch); ordinary attribute churn only refuses clicks.
test("MP-08: focus, range and text sent together for a field whose focus handler changes its attributes all apply", () => mirrored(
  '<input id="b" value="zqxj wvkpq"><script>b.addEventListener("focus",()=>{b.setAttribute("aria-expanded","true");b.className="open"})</script>', async ({ next, evaluate, input }) => {
    const snapshot = await next(), id = elements(snapshot).find(([, , attrs]) => attrs.id === "b")[0];
    for (const action of [{ kind: "focus", node_id: id }, { kind: "selection", anchor_id: id, anchor_offset: 10, focus_id: id, focus_offset: 5 }, { kind: "text", text: "delta" }]) {
      await input(snapshot.sequence, action);
      if (action.kind === "focus") await next(600); // the attribute change reaches the kernel's stream (not the viewer)
    }
    assert.equal(await evaluate("b.value"), "zqxj delta");
  }));

test("MP-10: review #941 R8-2 an SVG image's changed href / xlink:href reaches the viewer as a resource update (external, fragment, removed)", () => mirrored(
  `<svg width="200" height="60"><defs><image id="sym" href="/a.svg" width="10" height="10"/></defs><image id="h" href="/a.svg" width="40" height="40"/><image id="x" xlink:href="/a.svg" x="50" width="40" height="40"/></svg>`, async ({ next, evaluate }) => {
    await new Promise(resolve => setTimeout(resolve, 300));
    const snapshot = await next(), ids = new Map(rows(snapshot.nodes).filter(r => r.tag === "image").map((r, i) => [["sym", "h", "x"][i], r.id]));
    await evaluate(`new Promise(resolve=>{const i=new Image();i.onload=()=>resolve(true);i.src='/b.svg'}).then(()=>{h.setAttribute('href','/b.svg');x.setAttributeNS('http://www.w3.org/1999/xlink','xlink:href','/b.svg');return true})`);
    const packets = []; for (let i = 0; i < 8 && !packets.some(p => p.resources.some(r => Buffer.from(r.data_base64, "base64").toString().includes("#0a0b0c"))); i++) packets.push(await next(1000));
    const ops = packets.flatMap(p => p.ops), bKey = packets.flatMap(p => p.resources).find(r => Buffer.from(r.data_base64, "base64").toString().includes("#0a0b0c"))?.key;
    assert(bKey, "MP-10: the new image's bytes arrived");
    for (const name of ["h", "x"]) {
      const mine = ops.filter(op => op.id === ids.get(name));
      assert.deepEqual(mine.filter(op => op.op === "res").map(op => op.res), [bKey], `MP-10: ${name} gets the new key (${JSON.stringify(mine)})`);
      assert(!mine.some(op => op.op === "attr" && op.name === "href" && op.value === null), `MP-10: ${name} keeps its image (no href removal)`);
    }
    // To a fragment, then removed: the key goes, the fragment travels as an attribute.
    await evaluate("h.setAttribute('href','#sym');x.removeAttributeNS('http://www.w3.org/1999/xlink','href');true");
    const later = (await next(1000)).ops;
    // An attribute op by its name; no sheet selects on href, so its value (chariox-href) does not travel.
    const named = op => op.op === "res" ? ["res", op.res] : [op.name, op.value];
    assert.deepEqual(later.filter(op => op.id === ids.get("h")).map(named), [["res", null], ["href", "#sym"]]);
    assert.deepEqual(later.filter(op => op.id === ids.get("x")).map(named), [["res", null], ["href", null]]);
  }, {
    "/a.svg": { type: "image/svg+xml", body: svg("#010203") },
    "/b.svg": { type: "image/svg+xml", body: svg("#0a0b0c") },
  }));

test("MP-10: residue 2.4-13 a collapsed selection (the caret) inside editable content reaches the viewer; outside editable content it stays null", () => mirrored(
  '<div id="ed" contenteditable="true">hello world</div><p id="p">plain text</p>', async ({ next, evaluate }) => {
    const snapshot = await next(), text = texts(snapshot);
    await evaluate("ed.focus();getSelection().collapse(ed.firstChild,5);true");
    let packet = await next(1000);
    assert.deepEqual(packet.selection, { anchor_id: text.get("hello world"), anchor_offset: 5, focus_id: text.get("hello world"), focus_offset: 5 }, "MP-10: the kernel's caret travels");
    await evaluate("getSelection().collapse(ed.firstChild,2);true");
    packet = await next(1000);
    assert.equal(packet.selection?.anchor_offset, 2, "MP-10: a moved caret travels");
    await evaluate("ed.blur();getSelection().collapse(p.firstChild,3);true");
    packet = await next(1000);
    assert.equal(packet.selection ?? null, null, "MP-10: a caret outside editable content is no selection");
  }));

test("MP-10: residue 2.5-16 an open shadow root attached late to an ordinary (non-custom) host reaches the viewer", () => mirrored(
  '<div id="h">light</div><p>after</p>', async ({ next, evaluate }) => {
    const snapshot = await next(), host = rows(snapshot.nodes).find(r => r.tag === "div" && r.attrs.id === "h").id;
    await evaluate("h.attachShadow({mode:'open'}).innerHTML='<b>shadow text</b><slot></slot>';true");
    const ops = []; for (let i = 0; i < 6 && !ops.some(op => op.op === "children" && op.id === host); i++) ops.push(...(await next(1000)).ops);
    const children = ops.find(op => op.op === "children" && op.id === host);
    assert(children, "MP-10: the host's children change");
    const shadow = rows(children.nodes).length ? children.nodes : [];
    assert(JSON.stringify(shadow).includes("shadow text") && children.nodes.some(row => row[2] === 2), `MP-10: the shadow root and its content travel (${JSON.stringify(children)})`);
  }));

test("MP-11: every Vault-filled non-password field is masked like the pixel path (month, date, tel, textarea); a filled password field is not a mask", () => mirrored(
  '<form><input id="m" type="month" value="2031-04"><input id="d" type="date" value="2031-04-30"><input id="t" type="tel" value="5550100"><textarea id="a">note1234</textarea><input id="p" type="password" value="pw998877"><p>after</p></form>', async ({ next, host }) => {
    const tab = [...host.tabs.values()][0], { connection, sessionId } = await host.browser.resolvePageTarget(tab.target_id);
    const { root } = await connection.send("DOM.getDocument", { depth: 0 }, sessionId), targets = [];
    for (const id of ["m", "d", "t", "a", "p"]) { const { nodeId } = await connection.send("DOM.querySelector", { nodeId: root.nodeId, selector: `#${id}` }, sessionId); const { node } = await connection.send("DOM.describeNode", { nodeId }, sessionId); targets.push({ kind: "browser", target_id: tab.target_id, document_id: tab.document_id, node_ref: `backend:${node.backendNodeId}` }); }
    await host.protect({ values: ["2031-04", "2031-04-30", "5550100", "note1234", "pw998877"], targets });
    const packet = await next(0, true), wire = JSON.stringify(packet);
    assert.equal(packet.nodes.filter(row => row[2] === 4).length, 4, "MP-11: month, date, tel and textarea are masks");
    for (const value of ["2031-04", "5550100", "note1234", "pw998877"]) assert(!wire.includes(value), `MP-11: ${value} never travels`);
    assert(rows(packet.nodes).some(r => r.tag === "input" && r.attrs.id === "p" && /^•+$/.test(r.form?.value)), "MP-11: the password field stays a field showing dots");
  }));

test("VAUDIT S3: a captured value shown as page text is a mask in the mirror", () => mirrored(
  '<p>API keys</p><code id="k">sk_test_51VaudMirrorCaptured</code>', async ({ next, host }) => {
    const tab = [...host.tabs.values()][0], { connection, sessionId } = await host.browser.resolvePageTarget(tab.target_id);
    const { root } = await connection.send("DOM.getDocument", { depth: 0 }, sessionId);
    const { nodeId } = await connection.send("DOM.querySelector", { nodeId: root.nodeId, selector: "#k" }, sessionId);
    const { node } = await connection.send("DOM.describeNode", { nodeId }, sessionId);
    const value = "sk_test_51VaudMirrorCaptured", value_hash = createHash("sha256").update(value).digest("hex");
    await host.protect({ values: [value], targets: [{ kind: "browser", target_id: tab.target_id, document_id: tab.document_id, node_ref: `backend:${node.backendNodeId}`, value_hash, fill_revision: 1 }] });
    const packet = await next(0, true), wire = JSON.stringify(packet);
    assert.equal(packet.nodes.filter(row => row[2] === 4).length, 1, "VAUDIT S3: the captured code element is a mask");
    assert(!wire.includes(value) && wire.includes("API keys"), "VAUDIT S3: the value never travels; the rest of the page does");
  }));

test("VAUDIT S3 / AU-03: the kernel-named owner audience sees captured and filled values; every other stream stays masked", () => mirrored(
  '<p>API keys</p><code id="k">sk_test_51VaudOwnerView</code><input id="v" value="whsec_VaudOwnerFill">', async ({ next, host, subscribe }) => {
    const tab = [...host.tabs.values()][0], { connection, sessionId } = await host.browser.resolvePageTarget(tab.target_id);
    const { root } = await connection.send("DOM.getDocument", { depth: 0 }, sessionId), targets = [];
    for (const [id, value] of [["k", "sk_test_51VaudOwnerView"], ["v", "whsec_VaudOwnerFill"]]) {
      const { nodeId } = await connection.send("DOM.querySelector", { nodeId: root.nodeId, selector: `#${id}` }, sessionId);
      const { node } = await connection.send("DOM.describeNode", { nodeId }, sessionId);
      targets.push({ kind: "browser", target_id: tab.target_id, document_id: tab.document_id, node_ref: `backend:${node.backendNodeId}`, value_hash: createHash("sha256").update(value).digest("hex"), fill_revision: 1 });
    }
    await host.protect({ values: ["sk_test_51VaudOwnerView", "whsec_VaudOwnerFill"], targets });
    const masked = JSON.stringify(await next(0, true));
    for (const value of ["sk_test_51VaudOwnerView", "whsec_VaudOwnerFill"]) assert(!masked.includes(value), `AU-03: ${value} never reaches a masked stream`);
    const owner = await subscribe({ audience: "owner" });
    const shown = JSON.stringify(await owner.next(0, true));
    for (const value of ["sk_test_51VaudOwnerView", "whsec_VaudOwnerFill"]) assert(shown.includes(value), `AU-03: the owner's view shows ${value} as the page does`);
    const again = JSON.stringify(await next(0, true));
    assert(!again.includes("sk_test_51VaudOwnerView"), "AU-03: an owner stream never unmasks another stream");
    await assert.rejects(subscribe({ audience: "viewer" }), /kernel-owned/);
  }));

// Decision G (GitHub ref picker): the click's focus must not leave in a packet of its own ahead of the overlay the
// click renders a frame later; one packet carries both.
test("MP-10: a click that focuses a button and renders its overlay a frame later reaches the viewer as one packet", { skip: "row 1319: the click clears the press hold, so its focus leaves before an overlay drawn a frame later" }, () => mirrored(
  '<button id="b">main</button><div id="host"></div><script>b.addEventListener("click",()=>setTimeout(()=>{b.setAttribute("aria-expanded","true");host.innerHTML="<div class=overlay><h2>Switch branches/tags</h2></div>"},17))</script>', async ({ next, input }) => {
    const snapshot = await next(), button = elements(snapshot).find(([, tag, attrs]) => tag === "button" && attrs.id === "b")[0];
    await input(snapshot.sequence, { kind: "click", node_id: button, x: 5, y: 5 });
    const first = await next(1500);
    assert.equal(first.focused, button, "MP-10: the focus travels");
    assert(first.ops.some(op => op.op === "children") && JSON.stringify(first.ops).includes("Switch branches/tags"), `MP-10: with the overlay in the same packet: ${JSON.stringify(first.ops).slice(0, 300)}`);
  }));

test("Row 1319: Decision G holds a focus-only click through an already-armed long poll and ships plain or synchronous clicks promptly", () => mirrored(
  '<button id="b">main</button><button id="sync">sync</button><button id="plain">plain</button><div id="host"></div><script>b.addEventListener("click",()=>setTimeout(()=>{b.setAttribute("aria-expanded","true");host.innerHTML="<div class=overlay><h2>Armed ref picker</h2></div>"},17));sync.addEventListener("click",()=>{host.textContent="sync-done"})</script>', async ({ next, input }) => {
    const snapshot = await next();
    const byId = id => elements(snapshot).find(([, tag, attrs]) => tag === "button" && attrs.id === id)[0];
    const button = byId("b"), syncBtn = byId("sync"), plainBtn = byId("plain");
    // 1. Pre-armed long poll before the click still receives focus + 1-frame overlay in one packet.
    const pending = next(1500);
    await new Promise(resolve => setTimeout(resolve, 60));
    await input(snapshot.sequence, { kind: "click", node_id: button, x: 5, y: 5 });
    const first = await pending;
    assert.equal(first.focused, button, "Row 1319: focus travels with pre-armed long poll");
    assert(first.ops.some(op => op.op === "children") && JSON.stringify(first.ops).includes("Armed ref picker"), `Row 1319: overlay stays in same packet as focus: ${JSON.stringify(first.ops).slice(0, 300)}`);
    // 2. Synchronous DOM-mutating click ships immediately without stalling.
    const syncStart = Date.now();
    await input(first.sequence, { kind: "click", node_id: syncBtn, x: 5, y: 5 });
    const second = await next(1500);
    assert(JSON.stringify(second.ops).includes("sync-done"), "Row 1319: synchronous click mutation arrives");
    assert(Date.now() - syncStart < 500, "Row 1319: synchronous click does not stall");
    // 3. Plain focus-only click (no DOM mutation) still delivers focus promptly after the bounded hold.
    const plainStart = Date.now();
    await input(second.sequence, { kind: "click", node_id: plainBtn, x: 5, y: 5 });
    const third = await next(1500);
    assert.equal(third.focused, plainBtn, "Row 1319: focus-only click still delivers focus");
    assert(Date.now() - plainStart < 500, "Row 1319: focus-only click hold is bounded");
  }));

// MP-08/MP-10: focus emulation ahead of an input restores focus to the element the viewer already has. That focusin
// must not end the armed long poll (the re-armed poll would wait behind the input's own page task); a move does.
test("MP-08/MP-10: a focus event that leaves the reported focus unchanged keeps the long poll armed; a focus move ends it", () => mirrored(
  '<input id="a"><input id="b"><p id="p">one</p>', async ({ next, evaluate, host }) => {
    await evaluate("document.querySelector('#a').focus();true");
    const snapshot = await next(), ids = Object.fromEntries(elements(snapshot).filter(([, tag]) => tag === "input").map(([id, , attrs]) => [attrs.id, id]));
    assert.equal(snapshot.focused, ids.a);
    // Landing 18: the font stacks re-scan after the snapshot wakes an armed poll once, about 400 ms later, with no ops.
    // Take that packet before arming the poll this test counts.
    await new Promise(resolve => setTimeout(resolve, 500)); await next();
    const connection = host.browser.connection, send = connection.send;
    let waits = 0;
    connection.send = (method, params, session) => { if (method === "Runtime.evaluate" && params?.expression?.includes(".waitDrain(")) waits++; return send.call(connection, method, params, session); };
    try {
      const pending = next(1500);
      await new Promise(resolve => setTimeout(resolve, 200));
      await evaluate("const a=document.querySelector('#a');a.blur();a.focus();true");
      await new Promise(resolve => setTimeout(resolve, 200));
      await evaluate("document.querySelector('#p').textContent='two';true");
      const packet = await pending;
      assert(JSON.stringify(packet.ops).includes("two"), "MP-10: the change leaves in the armed poll");
      assert.equal(waits, 1, "MP-08: the unchanged focus did not end and re-arm the long poll");
      const started = Date.now(), moving = next(1500);
      await evaluate("document.querySelector('#b').focus();true");
      assert.equal((await moving).focused, ids.b, "MP-10: a focus move still travels");
      assert(Date.now() - started < 1000, "MP-10: at once, not at the poll bound");
    } finally { connection.send = send; }
  }));

test("Row 1320: deferred font stacks scan still wakes an armed long poll when a page actually has an absent font", () => mirrored(
  '<p style="font-family: \'Row1320MissingFont\', sans-serif">hello</p>', async ({ next }) => {
    const snap = await next();
    assert.equal(snap.reset, true);
    const packet = await next(1500);
    const fontOp = packet.ops.find(op => op.op === "fonts" && Array.isArray(op.absent) && op.absent.length > 0);
    assert.ok(fontOp, `Row 1320: expected deferred absent font op, got ${JSON.stringify(packet.ops).slice(0, 300)}`);
    assert.ok(fontOp.absent.some(f => /Row1320MissingFont/i.test(JSON.stringify(f))), `Row 1320: missing font named in absent list: ${JSON.stringify(fontOp.absent)}`);
  }, {}, { font_requirements: true, font_absent: true }));

// Round 10 drop drill (DPR1, 3.3 s after reconnect): the web transport replays the credit that was in flight when the
// socket dropped; the kernel answers the replay with the original run, which was still long-polling.
test("MP-10: a credit replayed after a reconnect ends the original credit's long poll (answered now, not after its wait)", () => mirrored('<p id="x">one</p>', async ({ next, host, subscription_id, generation }) => {
  const first = await next();
  const credit = () => host.request({ op: "mirror_next", subscription_id, generation, after_sequence: first.sequence, drift_nodes: [], wait_ms: 2000, command_id: "credit-lost-with-socket" });
  const started = Date.now(), original = credit().catch(error => error);
  await new Promise(resolve => setTimeout(resolve, 100));
  const replay = await credit(); const replayMs = Date.now() - started;
  assert.ok(replayMs < 800, `MP-10: the replay answered in ${replayMs} ms`);
  assert.equal((await original).sequence, replay.sequence, "MP-10: the same packet as the original credit");
}));

// Review #941 @36a395b05 finding 3: `@layer theme; @import ...` starts with a layer statement, so the import flag
// (which routes imported-sheet CSS events to their importer) must look past leading layer statements.
test("MP-10: review #941@36a395b05-3 a same-count declaration edit inside a sheet imported after a leading @layer statement reaches the viewer (also nested)", () => mirrored(
  '<link rel="stylesheet" href="/l.css"><p id="q">q</p><p id="r">r</p>', async ({ next, evaluate }) => {
    await new Promise(resolve => setTimeout(resolve, 300));
    assert.equal((await next()).reset, true);
    const css = async needle => { for (let i = 0; i < 5; i++) for (const op of (await next(1000)).ops) if (op.op === "css" && op.css.includes(needle)) return true; return false; };
    await evaluate("document.styleSheets[0].cssRules[1].styleSheet.cssRules[2].style.color='rgb(1, 2, 3)';true");
    assert(await css("rgb(1, 2, 3)"), "MP-10: the imported declaration edit reaches the viewer");
    await evaluate("document.styleSheets[0].cssRules[1].styleSheet.cssRules[1].styleSheet.cssRules[0].style.color='rgb(4, 5, 6)';true");
    assert(await css("rgb(4, 5, 6)"), "MP-10: a nested imported declaration edit reaches the viewer");
  }, {
    "/l.css": { type: "text/css", body: '@layer theme, base;\n@import url("t.css") layer(theme);' },
    "/t.css": { type: "text/css", body: '@layer inner;\n@import url("n.css") layer(inner);\n#q{color:rgb(9, 9, 9)}' },
    "/n.css": { type: "text/css", body: "#r{color:rgb(8, 8, 8)}" },
  }));

// Review #941 @36a395b05 finding 6: `sheet.media.mediaText = ...` / `appendMedium` change a style or link sheet's
// effective condition without a mutation or CSS event; the viewer's copy must follow (readable and no-CORS sheets).
test("MP-10: review #941@36a395b05-6 CSSOM media-list edits of style and no-CORS link sheets reach the viewer (deltas and the next snapshot)", () => mirrored(
  '<style id="s">#q{color:rgb(9, 9, 9)}</style><link id="l" rel="stylesheet" href="http://localhost:PORT/x.css"><p id="q">q</p><p id="r">r</p>', async ({ next, evaluate }) => {
    await new Promise(resolve => setTimeout(resolve, 300));
    const [s, l] = elements(await next()).filter(([, tag]) => tag === "style").map(([id]) => id);
    const media = async (id, value) => { for (let i = 0; i < 4; i++) if ((await next(1000)).ops.some(op => op.op === "attr" && op.id === id && op.name === "media" && op.value === value)) return true; return false; };
    await evaluate("s.sheet.media.mediaText='print';true");
    assert(await media(s, "print"), "MP-10: the style sheet's new media list reaches the viewer");
    await evaluate("l.sheet.media.appendMedium('print');true");
    assert(await media(l, "print"), "MP-10: the no-CORS link sheet's appended medium reaches the viewer");
    const snapshot = await next(0, true);
    assert.deepEqual(elements(snapshot).filter(([, tag]) => tag === "style").map(([, , attrs]) => attrs.media), ["print", "print"], "MP-10: a snapshot serializes the effective media list");
    await evaluate("s.sheet.media.mediaText='';true");
    assert(await media(elements(snapshot).filter(([, tag]) => tag === "style")[0][0], null), "MP-10: clearing the media list reaches the viewer");
  }, { "/x.css": { type: "text/css", body: "#r{color:rgb(8, 8, 8)}" } }));

// r61 GitHub coverage: Chrome serializes `border:var(--w) solid; border-color:var(--c)` as empty longhands
// (`border-top-width: ;`) which a viewer parser drops: the borders of every such rule vanished (C_area 0.61). A linked sheet
// whose CSSOM text came out that way travels as its source text.
test("MP-10: a linked sheet whose CSSOM serialization drops var() shorthand longhands keeps its borders", () => mirrored(
  '<link rel="stylesheet" href="/gh.css"><div class="b" style="width:50px;height:20px">x</div>', async ({ next }) => {
    const packets = [await next()];
    for (let i = 0; i < 5; i++) packets.push(await next(500));
    const css = mirroredCss(packets);
    assert(css.includes("var(--w)"), `MP-10: the var() shorthand reaches the viewer: ${css.slice(0, 300)}`);
    assert(!/[;{]\s*(?!--)[a-z][a-z-]*:\s*;/.test(css), `MP-10: no empty longhand reaches the viewer: ${css.slice(0, 300)}`);
  }, { "/gh.css": { type: "text/css", body: ".b{--w:3px;--c:red;border:var(--w) solid;border-color:var(--c)}" } }));

test("MP-10: linked lossy CSS stops CSSOM serialization before unused suffix rules", () => mirrored(
  '<link rel="stylesheet" href="/gh.css"><p>fixture</p>', async ({ next, evaluate, host, subscription_id }) => {
    const initial=[await next()];for(let i=0;i<5;i++)initial.push(await next(500));
    const initialCss=mirroredCss(initial)+'\n'+initial.flatMap(packet=>Object.values(packet.sheets??{})).join('\n');
    assert(initialCss.includes('var(--w)'),`MP-10: source fallback preserves the lossy shorthand: ${initialCss.slice(0,300)}`);
    assert(initialCss.includes('suffix-marker-199'),`MP-10: source fallback preserves CSSOM suffix rules: ${initialCss.slice(-300)}`);
    const world=host.mirror.streams.get(subscription_id).world;
    await host.mirror.v2.evaluate(world, `(()=>{
      let prototype=CSSStyleRule.prototype,descriptor;
      while(prototype&&!descriptor){descriptor=Object.getOwnPropertyDescriptor(prototype,'cssText');prototype=Object.getPrototypeOf(prototype)}
      if(!descriptor?.get||!descriptor.configurable)throw Error('CSSStyleRule cssText getter unavailable');
      globalThis.__mirrorLossySuffixReads=0;
      Object.defineProperty(CSSStyleRule.prototype,'cssText',{configurable:true,enumerable:descriptor.enumerable,get(){if(this.selectorText==='.tail')globalThis.__mirrorLossySuffixReads++;return descriptor.get.call(this)}});
      return true;
    })()`);
    const reset=await next(0,true);
    assert.equal(reset.reset,true,'MP-10: the measured serialization is a real source reset');
    const suffixReads=await host.mirror.v2.evaluate(world,'globalThis.__mirrorLossySuffixReads');
    assert.equal(suffixReads,0,`MP-10: serialization stops at the first lossy rule; read ${suffixReads} suffix rules`);
  }, { "/gh.css": { type: "text/css", body: "p{border:var(--w) solid;border-color:red}" + Array.from({length:200},(_,i)=>`.tail{--suffix-marker-${i}:${i}}`).join("") + ".tail{--suffix-marker-199:199}" } }));

// mirrorfid (pancake.ai/login): Tailwind writes `content-['']` as `.content-\[\'\'\]`; an escaped quote in a
// selector is not a string, so the source text after it must still reach the viewer.
test("MP-10: linked lossy CSS read as source keeps the rules after an escaped quote in a selector", () => mirrored(
  '<link rel="stylesheet" href="/gh.css"><p class="b">fixture</p>', async ({ next }) => {
    const packets = [await next()];
    for (let i = 0; i < 5; i++) packets.push(await next(500));
    const css = mirroredCss(packets) + "\n" + packets.flatMap(packet => Object.values(packet.sheets ?? {})).join("\n");
    assert(css.includes("var(--w)"), `MP-10: the lossy sheet is read as source text: ${css.slice(0, 300)}`);
    assert(css.includes("after-quote-marker"), `MP-10: rules after the escaped quote reach the viewer: ${css.slice(-300)}`);
  }, { "/gh.css": { type: "text/css", body: "@layer utilities{.before\\:content-\\[\\'\\'\\]:before{content:''}.b{border:var(--w) solid;border-color:red}.b{--after-quote-marker:1}}" } }));

// A `{` inside a string in an at-rule's prelude (`@supports (content:"{")`) does not open the block.
test("MP-10: linked lossy CSS read as source keeps an at-rule whose prelude has a brace in a string", () => mirrored(
  '<link rel="stylesheet" href="/gh.css"><p class="b">fixture</p>', async ({ next }) => {
    const packets = [await next()];
    for (let i = 0; i < 5; i++) packets.push(await next(500));
    assert.equal(packets.find(packet => packet.fallback)?.fallback, undefined, "MP-10: the whole sheet is copied, no video");
    const css = mirroredCss(packets) + "\n" + packets.flatMap(packet => Object.values(packet.sheets ?? {})).join("\n");
    assert(css.includes("supports-marker"), `MP-10: the rules inside the at-rule reach the viewer: ${css.slice(-300)}`);
  }, { "/gh.css": { type: "text/css", body: '@supports (content:"{"){.b{border:var(--w) solid;border-color:red}.b{--supports-marker:1}}' } }));

// MIRROR-FIDELITY-GUARD: a stylesheet copy with fewer rules than the page's own is never published as the page.
test("MP-10: a stylesheet the mirror cannot copy whole selects the whole-page video", () => mirrored(
  '<link rel="stylesheet" href="/gh.css"><p class="tail">fixture</p>', async ({ next, evaluate, host, subscription_id }) => {
    assert.equal((await next()).fallback, undefined, "MP-10: the complete sheet is mirrored");
    // Fault injection in the observer's world and in the keepalive blank page, where a linked sheet's source parses aside
    // (Landing 14): one rule serializes as nothing; a page edit makes the observer copy the sheet again.
    const fault = `(()=>{
      let prototype=CSSStyleRule.prototype,descriptor;
      while(prototype&&!descriptor){descriptor=Object.getOwnPropertyDescriptor(prototype,'cssText');prototype=Object.getPrototypeOf(prototype)}
      Object.defineProperty(CSSStyleRule.prototype,'cssText',{configurable:true,enumerable:descriptor.enumerable,get(){return this.selectorText==='.tail'?'':descriptor.get.call(this)}});
      return true;
    })()`;
    await host.mirror.v2.evaluate(host.mirror.streams.get(subscription_id).world, fault);
    const aside = await host.browser.resolvePageTarget(host.keepaliveTarget);
    await aside.connection.send("Runtime.evaluate", { expression: fault, returnByValue: true }, aside.sessionId);
    await evaluate("document.styleSheets[0].insertRule('b{color:green}', 0), true");
    const packets = [];
    for (let i = 0; i < 6 && !packets.at(-1)?.fallback; i++) packets.push(await next(500));
    assert.equal(packets.at(-1).fallback, "css_incomplete", `MP-10: an incomplete copy selects the video: ${JSON.stringify(packets.map(p => [p.sequence, p.reset, p.fallback ?? null, p.ops?.map(o => o.op).join()]))}`);
  }, { "/gh.css": { type: "text/css", body: "p{color:red}.tail{color:blue}" } }));

// The guard's live probe: an unquoted url() with a `}` is valid CSS, but the source-text copy splits the rule there.
// At the top level the copy loses rules; inside a block it moves a rule out of it. Either way the page shows as video.
test("MP-10: a source-text copy whose rules differ from the page's own selects the whole-page video", async () => {
  for (const body of ["p{border:var(--w) solid;border-color:red}.b{background:url(/a}b.png)}.b{--after:1}",
    "p{border:var(--w) solid;border-color:red}@media (min-width:1px){.b{background:url(/a}b.png)}.b{--after:1}}"])
    await mirrored('<link rel="stylesheet" href="/gh.css"><p class="b">fixture</p>', async ({ next }) => {
      const packets = [await next()];
      for (let i = 0; i < 5 && !packets.at(-1).fallback; i++) packets.push(await next(500));
      assert.equal(packets.at(-1).fallback, "css_incomplete", body);
    }, { "/gh.css": { type: "text/css", body } });
});

// The same guard inside a cross-origin frame: the child is not mounted unstyled, its owner stays an opaque region.
test("MP-10: a cross-origin frame whose sheet's source copy would lose rules is an opaque region, not an unstyled child", () => mirrored(
  '<p>top</p><iframe src="http://localhost:PORT/frame" style="width:300px;height:100px"></iframe>', async ({ next }) => {
    await settle(500);
    const packet = await next();
    assert.equal(packet.reset, true);
    assert.equal(packet.fallback, undefined, "MP-10: the page itself stays a DOM mirror");
    assert(!JSON.stringify(packet.nodes).includes("framed"), "MP-10: the child document is not published without its style");
    assert(packet.nodes.some(row => row[4]?.reason === "cross_origin_frame"), `MP-10: the frame is an opaque region: ${JSON.stringify(packet.nodes.filter(row => row[2] === "iframe" || row[4]?.reason))}`);
  }, {
    "/frame": { type: "text/html", body: '<!doctype html><link rel="stylesheet" href="http://127.0.0.1:PORT/frame.css"><p class="b">framed</p>' },
    "/frame.css": { type: "text/css", body: "p{border:var(--w) solid;border-color:red}.b{background:url(/a}b.png)}.b{--after:1}" },
  }));

test("MP-10: a lossy sheet a cross-origin frame links later selects the whole-page video", () => mirrored(
  '<p>top</p><iframe src="http://localhost:PORT/frame" style="width:300px;height:100px"></iframe>', async ({ next, evaluate }) => {
    await settle(500);
    const first = await next();
    assert.equal(first.fallback, undefined);
    assert(JSON.stringify(first.nodes).includes("framed"), "MP-10: the plain frame is mirrored");
    await evaluate("document.querySelector('iframe').contentWindow.postMessage('link', '*'), true");
    const packets = [];
    for (let i = 0; i < 8 && !packets.at(-1)?.fallback; i++) packets.push(await next(500));
    assert.equal(packets.at(-1).fallback, "css_incomplete", `MP-10: the frame's incomplete copy selects the video: ${JSON.stringify(packets.map(p => [p.sequence, p.reset, p.fallback ?? null]))}`);
  }, {
    "/frame": { type: "text/html", body: '<!doctype html><p class="b">framed</p><script>addEventListener("message",()=>{const l=document.createElement("link");l.rel="stylesheet";l.href="http://127.0.0.1:PORT/frame.css";document.head.append(l)})</script>' },
    "/frame.css": { type: "text/css", body: "p{border:var(--w) solid;border-color:red}.b{background:url(/a}b.png)}.b{--after:1}" },
  }));

test("MP-08/MP-10: the next document reads a linked sheet the kernel read as source text the same way, borders kept", () => mirrored(
  '<link rel="stylesheet" href="/gh.css"><div class="b" style="width:50px;height:20px">a</div>', async ({ next, evaluate, host }) => {
    const first = [await next()];
    for (let i = 0; i < 5; i++) first.push(await next(500));
    assert(mirroredCss(first).includes("var(--w)"), "MP-10: the first document reads the lossy sheet as source text");
    await evaluate("location.href = '/b'").catch(() => {});
    for (let i = 0; i < 400 && await evaluate("location.pathname === '/b' && document.readyState === 'complete'").catch(() => false) !== true; i++) await settle(25);
    await host.request({ op: 'state' });
    let reset;
    for (let i = 0; i < 40 && reset === undefined; i++) { const packet = await next(300).catch(() => null); if (packet?.reset && packet.nodes.some(row => row[2] === 0 && row[3] === 'b')) reset = packet; }
    const packets = [reset];
    for (let i = 0; i < 5; i++) packets.push(await next(500));
    const css = mirroredCss(packets);
    assert(css.includes("var(--w)"), `MP-10: the next document's var() shorthand reaches the viewer: ${css.slice(0, 300)}`);
    assert(!/[;{]\s*(?!--)[a-z][a-z-]*:\s*;/.test(css), `MP-10: no empty longhand reaches the viewer: ${css.slice(0, 300)}`);
  }, {
    "/b": { type: "text/html", body: '<!doctype html><link rel="stylesheet" href="/gh.css"><div class="b" style="width:50px;height:20px">b</div>' },
    "/gh.css": { type: "text/css", body: ".b{--w:3px;--c:red;border:var(--w) solid;border-color:var(--c)}" },
  }));

// #1073 review: a linked sheet read as source text in one document is still read live in the next one, so a CSSOM
// edit that makes it serializable reaches the viewer.
test("MP-08/MP-10: a CSSOM edit of a linked sheet the previous document read as source text reaches the viewer", () => mirrored(
  '<link rel="stylesheet" href="/gh.css"><div class="b" style="width:50px;height:20px">a</div>', async ({ next, evaluate, host }) => {
    const first = [await next()];
    for (let i = 0; i < 5; i++) first.push(await next(500));
    assert(mirroredCss(first).includes("var(--w)"), "MP-10: the first document reads the lossy sheet as source text");
    await evaluate("location.href = '/b'").catch(() => {});
    for (let i = 0; i < 400 && await evaluate("location.pathname === '/b' && document.readyState === 'complete'").catch(() => false) !== true; i++) await settle(25);
    await host.request({ op: 'state' });
    let reset;
    for (let i = 0; i < 40 && reset === undefined; i++) { const packet = await next(300).catch(() => null); if (packet?.reset && packet.nodes.some(row => row[2] === 0 && row[3] === 'b')) reset = packet; }
    const packets = [reset];
    for (let i = 0; i < 3; i++) packets.push(await next(500));
    await evaluate("const s=document.styleSheets[0];s.deleteRule(0);s.insertRule('.b{color:rgb(1, 2, 3)}',0);true");
    for (let i = 0; i < 6 && !mirroredCss(packets).includes("rgb(1, 2, 3)"); i++) packets.push(await next(500));
    assert(mirroredCss(packets).includes("rgb(1, 2, 3)"), `MP-10: the edited rule reaches the viewer: ${mirroredCss(packets).slice(0, 300)}`);
  }, {
    "/b": { type: "text/html", body: '<!doctype html><link rel="stylesheet" href="/gh.css"><div class="b" style="width:50px;height:20px">b</div>' },
    "/gh.css": { type: "text/css", body: ".b{--w:3px;--c:red;border:var(--w) solid;border-color:var(--c)}" },
  }));

test("MP-10: an inline style attribute and a <style> element keep var() shorthand borders too", () => mirrored(
  '<style>.s{--w:3px;border:var(--w) solid;border-color:red}</style><div class="s" id="a" style="--w:3px;border:var(--w) solid;border-color:blue;width:40px">x</div>', async ({ next }) => {
    const packets = [await next()];
    for (let i = 0; i < 4; i++) packets.push(await next(500));
    const css = mirroredCss(packets), attrs = JSON.stringify(packets.flatMap(p => p.nodes ?? []));
    assert(css.includes("var(--w)"), `MP-10: the <style> source reaches the viewer: ${css.slice(0, 300)}`);
    assert(!/[;{]\s*(?!--)[a-z][a-z-]*:\s*;/.test(css), `MP-10: no empty longhand in the sheet: ${css.slice(0, 300)}`);
    assert(attrs.includes("border:var(--w) solid") || attrs.includes("border: var(--w) solid"), `MP-10: the style attribute keeps its shorthand: ${attrs.slice(0, 400)}`);
    assert(!/border-top-width: ;/.test(attrs), "MP-10: no empty longhand in the style attribute");
  }, {}));

// r61 DuckDuckGo results: result videos sit at opacity 0 (shown on hover) with no data yet. An invisible element paints
// nothing, so it must never hand the page to video (it did, "region_transform", whenever the carousel scrolled into view).
test("MP-10: a fully transparent opaque element never hands the page to video", () => mirrored(
  '<p>results</p><div style="height:20px"></div><div id="row" style="opacity:1"><video id="v" preload="none" style="opacity:0;width:189px;height:122px" src="http://localhost:PORT/none.mp4"></video><div style="opacity:0"><canvas id="c" width="80" height="40"></canvas></div><video id="h" preload="none" style="visibility:hidden;width:100px;height:60px"></video></div><div style="height:2000px"></div>', async ({ next }) => {
    const until = Date.now() + 4000; let packet = await next();
    assert.equal(packet.fallback, undefined);
    while (Date.now() < until) { packet = await next(500); assert.equal(packet.fallback, undefined, "MP-10: invisible media never hands the page to video"); }
  }, {}));

// r61 DuckDuckGo: a fade or slide distorts a region only while it runs. The page stays mirrored through a short
// distortion; only a lasting one hands it to video, and the cause is named.
test("MP-10: a transient or lasting distortion of a screenshot-crop region keeps the page mirrored (video patch, no whole-page fallback)", () => mirrored(
  '<div id="wrap"><canvas id="c" width="120" height="60"></canvas></div><script>const i=new Image();i.onload=()=>{document.getElementById("c").getContext("2d").drawImage(i,0,0);window.drawn=true};i.src="http://localhost:PORT/tile.svg"</script>', async ctx => {
    const { next, evaluate, host } = ctx;
    const marks = []; const timing = host.timing; host.timing = (name, ...rest) => { marks.push(name); return timing?.call(host, name, ...rest); };
    for (let i = 0; i < 100 && await evaluate("window.drawn === true") !== true; i++) await new Promise(resolve => setTimeout(resolve, 20));
    assert.equal((await next()).fallback, undefined);
    await evaluate("wrap.style.opacity='0.5';true");
    await stayDom(next, 1800, "MP-10: a short distortion never hands the page to video");
    await evaluate("wrap.style.opacity='';true");
    await settle(1100);
    for (let i = 0; i < 3; i++) assert.equal((await next(500)).fallback, undefined);
    await evaluate("wrap.style.filter='grayscale(1)';true");
    const packet = await stayDom(next, 5000, "MP-10: a lasting distortion never hands the page to video either");
    assert(!marks.some(m => /fallback/.test(m)), `MP-10: no fallback recorded: ${marks.filter(m => /fallback/.test(m))}`);
    assert.equal((await regionLease(ctx, packet.sequence)).rect.width, 120);
  }, { "/tile.svg": { type: "image/svg+xml", body: '<svg xmlns="http://www.w3.org/2000/svg" width="120" height="60"><rect width="120" height="60" fill="rgb(255,0,0)"/></svg>' } }));

// Review #941 @36a395b05 finding 5: rotate(180deg), scaleX(-1) and the rotate property keep the bounding size, and a
// translucent ancestor composites too: a viewport crop already holds that compositing, which the mirrored DOM applies
// again. Such regions hand the page to labelled video (it returns once the transform goes).
test("MP-10: review #941@36a395b05-5 a screenshot-crop region under a size-preserving transform or a translucent ancestor stays a DOM copy with a region lease at the on-screen rect", () => mirrored(
  '<div id="wrap"><canvas id="c" width="120" height="60"></canvas></div><script>const i=new Image();i.onload=()=>{document.getElementById("c").getContext("2d").drawImage(i,0,0);window.drawn=true};i.src="http://localhost:PORT/tile.svg"</script>', async ctx => {
    const { next, evaluate } = ctx;
    for (let i = 0; i < 100 && await evaluate("window.drawn === true") !== true; i++) await new Promise(resolve => setTimeout(resolve, 20));
    const plain = await cropPacket(ctx);
    assert.equal(plain.fallback, undefined); assert.equal(plain.tiles.length, 1, "MP-10: the tainted canvas shows as a screenshot crop");
    for (const [element, style] of [["c", "transform:rotate(180deg)"], ["wrap", "transform:scaleX(-1)"], ["c", "rotate:180deg"], ["wrap", "opacity:0.5"], ["c", "transform:rotate(90deg)"]]) {
      await evaluate(`${element}.style.cssText=${JSON.stringify(style)};true`);
      await settle(1100);
      const packet = await stayDom(next, 3000, `MP-10: ${element} ${style} never hands the page to video`);
      const lease = await regionLease(ctx, packet.sequence);
      // A quarter turn about the centre leaves the top of the viewport (clipped to the visible part).
      if (/rotate\(90deg\)/.test(style)) assert.equal(lease.rect.width, 60, `MP-10: ${element} ${style}`); else assert.equal(lease.rect.width * lease.rect.height, 120 * 60, `MP-10: ${element} ${style}: the lease covers the on-screen bounding box`);
      await evaluate(`${element}.style.cssText='';true`);
      await settle(1100);
      assert.equal((await next(1000)).fallback, undefined, `MP-10: still a DOM copy after ${style}`);
    }
  }, { "/tile.svg": { type: "image/svg+xml", body: '<svg xmlns="http://www.w3.org/2000/svg" width="120" height="60"><rect width="60" height="60" fill="rgb(255,0,0)"/><rect x="60" width="60" height="60" fill="rgb(0,0,255)"/></svg>' } }));

// Review #941 @36a395b05 finding 2: a same-origin child document is observed by its parent's world, but CSS events
// name the child's frame id: they must reach the world that mirrors that document (style and adopted sheets).
test("MP-10: review #941@36a395b05-2 same-count CSSOM edits in a same-origin child document reach the viewer (style sheet, adopted sheet)", () => mirrored(
  '<iframe id="f" src="/child" width="300" height="120"></iframe>', async ({ next, evaluate }) => {
    for (let i = 0; i < 100 && await evaluate("f.contentWindow?.sheet !== undefined && f.contentDocument.readyState === 'complete'") !== true; i++) await new Promise(resolve => setTimeout(resolve, 20));
    assert.equal((await next()).reset, true);
    const sheets = async needle => { for (let i = 0; i < 5; i++) for (const op of (await next(1000)).ops) if (op.op === "css" && op.css.includes(needle) || op.op === "adopted" && op.sheets.some(text => text.includes(needle))) return true; return false; };
    await evaluate("f.contentDocument.styleSheets[0].cssRules[0].style.color='rgb(1, 2, 3)';true");
    assert(await sheets("rgb(1, 2, 3)"), "MP-10: the child's style sheet edit reaches the viewer");
    await evaluate("f.contentWindow.sheet.cssRules[0].style.color='rgb(4, 5, 6)';true");
    assert(await sheets("rgb(4, 5, 6)"), "MP-10: the child's adopted sheet edit reaches the viewer");
  }, { "/child": { type: "text/html", body: '<!doctype html><style>#c{color:rgb(9, 9, 9)}</style><p id="c">c</p><p id="d">d</p><script>const s=new CSSStyleSheet();s.replaceSync("#d{color:rgb(7, 7, 7)}");document.adoptedStyleSheets=[s];window.sheet=s</script>' } }));

// Coordinator 2026-10-11 (Vault rule): a Vault-filled plain field is masked only while it still holds the fill (by the
// target's value_hash). Registered before the insertion, it stays masked until the fill lands; once the value is no
// longer the fill (the user edited it) it is a plain field again, for every viewer; a refill (new revision) masks it.
test("MP-11: a Vault-filled plain field is masked while it holds the fill: fill -> mask, edit -> unmask (every viewer), refill -> mask", () => mirrored('<form><input id="v"><p>after</p></form>', async ({ next, evaluate, host, subscribe }) => {
  const tab = [...host.tabs.values()][0], { connection, sessionId } = await host.browser.resolvePageTarget(tab.target_id);
  const { root } = await connection.send("DOM.getDocument", { depth: 0 }, sessionId), { nodeId } = await connection.send("DOM.querySelector", { nodeId: root.nodeId, selector: "#v" }, sessionId);
  const { node } = await connection.send("DOM.describeNode", { nodeId }, sessionId);
  const secret = "s3cret-fill-42", value_hash = createHash("sha256").update(secret).digest("hex");
  const protect = fill_revision => host.protect({ values: [secret], targets: [{ kind: "browser", target_id: tab.target_id, document_id: tab.document_id, node_ref: `backend:${node.backendNodeId}`, value_hash, fill_revision }] });
  const kinds = packet => { const out = []; const scan = rows => { let id = 0; for (const row of rows ?? []) { id += row[0]; if (row[2] === 4) out.push("mask"); else if (row[2] === "input") out.push(["input", row[4]?.form?.value]); } }; scan(packet.nodes); for (const op of packet.ops ?? []) if (op.op === "children") scan(op.nodes); return out; };
  const until = async (want, viewer = next) => { const seen = []; for (let i = 0; i < 6; i++) { const packet = await viewer(1000); seen.push(JSON.stringify(packet)); const k = kinds(packet); if (k.length && JSON.stringify(k) === JSON.stringify(want)) return seen; } assert.fail(`MP-11: expected ${JSON.stringify(want)}`); };
  await protect(1);
  assert.deepEqual(kinds(await next(0, true)), ["mask"], "MP-11: registered before the insertion: masked");
  await evaluate(`v.value=${JSON.stringify(secret)};v.dispatchEvent(new Event('input',{bubbles:true}));true`);
  const quiet = await next(1000);
  assert.deepEqual(kinds(quiet), [], "MP-11: the fill keeps the mask");
  const other = await subscribe();
  assert.deepEqual(kinds(await other.next(0, true)), ["mask"], "MP-11: both viewers are attached before the edit");
  await evaluate("v.select();v.value='user typed';v.dispatchEvent(new Event('input',{bubbles:true}));true");
  const edited = await until([["input", "user typed"]]);
  assert(![quiet, ...edited].some(text => JSON.stringify(text).includes(secret)), "MP-11: the fill never travels");
  const otherEdited = await until([["input", "user typed"]], other.next);
  assert(!otherEdited.some(text => text.includes(secret)), "MP-11: the other viewer never receives the fill");
  await evaluate(`v.value=${JSON.stringify(secret)};v.dispatchEvent(new Event('input',{bubbles:true}));true`);
  await protect(2);
  const refilled = [...await until(["mask"]), ...await until(["mask"], other.next)];
  assert(!refilled.some(text => text.includes(secret)), "MP-11: a refill masks both existing viewers again");
}));

// Round 11 drop drill (b3 hosted, DPR2): a reply lost with a dropped socket and not replayed left a gap; the viewer
// waited 500 ms, then a full snapshot (2.2 s), or the kernel's 1.5 s resend (3.1 s in the DPR2 hour). Protocol 501
// `resend`: the viewer asks for the packet after its base at once; earlier long polls end (a failed credit's orphan).
test("MP-10: protocol 501 a resend credit gets the packet after its base at once (lost reply), and ends an orphaned long poll returning the packet it issued", () => mirrored('<p id="x">one</p>', async ({ next, evaluate, host, subscription_id, generation }) => {
  const first = await next();
  const credit = (after, extra = {}) => host.request({ op: "mirror_next", subscription_id, generation, after_sequence: after, drift_nodes: [], wait_ms: 2000, ...extra });
  await evaluate("x.firstChild.data='two';true");
  const lost = await credit(first.sequence);
  assert.equal(lost.sequence, first.sequence + 1);
  let started = Date.now();
  assert.deepEqual(await credit(first.sequence, { resend: true }), lost, "MP-10: the lost packet again, byte for byte");
  assert.ok(Date.now() - started < 500, `MP-10: at once (${Date.now() - started} ms), not after the 1.5 s resend window`);
  // An orphaned long poll (its credit failed with the socket): the resend credit ends it and returns what it issued.
  const orphan = credit(lost.sequence);
  await new Promise(resolve => setTimeout(resolve, 150));
  started = Date.now();
  const resent = await credit(lost.sequence, { resend: true });
  assert.ok(Date.now() - started < 800, `MP-10: the orphaned poll ended (${Date.now() - started} ms)`);
  assert.deepEqual(resent, await orphan, "MP-10: the orphan's packet is the resend");
  assert.equal((await credit(resent.sequence, { wait_ms: 0 })).sequence, resent.sequence + 1, "MP-10: then the stream continues");
}));

// Protocol 501 (PUSH_READY r10 repro 1): setCustomValidity makes a control :invalid with no attribute or event
// footprint; the viewer's copy must match (snapshot, script, a page input handler reacting to mirrored typing).
test("MP-10: protocol 501 custom validity reaches the viewer as `state.custom_invalid` (snapshot, script, a page input handler)", () => mirrored(
  '<input id="i"><input id="v"><select id="s"><option>a</option></select><input id="j" value="abcd"><script>v.setCustomValidity("taken");j.addEventListener("input",()=>j.setCustomValidity(j.value.length<3?"short":""))</script>', async ({ next, evaluate, input }) => {
    const snapshot = await next(), ids = Object.fromEntries(elements(snapshot).filter(([, , attrs]) => attrs.id).map(([id, , attrs]) => [attrs.id, id]));
    const records = new Map(); let n = 0; for (const row of snapshot.nodes) { n += row[0]; records.set(`n${n}`, row[4] ?? {}); }
    assert.deepEqual(records.get(ids.v).state, { custom_invalid: true }, "MP-10: a control invalid at snapshot carries it");
    assert.equal(records.get(ids.i).state, undefined, "MP-10: a valid control carries nothing");
    const states = async (id, want) => { for (let i = 0; i < 6; i++) for (const op of (await next(1000)).ops) if (op.op === "state" && op.id === id && op.state.custom_invalid === want) return true; return false; };
    await evaluate("i.setCustomValidity('nope');s.setCustomValidity('pick one');true");
    assert(await states(ids.i, true), "MP-10: a script's custom validity reaches the viewer");
    await evaluate("v.setCustomValidity('');true");
    assert(await states(ids.v, false), "MP-10: cleared custom validity reaches the viewer");
    const started = Date.now();
    await input(snapshot.sequence, { kind: "focus", node_id: ids.j }); await input(snapshot.sequence, { kind: "selection", anchor_id: ids.j, anchor_offset: 0, focus_id: ids.j, focus_offset: 4 }); await input(snapshot.sequence, { kind: "text", text: "x" });
    assert(await states(ids.j, true), "MP-10: the page's input handler's verdict reaches the viewer");
    assert.ok(Date.now() - started < 1500, `MP-10: with the typing, not the 2 s sampler (${Date.now() - started} ms)`);
  }));

// Protocol 501 (PUSH_READY r10 repro 2): `<use href="/sprite.svg#icon">` showed the icon in the source and nothing in
// the mirror. The sprite file travels as a sanitized resource and the fragment as the use's href.
const spriteFile = '<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink"><style>.a{fill:rgb(255,0,0)} .b{background:url(http://evil.test/x.png)}</style><defs><linearGradient id="g"><stop offset="0" stop-color="rgb(0,0,255)"/></linearGradient></defs><symbol id="icon" viewBox="0 0 10 10"><rect class="a" width="10" height="10" onclick="alert(1)" style="stroke:url(http://evil.test/s.png)"/><circle r="2" fill="url(#g)"/><image href="http://evil.test/i.png" width="5" height="5"/><a href="javascript:alert(1)"><rect width="1" height="1"/></a><use xlink:href="#other"/><foreignObject><p>html</p></foreignObject><animate attributeName="href" to="javascript:alert(1)"/></symbol><symbol id="other"><rect width="2" height="2"/></symbol><script>alert(1)</script></svg>';
test("MP-10: protocol 501 an external <use> sprite travels as a sanitized resource and its fragment (snapshot, fragment change, to a local reference)", () => mirrored(
  '<svg width="40" height="40"><use id="u" href="/sprite.svg#icon" width="40" height="40"/></svg><svg id="local" width="1" height="1"><symbol id="sym"><rect width="1" height="1"/></symbol></svg>', async ({ next, evaluate }) => {
    await new Promise(resolve => setTimeout(resolve, 300));
    const packets = [await next()]; const use = rows(packets[0].nodes).find(r => r.tag === "use");
    assert.equal(use.attrs.href, "#icon", "MP-10: the fragment travels");
    assert.match(use.res ?? "", /^r[0-9]+$/, "MP-10: the file travels as a resource key");
    for (let i = 0; i < 4 && !packets.some(p => p.resources.some(r => r.key === use.res)); i++) packets.push(await next(1000));
    const text = Buffer.from(packets.flatMap(p => p.resources).find(r => r.key === use.res)?.data_base64 ?? "", "base64").toString();
    assert.match(text, /<symbol id="icon" viewBox="0 0 10 10">/, `MP-10: the symbols arrived: ${text.slice(0, 200)}`);
    assert.match(text, /fill="url\(#g\)"/, "MP-10: paint servers by fragment stay");
    assert.match(text, /\.a ?\{ ?fill: ?rgb\(255, ?0, ?0\)/, "MP-10: the sprite's own styles stay");
    for (const banned of ["script", "onclick", "evil.test", "<image", "<a ", "javascript", "foreignObject", "animate", "<p>"]) assert(!text.includes(banned), `MP-10: ${banned} never travels`);
    await evaluate("u.setAttribute('href','/sprite.svg#other');true");
    let ops = (await next(1000)).ops.filter(op => op.id === use.id);
    const named = op => op.op === "res" ? ["res", op.res] : [op.name, op.value];
    assert.deepEqual(ops.map(named), [["href", "#other"]], "MP-10: the same file, another symbol");
    await evaluate("u.setAttribute('href','#sym');true");
    ops = (await next(1000)).ops.filter(op => op.id === use.id);
    assert.deepEqual(ops.map(named), [["res", null], ["href", "#sym"]], "MP-10: a local reference drops the file");
  }, { "/sprite.svg": { type: "image/svg+xml", body: spriteFile } }));

// Review #941 @f6fb77245 finding 4: the compositing check walks the frame-owner chain too (a screenshot-only region
// inside a same-origin child frame whose owner element is translucent or rotated).
test("MP-10: review #941@f6fb77245-4 a screenshot-crop region inside a same-origin frame under a translucent or rotated frame owner stays a DOM copy with a region lease", () => mirrored(
  `<iframe id="f" width="200" height="100" srcdoc='<canvas id="c" width="120" height="60"></canvas><script>const i=new Image();i.onload=()=>{c.getContext("2d").drawImage(i,0,0);parent.drawn=true};i.src="http://localhost:PORT/tile.svg"</script>'></iframe>`, async ctx => {
    const { next, evaluate } = ctx;
    for (let i = 0; i < 100 && await evaluate("window.drawn === true") !== true; i++) await new Promise(resolve => setTimeout(resolve, 20));
    const plain = await cropPacket(ctx);
    assert.equal(plain.fallback, undefined); assert.equal(plain.tiles.length, 1, "MP-10: the tainted canvas in the frame shows as a crop");
    for (const style of ["opacity:0.5", "transform:rotate(180deg)", "filter:grayscale(1);transform:rotate(180deg)"]) {
      await evaluate(`f.style.cssText=${JSON.stringify(style)};true`);
      await new Promise(resolve => setTimeout(resolve, 1100));
      const packet = await stayDom(next, 3000, `MP-10: frame owner ${style} never hands the page to video`);
      // A translucent owner moves nothing; a rotated one would misplace the crop (translation-only mapping): no lease.
      if (/rotate/.test(style)) await assert.rejects(regionLease(ctx, packet.sequence), /region_target/);
      else { const lease = await regionLease(ctx, packet.sequence); assert.equal(lease.rect.width, 120); assert.equal(lease.rect.height, 60); }
      await evaluate("f.style.cssText='';true");
      await new Promise(resolve => setTimeout(resolve, 1100));
      assert.equal((await next(1000)).fallback, undefined, `MP-10: still a DOM copy after ${style}`);
    }
  }, { "/tile.svg": { type: "image/svg+xml", body: '<svg xmlns="http://www.w3.org/2000/svg" width="120" height="60"><rect width="60" height="60" fill="rgb(255,0,0)"/><rect x="60" width="60" height="60" fill="rgb(0,0,255)"/></svg>' } }));


// mirrorregion: Miguel 2026-10-19 "areas that cannot be mirrored are sent as video, and only when all fails the whole page".
const bigCanvas = '<style>body{margin:0}</style><canvas id="c" width="1280" height="600" style="display:block"></canvas><p id="t">text under the canvas</p><script>const i=new Image();i.onload=()=>{c.getContext("2d").drawImage(i,0,0);window.drawn=true};i.src="http://localhost:PORT/tile.svg"</script>';
test("MP-10 mirrorregion: an oversized opaque region (>60 % of the view) stays a DOM copy; its lease is the visible part", () => mirrored(bigCanvas, async ctx => {
  const { next, evaluate } = ctx;
  for (let i = 0; i < 100 && await evaluate("window.drawn === true") !== true; i++) await settle(20);
  const first = await next();
  assert.equal(first.fallback, undefined, "MP-10: a large region does not hand the page to video"); assert.equal(first.reset, true); assert(first.nodes.length > 3);
  const packet = await stayDom(next, 3000, "MP-10: stays DOM");
  const lease = await regionLease(ctx, packet.sequence);
  const expectedWidth = Math.min(1280, ctx.host.pageSize(ctx.tab_id).width);
  assert(expectedWidth > 1200 && expectedWidth <= 1280, `unexpected page width (${expectedWidth})`);
  assert.deepEqual(lease.rect, { x: 0, y: 0, width: expectedWidth, height: 600 });
  const stream = ctx.host.mirror.streams.get(ctx.subscription_id);
  const boxes = await ctx.host.mirror.v2.regionBoxes(stream, ctx.host.tabs.get(stream.tab_id));
  assert.equal(boxes.find(box => box.id === lease.region_id).distorted, 'canvas', 'canvas video uses the composited region path even without CSS transforms');
}, { "/tile.svg": { type: "image/svg+xml", body: '<svg xmlns="http://www.w3.org/2000/svg" width="1280" height="600"><rect width="1280" height="600" fill="rgb(255,0,0)"/></svg>' } }));

// vimeo.com: an attached foreign frame whose owner has no box (a 0x0 iframe in a closed dialog) made regionBoxes
// throw for the whole page, so no region lease (the hero video) could ever be measured.
test("MP-10 mirrorregion: a zero-size frame owner does not stop other regions from leasing", () => mirrored(
  '<style>body{margin:0}</style><canvas id="c" width="200" height="100" style="display:block"></canvas><iframe src="http://localhost:PORT/child" style="width:0;height:0;border:0"></iframe><script>const i=new Image();i.onload=()=>{c.getContext("2d").drawImage(i,0,0);window.drawn=true};i.src="http://localhost:PORT/tile.svg"</script>', async ctx => {
    const { next, evaluate, host } = ctx;
    for (let i = 0; i < 100 && await evaluate("window.drawn === true") !== true; i++) await settle(20);
    await next();
    const packet = await stayDom(next, 3000, "MP-10: stays DOM");
    const stream = host.mirror.streams.get(ctx.subscription_id);
    assert(stream.frames.size > 0, "MP-10: the clipped foreign frame is attached");
    const lease = await regionLease(ctx, packet.sequence);
    assert.deepEqual(lease.rect, { x: 0, y: 0, width: 200, height: 100 });
  }, { "/child": { type: "text/html", body: "<!doctype html><p>child</p>" }, "/tile.svg": { type: "image/svg+xml", body: '<svg xmlns="http://www.w3.org/2000/svg" width="200" height="100"><rect width="200" height="100" fill="rgb(255,0,0)"/></svg>' } }));

// Reviewer #1056 P2-3: the crop of a region inside a frame owner maps by translation only, so a rotated owner admits none.
const framedCanvas = async (transform, wrap = "") => { let count; await mirrored(
  '<style>body{margin:0}</style><canvas id="c" width="200" height="100" style="display:block"></canvas><div style="' + wrap + '"><iframe src="http://localhost:PORT/child" style="width:200px;height:100px;border:0;' + transform + '"></iframe></div>', async ctx => {
    const { next, host } = ctx;
    await next(); await stayDom(next, 3000, "MP-10: stays DOM");
    const stream = host.mirror.streams.get(ctx.subscription_id);
    assert(stream.frames.size > 0, "MP-10: the foreign frame is attached");
    count = (await host.mirror.v2.regionBoxes(stream, host.tabs.get(stream.tab_id))).length;
  }, { "/child": { type: "text/html", body: '<!doctype html><body style="margin:0"><canvas id="k" width="120" height="60" style="display:block"></canvas><script>const x=document.getElementById("k").getContext("2d");x.fillStyle="red";x.fillRect(0,0,60,60)</script>' } }); return count; };
test("MP-10 mirrorregion: a region inside a rotated frame owner is not admitted with a wrong crop", async () => {
  assert.equal(await framedCanvas(""), 2, "control: the top canvas and the frame's canvas are regions");
  assert.equal(await framedCanvas("transform:rotate(180deg)"), 1, "only the top canvas: the rotated owner's children are not boxed");
  // distorted() names one cause only: a filter or opacity nearer than the rotation must not hide it.
  assert.equal(await framedCanvas("filter:grayscale(1);transform:rotate(180deg)"), 1, "a filter on a rotated owner");
  assert.equal(await framedCanvas("", "opacity:.5;transform:rotate(90deg)"), 1, "a rotated ancestor behind a nearer opacity");
  assert.equal(await framedCanvas("", "opacity:.5"), 2, "control: opacity alone moves no pixel");
});

// DuckDuckGo results: many result videos faded in and out (opacity animation) next to a hidden carousel.
test("MP-10 mirrorregion: many hidden or fading videos and a carousel with a fading tainted canvas never hand the page to video", () => mirrored(
  '<style>body{margin:0}.f{animation:fade 600ms linear infinite alternate;width:120px;height:68px;display:inline-block}@keyframes fade{from{opacity:.05}to{opacity:1}}</style><div id="row">' +
  '<video class="f" preload="none"></video>'.repeat(12) + '<video preload="none" style="opacity:0;width:120px;height:68px"></video>'.repeat(6) +
  '<div class="f"><canvas id="c" width="120" height="60"></canvas></div></div><script>const i=new Image();i.onload=()=>{c.getContext("2d").drawImage(i,0,0);window.drawn=true};i.src="http://localhost:PORT/tile.svg"</script>', async ctx => {
    const { next, evaluate, host } = ctx;
    const marks = []; const timing = host.timing; host.timing = (name, ...rest) => { marks.push(name); return timing?.call(host, name, ...rest); };
    for (let i = 0; i < 100 && await evaluate("window.drawn === true") !== true; i++) await settle(20);
    assert.equal((await next()).fallback, undefined);
    const packet = await stayDom(next, 6000, "MP-10: fading media never hands the page to video");
    assert(!marks.some(m => /fallback/.test(m)), `MP-10: no fallback recorded: ${marks.filter(m => /fallback/.test(m))}`);
    const stream = host.mirror.streams.get(ctx.subscription_id), leases = [];
    for (const [region_id, r] of stream.regionRecords) if (r.kind === "tile") try { leases.push(await host.mirror.v2.regions.resolve({ mirror_subscription_id: ctx.subscription_id, generation: ctx.generation, document_id: stream.document_id, sequence: packet.sequence, region_id }, stream.scope)); } catch (error) { assert.match(String(error.message), /region_/, "MP-10: an unavailable region refuses with a region reason"); }
    assert(leases.length >= 13, `MP-10: the visible faded regions lease (${leases.length})`);
  }, { "/tile.svg": { type: "image/svg+xml", body: '<svg xmlns="http://www.w3.org/2000/svg" width="120" height="60"><rect width="120" height="60" fill="rgb(255,0,0)"/></svg>' } }));

// MP-08/MP-10/MP-11 review r19: closed custom roots in open roots, same-origin documents and later child lists.
test('MP-10: review r19 closed custom roots remain opaque in every mirrored tree and after insertion',()=>mirrored(
 '<x-open></x-open><iframe src="/child"></iframe><script>customElements.define("x-open",class extends HTMLElement{constructor(){super();this.attachShadow({mode:"open"}).innerHTML="<x-closed style=display:block;width:80px;height:40px></x-closed>"}});customElements.define("x-closed",class extends HTMLElement{constructor(){super();this.attachShadow({mode:"closed"}).innerHTML="<b>opaque content</b>"}})</script>',
 async({next,evaluate})=>{
  const first=await next();const tiles=first.nodes.filter(n=>n[4]?.reason==='closed_shadow');
  assert.equal(tiles.length,2,'closed hosts in the open root and same-origin iframe are opaque: '+JSON.stringify(first.nodes.filter(n=>['x-open','x-closed','iframe'].includes(n[2])||n[4]?.reason)));
  await evaluate('document.body.insertAdjacentHTML("beforeend","<x-closed style=display:block;width:80px;height:40px></x-closed>");true');
  let found=false;for(let i=0;i<8;i++){const p=await next(1000);if(p.ops.some(op=>op.op==='children'&&op.nodes.some(n=>n[4]?.reason==='closed_shadow')))found=true;}
  assert(found,'a closed custom root inserted after the snapshot becomes an opaque region through ordinary credits');
 },{'/child':{type:'text/html',body:'<!doctype html><x-closed style="display:block;width:80px;height:40px"></x-closed><script>customElements.define("x-closed",class extends HTMLElement{constructor(){super();this.attachShadow({mode:"closed"}).innerHTML="<b>frame opaque</b>"}})</script>'}}
));
test('MP-10: review r19 a newly inserted closed host becomes a tile without resetting the viewer',()=>mirrored(
 '<p>stable</p><script>customElements.define("x-closed",class extends HTMLElement{constructor(){super();this.attachShadow({mode:"closed"}).innerHTML="opaque"}})</script>',
 async({next,evaluate})=>{
  await next();await evaluate('document.body.insertAdjacentHTML("beforeend","<x-closed style=display:block;width:80px;height:40px></x-closed>");true');
  let found=false;for(let i=0;i<4;i++){const p=await next(600);assert(!p.reset,'ordinary delta, no reset');if(p.ops.some(op=>op.op==='children'&&op.nodes.some(n=>n[4]?.reason==='closed_shadow')))found=true;}
  assert(found,'late closed host is an opaque region rather than an empty mirrored host');
 }
));

// Row 489: Chromium's PDF document is a body whose light DOM is one whitespace text node and whose closed root holds the
// viewer's iframe. That body is a closed host like an empty one: the viewer gets a region, not an empty page.
test('Row 489: a body with only whitespace light DOM and a closed root is an opaque region',()=>mirrored(
 '<head><script>addEventListener("DOMContentLoaded",()=>{document.body.attachShadow({mode:"closed"}).innerHTML="<style>iframe{position:absolute;left:0;top:0;width:600px;height:400px;border:0}</style><iframe src=/viewer></iframe><slot></slot>"})</script><style>body{height:100%;margin:0}</style></head><body>\n    \n  </body>',
 async ctx=>{
  let found=null;for(let i=0;i<6&&!found;i++){const p=await ctx.next(i?600:0);if([...p.nodes??[],...p.ops.flatMap(op=>op.op==='children'?op.nodes:[])].some(n=>n[4]?.reason==='closed_shadow'))found=p;}
  assert(found,'the PDF-shaped body is a closed_shadow tile');
  // The body's own box is 0 high (the viewer iframe is absolute in the closed root): its region covers what the root paints.
  const lease=await regionLease(ctx,found.sequence);
  assert(lease.rect.width>=590&&lease.rect.height>=390,`the body's region covers the viewer iframe: ${JSON.stringify(lease.rect)}`);
 },{'/viewer':{type:'text/html',body:'<!doctype html><body style="margin:0;background:rgb(82,86,89)"><p style="color:white">page 1 of 15</p></body>'}}
));

// Row 489 review (#1716): a closed root painting away from its host keeps the host as the region's origin (placement, clicks),
// and a closed host in normal flow keeps its own layout size (its painted overflow never pushes the content after it).
test('Row 489: a closed host painting outside its box keeps its origin, and an in-flow 0-high host keeps its height',()=>mirrored(
 '<head><script>addEventListener("DOMContentLoaded",()=>{for(const id of ["away","flow"])document.getElementById(id).attachShadow({mode:"closed"}).innerHTML=id==="away"?"<div style=position:absolute;left:-50px;top:-50px;width:200px;height:200px;background:rgb(0,90,200)></div>":"<div style=position:absolute;left:0;top:0;width:300px;height:100px;background:rgb(200,90,0)></div>"})</script></head><body style="margin:0"><div id=away style="position:absolute;left:100px;top:100px;width:100px;height:100px"></div><div id=flow style="position:relative;height:0;margin-top:400px"></div><p>after</p></body>',
 async ctx=>{
  let packet=null,rows=[];for(let i=0;i<6;i++){const p=await ctx.next(i?600:0);rows.push(...p.nodes??[],...p.ops.flatMap(op=>op.op==='children'?op.nodes:[]));packet=p;if(rows.filter(n=>n[4]?.reason==='closed_shadow').length>=2)break;}
  const tiles=rows.filter(n=>n[4]?.reason==='closed_shadow');
  assert.equal(tiles.length,2,'both hosts are closed_shadow tiles');
  assert(tiles.some(n=>n[4].size?.[1]===0),`the in-flow 0-high host keeps height 0: ${JSON.stringify(tiles.map(n=>n[4].size))}`);
  const stream=ctx.host.mirror.streams.get(ctx.subscription_id),leases=[];
  for(const [region_id,r] of stream.regionRecords)if(r.kind==='tile')try{leases.push(await ctx.host.mirror.v2.regions.resolve({mirror_subscription_id:ctx.subscription_id,generation:ctx.generation,document_id:stream.document_id,sequence:packet.sequence,region_id},stream.scope))}catch{}
  const away=leases.find(l=>l.rect.x===50&&l.rect.y===50);
  assert(away,`the away host's capture covers its painted ink from (50,50): ${JSON.stringify(leases.map(l=>l.rect))}`);
  assert.deepEqual({...away.element_offset},{x:-50,y:-50},'placed relative to the host at (100,100)');
 }));

// Row 489: a real PDF (Chromium's own viewer) reaches the viewer as a region with pixels.
const minimalPdf = () => {
  const objects = ['<< /Type /Catalog /Pages 2 0 R >>', '<< /Type /Pages /Kids [3 0 R] /Count 1 >>', '<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>', null, '<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>'];
  const text = 'BT /F1 48 Tf 72 700 Td (Row 489 page one) Tj ET'; objects[3] = `<< /Length ${text.length} >>\nstream\n${text}\nendstream`;
  let out = '%PDF-1.4\n'; const offsets = [];
  objects.forEach((body, i) => { offsets.push(out.length); out += `${i + 1} 0 obj\n${body}\nendobj\n`; });
  const xref = out.length; out += `xref\n0 ${objects.length + 1}\n0000000000 65535 f \n${offsets.map(o => String(o).padStart(10, '0') + ' 00000 n \n').join('')}trailer\n<< /Size ${objects.length + 1} /Root 1 0 R >>\nstartxref\n${xref}\n%%EOF\n`;
  return Buffer.from(out, 'latin1');
};
test('Row 489: a PDF document shows Chromium\'s viewer as a region with pixels',()=>mirrored('',async ctx=>{
  await settle(2500);
  const seen={closed:false,stills:[],packets:0};let last=null;
  for(let i=0;i<10;i++){const p=await ctx.next(i?500:0);last=p;seen.packets++;const tile=[...p.nodes??[],...p.ops.flatMap(op=>op.op==='children'?op.nodes:[])].find(n=>n[4]?.reason==='closed_shadow');if(tile){seen.closed=true;seen.tile=tile;}for(const op of p.ops)if(op.op==='size')seen.sizes=(seen.sizes??[]).concat([op.size]);for(const t of p.tiles??[])seen.stills.push([t.width,t.height]);}
  let lease=null;try{lease=(await regionLease(ctx,last.sequence)).rect}catch(error){lease=String(error.message)}
  const kinds=[...ctx.host.mirror.streams.get(ctx.subscription_id).regionRecords.values()].map(r=>r.kind);
  console.log('ROW489-PDF',JSON.stringify({...seen,lease,kinds,url:await ctx.evaluate('location.href'),type:await ctx.evaluate('document.contentType')}));
  assert(seen.closed,'the PDF body is a closed_shadow tile');
  const size=seen.tile?.[4]?.size;
  assert(size?.[0]>=600&&size?.[1]>=400,`the viewer lays the tile out at what the viewer paints, not the body's 0-high box: ${JSON.stringify(size)}`);
  assert(typeof lease==='object'&&lease.width>=600&&lease.height>=400,`its region covers the viewer: ${JSON.stringify(lease)}`);
 },{'/':{type:'application/pdf',binary:minimalPdf()}}));

// Row 486: the viewer never evicts a Tab that plays video or audio (muted too); the page's mirror header says so.
test('Row 486: media_playing follows a muted video and an audio-only element as they play and pause',()=>mirrored(
 '<canvas id=c width=64 height=36></canvas><video id=v muted playsinline style="width:64px;height:36px"></video><audio id=a muted></audio><script>const c=document.getElementById("c"),x=c.getContext("2d");let i=0;setInterval(()=>{x.fillStyle=`hsl(${(i+=7)%360} 80% 50%)`;x.fillRect(0,0,64,36)},30);window.stream=()=>c.captureStream(30)</script>',
 async({next,evaluate,host,tab_id})=>{
  // A person's click allows sound: play() runs as a user gesture.
  const gesture=async expression=>{const {connection,sessionId}=await host.browser.resolvePageTarget(host.tabs.get(tab_id).target_id);const r=await connection.send('Runtime.evaluate',{expression,awaitPromise:true,returnByValue:true,userGesture:true},sessionId);assert(!r.exceptionDetails,r.exceptionDetails?.exception?.description);return r.result.value};
  const playing=async(want,label)=>{let last;for(let i=0;i<12;i++){const p=await next(400);if(p.media_playing!==undefined)last=p.media_playing;if(last===want)return;}assert.equal(last,want,label)};
  await playing(false,'nothing plays at first');
  await gesture('(async()=>{const v=document.getElementById("v");v.srcObject=stream();await v.play();return true})()');
  await playing(true,'a muted video that plays');
  await evaluate('document.getElementById("v").pause();true');
  await playing(false,'paused');
  await gesture('(async()=>{const a=document.getElementById("a");a.srcObject=stream();await a.play();return true})()');
  await playing(true,'an audio-only element that plays');
  await evaluate('document.getElementById("a").pause();true');
  await playing(false,'paused again');
 }));

// MP-08/MP-10/MP-11: #941 c956f84c7 review F1/F2. No reset may hide a lost descriptor.
for (const child of [false, true]) test(`MP-10: closed-host discovery retains a simultaneously loaded image in ${child ? 'an attached child' : 'the parent'}`,()=>mirrored(
 child ? '<iframe src="http://localhost:PORT/child" style="width:300px;height:160px"></iframe>' : '<p>stable</p>',
 async({next,evaluate,host})=>{
  if(child)await new Promise(r=>setTimeout(r,400));
  await next();
  const mutate='customElements.define("x-resource",class extends HTMLElement{constructor(){super();this.attachShadow({mode:"closed"}).innerHTML="opaque"}});document.body.insertAdjacentHTML("beforeend",\'<x-resource style="display:block;width:40px;height:30px"></x-resource><img width="40" height="40" src="/discovery.svg">\');true';
  if(child){
   const connection=await host.browser.ensureConnection();const {targetInfos}=await connection.send('Target.getTargets');
   const frame=targetInfos.find(t=>t.type==='iframe'&&t.url.includes('/child'));assert(frame,'MP-10: real attached child');
   const sessionId=await host.browser.ensureTargetSession(connection,frame.targetId);
   const result=await connection.send('Runtime.evaluate',{expression:`(async()=>{${mutate};await document.querySelector('img').decode();return true})()`,returnByValue:true,awaitPromise:true},sessionId);assert(!result.exceptionDetails);
  }else await evaluate(`(async()=>{${mutate};await document.querySelector('img').decode();return true})()`);
  let delivered=false;
  for(let i=0;i<6;i++){const p=await next(1000);assert(!p.reset,'MP-10: ordinary credit');if(p.resources.some(r=>Buffer.from(r.data_base64,'base64').toString().includes('#1234ab')))delivered=true;if(delivered)break;}
  assert(delivered,'MP-10: resource descriptor survives discovery and its bytes arrive without reset');
 },{'/child':{type:'text/html',body:'<!doctype html><p>child</p>'},'/discovery.svg':{type:'image/svg+xml',body:svg('#1234ab')}}
));
for(const placement of ['parent','open-root','same-origin-frame','attached-child'])test(`MP-10: an already-defined ${placement} host gets a closed root after the snapshot`,()=>mirrored(
 placement==='parent'?'<x-late id="late" style="display:block;width:80px;height:40px"></x-late><script>customElements.define("x-late",class extends HTMLElement{})</script>':placement==='open-root'?'<x-open></x-open><script>customElements.define("x-open",class extends HTMLElement{constructor(){super();this.attachShadow({mode:"open"}).innerHTML="<x-late id=late style=display:block;width:80px;height:40px></x-late>"}});customElements.define("x-late",class extends HTMLElement{})</script>':`<iframe src="http://${placement==='attached-child'?'localhost':'127.0.0.1'}:PORT/late" style="width:300px;height:160px"></iframe>`,
 async({next,evaluate,host})=>{
  if(placement.includes('frame')||placement==='attached-child')await new Promise(r=>setTimeout(r,400));
  const initial=await next();assert(!initial.nodes.some(n=>n[4]?.reason==='closed_shadow'),'MP-10: initially rootless');
  const attach='document.getElementById("late").attachShadow({mode:"closed"}).innerHTML="late opaque";true';
  if(placement==='attached-child'){
   const connection=await host.browser.ensureConnection();const {targetInfos}=await connection.send('Target.getTargets');const frame=targetInfos.find(t=>t.type==='iframe'&&t.url.includes('/late'));assert(frame);
   const sessionId=await host.browser.ensureTargetSession(connection,frame.targetId);assert(!(await connection.send('Runtime.evaluate',{expression:attach,returnByValue:true},sessionId)).exceptionDetails);
  }else await evaluate(placement==='open-root'?'document.querySelector("x-open").shadowRoot.getElementById("late").attachShadow({mode:"closed"}).innerHTML="late opaque";true':placement==='same-origin-frame'?'document.querySelector("iframe").contentDocument.getElementById("late").attachShadow({mode:"closed"}).innerHTML="late opaque";true':attach);
  let found=false;
  for(let i=0;i<5;i++){const p=await next(1000);assert(!p.reset,'MP-10: no reset');if(p.ops.some(op=>op.op==='children'&&op.nodes.some(n=>n[4]?.reason==='closed_shadow'))){found=true;break;}}
  assert(found,'MP-10: delayed closed root becomes an opaque region through ordinary credits');
 },{'/late':{type:'text/html',body:'<!doctype html><x-late id="late" style="display:block;width:80px;height:40px"></x-late><script>customElements.define("x-late",class extends HTMLElement{})</script>'}}
));

// MP-08/MP-10/MP-11: review a44f1afce F2, waiting child resources need their own load receipt.
test("MP-10: delayed same-origin child image becomes deliverable without a parent load or reset",()=>mirrored(
 '<iframe src="/idle-child" style="width:320px;height:140px"></iframe>',async({next,evaluate,host,subscription_id})=>{
  await next();await next(0);
  assert([...host.mirror.streams.get(subscription_id).resources.values()].some(r=>r.state==='waiting'),'MP-10: unused child author CSS first leaves the resource waiting');
  await evaluate("(()=>{const d=document.querySelector('iframe').contentDocument;const i=d.createElement('img');i.id='slow';i.width=100;i.height=60;i.src='/slow-child.svg';d.body.append(i);return true})()");
  for(let i=0;i<100&&!await evaluate("document.querySelector('iframe').contentDocument.getElementById('slow').complete");i++)await new Promise(r=>setTimeout(r,30));
  let delivered=false;for(let i=0;i<5;i++){const p=await next(800);assert(!p.reset);if(p.resources.some(r=>Buffer.from(r.data_base64,'base64').toString().includes('#6543ab'))){delivered=true;break;}}
  assert(delivered,'MP-10: the idle parent observer admits the completed child image');
 },{'/idle-child':{type:'text/html',body:'<!doctype html><style>.lazy{background-image:url(/slow-child.svg)}</style><p>idle</p>'},'/slow-child.svg':{type:'image/svg+xml',body:svg('#6543ab'),delay_ms:1200}}));

test('MP-08/MP-10/MP-11: opaque leases remeasure actual canvas bounds, protection and navigation', () => mirrored(
  '<style>body{margin:0}canvas{width:200px;height:100px}</style><canvas id="c"></canvas>',
  async ({host,next,evaluate,subscription_id,generation}) => {
    const packet=await next(),stream=host.mirror.streams.get(subscription_id);
    const region_id=[...stream.regionRecords].find(([,r])=>r.kind==='tile')[0];
    const target={mirror_subscription_id:subscription_id,generation,document_id:stream.document_id,sequence:packet.sequence,region_id};
    const lease=await host.mirror.v2.regions.resolve(target,stream.scope);
    assert.deepEqual(lease.rect,{x:0,y:0,width:200,height:100}); assert.equal(await lease.isCurrent(),true);
    for(const proof of (await lease.attestationState()).media){assert.equal(proof.id,region_id);assert.deepEqual(proof.box,[0,0,200,100]);assert(proof.backend_node_id>0)}
    await evaluate('document.querySelector("canvas").style.marginLeft="10px"');
    assert.equal(await lease.isCurrent(),false,'live layout changes retire before a new mirror packet');
    const replacement=await host.mirror.v2.regions.resolve(target,stream.scope);
    assert.equal(replacement.rect.x,10);
    await evaluate('document.querySelector("canvas").style.transform="rotate(180deg)"');
    assert.equal(await replacement.isCurrent(),false);
    const rotated=await host.mirror.v2.regions.resolve(target,stream.scope);
    assert.deepEqual(rotated.rect,{x:10,y:0,width:200,height:100},'a rotated region leases its on-screen rect');
    for(const proof of (await rotated.attestationState()).media){assert.equal(proof.id,region_id);assert.deepEqual(proof.box,[10,0,200,100],'a composited region is excluded from the native attestation by its on-screen box')}
  }
));
// R1 (proposal R): a browser with no display of its own (headless) gives a page region video from Chrome's own frames: the region
// display is granted as a crop of the Tab's screencast, and a canvas animating at 60 fps reaches it at >= 25 frames a second.
// (It used to refuse with region_video_no_display, and the viewer showed one still a second.)
test("R1a: a browser with no display of its own streams a region as a crop of the Tab's screencast", () => mirrored(
  '<style>body{margin:0}canvas{width:200px;height:100px}</style><canvas id="c" width="200" height="100"></canvas><script>const g=document.getElementById("c").getContext("2d");let n=0;(function f(){g.fillStyle=`hsl(${(n++*7)%360},80%,50%)`;g.fillRect(0,0,200,100);requestAnimationFrame(f)})()</script>',
  async ({ host, next, subscription_id, generation, tab_id }) => {
    const packet = await next(), stream = host.mirror.streams.get(subscription_id);
    const region_id = [...stream.regionRecords].find(([, r]) => r.kind === "tile")?.[0];
    assert(region_id, "MP-10: the canvas is an opaque region");
    const target = { kind: "region", mirror_subscription_id: subscription_id, document_id: stream.document_id, sequence: packet.sequence, region_id };
    const reply = await host.request({ op: "display_subscribe", tab_id, generation, target, codecs: ["png", "avc1.420033"], bitrate: 2_000_000, device_scale_factor: 1 });
    assert.equal(reply.source_kind, "region", `the region display is granted: ${JSON.stringify(reply)}`);
    assert.deepEqual([reply.css_width, reply.css_height], [200, 100]);
    const source = host.displays.get(reply.subscription_id)?.regionSource;
    assert(source, "the region's source is attached");
    const serials = new Set(), off = source.subscribe(frame => { if (frame?.crop) serials.add(frame.serial); });
    await settle(500); serials.clear(); const t0 = Date.now(); await settle(2000);
    const fps = serials.size / ((Date.now() - t0) / 1000); off();
    assert(fps >= 25, `the region gets >= 25 frames a second from the screencast (${fps.toFixed(1)})`);
    const sample = source.sample();
    assert.deepEqual([sample.width, sample.height, sample.crop.width, sample.crop.height], [200, 100, 200, 100], "frames are named at the crop");
    // The display's own frame path: the shared screencast image goes to the encoder with the region's crop, and the video is
    // the crop's size.
    const display = host.displays.get(reply.subscription_id), calls = [], encode = display.encoder.encode.bind(display.encoder);
    const encoded = [];
    display.encoder.encode = async (...args) => { const data = typeof args[0] === "string" ? args[0] : ""; const call = { crop: args[5]?.crop ?? null, jpeg: data.startsWith("/9j/") }; calls.push(call); const result = await encode(...args); encoded.push(Boolean(result?.data_base64)); return result; };
    for (let i = 0; i < 20 && !encoded.includes(true); i++) { await host.request({ op: "screenshot", generation, display_subscription_id: reply.subscription_id, after_sequence: display.sequence }).catch(() => null); await settle(100); }
    assert(calls.length >= 1 && calls.every(c => !c.jpeg || c.crop?.width === 200 && c.crop?.height === 100), `a screencast image reaches the encoder only with the region's crop (${JSON.stringify(calls)})`);
    assert(encoded.includes(true), `the encoder produced video for the crop (${JSON.stringify(encoded)})`);
    await host.request({ op: "display_unsubscribe", subscription_id: reply.subscription_id }).catch(() => {});
  }, {}, {}, { ...process.env, CHARIOX_KERNEL_BROWSER_HEADLESS: "1" }));
// Row 1742: Chrome's first answer about video gets lost (a slow start). The refusal is one the viewer asks again after, and the
// next try gives live video. It used to say region_video_no_display, and the page kept one still a second until it was reopened.
test("Row 1742: a region whose first video check got no answer streams at the next try", () => mirrored(
  '<style>body{margin:0}canvas{width:200px;height:100px}</style><canvas id="c" width="200" height="100"></canvas><script>const g=document.getElementById("c").getContext("2d");let n=0;(function f(){g.fillStyle=`hsl(${(n++*7)%360},80%,50%)`;g.fillRect(0,0,200,100);requestAnimationFrame(f)})()</script>',
  async ({ host, next, subscription_id, generation, tab_id }) => {
    const packet = await next(), stream = host.mirror.streams.get(subscription_id);
    const region_id = [...stream.regionRecords].find(([, r]) => r.kind === "tile")?.[0];
    const target = { kind: "region", mirror_subscription_id: subscription_id, document_id: stream.document_id, sequence: packet.sequence, region_id };
    const subscribe = () => host.request({ op: "display_subscribe", tab_id, generation, target, codecs: ["png", "avc1.420033"], bitrate: 2_000_000, device_scale_factor: 1 });
    host.portableEncoderUnavailable = true; // as on a machine without the video library: Chrome's own encoder does the work
    const { connection } = await host.browser.resolvePageTarget(host.tabs.get(tab_id).target_id), send = connection.send;
    let lost = 0;
    connection.send = function (method, params, ...rest) {
      if (!lost && method === "Runtime.callFunctionOn" && params.functionDeclaration.includes(".probe(")) { lost++; return Promise.reject(Error("browser_cdp_timeout")); }
      return send.call(this, method, params, ...rest);
    };
    const refused = await subscribe().then(() => null, error => error);
    assert.equal(lost, 1, "fixture: the first check was lost"); assert(refused, "the first try is refused");
    assert.match(hostFailureMessage(refused), /\bregion_video_not_ready\b/, `the reply names a reason that passes: ${hostFailureMessage(refused)}`);
    const reply = await subscribe();
    assert.equal(reply.source_kind, "region", JSON.stringify(reply));
    const display = host.displays.get(reply.subscription_id), encode = display.encoder.encode.bind(display.encoder);
    let video = 0; display.encoder.encode = async (...args) => { const result = await encode(...args); if (result?.data_base64) video++; return result; };
    for (let i = 0; i < 30 && video < 3; i++) { await host.request({ op: "screenshot", generation, display_subscription_id: reply.subscription_id, after_sequence: display.sequence }).catch(() => null); await settle(100); }
    assert(video >= 3, `the next try gives moving pictures (${video})`);
    await host.request({ op: "display_unsubscribe", subscription_id: reply.subscription_id }).catch(() => {});
  }, {}, {}, { ...process.env, CHARIOX_KERNEL_BROWSER_HEADLESS: "1" }));
// Row 1742: the page is still busy with its new size when a region's stream starts (Settings opened beside a running film). Chrome's
// first picture then has the old window's shape. The region waits for the right one; it used to fail on this one and start over.
test("Row 1742: a region opened while the page is busy with a new size gets only pictures of that size", () => mirrored(
  '<style>body{margin:0}canvas{position:absolute;left:24px;top:213px;width:480px;height:270px}</style><canvas id="c" width="480" height="270"></canvas><script>const g=document.getElementById("c").getContext("2d");let n=0;(function f(){g.fillStyle=`hsl(${(n++*7)%360},80%,50%)`;g.fillRect(0,0,480,270);requestAnimationFrame(f)})();onresize=()=>{const end=performance.now()+400;while(performance.now()<end);}</script>',
  async ({ host, tab_id }) => {
    const { RegionScreencast, ScreencastRegionCapture } = await import("./kernel-browser-screencast-region.mjs"), { BrowserEncoder } = await import("./kernel-browser-webcodecs.mjs");
    const tab = host.tabs.get(tab_id), { connection, sessionId } = await host.browser.resolvePageTarget(tab.target_id), policy = {}, size = { width: 528, height: 662 };
    await host.browser.setLayout(tab.target_id, { width: 1066, height: 662 }); await settle(600);
    await host.browser.setLayout(tab.target_id, size);
    const source = new RegionScreencast({ connection, sessionId, tab, ...size, policy, allowed: p => p === policy }), sent = [];
    const off = connection.subscribe(m => { if (m.method === "Page.screencastFrame" && m.sessionId === sessionId) sent.push(m.params.data); });
    const region = new ScreencastRegionCapture({ shared: { source, ready: source.start() }, tab, scale: 1, policy, rect: { left: 24, top: 213, width: 480, height: 268 }, allowed: p => p === policy }), frames = [];
    region.subscribe(frame => frames.push(frame)); await region.start(); await settle(1500);
    const encoder = new BrowserEncoder(host.browser, tab.target_id, null, { preferSoftware: true });
    try {
      assert(frames.length > 5, `the region gets pictures (${frames.length} of ${sent.length})`);
      const video = await encoder.encode(frames[0].data_base64, 2_000_000, true, "avc1.420033", [], { crop: frames[0].crop });
      assert(video.key && video.data_base64.length > 0, "the first picture given to the encoder holds the whole region");
      assert(sent[0] !== frames[0]?.data_base64, "fixture: Chrome's first picture was not yet the page at its new size");
    } finally { off(); await encoder.close(); await region.close(); await source.close(); }
  }, {}, {}, { ...process.env, CHARIOX_KERNEL_BROWSER_HEADLESS: "1" }));
// Row 1742: Chrome puts the metrics from before a still back when the still is done. A resize in between was lost: the page stayed
// as wide as before, cut off in its window, and its video stood still until the next resize.
test("Row 1742: a resize during a still picture of the page is kept", () => mirrored('<p>page</p><div style="width:100px;height:2000px"></div>', async ({ host, tab_id }) => {
  const tab = host.tabs.get(tab_id), { connection, sessionId } = await host.browser.resolvePageTarget(tab.target_id);
  const width = async () => (await connection.send("Runtime.evaluate", { expression: "innerWidth", returnByValue: true }, sessionId)).result.value;
  for (const clip of [{ clip: { x: 24, y: 213, width: 480, height: 268, scale: 1 } }, {}]) for (const wait of [0, 10]) {
    await host.browser.setLayout(tab.target_id, { width: 1066, height: 662 }); await settle(150); assert.equal(await width(), 1066);
    const still = connection.send("Page.captureScreenshot", { format: "png", captureBeyondViewport: false, ...clip }, sessionId); if (wait) await settle(wait);
    await Promise.all([still, host.browser.setLayout(tab.target_id, { width: 528, height: 662 })]); await settle(250);
    assert.equal(await width(), 528, `the page keeps its new width (${clip.clip ? "still of a part" : "still of the page"}, ${wait} ms)`);
  }
}, {}, {}, { ...process.env, CHARIOX_KERNEL_BROWSER_HEADLESS: "1" }));
// Row 1742: a still of one region makes Chrome show the whole page at that region's size for a moment, and the stream of the page
// gets pictures of it. They ended the video, the page asked for another still, and that one ended the next video too.
test("Row 1742: a still of a region does not spoil the running video of its page", () => mirrored(
  '<style>body{margin:0}canvas{position:absolute;left:24px;top:213px;width:480px;height:270px}</style><canvas id="c" width="480" height="270"></canvas><script>const g=document.getElementById("c").getContext("2d");let n=0;(function f(){g.fillStyle=`hsl(${(n++*7)%360},80%,50%)`;g.fillRect(0,0,480,270);requestAnimationFrame(f)})()</script>',
  async ({ host, tab_id }) => {
    const { RegionScreencast, ScreencastRegionCapture } = await import("./kernel-browser-screencast-region.mjs"), { BrowserEncoder } = await import("./kernel-browser-webcodecs.mjs"), { regionCodecs } = await import("./kernel-browser-display-admission.mjs");
    const tab = host.tabs.get(tab_id), { connection, sessionId } = await host.browser.resolvePageTarget(tab.target_id), policy = {}, size = { width: 528, height: 662 };
    await host.browser.setLayout(tab.target_id, size); await settle(600);
    const source = new RegionScreencast({ connection, sessionId, tab, ...size, policy, allowed: p => p === policy }), sent = [];
    const off = connection.subscribe(m => { if (m.method === "Page.screencastFrame" && m.sessionId === sessionId) sent.push(m.params.data); });
    const region = new ScreencastRegionCapture({ shared: { source, ready: source.start() }, tab, scale: 1, policy, rect: { left: 24, top: 213, width: 480, height: 268 }, allowed: p => p === policy }), frames = [];
    const encoder = new BrowserEncoder(host.browser, tab.target_id, null, { preferSoftware: true });
    let capturing = true, stopped = false;
    const stopCapture = async () => { if (stopped) return; stopped = true; capturing = false; off(); await region.close(); await source.close(); };
    try {
      await region.start(); await settle(500); region.subscribe(frame => { if (capturing) frames.push(frame); }); sent.length = 0;
      for (let i = 0; i < 3; i++) { await connection.send("Page.captureScreenshot", { format: "png", captureBeyondViewport: false, clip: { x: 24, y: 213, width: 480, height: 268, scale: 1 } }, sessionId); await settle(250); }
      await stopCapture();
      assert(frames.length > 5, `the video goes on (${frames.length} of ${sent.length})`);
      let codec = null;
      for (const candidate of regionCodecs) if (await encoder.probe(candidate)) { codec = candidate; break; }
      assert(codec, `a product region codec is available (${regionCodecs.join(", ")})`);
      for (const [i, frame] of frames.entries()) assert((await encoder.encode(frame.data_base64, 2_000_000, i === 0, codec, [], { crop: frame.crop })).data_base64.length > 0);
      assert(sent.length > frames.length, "fixture: the stills put pictures of another size into the stream");
    } finally { await stopCapture(); await encoder.close(); }
  }, {}, {}, { ...process.env, CHARIOX_KERNEL_BROWSER_HEADLESS: "1" }));
// R1 review 1 (P1): once a screencast region stops moving, its lossless exact still is the region's own crop at the viewer's
// density (the presenter accepts only css size x DPR), never the whole viewport.
for (const dpr of [1, 2]) test(`R1: a screencast region at rest gets its exact still at the region's size (viewer DPR${dpr})`, () => mirrored(
  '<style>body{margin:0}canvas{position:absolute;left:30px;top:40px;width:200px;height:100px}</style><canvas id="c" width="200" height="100"></canvas><script>const g=document.getElementById("c").getContext("2d");let n=0,run=true;function stop(){run=false}(function f(){g.fillStyle=`hsl(${(n++*7)%360},80%,50%)`;g.fillRect(0,0,200,100);if(run)requestAnimationFrame(f)})()</script>',
  async ({ host, next, subscription_id, generation, tab_id, evaluate }) => {
    const packet = await next(), stream = host.mirror.streams.get(subscription_id);
    const region_id = [...stream.regionRecords].find(([, r]) => r.kind === "tile")?.[0];
    const target = { kind: "region", mirror_subscription_id: subscription_id, document_id: stream.document_id, sequence: packet.sequence, region_id };
    const reply = await host.request({ op: "display_subscribe", tab_id, generation, target, codecs: ["png", "avc1.420033"], bitrate: 2_000_000, device_scale_factor: dpr });
    assert.equal(reply.source_kind, "region", JSON.stringify(reply));
    const display = host.displays.get(reply.subscription_id), captures = [], frames = [];
    const screenshot = host.displayScreenshot.bind(host);
    host.displayScreenshot = async (...args) => { const shot = await screenshot(...args); captures.push([shot.width, shot.height]); return shot; };
    const source = display.regionSource, own = source.exactCapture?.bind(source);
    if (own) source.exactCapture = async () => { const shot = await own(); captures.push([shot.width, shot.height]); return shot; };
    const credit = async () => { const r = await host.request({ op: "screenshot", generation, display_subscription_id: reply.subscription_id, after_sequence: display.sequence }).catch(() => null); if (r?.display_frame) frames.push(r.display_frame); };
    for (let i = 0; i < 6; i++) { await credit(); await settle(80); }
    await evaluate("stop()"); await settle(300);
    for (let i = 0; i < 30 && !captures.length; i++) { await credit(); await settle(120); }
    assert(captures.length, "an exact still is captured once the region rests");
    // The display's density is the page's own (observation never changes it): the presenter accepts css size x reply DPR.
    const k = reply.device_scale_factor;
    assert(captures.every(([w, h]) => w === 200 * k && h === 100 * k), `every exact capture is the region's crop at the display's DPR ${k} (${JSON.stringify(captures)})`);
    const exact = frames.filter(f => f.payload?.kind === "png" || f.kind === "png");
    for (const f of exact) { const png = Buffer.from(f.payload?.data_base64 ?? f.data_base64, "base64"); assert.deepEqual([png.readUInt32BE(16), png.readUInt32BE(20)], [200 * k, 100 * k], "the exact frame is the region's size"); }
    await host.request({ op: "display_unsubscribe", subscription_id: reply.subscription_id }).catch(() => {});
  }, {}, { device_scale_factor: dpr }, { ...process.env, CHARIOX_KERNEL_BROWSER_HEADLESS: "1" }));
// R1 review 2 (P2): a CDP clip is in page coordinates, the lease rect in viewport ones. On a page scrolled to y=500 a canvas seen at
// viewport y=40 is captured at page y=540: the exact still at rest holds the canvas's own final pixels, not the page elsewhere.
test("R1: a screencast region's exact still on a scrolled page holds the region's own pixels", () => mirrored(
  '<style>body{margin:0;height:3000px;background:#f0f}canvas{position:absolute;left:30px;top:540px;width:200px;height:100px}</style><canvas id="c" width="200" height="100"></canvas><script>scrollTo(0,500);const g=document.getElementById("c").getContext("2d");let n=0,run=true;function stop(){run=false;g.fillStyle="rgb(0,128,255)";g.fillRect(0,0,200,100)}(function f(){if(!run)return;g.fillStyle=`hsl(${(n++*7)%360},80%,50%)`;g.fillRect(0,0,200,100);requestAnimationFrame(f)})()</script>',
  async ({ host, next, subscription_id, generation, tab_id, evaluate }) => {
    await evaluate("scrollTo(0,500)"); await settle(300);
    let packet = await next(); for (let i = 0; i < 4 && !(await evaluate("scrollY")); i++) packet = await next();
    assert.equal(await evaluate("scrollY"), 500, "fixture: the page is scrolled");
    const stream = host.mirror.streams.get(subscription_id);
    const region_id = [...stream.regionRecords].find(([, r]) => r.kind === "tile")?.[0];
    const target = { kind: "region", mirror_subscription_id: subscription_id, document_id: stream.document_id, sequence: packet.sequence, region_id };
    const reply = await host.request({ op: "display_subscribe", tab_id, generation, target, codecs: ["png", "avc1.420033"], bitrate: 2_000_000, device_scale_factor: 1 });
    assert.equal(reply.source_kind, "region", JSON.stringify(reply));
    const display = host.displays.get(reply.subscription_id), shots = [], errors = [];
    const source = display.regionSource, own = source.exactCapture.bind(source);
    source.exactCapture = async () => { try { const shot = await own(); shots.push(shot); return shot; } catch (error) { errors.push(String(error?.message ?? error)); throw error; } };
    const credit = () => host.request({ op: "screenshot", generation, display_subscription_id: reply.subscription_id, after_sequence: display.sequence }).catch(() => null);
    for (let i = 0; i < 6; i++) { await credit(); await settle(80); }
    await evaluate("stop()"); await settle(300);
    for (let i = 0; i < 30 && !shots.length; i++) { await credit(); await settle(120); }
    assert(shots.length, `an exact still is captured once the region rests (${JSON.stringify(errors)})`);
    const { pixels, width, height } = decodePng(shots.at(-1).data_base64, 1), at = ((height >> 1) * width + (width >> 1)) * 4;
    assert.deepEqual([...pixels.subarray(at, at + 3)], [0, 128, 255], "the exact still is the canvas's final picture, not the page beside it");
    await host.request({ op: "display_unsubscribe", subscription_id: reply.subscription_id }).catch(() => {});
  }, {}, {}, { ...process.env, CHARIOX_KERNEL_BROWSER_HEADLESS: "1" }));
// R1 S4/S1 (orch14 decision 11-22 under AGENTS.md "Secrets and agents"): a Vault fill on a page whose region streams raw screencast
// pixels fences before the value is written (the kernel registers the target, host.protect, then fills): no frame captured at or
// after that moment reaches the lease, and the region stops. The same when the target is in a child frame.
const fillPage = child => `<style>body{margin:0}canvas{width:300px;height:120px;display:block}#v{position:absolute;left:20px;top:40px;width:200px;font:20px monospace}</style><canvas id="c" width="300" height="120"></canvas>${child ? '<iframe id="f" srcdoc="<input id=v>" style="position:absolute;left:20px;top:40px;width:220px;height:40px;border:0"></iframe>' : '<input id="v">'}<script>const g=document.getElementById("c").getContext("2d");let n=0;(function f(){g.fillStyle=\`hsl(\${(n++*7)%360},80%,50%)\`;g.fillRect(0,0,300,120);requestAnimationFrame(f)})()</script>`;
for (const child of [false, true]) test(`R1 S4${child ? "/S1 (target in a child frame)" : ""}: a Vault fill fences the region screencast before the value is written`, () => mirrored(fillPage(child),
  async ({ host, next, subscription_id, generation, tab_id }) => {
    await settle(400);
    const packet = await next(), stream = host.mirror.streams.get(subscription_id);
    const region_id = [...stream.regionRecords].find(([, r]) => r.kind === "tile")?.[0];
    const target = { kind: "region", mirror_subscription_id: subscription_id, document_id: stream.document_id, sequence: packet.sequence, region_id };
    const reply = await host.request({ op: "display_subscribe", tab_id, generation, target, codecs: ["png", "avc1.420033"], bitrate: 2_000_000, device_scale_factor: 1 });
    const source = host.displays.get(reply.subscription_id).regionSource, frames = [];
    source.subscribe(frame => frames.push({ at: Date.now(), captured: frame.capturedAt }));
    await settle(700);
    assert(frames.length > 5, `frames flow before the fill (${frames.length})`);
    const tab = [...host.tabs.values()][0], { connection, sessionId } = await host.browser.resolvePageTarget(tab.target_id);
    const { root } = await connection.send("DOM.getDocument", { depth: -1, pierce: true }, sessionId);
    const { nodeIds } = await connection.send("DOM.querySelectorAll", { nodeId: root.nodeId, selector: child ? "iframe" : "#v" }, sessionId);
    let backendNodeId = (await connection.send("DOM.describeNode", { nodeId: nodeIds[0] }, sessionId)).node.backendNodeId;
    if (child) { const frame = (await connection.send("DOM.describeNode", { nodeId: nodeIds[0], depth: -1, pierce: true }, sessionId)).node; const find = n => n.attributes?.includes("v") && n.nodeName === "INPUT" ? n : (n.children ?? []).concat(n.contentDocument ? [n.contentDocument] : []).map(find).find(Boolean); backendNodeId = find(frame).backendNodeId; }
    const before = frames.length, fillStart = Date.now();
    await host.protect({ values: ["SECRET-4242"], targets: [{ kind: "browser", target_id: tab.target_id, document_id: tab.document_id, node_ref: `backend:${backendNodeId}` }] });
    await evaluate_fill(host, tab, child);
    await settle(1200);
    const late = frames.slice(before).filter(f => f.captured >= fillStart);
    assert.deepEqual(late, [], `no frame captured after the fill started reached the lease (${late.length} of ${frames.length - before} after)`);
    assert.equal(source.valid(), false, "the region stops"); assert.equal(source.sample(), null);
  }, {}, {}, { ...process.env, CHARIOX_KERNEL_BROWSER_HEADLESS: "1" }));
async function evaluate_fill(host, tab, child) {
  const { connection, sessionId } = await host.browser.resolvePageTarget(tab.target_id);
  await connection.send("Runtime.evaluate", { expression: child ? `document.getElementById("f").contentDocument.getElementById("v").value="SECRET-4242"` : `document.getElementById("v").value="SECRET-4242"` }, sessionId);
}
// The navigation preview asks for a Tab display. A headless browser answered with a CDP display at the viewer's layout
// size, which the viewer rejects as invalid geometry: every navigation retried it while the new page stayed hidden.
test("MP-08: a browser with no display of its own refuses a Tab display with that reason", () => mirrored(
  "<p>page</p>",
  async ({ host, next, generation, tab_id }) => {
    await next();
    const refused = await host.request({ op: "display_subscribe", tab_id, generation, tab_display: true, codecs: ["png", "avc1.420033"], bitrate: 2_000_000, device_scale_factor: 1 }).then(() => null, error => error);
    assert(refused, "MP-08: no Tab display without a display");
    assert.match(hostFailureMessage(refused), /\bregion_video_no_display\b/, `the reply names why: ${hostFailureMessage(refused)}`);
  }, {}, {}, { ...process.env, CHARIOX_KERNEL_BROWSER_HEADLESS: "1" }));
test('MP-11: a child opaque lease clips to the actual cross-origin frame viewport', () => mirrored(
  '<style>body{margin:0}iframe{width:100px;height:80px;border:0}</style><iframe src="http://localhost:PORT/child"></iframe>',
  async({host,next,subscription_id,generation})=>{
    const packet=await next(),stream=host.mirror.streams.get(subscription_id);
    const region_id=[...stream.regionRecords].find(([,r])=>r.kind==='tile')[0];
    const lease=await host.mirror.v2.regions.resolve({mirror_subscription_id:subscription_id,generation,document_id:stream.document_id,sequence:packet.sequence,region_id},stream.scope);
    assert.deepEqual(lease.rect,{x:0,y:40,width:100,height:40});
    for(const proof of (await lease.attestationState()).media){assert.equal(proof.id,region_id);assert.deepEqual(proof.box,[0,40,100,40]);assert(proof.backend_node_id>0)}
  },{'/child':{type:'text/html',body:'<style>body{margin:0}canvas{display:block;margin-top:40px;width:200px;height:100px}</style><canvas></canvas>'}}
));

// MP-08/MP-10/MP-11 M2: a real public spec has >337k elements. This regression
// is supplementary; the hosted WHATWG drill is the user-facing acceptance.
test("MP-10 M2: large documents paint a bounded prefix then continue on existing children ops", () => mirrored(
  '<h1>Viewport first</h1><main>' + '<p>later text</p>'.repeat(210000) + '</main>', async ({ next, host, evaluate }) => {
    const first = await next();
    assert.equal(first.fallback, undefined, 'MP-10 M2: large DOM must remain a DOM mirror');
    assert(first.nodes.length < 4096, 'MP-10 M2: first packet cannot serialize the entire document');
    assert([...texts(first).keys()].includes('Viewport first'), 'MP-10 M2: viewport content in the first packet');
    const stream = [...host.mirror.streams.values()][0];
    assert(stream, 'MP-10 M2: ordinary mirror subscription');
    const second = await next();
    assert.equal(second.reset, undefined);
    assert(second.ops.some(op => op.op === 'children'), 'MP-10 M2: ordinary children continuation');
    assert(second.ops.reduce((n, op) => n + (op.nodes?.length ?? 0), 0) < 8192, 'MP-10 M2: bounded continuation');
    // A different real tab still takes the ordinary path while hydration is pending.
    const other = await host.request({ op: 'open', url: 'about:blank' });
    assert(other.tab_id);
    const otherMirror = await host.request({op:'mirror_subscribe',tab_id:other.tab_id,generation:other.generation,device_scale_factor:1,wire:2});
    await host.request({op:'mirror_next',subscription_id:otherMirror.subscription_id,generation:other.generation,after_sequence:0,drift_nodes:[],wait_ms:0});
    const resumed = await next();assert(resumed.ops.reduce((n,op)=>n+(op.nodes?.length??0),0)<8192,'another small document cannot change this viewer continuation budget');
    assert.equal(await evaluate('document.querySelector("h1").textContent'), 'Viewport first');
  }));

test('MP-10 M2: a busy first task includes the visible viewport after a detailed header', () => mirrored(
  '<header>'+'<span>item </span>'.repeat(150)+'</header><p>Visible viewport tail</p><main>'+'<p>Later content</p>'.repeat(10001)+'</main>', async ({next,host,evaluate}) => {
    assert(await evaluate("document.querySelector('header+p').getBoundingClientRect().bottom < innerHeight"),'the native viewport includes the paragraph');
    const mirror=host.mirror.v2,original=mirror.evaluate.bind(mirror);let world;
    mirror.evaluate=async(w,expression,...args)=>{
      if(expression.endsWith('.snapshot()')){world=w;await original(w,"Object.defineProperty(performance,'now',{configurable:true,value:(()=>{let t=performance.now();return()=>t+=20})()});true");}
      return original(w,expression,...args);
    };
    try{const first=await next();assert(!first.fallback);assert(texts(first).has('Visible viewport tail'),'a detailed header must not leave the visible viewport unfinished');assert(first.nodes.length<4096,'first paint remains bounded');}
    finally{mirror.evaluate=original;if(world)await original(world,'delete performance.now;true');}
  }));

test('MP-10 M2: continuations finish the full DOM with bounded ordinary children packets', () => mirrored(
  '<h1>Viewport first</h1><main>' + '<p>middle</p>'.repeat(10001) + '<p>Last paragraph</p></main>', async ({next,host,subscription_id}) => {
    const first=await next();assert(!first.fallback);assert(first.nodes.length<4096);
    const seen=new Set(),add=(rows,parent)=>{let id=0;for(let i=0;i<rows.length;i++){const row=rows[i];id+=row[0];const at=`n${id}`,p=row[1]?rows[i-row[1]]._id:parent;assert(p===null||seen.has(p),'parent precedes the continuation record');assert(!seen.has(at),'a node is introduced once');seen.add(at);row._id=at;}};
    add(first.nodes,null);let tail=false;
    for(let n=0;n<200&&!tail;n++){const packet=await next();assert(!packet.reset);assert(!packet.fallback);let count=0;for(const op of packet.ops){if(op.op!=='children')continue;add(op.nodes,op.id);count+=op.nodes.length;tail||=op.nodes.some(row=>row[2]===0&&row[3]==='Last paragraph');}assert(count<8192);}
    assert(tail,'the last paragraph eventually arrives');assert(seen.size>20000,'full document, not just the viewport prefix');
    const world=host.mirror.streams.get(subscription_id).world;
    assert.equal(await host.mirror.v2.evaluate(world,`${world.ref}.pending()`),false,'the continuation settles');
  }));

// BROWSER-UX-09 / GATE-bytes (browserux r20, typed github.com): the page hydrates while the bounded
// snapshot continues. Each restart re-sent the whole head CSS (3 x 362 KB on an 8 Mbit/s link).
test('MP-10/MP-11 M2: mutations during a continuation travel as deltas, never a restarted snapshot', () => mirrored(
  '<style>h1:not(.marker-once){color:#123456}' + '.pad{margin:1px}'.repeat(6000) + '</style><h1 class="pad">Viewport first</h1><main id="m"><p>kept</p><p id="gone">removed later</p>' + '<p>middle</p>'.repeat(10001) + '<p>Last paragraph</p></main>'
  + '<script>let n=0;window.tick=setInterval(()=>{document.querySelector("h1").append(" t"+(n++))},15)</script>', async ({next,evaluate,host,subscription_id}) => {
    const first=await next();assert(!first.fallback);assert(first.nodes.length<4096);
    const [main]=elements(first).find(([,,attrs])=>attrs.id==='m'),[gone]=elements(first).find(([,,attrs])=>attrs.id==='gone');
    // Hydration shape: script/style churn in head, a removal and an insertion under the parent being walked.
    await evaluate(`document.head.append(Object.assign(document.createElement('script'),{textContent:'1'}),Object.assign(document.createElement('style'),{textContent:'i{}'}));document.querySelector('#gone').remove();document.querySelector('#m').append(Object.assign(document.createElement('section'),{textContent:'Appended paragraph'}));true`);
    const seen=new Set(first.nodes.map((_,i,rows)=>rows.slice(0,i+1).reduce((n,row)=>n+row[0],0)));
    let bytes=JSON.stringify(first).length,tail=false,appended=false,mainKids=null,ticks=false;
    const marker=JSON.stringify(first).split('marker-once').length-1;assert.equal(marker,1,'the head CSS is in the first packet');
    for(let n=0;n<300&&!(tail&&appended&&mainKids&&!mainKids.includes(gone)&&ticks);n++){
      const packet=await next(200);assert.notEqual(packet.reset,true,'a mutation never restarts the snapshot');assert(!packet.fallback);
      const json=JSON.stringify(packet);bytes+=json.length;assert(!json.includes('marker-once'),'the head CSS crosses once');
      for(const op of packet.ops){
        if(op.op!=='children')continue;
        let id=0;for(const row of op.nodes){id+=row[0];assert(!seen.has(id),'a node is introduced once');seen.add(id);tail||=row[2]===0&&row[3]==='Last paragraph';appended||=row[2]===0&&row[3]==='Appended paragraph';ticks||=row[2]===0&&/^ t\d+$/.test(row[3]);}
        if(op.id===main){if(op.splice)(mainKids=[...mainKids]).splice(...op.splice,...op.children);else mainKids=op.children;}
      }
    }
    assert(tail,'the continuation reaches the last paragraph');assert(appended,'an insertion under the walked parent arrives');assert(ticks,'changes to finished nodes arrive while it continues');
    assert(mainKids&&!mainKids.includes(gone),'a child removed from the walked parent leaves the viewer');
    assert(bytes<2*JSON.stringify(first).length+1024*1024,`bounded total bytes: ${bytes}`);
    await evaluate('clearInterval(window.tick);true');
    const world=host.mirror.streams.get(subscription_id).world;
    for(let n=0;n<20&&await host.mirror.v2.evaluate(world,`${world.ref}.pending()`);n++)await next(100);
    assert.equal(await host.mirror.v2.evaluate(world,`${world.ref}.pending()`),false,'the continuation settles');
  }, {}, { child_splice: true })); // Row 2007: as the app asks. Whole lists went over the byte limit above.

// Row 2007: every part of a large page, and every later change of a long list, named all children again.
test('row 2007: a viewer that understands `child_splice` gets each child of a long list once, and the same page', async () => {
  const html = `<h1>List</h1><ul id="m">${Array.from({ length: 10000 }, (_, i) => `<li class="row"><a href="/w/${(i * 7919 % 100003).toString(36)}">Entry ${i}</a></li>`).join('')}</ul>`;
  const copy = async options => { const out = {}; await mirrored(html, async ({ next, evaluate, host, subscribe }) => {
    const v2 = host.mirror.v2, remember = v2.remember; let wire = 0;
    v2.remember = function (...args) { const bytes = remember.apply(this, args); wire += bytes; return bytes; };
    const viewer = await subscribe(options), lists = new Map(), first = await viewer.next(), [main] = elements(first).find(([, , attrs]) => attrs.id === 'm');
    const take = packet => { assert.notEqual(packet.reset, true); assert(!packet.fallback); for (const op of packet.ops) if (op.op === 'children') {
      if (op.splice) { assert.equal(options.child_splice, true, 'only for a viewer that asked'); const list = [...lists.get(op.id)]; list.splice(...op.splice, ...op.children); lists.set(op.id, list); } else lists.set(op.id, op.children); } };
    const settled = async () => { const world = host.mirror.streams.get(viewer.subscription_id).world; for (let n = 0; n < 400; n++) { take(await viewer.next(50)); if (!await v2.evaluate(world, `${world.ref}.pending()`)) return; } assert.fail('the page settles'); };
    await settled(); out.first = wire; assert.equal(lists.get(main).length, 10000, 'the whole list arrived');
    // Later one entry comes at the end, one in the middle goes, two swap: what a feed or a sorted table does.
    wire = 0; const before = lists.get(main);
    await evaluate(`{const m=document.querySelector('#m');m.append(Object.assign(document.createElement('li'),{textContent:'new'}));true}`); await settled(); out.added = wire;
    assert.equal(lists.get(main).length, 10001); assert.deepEqual(lists.get(main).slice(0, 10000), before);
    await evaluate(`{const m=document.querySelector('#m');m.children[5000].remove();m.insertBefore(m.children[11],m.children[10]);true}`); await settled();
    const want = before.filter((_, i) => i !== 5000); [want[10], want[11]] = [want[11], want[10]];
    assert.deepEqual(lists.get(main).slice(0, 9999), want, 'the order of the page');
  }); return out; };
  const [whole, spliced] = [await copy({}), await copy({ child_splice: true })];
  console.log(`# wire bytes: first copy ${whole.first} whole, ${spliced.first} spliced; one entry added ${whole.added} whole, ${spliced.added} spliced`);
  assert(spliced.first < whole.first * 0.7, `the first copy: ${JSON.stringify({ whole, spliced })}`); assert(spliced.added < 4096 && spliced.added < whole.added / 4, `one new entry: ${JSON.stringify({ whole, spliced })}`);
});

test('MP-10 M2: more than 100000 records on nodes the continuation has not reached do not restart it', () => mirrored(
  '<h1>Viewport first</h1><main>' + '<p>middle</p>'.repeat(10001) + '<p>Last paragraph</p></main>', async ({next,evaluate,host,subscription_id}) => {
    const first=await next();assert(!first.fallback);
    // A parsing or hydrating document: 110011 records, almost all about nodes not yet sent.
    await evaluate(`const ps=[...document.querySelectorAll('main p')];for(let i=0;i<11;i++)for(const p of ps)p.append('.');true`);
    let tail=false;
    for(let n=0;n<200&&!tail;n++){const packet=await next(200);assert.notEqual(packet.reset,true,'no overflow restart');for(const op of packet.ops)if(op.op==='children')tail||=op.nodes.some(row=>row[2]===0&&row[3]==='Last paragraph');}
    assert(tail,'the continuation reaches the last paragraph');
    const world=host.mirror.streams.get(subscription_id).world;
    for(let n=0;n<20&&await host.mirror.v2.evaluate(world,`${world.ref}.pending()`);n++)await next(100);
    assert.equal(await host.mirror.v2.evaluate(world,`${world.ref}.pending()`),false,'the continuation settles');
  }));

test('MP-10 M2: children appended to a parent the continuation is walking arrive in bounded continuation packets', () => mirrored(
  '<h1>Viewport first</h1><main>' + '<p>middle</p>'.repeat(10001) + '</main>', async ({next,evaluate}) => {
    const first=await next();assert(!first.fallback);
    // A parser still appending: the walk must reach them, not one synchronous diff of the whole parent.
    await evaluate(`const m=document.querySelector('main');for(let i=0;i<20000;i++)m.append(Object.assign(document.createElement('p'),{textContent:'late'}));m.append(Object.assign(document.createElement('p'),{textContent:'Last appended'}));true`);
    let tail=false;
    for(let n=0;n<300&&!tail;n++){const packet=await next(200);assert.notEqual(packet.reset,true);assert(!packet.fallback);let count=0;for(const op of packet.ops){if(op.op!=='children')continue;count+=op.nodes.length;tail||=op.nodes.some(row=>row[2]===0&&row[3]==='Last appended');}assert(count<8192,`bounded packet: ${count} nodes`);}
    assert(tail,'appended children arrive');
  }));


test('MP-08/MP-10 M2: native form and text echoes take priority over continuing the document', () => mirrored(
  '<input id="q"><h1>Viewport first</h1><main>' + '<p>middle</p>'.repeat(10001) + '</main>', async ({next,evaluate}) => {
    assert(!(await next()).fallback);
    await evaluate(`const q=document.querySelector('#q');q.value='typed';q.dispatchEvent(new Event('input',{bubbles:true}));document.querySelector('h1').firstChild.data='Changed text';true`);
    const echo=await next();assert(!echo.reset);assert(!echo.fallback);
    assert(echo.ops.some(op=>op.op==='form'&&op.form.value==='typed'));
    assert(echo.ops.some(op=>op.op==='text'&&op.text==='Changed text'));
    assert(!echo.ops.some(op=>op.op==='children'),'an echo never waits behind continuation records');
    assert((await next()).ops.some(op=>op.op==='children'),'hydration resumes on the next credit');
  }));


test('MP-10/MP-11 M2: a closed host discovered in a partial subtree discards all unpublished light descendants', () => mirrored(
  '<x-closed>' + '<p>Unpublished light content</p>'.repeat(10001) + '</x-closed><h1>After closed host</h1><script>customElements.define("x-closed",class extends HTMLElement{connectedCallback(){this.attachShadow({mode:"closed"}).innerHTML="<p>Closed pixels</p>"}})</script>', async ({next}) => {
    const first=await next();assert(!first.fallback);assert(first.nodes.some(row=>row[2]===5));
    assert(!JSON.stringify(first.nodes).includes('Unpublished light content'));
    let after=texts(first).has('After closed host');
    for(let n=0;n<10&&!after;n++){const packet=await next();assert(!packet.fallback);assert(!packet.reset);assert(!JSON.stringify(packet.ops).includes('Unpublished light content'));after=packet.ops.some(op=>op.op==='children'&&op.nodes.some(row=>row[2]===0&&row[3]==='After closed host'));}
    assert(after,'continuation skips the now-opaque subtree and reaches its next sibling');
  }));

test('MP-10 M2: a document that grows after an early small snapshot switches to a bounded prefix', () => mirrored(
  '<h1>Early paint</h1><main></main>', async ({next,evaluate}) => {
    assert(!(await next()).fallback);
    await evaluate(`document.querySelector('main').innerHTML='<p>Growing document</p>'.repeat(10001);true`);
    const grown=await next();assert(grown.reset);assert(!grown.fallback);assert(grown.nodes.length<4096);
    assert(texts(grown).has('Early paint'));assert((await next()).ops.some(op=>op.op==='children'));
  }));

// The input names an element: a scroll of the page itself names none and passes these fences (row 1835).
// Rows 1835 and 1870 let a scroll or a form choice for an earlier copy pass on purpose: the fence is shown with a focus.
test('MP-10/MP-11 M2: snapshot preparation fences old inputs before replacing the observer tree',()=>mirrored(
  '<button id="target">Button</button>',async({next,input,host})=>{
    const first=await next(),target=elements(first).find(([,,attrs])=>attrs.id==='target')[0],mirror=host.mirror.v2,original=mirror.evaluate.bind(mirror);let enter,release;
    const entered=new Promise(r=>enter=r),gate=new Promise(r=>release=r);let held=true;
    mirror.evaluate=async(w,expression,...args)=>{if(held&&expression.endsWith('.snapshot()')){held=false;enter();await gate}return original(w,expression,...args)};
    const reset=next(0,true);
    try{await entered;await assert.rejects(input(first.sequence,{kind:'focus',node_id:target}),/stale mirror input epoch/);}
    finally{release();await reset;mirror.evaluate=original}
  }));

test('MP-10/MP-11 M2: a cancelled snapshot stays fenced and the next credit rebuilds its full base',()=>mirrored(
  '<button id="target">Button</button>',async({next,input,host,subscription_id,generation})=>{
    const first=await next(),target=elements(first).find(([,,attrs])=>attrs.id==='target')[0],mirror=host.mirror.v2,original=mirror.evaluate.bind(mirror),controller=new AbortController();let enter,release;
    const entered=new Promise(r=>enter=r),gate=new Promise(r=>release=r);let held=true;
    mirror.evaluate=async(w,expression,...args)=>{if(held&&expression.endsWith('.snapshot()')){held=false;enter();await gate}return original(w,expression,...args)};
    const reset=host.request({op:'mirror_next',subscription_id,generation,after_sequence:0,drift_nodes:[],wait_ms:0},{signal:controller.signal});
    try{await entered;controller.abort();release();await assert.rejects(reset,/cancel/i);mirror.evaluate=original;
      await assert.rejects(input(first.sequence,{kind:'focus',node_id:target}),/stale mirror input epoch/);
      const recovered=await next();assert.equal(recovered.reset,true,'a private cancelled snapshot never becomes a delta base');assert(!recovered.fallback);
      await input(recovered.sequence,{kind:'focus',node_id:elements(recovered).find(([,,attrs])=>attrs.id==='target')[0]});
    }finally{release();await reset.catch(()=>{});mirror.evaluate=original}
  }));

test('MP-10 M2: repeated full resnapshots of a large document stay mirrored',()=>mirrored(
  '<h1>Viewport</h1>'+('<section>'+'<p>Content</p>'.repeat(100)+'</section>').repeat(1000)+'<p>Final paragraph</p>',async({next})=>{
    for(let epoch=0;epoch<6;epoch++){
      const first=await next(0,true);assert(!first.fallback);let tail=texts(first).has('Final paragraph');
      for(let n=0;n<2500&&!tail;n++){const packet=await next();assert(!packet.fallback,`full snapshot ${epoch+1} stays DOM mirrored`);tail=packet.ops.some(op=>op.op==='children'&&op.nodes.some(row=>row[2]===0&&row[3]==='Final paragraph'));}
      assert(tail,`full snapshot ${epoch+1} reaches the document end`);
    }
  }));

// MP-08/MP-10/MP-11 review #1001: repeated resets must not retain retired control ids.
test('MP-11: full snapshots retire the old control-shape cache',()=>mirrored('<input id="field"><select><option>one</option></select>',async({host,subscribe,evaluate})=>{
 // Observe the real isolated-world Map calls. Every snapshot numbers the page anew, so a line put in front moves the ids.
 // A subscription brings its observer with it, so the viewer that is counted subscribes after the hook is in place.
 const tab=[...host.tabs.values()][0];const {connection,sessionId}=await host.browser.resolvePageTarget(tab.target_id);
 const {frameTree}=await connection.send('Page.getFrameTree',{},sessionId);
 const world=await host.browser.ensureFocusWorld(connection,sessionId,tab.target_id,frameTree.frame);
 const instrument=await connection.send('Runtime.evaluate',{contextId:world.contextId,expression:`(()=>{const NativeMap=Map;globalThis.__shapeMaps=[];globalThis.Map=class extends NativeMap{set(k,v){if(typeof k==='string'&&/^n[0-9]+$/.test(k)&&(v==='text'||v===false)&&!__shapeMaps.includes(this))__shapeMaps.push(this);return super.set(k,v)}};return true})()`,returnByValue:true},sessionId);assert(!instrument.exceptionDetails);
 const {next}=await subscribe();for(let i=0;i<4;i++){if(i)await evaluate("document.body.prepend(document.createElement('p'))");await next(0,i>0);}
 const result=await connection.send('Runtime.evaluate',{contextId:world.contextId,expression:"__shapeMaps.filter(m=>[...m.values()].every(v=>v==='text'||v===false)).map(m=>m.size)",returnByValue:true},sessionId);
 assert(!result.exceptionDetails);const sizes=result.result.value;assert(sizes.length>0,'the hook sees the cache');
 // The first viewer may have built its observer after the hook too; each viewer has a cache of its own.
 assert.deepEqual(sizes,sizes.map(()=>2),'only the current input and select ids remain');
}));

// r9 hosted drill (GitHub): the site's head style sheets filled the first 128 KiB, so the reset reached the
// viewer without a body and painted a white page until later credits. The head precedes the viewport.
test('MP-08/MP-10 M2: large head style sheets do not push the visible viewport out of the reset',()=>mirrored(
 '<head><style>'+'.c{color:#123456}\n'.repeat(12000)+'</style><style>'+'.d{margin:1px}\n'.repeat(8000)+'</style></head><body><h1 class="c d">Visible heading</h1>'+'<p>content</p>'.repeat(200)+'</body>',async({next})=>{
 const first=await next();assert(!first.fallback);
 assert(JSON.stringify(first).length>128*1024,'the fixture head alone exceeds the prefix bound');
 assert(texts(first).has('Visible heading'),'the viewport content travels with the head');
}));

test('MP-08/MP-10 M2: byte-heavy documents below the element threshold still continue in bounded packets',()=>mirrored(
 '<h1>Visible heading</h1><main>'+'<p>'+('payload '.repeat(1000))+'</p>'+('<p>'+('content '.repeat(1000))+'</p>').repeat(1500)+'</main>',async({next})=>{
 const first=await next();assert(!first.fallback);
 assert(texts(first).has('Visible heading'),'viewport heading precedes continuation');
 assert(JSON.stringify(first).length<9*1024*1024,'an ordinary reset stops at 8 MiB plus at most one bounded record');
 const second=await next();assert(!second.reset);assert(second.ops.some(op=>op.op==='children'));
}));

// MP-08/MP-10/MP-11: ordinary GitHub-sized navigation is one complete reset.
test('MP-10 M2: ordinary navigation includes the form after a byte-heavy body header atomically',()=>mirrored(
 '<head><style>'+'.c{color:#123456}\n'.repeat(12000)+'</style></head><body><header hidden>'+('<span>'+('template '.repeat(1000))+'</span>').repeat(80)+'</header><form><h1>Sign in to the destination</h1><input id="login"></form></body>',async({next,host,subscription_id})=>{
 const first=await next();assert(!first.fallback);
 assert(texts(first).has('Sign in to the destination'),'the complete ordinary document reaches the viewer before replacing its prior paint');
 const world=host.mirror.streams.get(subscription_id).world;
 assert.equal(await host.mirror.v2.evaluate(world,`${world.ref}.pending()`),false,'ordinary navigation leaves no unfinished body');
 assert(JSON.stringify(first).length<3*1024*1024,'ordinary resets retain a size cap');
}));

// MP-08/MP-10/MP-11: hosted GitHub's later CSS exceeds the initial 2MiB cap.
test('MP-10 M2: an ordinary document between two and four MiB fits the eight MiB reset cap',()=>mirrored(
 '<head><style>body{margin:0}</style></head><body><header hidden>'+('<span>'+('template '.repeat(1000))+'</span>').repeat(300)+'</header><form><h1>Complete destination form</h1><input id="login"></form></body>',async({next,host,subscription_id})=>{
 const first=await next();assert(!first.fallback);
 assert(texts(first).has('Complete destination form'),'the ordinary form cannot be deferred behind a partial reset');
 const world=host.mirror.streams.get(subscription_id).world;
 assert.equal(await host.mirror.v2.evaluate(world,`${world.ref}.pending()`),false,'ordinary navigation fits the eight MiB cap');
 assert(JSON.stringify(first).length<5*1024*1024,'record/message backstop remains bounded');
}));

// MP-08/MP-10/MP-11: current GitHub styles now exhaust 4 MiB before the file list.
test('MP-10 M2: an ordinary document between four and eight MiB includes its destination in the reset',()=>mirrored(
 '<body><header hidden>'+('<span>'+('template '.repeat(1000))+'</span>').repeat(600)+'</header><main><h1>Complete destination after current site head</h1><input id="destination"></main></body>',async({next,host,subscription_id})=>{
 const first=await next();assert(!first.fallback);
 assert(texts(first).has('Complete destination after current site head'),'a complete native page cannot be replaced by its header prefix');
 const world=host.mirror.streams.get(subscription_id).world;
 assert.equal(await host.mirror.v2.evaluate(world,`${world.ref}.pending()`),false);
 assert(JSON.stringify(first).length<9*1024*1024,'the ordinary reset retains a bounded byte cap');
}));

// MP-08/MP-10/MP-11: exercise the actual controller encoder, not only the observer.
test('MP-10 protocol539 completion follows the final initial continuation and compacts unchanged headers', () => mirrored(
  '<header hidden>'+('<span>hidden prefix</span>').repeat(12000)+'</header><p>Final viewport</p>', async ({ next }) => {
    const fixture = JSON.parse(await readFile(new URL('../../src/local/api/tests/protocol_shapes/browser-mirror2-completion-550.json', import.meta.url), 'utf8'))
    const first = await next(); assert.equal(first.reset, true)
    assert.equal(first.snapshot_complete, fixture.reset_header.snapshot_complete)
    let complete = first.snapshot_complete, drains = 0
    while (!complete) {
      const packet = await next(); assert(!packet.fallback)
      if (Object.hasOwn(packet, 'snapshot_complete')) complete = packet.snapshot_complete
      assert(++drains < 300, 'initial serialization must settle')
    }
    assert(drains > 0)
    const idle = await next()
    assert.equal(Object.hasOwn(idle, 'snapshot_complete'), false, 'unchanged completion inherits its base')
  }))

// GATE-bytes / BROWSER-UX-09 (typed github.com: 363 KB of deflated CSS in the first paint): a first paint carries the
// rules the document uses; each large sheet's full text follows on a quiet packet (readable and cross-origin sheets).
const bulkCss = prefix => `p.used{color:rgb(1, 2, 3)}@media (min-width: 1px){p.used{margin:0}.${prefix}-unused-0{color:red}}` + Array.from({ length: 2000 }, (_, i) => `.${prefix}-unused-${i}{color:rgb(${i % 250}, 1, 2);padding:${i}px}`).join("");
test("GATE-bytes: a first paint sends only the used rules of large sheets; their full text follows", () => mirrored(
  '<link rel="stylesheet" href="/a.css"><link rel="stylesheet" href="http://localhost:PORT/b.css"><p class="used">text</p>', async ({ next }) => {
    await new Promise(resolve => setTimeout(resolve, 300));
    const reset = await next(0, true), first = JSON.stringify(reset);
    assert.equal(reset.reset, true);
    assert(first.includes("rgb(1, 2, 3)") && first.includes("@media"), "the used rule and its group reach the first paint");
    assert(!first.includes("a-unused-1999") && !first.includes("b-unused-1999"), "unused rules wait");
    assert(first.length < 16 * 1024, `first paint ${first.length} bytes`);
    let later = "";
    for (let i = 0; i < 8 && !(later.includes("a-unused-1999") && later.includes("b-unused-1999")); i++) later += JSON.stringify(await next(1000));
    assert(later.includes("a-unused-1999") && later.includes("b-unused-1999"), "both full sheets follow");
  }, { "/a.css": { type: "text/css", body: bulkCss("a") }, "/b.css": { type: "text/css", body: bulkCss("b") } }));

// Review #1475 (P2): the kernel prunes a large cross-origin sheet after the sanitizer rewrote it. A rule on a link's href
// value (now `chariox-href`) or on `:target` (now `[chariox-target]`) is checked as the page wrote it, and stays.
test("GATE-bytes: a first paint keeps a large cross-origin sheet's rules on href values and :target", () => mirrored(
  '<link rel="stylesheet" href="http://localhost:PORT/h.css"><p class="used">text</p><a href="/a.pdf">pdf</a><p id="t">t</p>', async ({ next }) => {
    await new Promise(resolve => setTimeout(resolve, 300));
    const first = JSON.stringify(await next(0, true));
    assert(first.includes("rgb(1, 2, 3)") && !first.includes("h-unused-1999"), "the sheet is pruned for the first paint");
    assert(first.includes("rgb(20, 21, 22)"), "the rule on the link's href value stays");
    assert(first.includes("rgb(23, 24, 25)"), "the :target rule stays");
  }, { "/h.css": { type: "text/css", body: 'a[href$=".pdf"]{color:rgb(20, 21, 22)}p:target{color:rgb(23, 24, 25)}' + bulkCss("h") } }));

// Row 1449: Tailwind v3/v4 and utility sheets escape brackets, parens, `#`, `:hover`/`:before` variants,
// and leading-digit hex escapes (`\32 ` for `2xl:*`). First-paint pruning must keep every matching rule.
test("Row 1449: first-paint CSS pruning keeps escaped Tailwind brackets, parens, hex colors, dynamic-named variants, 2xl hex escapes, and non-ASCII classes", () => mirrored(
  '<link rel="stylesheet" href="/tw.css"><p class="used">text</p><div class="grid-cols-[24px_1fr_24px] -left-(--gutter-width) bg-[#1a73e8] hover:bg-sky-500 before:absolute 2xl:flex café">tw</div>', async ({ next }) => {
    await new Promise(resolve => setTimeout(resolve, 300));
    const first = JSON.stringify(await next(0, true));
    assert(first.includes("rgb(1, 2, 3)") && !first.includes("tw-unused-1999"), "the sheet is pruned for the first paint");
    assert(first.includes("rgb(31, 32, 33)"), "escaped [...] class rule must stay on first paint");
    assert(first.includes("rgb(34, 35, 36)"), "escaped (...) variable class rule must stay on first paint");
    assert(first.includes("rgb(37, 38, 39)"), "escaped # hex color class rule must stay on first paint");
    assert(first.includes("rgb(40, 41, 42)"), "escaped :hover variant class rule must stay on first paint");
    assert(first.includes("rgb(43, 44, 45)"), "escaped :before variant class rule must stay on first paint");
    assert(first.includes("rgb(46, 47, 48)"), "CSS hex-escaped leading-digit class rule (2xl:flex) must stay on first paint");
    assert(first.includes("rgb(49, 50, 51)"), "non-ASCII class rule must stay on first paint");
    assert(!first.includes("rgb(52, 53, 54)"), "unused escaped arbitrary class must still be pruned on first paint");
  }, {
    "/tw.css": {
      type: "text/css",
      body: [
        '.grid-cols-\\[24px_1fr_24px\\]{color:rgb(31, 32, 33)}',
        '.-left-\\(--gutter-width\\){color:rgb(34, 35, 36)}',
        '.bg-\\[\\#1a73e8\\]{color:rgb(37, 38, 39)}',
        '.hover\\:bg-sky-500:hover{color:rgb(40, 41, 42)}',
        '.before\\:absolute::before{color:rgb(43, 44, 45)}',
        '.\\32 xl\\:flex{color:rgb(46, 47, 48)}',
        '.café{color:rgb(49, 50, 51)}',
        '.w-\\[999px\\]{color:rgb(52, 53, 54)}',
        bulkCss("tw"),
      ].join(""),
    },
  }));

// Row 1449: the viewer rebuilds the page, which starts every CSS animation over. The snapshot says how far each has run, so a
// finished entrance is not hidden and played again.
test("Row 1449: a snapshot carries how far each CSS animation has run, also in shadow roots and on pseudo-elements", () => mirrored(
  `<style>@keyframes rise{from{opacity:0}to{opacity:1}}#hero{animation:rise .1s .1s both}#hero::before{content:"x";animation:rise .1s both}#plain{animation:rise .1s}</style><p id="hero">hero</p><p id="plain">plain</p><div id="host"></div><script>host.attachShadow({mode:"open"}).innerHTML="<style>@keyframes rise{from{opacity:0}to{opacity:1}}p{animation:rise .1s both}</style><p id=inner>inner</p>"</script>`, async ({ next, evaluate }) => {
    await next(0, true); // captured when the viewer subscribed, before the animations ran
    await evaluate("Promise.all([...document.getAnimations(), ...host.shadowRoot.getAnimations()].map(animation => animation.finished)).then(() => true)");
    const rows = (await next(0, true)).nodes, clock = match => { const value = rows.find(match)?.[3]?.["chariox-animations"]; return value === undefined ? null : JSON.parse(value); };
    assert.deepEqual(clock(row => row[3]?.id === "hero").sort((a, b) => a.length - b.length), [["rise", 200], ["rise", 100, "::before"]]);
    assert.deepEqual(clock(row => row[3]?.id === "inner"), [["rise", 100]]);
    assert.equal(clock(row => row[3]?.id === "plain"), null, "an animation that ended without a fill is listed nowhere");
    assert.deepEqual(clock(row => row[2] === "html"), [], "the root says the list is whole");
  }));

test("Row 1449: later parts of a large page's first build say so and carry clocks read when they are sent", () => mirrored(
  `<style>@keyframes rise{from{opacity:0}to{opacity:1}}#late.go{animation:rise 60s}</style>${"<p>text</p>".repeat(10600)}<p id="late">late</p>`, async ({ next, evaluate }) => {
    const first = await next(0, true);
    assert(!JSON.stringify(first).includes('"id":"late"'), "the element is not in the first part");
    await evaluate("document.getElementById('late').classList.add('go')");
    let late; // the part that carries the element
    for (let i = 0; i < 80 && !late; i++) for (const op of (await next()).ops ?? []) {
      if (op.op !== "children") continue;
      assert.equal(op.continued, true, "nothing was added to the page: every part belongs to the first build");
      late ??= op.nodes.find(row => row[3]?.id === "late");
    }
    assert.equal(JSON.parse(late[3]["chariox-animations"])[0][0], "rise", "an animation that began after the first part is listed");
    await evaluate("document.body.append(document.createElement('hr'))");
    let added;
    for (let i = 0; i < 20 && !added; i++) added = (await next()).ops?.find(op => op.op === "children" && !op.continued);
    assert(added, "what the page adds later is not part of the first build");
  }));

// browserperf r6 (CPU): pruning a large sheet checks a selector against the few elements its rightmost compound names,
// not with a whole-document query per selector (most of the in-page sheet cost of every navigation's first paint).
const narrowCss = "p.used{color:rgb(1, 2, 3)}" + Array.from({ length: 1500 }, (_, i) => `.absent-${i % 7} .c${i % 300}{padding:${i}px}`).join("");
test("MP-08/MP-10 CPU: a first paint prunes a large sheet without a document query per selector", () => mirrored(
  '<link rel="stylesheet" href="/n.css"><p class="used">text</p>' + Array.from({ length: 300 }, (_, i) => `<span class="c${i}">${i}</span>`).join(""), async ({ next, evaluate, host, subscription_id }) => {
    await next();
    const world = host.mirror.streams.get(subscription_id).world;
    await host.mirror.v2.evaluate(world, "(()=>{const query=Document.prototype.querySelector;globalThis.queries=0;Document.prototype.querySelector=function(...args){globalThis.queries++;return query.apply(this,args)};return true})()");
    // A mutation retires the pruning index of the first packet, so the reset prunes afresh.
    await evaluate("document.body.append(document.createElement('i'));true"); await next(300);
    const first = JSON.stringify(await next(0, true));
    assert(first.includes("rgb(1, 2, 3)"), "the used rule reaches the first paint");
    assert(!first.includes(".absent-0 .c0"), "rules whose ancestor the document lacks wait");
    const queries = await host.mirror.v2.evaluate(world, "globalThis.queries");
    assert(queries < 50, `${queries} document queries for 1500 rules`);
  }, { "/n.css": { type: "text/css", body: narrowCss } }));

// transport5: normalizing a cross-origin sheet parses its source once for the serializer and the rule count together
// (a 460 KB sheet took three parses, most of the 1 s the sheets of a cold GitHub page cost before the first paint).
test("MIRROR-P2: a cross-origin sheet's source is parsed once for its normalized text and its rule count", () => mirrored(
  '<link rel="stylesheet" href="http://localhost:PORT/p.css"><p class="used">text</p>', async ({ next, evaluate, host, subscription_id }) => {
    await next();
    const world = host.mirror.streams.get(subscription_id).world;
    const count = "(()=>{const replace=CSSStyleSheet.prototype.replaceSync;globalThis.parses=0;CSSStyleSheet.prototype.replaceSync=function(...args){globalThis.parses++;return replace.apply(this,args)};return true})()";
    // Since Landing 14 a sheet's source parses aside, in the browser's keepalive blank page, so count parses there too.
    const aside = await host.browser.resolvePageTarget(host.keepaliveTarget);
    const inAside = async expression => (await aside.connection.send("Runtime.evaluate", { expression, returnByValue: true }, aside.sessionId)).result.value;
    await host.mirror.v2.evaluate(world, count); await inAside(count);
    host.mirror.v2.parsedSheets.bodies.clear();
    await evaluate("document.body.append(document.createElement('i'));true"); await next(300);
    assert(JSON.stringify(await next(0, true)).includes("rgb(1, 2, 3)"), "the sheet reaches the reset");
    const parses = [await host.mirror.v2.evaluate(world, "globalThis.parses"), await inAside("globalThis.parses")];
    assert.equal(parses[0] + parses[1], 2, `${parses} parses of a small sheet`);
  }, { "/p.css": { type: "text/css", body: "p.used{color:rgb(1, 2, 3)}" } }));

// Review #1016 @c5dfd2e31 item 3: a published node moved into a parent the continuation has not reached yet.
test('MP-10/MP-11 M2: a published subtree moved into an unvisited parent during a continuation stays mirrored', () => mirrored(
  '<main id="m"><p id="moved">Move me</p>' + '<p>middle</p>'.repeat(10000) + '<section id="destination"></section></main>', async ({ next, evaluate }) => {
    const first = await next(); assert(!first.fallback); assert(first.nodes.length < 4096);
    const moved = elements(first).find(([, , attrs]) => attrs.id === 'moved')?.[0]; assert(moved, 'the paragraph is in the prefix');
    await evaluate("document.querySelector('#destination').append(document.querySelector('#moved'));true");
    let section = null, restored = false;
    for (let n = 0; n < 300 && !restored; n++) {
      const packet = await next(200); assert.notEqual(packet.reset, true);
      for (const op of packet.ops) {
        if (op.op !== 'children') continue;
        let id = 0; for (const row of op.nodes) { id += row[0]; if (row[2] === 'section' && row[3]?.id === 'destination') section = `n${id}`; }
        if (section && op.id === section && (op.children.includes(moved) || op.nodes.some(row => row[2] === 0 && row[3] === 'Move me'))) restored = true;
      }
    }
    assert(section, 'the continuation reaches the section'); assert(restored, 'the moved paragraph is mirrored under its new parent');
  }));

// maskleak r3 (MP-11): a Vault fill into a password field that the page then flips to type=text must never put the
// value on the mirror wire: every packet from the first snapshot on is scanned for the secret (plain, UTF-16, base64).
const secretForms = secret => { const utf16 = Buffer.from(secret, "utf16le"); return [secret, utf16.toString("latin1"), Buffer.from(secret).toString("base64").replace(/=+$/, ""), utf16.toString("base64").replace(/=+$/, ""), Buffer.from(secret).toString("hex")]; };
test('MP-08/MP-11 owner-alone display reveals the filled field and shared display masks it again', () => mirrored(
  '<input id="f" type="password"><input id="ordinary" value="ordinary text">', async ({host, evaluate, next, subscribe}) => {
    const tab = [...host.tabs.values()][0], {connection, sessionId} = await host.browser.resolvePageTarget(tab.target_id);
    const {root} = await connection.send('DOM.getDocument', {}, sessionId);
    const {nodeId} = await connection.send('DOM.querySelector', {nodeId:root.nodeId, selector:'#f'}, sessionId);
    const node_ref = `backend:${(await connection.send('DOM.describeNode', {nodeId}, sessionId)).node.backendNodeId}`;
    const secret = 'vfill-owner-display-canary', value_hash = createHash('sha256').update(secret).digest('hex');
    const policy = {values:[secret], targets:[{kind:'browser',target_id:tab.target_id,document_id:tab.document_id,node_ref,value_hash}]};
    await host.protect({...policy, display_masked:false});
    await host.browser.performAction({target_id:tab.target_id,document_id:tab.document_id,node_ref,action:{kind:'fill',text:secret,expected_document_url:tab.url}});
    await evaluate("f.type='text';true");
    const owner = JSON.stringify(await next(0,true));
    assert(owner.includes(secret), 'the owner sees their revealed Vault-filled field');
    assert(owner.includes('ordinary text'), 'ordinary fields stay visible');
    const model = await host.request({op:'screenshot',tab_id:tab.tab_id,generation:host.generation,_agent_input:true});
    assert(model.protected_regions.length > 0, 'the model capture still masks the revealed field while the owner sees it');
    const image = decodePng(model.data_base64), region = model.protected_regions[0];
    const offset = (Math.floor(region.y + region.height / 2) * image.width + Math.floor(region.x + region.width / 2)) * 4;
    assert.deepEqual([...image.pixels.subarray(offset, offset + 3)], [0,0,0]);
    await host.protect({...policy, display_masked:true});
    const shared = JSON.stringify(await next(0,true));
    assert(!shared.includes(secret), 'a non-owner watching masks the shared display');
    assert(shared.includes('ordinary text'), 'sharing masks only the filled field');
    const late = await subscribe();
    assert(!JSON.stringify(await late.next()).includes(secret), 'a late viewer receives the masked policy');
    await host.protect({...policy, display_masked:false});
    assert(JSON.stringify(await next(0,true)).includes(secret), 'the owner sees the field again after the viewer leaves');
  }));
for (const [name, html, fillAndFlip] of [
  ["the page flips the field after the fill", '<form><input id="f" type="password"><p>after</p></form>', async (fill, evaluate) => { await fill(); await evaluate("f.type='text';true"); }],
  ["the page flips the field in the fill's own task", '<form><input id="f" type="password"><p>after</p></form>', async (fill, evaluate, secret) => { await evaluate(`f.value=${JSON.stringify(secret)};f.dispatchEvent(new Event('input',{bubbles:true}));f.type='text';true`); }],
]) test(`MP-11 maskleak: Vault fill into a password field, then ${name}: the value never travels`, () => mirrored(html, async ({ next, evaluate, host, subscribe }) => {
  const tab = [...host.tabs.values()][0], { connection, sessionId } = await host.browser.resolvePageTarget(tab.target_id);
  const { root } = await connection.send("DOM.getDocument", { depth: 0 }, sessionId), { nodeId } = await connection.send("DOM.querySelector", { nodeId: root.nodeId, selector: "#f" }, sessionId);
  const { node } = await connection.send("DOM.describeNode", { nodeId }, sessionId), node_ref = `backend:${node.backendNodeId}`;
  const secret = "magenta-secret-" + Math.random().toString(36).slice(2, 8), value_hash = createHash("sha256").update(secret).digest("hex");
  await host.protect({ values: [secret], targets: [{ kind: "browser", target_id: tab.target_id, document_id: tab.document_id, node_ref, value_hash, fill_revision: 1 }] });
  const seen = [JSON.stringify(await next(0, true))];
  // The Vault paste (host.secret) types the value into the field with physical keys when the kernel owns a desktop; a
  // headless run types it with one input event per character.
  const fill = async () => process.env.CHARIOX_KERNEL_BROWSER_DISPLAY === "1"
    ? await host.handle({ id: 7, method: "host.secret", params: { tab_id: tab.tab_id, generation: (await host.request({ op: "state" })).generation, document_id: tab.document_id, node_ref, observed_by: "terminal:owner", action: { kind: "fill", text: secret, expected_document_url: tab.url } } }).then(reply => assert.ok(reply.ok, `the Vault paste lands: ${JSON.stringify(reply).slice(0, 200)}`))
    : evaluate(`f.focus();for(const c of ${JSON.stringify(secret)}){f.value+=c;f.dispatchEvent(new Event('input',{bubbles:true}))}true`);
  await fillAndFlip(fill, evaluate, secret);
  assert.equal(await evaluate("document.querySelector('input').value"), secret, "the page holds the fill");
  for (let i = 0; i < 6; i++) seen.push(JSON.stringify(await next(250)));
  seen.push(JSON.stringify(await next(0, true)));
  // A viewer that attaches after the flip (reconnect, second tab of the page) gets a snapshot from the same serializer.
  const late = await subscribe();
  seen.push(JSON.stringify(await late.next(0, true)));
  for (const form of secretForms(secret)) assert(!seen.some(text => text.includes(form)), `MP-11: the fill never travels (${form.slice(0, 6)}…)`);
  assert(seen.some(text => JSON.parse(text).nodes?.some?.(row => row[2] === 4) || JSON.parse(text).ops?.some?.(op => op.op === "children" && op.nodes.some(row => row[2] === 4))) || JSON.parse(seen.at(-1)).nodes.some(row => row[2] === 4), "MP-11: the flipped field ends as a mask");
}));

// MP-08/MP-10/MP-11: a viewport crop includes the page's overlaid controls. The pointer belongs to the person.
test("MP-08/MP-10 mirrorregion: pointer over a media patch reaches the real overlaid control", () => mirrored(
  '<style>body{margin:0}canvas{position:absolute;left:100px;top:100px;width:400px;height:200px}button{position:absolute;left:200px;top:150px;width:120px;height:50px}</style><canvas id="media" width="400" height="200"></canvas><button onclick="this.textContent=\'clicked\'">cookie choice</button>',
  async ({next,input,evaluate,host,subscription_id}) => {
    const packet=await next(),node_id=[...host.mirror.streams.get(subscription_id).regionRecords].find(([,r])=>r.kind==='tile')[0];
    await input(packet.sequence,{kind:'click',node_id,x:150,y:70});
    assert.equal(await evaluate('document.querySelector("button").textContent'),'clicked','the real pointer hits the overlaid control, not the video underneath');
  }
));

test("MP-08/MP-10 mirrorregion: pointer beside media reaches an overlaid control on an ordinary node", () => mirrored(
  '<style>body{margin:0}canvas{position:absolute;left:100px;top:100px;width:400px;height:200px}#under{position:absolute;left:100px;top:310px;width:400px;height:100px}button{position:absolute;left:200px;top:330px;width:120px;height:50px}</style><canvas width="400" height="200"></canvas><div id="under">page copy</div><button onclick="this.textContent=\'clicked\'">cookie choice</button>',
  async ({next,input,evaluate,host,subscription_id}) => {
    const packet=await next(),stream=host.mirror.streams.get(subscription_id),world=stream.world;
    const node_id=await host.mirror.v2.evaluate(world,`${world.ref}.idOfNode.call(document.getElementById("under"))`);
    assert.equal(stream.regionRecords.get(node_id).kind,'element');
    await input(packet.sequence,{kind:'click',node_id,x:150,y:40});
    assert.equal(await evaluate('document.querySelector("button").textContent'),'clicked');
  }
));
test('MP-08/MP-10/MP-11: reopening a desktop mirror restores the captured viewport', () => mirrored(
  '<p>visible viewport</p><div style="position:fixed;right:0;bottom:0;width:20px;height:20px;background:rgb(101,102,103)"></div>', async ({host, tab_id, generation, subscription_id, subscribe}) => {
    const tab=host.tabs.get(tab_id),{connection,sessionId}=await host.browser.resolvePageTarget(tab.target_id);
    const {windowId}=await connection.send('Browser.getWindowForTarget',{targetId:tab.target_id});
    await connection.send('Browser.setWindowBounds',{windowId,bounds:{width:1000,height:700}});
    await host.request({op:'mirror_close',subscription_id,generation});
    await host.releaseTabScale(tab_id);
    const desktop=await subscribe(),frame=await desktop.next();
    const shot=await host.request({op:'screenshot',tab_id,generation,bound_frames:true});
    const png=Buffer.from(shot.data_base64,'base64');
    assert.deepEqual([png.readUInt32BE(16),png.readUInt32BE(20),shot.width,shot.height],
      [frame.css_width*frame.device_scale_factor,frame.css_height*frame.device_scale_factor,frame.css_width*frame.device_scale_factor,frame.css_height*frame.device_scale_factor],
      'the reopened mirror and the CDP visible capture describe the same viewport');
    const phone=await subscribe({layout_width:400,layout_height:250});await phone.next();
    const small=await host.request({op:'screenshot',tab_id,generation,bound_frames:true});
    const smallPng=Buffer.from(small.data_base64,'base64');
    assert.deepEqual([small.width,small.height,smallPng.readUInt32BE(16),smallPng.readUInt32BE(20)],[400,250,400,250]);
    const pixels=decodePng(small.data_base64).pixels,corner=((small.height-2)*small.width+small.width-2)*4;
    assert.deepEqual([...pixels.subarray(corner,corner+3)],[101,102,103],'the logical bottom-right marker retains its native capture projection');
  }));

test("protocol 560/168: a layout change resets the Tab's existing mirror streams and the failed registration releases it", () => mirrored(
  "<p>page</p>", async ({ subscribe, host, evaluate, tab_id, generation }) => {
    const innerWidth = () => evaluate("innerWidth");
    const a = await subscribe({ layout_width: 400, layout_height: 700 }), first = await a.next();
    assert.deepEqual([first.reset, first.css_width, await innerWidth()], [true, 400, 400]);
    const b = await subscribe({ layout_width: 600, layout_height: 700 });
    assert.equal((await b.next()).css_width, 600);
    const moved = await a.next();
    assert.deepEqual([moved.reset, moved.css_width], [true, 600], "the owner changed: the other viewer re-bases at the new page size");
    await host.request({ op: "mirror_close", subscription_id: b.subscription_id, generation });
    const restored = await a.next();
    assert.deepEqual([restored.reset, restored.css_width, await innerWidth()], [true, 1280, 1280], "releasing the layout re-bases the remaining viewer");
    assert.notEqual((await a.next()).reset, true, "a steady page keeps its stream");
    // A registration that fails after the metrics override leaves no resized page behind.
    const hold = host.browser.inputCapture.hold;
    host.browser.inputCapture.hold = async () => { throw new Error("registration failed"); };
    await assert.rejects(subscribe({ layout_width: 400, layout_height: 700 }), /registration failed/);
    host.browser.inputCapture.hold = hold;
    assert.equal(await innerWidth(), 1280, "the failed registration did not leave the Tab resized");
  }));

test("protocol 560/168: a protected capture is the size of the laid-out page and the canonical page again after the layout is released", () => mirrored(
  "<p>page</p>", async ({ subscribe, host, tab_id, generation }) => {
    const scale = host.scales.get(tab_id) ?? host.viewport().device_scale_factor;
    const capture = async (width, height) => {
      const shot = await host.request({ op: "screenshot", tab_id, generation, bound_frames: true, _capture_protection: true, _capture_viewport: { width: width * scale, height: height * scale } });
      const png = Buffer.from(shot.data_base64, "base64");
      return [png.readUInt32BE(16), png.readUInt32BE(20)];
    };
    const narrow = await subscribe({ layout_width: 400, layout_height: 700 });
    await narrow.next();
    assert.deepEqual(await capture(400, 700), [400 * scale, 700 * scale], "the capture matches the mirror frame at the laid-out size");
    const wide = await subscribe({ layout_width: 1440, layout_height: 900 });
    await wide.next();
    // On a headed Linux desktop, canonical layout clamps to the even native window content area (kernel-browser-host.mjs:546).
    const widePage = host.pageSize(tab_id);
    if (host.chromium.desktop) assert(widePage.width > 1200 && widePage.width <= 1280 && widePage.height > 600 && widePage.height <= 800, `headed wide layout (${widePage.width}x${widePage.height})`);
    else assert.deepEqual(widePage, { width: 1280, height: 800 });
    assert.deepEqual(await capture(widePage.width, widePage.height), [widePage.width * scale, widePage.height * scale], "the newest viewer asks for the canonical page");
    const again = await subscribe({ layout_width: 400, layout_height: 700 });
    await again.next();
    assert.deepEqual(await capture(400, 700), [400 * scale, 700 * scale], "400 -> 1440 -> 400 captures at the laid-out size");
    await host.request({ op: "mirror_close", subscription_id: again.subscription_id, generation });
    await host.request({ op: "mirror_close", subscription_id: narrow.subscription_id, generation });
    assert.deepEqual(await capture(1280, 800), [1280 * scale, 800 * scale], "closing the layout owners restores the canonical capture");
  }));

test("protocol 560/168: a layout released while its override is still in flight does not leave the Tab resized", () => mirrored(
  "<p>page</p>", async ({ subscribe, host, evaluate, tab_id }) => {
    const wideWidth = host.chromium.desktop ? Math.min(1280, 2 * Math.floor((await host.browser.nativeViewport(host.tabs.get(tab_id).target_id)).width / 2)) : 1280;
    assert(wideWidth > 1200 && wideWidth <= 1280, `unexpected wide canonical width (${wideWidth})`);
    for (let i = 0; i < 5; i++) {
      const [narrow, wide] = await Promise.all([subscribe({ layout_width: 400, layout_height: 700 }), subscribe({ layout_width: 1440, layout_height: 900 })]);
      await new Promise(resolve => setTimeout(resolve, 150));
      // The wide viewer's layout is the canonical page clamped to wideWidth (1280 headless, even native desktop width headed), so whichever request lands last owns a layout.
      const owner = host.pageSize(tab_id).width, width = await evaluate("innerWidth");
      assert(owner === 400 || owner === wideWidth, `round ${i}: one of the two viewers owns the layout (${owner})`);
      assert.equal(width, owner, `round ${i}: the page width follows the layout owner (${owner})`);
      for (const s of [narrow, wide]) await host.request({ op: "mirror_close", subscription_id: s.subscription_id, generation: (await host.request({ op: "state" })).generation });
      assert.equal(await evaluate("innerWidth"), 1280, `round ${i}: closing restores the page`);
    }
  }));

test("protocol 560/168: a layout changed and restored is a different layout key", () => mirrored(
  "<p>page</p>", async ({ subscribe, host }) => {
    const a = await subscribe({ layout_width: 400, layout_height: 700 }), v2 = host.mirror.v2, tabId = [...host.tabs.keys()][0], key = v2.layoutKey(tabId);
    await subscribe({ layout_width: 600, layout_height: 700 });
    await subscribe({ layout_width: 400, layout_height: 700 });
    assert.notEqual(v2.layoutKey(tabId), key, "400 -> 600 -> 400 is not the layout the credit started with");
    await a.next();
  }));
test("protocol 629: a layout change while observed retries the credit with a reset", () => mirrored(
  "<p id='p'>page</p>", async ({ subscribe, host, evaluate }) => {
    const a = await subscribe({ layout_width: 400, layout_height: 700 });
    const first = await a.next();
    // Another viewer changes layout after the credit reads its size and before publication.
    const v2 = host.mirror.v2, real = v2.layoutKey.bind(v2), tiles = v2.tiles.bind(v2);
    let moved = false;
    v2.layoutKey = tabId => (moved ? "600x700" : real(tabId));
    v2.tiles = (...args) => { moved = true; return tiles(...args); };
    await evaluate("document.getElementById('p').textContent='changed'");
    try {
      const next = await a.next(2000);
      assert.equal(moved, true, "the observation crossed the injected layout change");
      assert.equal(next.reset, true, "the same credit retries with a fresh snapshot");
      assert.equal(next.sequence, first.sequence + 1, "the retired observation publishes no sequence");
      assert.match(JSON.stringify(next), /changed/, "the consumed change reaches the viewer in the reset");
    } finally { v2.layoutKey = real; v2.tiles = tiles; }
  }));

test('MP-08/MP-10/MP-11: typing already sent survives a same-document mirror reset', () => mirrored(
  '<input id="q" autofocus onkeydown="if(event.key===\'Enter\')window.submitted=this.value"><p id="status">ready</p>',
  async ({ next, input, evaluate }) => {
    const first = await next();
    await evaluate("document.querySelector('#q').focus()");
    await input(first.sequence, { kind: 'key', key: 'a' });
    await evaluate("document.querySelector('#status').textContent='reconstructed'");
    const replacement = await next(0, true);
    assert(replacement.reset && replacement.sequence > first.sequence);
    // These keys left the viewer before the reset packet arrived. No pointer,
    // selection or field state is being re-addressed: native focus is current.
    await input(first.sequence, { kind: 'key', key: 'b' });
    await input(first.sequence, { kind: 'key', key: 'c' });
    await input(first.sequence, { kind: 'key', key: 'Enter' });
    assert.equal(await evaluate('window.submitted'), 'abc');
  }));

// browserperf r9: resource keys follow URLs, so a site's shared sheet is the same text in each of its documents (the
// viewer's retained copy can serve it) even when each document registers other resources first.
test('MP-08/MP-10: a shared stylesheet is the same mirrored text in two documents of a site', () => mirrored(
  '<img src="/x.svg"><img src="/y.svg"><link rel="stylesheet" href="/s.css"><p>a</p>',
  async ({ next, evaluate, host }) => {
    const sheetOf = packet => { const extra = packet.nodes.find(row => row[2] === 'style')?.[4]; return extra ? extra.css ?? packet.sheets?.[extra.css_ref] : undefined; };
    const first = await next();
    const before = sheetOf(first);
    assert.match(before ?? '', /url\("mr:r[0-9]+"\)/, 'the sheet names its images by resource key');
    await evaluate("location.href = '/b'").catch(() => {});
    for (let i = 0; i < 400 && await evaluate("location.pathname === '/b' && document.readyState === 'complete'").catch(() => false) !== true; i++) await settle(25);
    await host.request({ op: 'state' });
    let after;
    for (let i = 0; i < 40 && after === undefined; i++) { const packet = await next(300).catch(() => null); if (packet?.reset && packet.nodes.some(row => row[2] === 0 && row[3] === 'b')) after = sheetOf(packet); }
    assert.equal(after, before, 'the second document mirrors the shared sheet as the same text');
  }, {
    '/b': { type: 'text/html', body: '<!doctype html><img src="/z.svg"><img src="/w.svg"><img src="/v.svg"><link rel="stylesheet" href="/s.css"><p>b</p>' },
    '/s.css': { type: 'text/css', body: `.i{background:url(/i1.svg)}.j{background:url(/i2.svg)}${'.k{color:rgb(1, 2, 3)}'.repeat(150)}` },
    ...Object.fromEntries(['x', 'y', 'z', 'w', 'v', 'i1', 'i2'].map(name => [`/${name}.svg`, { type: 'image/svg+xml', body: '<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"/>' }])),
  }));

// browserperf r9: pruning a large sheet for first paint costs the page a rule-by-rule match; a sheet the viewer already
// retains (it advertised the digest) arrives whole by reference instead, and nothing is left to send later.
test('MP-08/MP-10: a large sheet the viewer retains reaches the next document whole by reference, not pruned', () => mirrored(
  '<link rel="stylesheet" href="/big.css"><p class="k">a</p>',
  async ({ next, evaluate, host }) => {
    const digest = text => createHash('sha256').update(text).digest('hex').slice(0, 24);
    const style = packet => packet.nodes.find(row => row[2] === 'style');
    const textOf = (packet, extra) => extra?.css ?? packet.sheets?.[extra?.css_ref];
    const first = await next(), pruned = textOf(first, style(first)[4]);
    let full;
    for (let i = 0; i < 40 && full === undefined; i++) { const packet = await next(300); const op = packet.ops.find(op => op.op === 'css'); if (op) full = textOf(packet, op); }
    assert(full && pruned.length < full.length, 'the first document gets the pruned sheet first, its full text later');
    await evaluate("location.href = '/b'").catch(() => {});
    for (let i = 0; i < 400 && await evaluate("location.pathname === '/b' && document.readyState === 'complete'").catch(() => false) !== true; i++) await settle(25);
    await host.request({ op: 'state' });
    let reset;
    for (let i = 0; i < 40 && reset === undefined; i++) { const packet = await next(300, false, { known_sheets: [digest(full)] }).catch(() => null); if (packet?.reset && packet.nodes.some(row => row[2] === 0 && row[3] === 'b')) reset = packet; }
    assert.equal(style(reset)?.[4]?.css_ref, digest(full), 'the retained sheet is referenced whole');
    assert.equal(reset.sheets?.[digest(full)], undefined, 'its text does not travel again');
    for (let i = 0; i < 6; i++) assert(!(await next(300)).ops.some(op => op.op === 'css'), 'no full text follows later');
  }, {
    '/b': { type: 'text/html', body: '<!doctype html><link rel="stylesheet" href="/big.css"><p class="k">b</p>' },
    '/big.css': { type: 'text/css', body: `.k{color:rgb(1, 2, 3)}${Array.from({ length: 2500 }, (_, i) => `.unused${i}{color:rgb(4, 5, 6)}`).join('')}` },
  }));

// Protocol 629/199 viewport-first snapshot. Compact rows: [idDelta, parentBack, tag | kind, attrs | text | 0, extra].
const viewportRows = rows => { let id = 0; return rows.map(row => { id += row[0]; return { id: `n${id}`, element: typeof row[2] === "string", attrs: typeof row[3] === "object" && row[3] ? row[3] : {}, extra: row[4] ?? {} }; }); };
const keyed = (count, body) => `<style>body{margin:8px;font:16px/20px sans-serif}p{margin:0 0 12px}</style>${body}`.replace(/<(\w+)(?=[\s>])/g, (tag, name) => `${tag} data-k="${name}${++count.n}"`);
// The viewer's view of a viewport-first snapshot, emulated on the page itself: deferred children absent, each kept box
// pinned to its CSS height. `placed` is the viewer's check (every kept box where the page had it); `same` is rule C
// (every element on screen where it was, and the same scrollbar).
const placeholderExpression = deferred => `(() => {
  const keys = ${JSON.stringify(deferred)}, onScreen = () => [...document.querySelectorAll('[data-k]')].map(e => [e.dataset.k, e.getBoundingClientRect()]).filter(([, r]) => r.bottom > 0 && r.top < innerHeight && r.width > 0).map(([k, r]) => [k, Math.round(r.x * 4), Math.round(r.y * 4), Math.round(r.width * 4), Math.round(r.height * 4)].join(':'));
  const before = onScreen(), width = document.documentElement.clientWidth;
  for (const [k, box] of keys) { const e = document.querySelector('[data-k="' + k + '"]'); e.replaceChildren(); if (box[4] !== null) { e.style.setProperty('height', box[4] + 'px', 'important'); e.style.setProperty('margin-top', box[5] + 'px', 'important'); e.style.setProperty('margin-bottom', box[6] + 'px', 'important'); } }
  const placed = keys.every(([k, box]) => { if (box[4] === null) return true; const r = document.querySelector('[data-k="' + k + '"]').getBoundingClientRect(); return Math.abs(r.x + scrollX - box[0]) <= 1 && Math.abs(r.y + scrollY - box[1]) <= 1 && Math.abs(r.width - box[2]) <= 1 && Math.abs(r.height - box[3]) <= 1; });
  const after = onScreen();
  return { placed, same: JSON.stringify(before) === JSON.stringify(after) && width === document.documentElement.clientWidth, shown: before.length };
})()`;
const article = keyed({ n: 0 }, `<h1>Title</h1>${Array.from({ length: 80 }, (_, i) => `<p>Paragraph ${i} <b>bold</b> text that wraps across the line a few times so the article is long enough to scroll far below the fold of the viewport.</p>`).join("")}<div id="dock"><div id="banner" style="position:fixed;bottom:0;left:0;right:0;height:30px;background:#ccc">cookie banner</div></div><div id="hidden" style="display:none"><p>hidden</p></div><div id="sheet"><style>b{color:#a00}</style><p>styled</p></div>`);

test("MP-08/MP-10 protocol 629: a viewport-first snapshot defers off-screen blocks with their boxes and fills them later", () => mirrored(article, async ({ subscribe, evaluate }) => {
  const viewer = await subscribe({ viewport_first: true });
  const first = await viewer.next();
  assert.equal(first.reset, true);
  assert.equal(first.snapshot_viewport_complete, true, "the viewport part is in the first packet");
  assert.equal(first.snapshot_complete, false, "the off-screen part follows");
  const rows = viewportRows(first.nodes), deferred = rows.filter(row => row.extra.deferred).map(row => [row.attrs["data-k"], row.extra.deferred]);
  assert(deferred.length >= 40, `off-screen paragraphs are deferred (${deferred.length})`);
  const named = name => rows.find(row => row.attrs.id === name);
  assert(named("dock") && !named("dock").extra.deferred, "the fixed banner's wrapper is walked");
  assert(named("banner"), "the fixed banner travels in the first packet");
  assert.deepEqual(named("hidden")?.extra.deferred, [0, 0, 0, 0, null, 0, 0], "a display:none block is deferred without a box");
  assert(named("sheet") && !named("sheet").extra.deferred, "a block holding a sheet is walked");
  assert(!rows.some(row => !row.attrs["data-k"] && row.extra.deferred), "only page blocks are deferred (never the head)");
  const native = await evaluate(`JSON.stringify(${JSON.stringify(deferred)}.map(([k]) => { const r = document.querySelector('[data-k="' + k + '"]').getBoundingClientRect(); return [k, r.top < innerHeight * 1.25 && r.bottom > 0] }))`);
  assert(JSON.parse(native).every(([, near]) => !near), "nothing on screen is deferred");
  for (const [k, box] of deferred) if (box[4] !== null) { const r = JSON.parse(await evaluate(`JSON.stringify(document.querySelector('[data-k="${k}"]').getBoundingClientRect())`)); assert(Math.abs(r.y + 0 - box[1]) < 0.01 && Math.abs(r.height - box[3]) < 0.01 && box[4] === box[3], `${k} keeps its native box`); }
  // The deferred subtrees fill in later credits; every element arrives once, and the snapshot then completes.
  const filled = new Set(); let packet = first, guard = 0, elements = rows.filter(row => row.element).length;
  while (!packet.snapshot_complete && guard++ < 200) { packet = await viewer.next(300); for (const op of packet.ops) if (op.op === "children") { filled.add(op.id); elements += viewportRows(op.nodes).filter(row => row.element).length; } }
  assert.equal(packet.snapshot_complete, true);
  const ids = new Map(rows.map(row => [row.attrs["data-k"], row.id]));
  assert(deferred.every(([k]) => filled.has(ids.get(k))), "every deferred element gets its children");
  assert.equal(elements, await evaluate("document.getElementsByTagName('*').length"), "the same elements as a whole snapshot");
  const placeholders = await evaluate(placeholderExpression(deferred));
  assert.deepEqual({ placed: placeholders.placed, same: placeholders.same }, { placed: true, same: true }, "kept boxes hold the article's layout");
}));

test("MP-08/MP-10 protocol 629: a kept box the viewer cannot place is caught before a handover (tables, grids, shrink-to-fit, scrollbar)", async () => {
  const cases = {
    table: `<table><tr><td>a</td><td>b</td></tr>${Array.from({ length: 60 }, (_, i) => `<tr><td><div>cell ${i}</div></td><td><div>${i % 7 ? "x" : "a much longer cell text that widens the auto column"}</div></td></tr>`).join("")}</table>`,
    grid: `<div style="display:grid;grid-template-columns:auto auto">${Array.from({ length: 60 }, (_, i) => `<div><p>${i % 9 ? "g" : "grid auto track content that is wide"}</p></div><div><p>right ${i}</p></div>`).join("")}</div>`,
    shrink: `<div style="float:left;border:1px solid"><p>short</p>${Array.from({ length: 60 }, (_, i) => `<div><p>${i === 59 ? "the widest line of this floated shrink-to-fit box sits at the end" : "row " + i}</p></div>`).join("")}</div><p>after</p>`,
    scrollbar: `<div style="height:calc(100vh - 60px)">top</div><div><p>just</p><p>below</p><p>the fold</p></div>`,
    margins: `${Array.from({ length: 40 }, (_, i) => `<div><p style="margin:${i % 3 ? 0 : 30}px 0">collapsing ${i}</p></div>`).join("")}`,
  };
  for (const [name, body] of Object.entries(cases)) await mirrored(keyed({ n: 0 }, body), async ({ subscribe, evaluate }) => {
    const viewer = await subscribe({ viewport_first: true }), first = await viewer.next();
    const deferred = viewportRows(first.nodes).filter(row => row.extra.deferred).map(row => [row.attrs["data-k"], row.extra.deferred]);
    const { placed, same, shown } = await evaluate(placeholderExpression(deferred));
    assert(shown > 0, name);
    assert(!placed || same, `${name}: the viewer's check passes only when the screen is unchanged (${deferred.length} deferred)`);
    // Collapsing child margins travel with the kept box: the common heading wrapper still hands over early.
    if (name === "margins") assert(placed && deferred.length > 0, "collapsed margins are kept");
  });
});

test("MP-08/MP-10 Row 1449 protocol 629: flex-direction column feeds defer off-screen items on packet 1 while keeping non-column/non-stretch flex safe", async () => {
  const colFeed = `<ul style="display:flex;flex-direction:column;row-gap:12px;margin:0;padding:0;list-style:none">${Array.from({ length: 80 }, (_, i) => `<li style="display:flex;box-sizing:border-box;padding:12px;border:1px solid #ddd"><div style="flex:1"><h3 style="margin:24px 0 8px">Item ${i}</h3><p style="margin:0 0 16px">Detail line ${i}</p></div></li>`).join("")}</ul>`;
  await mirrored(keyed({ n: 0 }, colFeed), async ({ subscribe, evaluate }) => {
    const viewer = await subscribe({ viewport_first: true });
    const first = await viewer.next();
    assert.equal(first.snapshot_viewport_complete, true, "flex-column feed must complete viewport on packet 1");
    assert.equal(first.snapshot_complete, false, "off-screen flex-column items must be deferred to continuation");
    const deferred = viewportRows(first.nodes).filter(row => row.extra.deferred).map(row => [row.attrs["data-k"], row.extra.deferred]);
    assert.ok(deferred.length >= 40, `expected >= 40 deferred flex-column items, got ${deferred.length}`);
    let pkt = first, guard = 0, elements = viewportRows(first.nodes).filter(row => row.element).length;
    while (!pkt.snapshot_complete && guard++ < 100) {
      pkt = await viewer.next(300);
      for (const op of pkt.ops) if (op.op === "children") elements += viewportRows(op.nodes).filter(row => row.element).length;
    }
    assert.equal(pkt.snapshot_complete, true);
    assert.equal(elements, await evaluate("document.getElementsByTagName('*').length"));
    const { placed, same } = await evaluate(placeholderExpression(deferred));
    assert.deepEqual({ placed, same }, { placed: true, same: true }, "deferred flex-column boxes must lay out identically without shifting the viewport");
  });
  // Non-deferrable flex layouts (row, column-reverse, wrap, align-items:flex-start, flex-basis!=auto, order!=0) must stay safe.
  const unsafeCases = {
    flexRow: `<div style="display:flex;flex-direction:row;flex-wrap:wrap">${Array.from({ length: 60 }, (_, i) => `<div style="width:200px"><p>row ${i}</p></div>`).join("")}</div>`,
    flexStart: `<div style="display:flex;flex-direction:column;align-items:flex-start">${Array.from({ length: 60 }, (_, i) => `<div><p>start ${i} ${i === 59 ? "very wide line" : ""}</p></div>`).join("")}</div>`,
    flexBasis: `<div style="display:flex;flex-direction:column">${Array.from({ length: 60 }, (_, i) => `<div class="fb-item" style="flex:0 0 80px"><p>basis ${i}</p></div>`).join("")}</div>`,
    flexReverse: `<div style="display:flex;flex-direction:column-reverse">${Array.from({ length: 60 }, (_, i) => `<div><p>rev ${i}</p></div>`).join("")}</div>`,
  };
  for (const [name, body] of Object.entries(unsafeCases)) await mirrored(keyed({ n: 0 }, body), async ({ subscribe, evaluate }) => {
    const viewer = await subscribe({ viewport_first: true }), first = await viewer.next();
    const deferredRows = viewportRows(first.nodes).filter(row => row.extra.deferred);
    const deferred = deferredRows.map(row => [row.attrs["data-k"], row.extra.deferred]);
    if (name === "flexBasis") assert.equal(deferredRows.filter(row => row.attrs.class === "fb-item").length, 0, "flex-basis!=auto item itself must not be deferred");
    else assert.equal(deferred.length, 0, `${name}: unsafe flex container must not defer items`);
    const { placed, same } = await evaluate(placeholderExpression(deferred));
    assert(!placed || same, `${name}: unsafe flex case must never pass placement with shifted layout`);
  });
});

test("MP-08/MP-10 protocol 629: an on-screen image travels while the off-screen rest still streams", () => mirrored(`<img src="/top.svg" width="40" height="40">${Array.from({ length: 3000 }, (_, i) => `<p>Paragraph ${i} <b>bold</b></p>`).join("")}`, async ({ subscribe }) => {
  const viewer = await subscribe({ viewport_first: true }), wanted = r => Buffer.from(r.data_base64, "base64").toString().includes("#0a0b0c");
  let packet = await viewer.next(), early = false, guard = 0;
  assert.equal(packet.snapshot_complete, false, "the off-screen part follows");
  while (!packet.snapshot_complete && guard++ < 400) { packet = await viewer.next(300); if (!packet.snapshot_complete && packet.resources.some(wanted)) early = true; }
  assert.equal(packet.snapshot_complete, true);
  assert(early, "the image the viewer's handover waits for does not queue behind every off-screen chunk");
}, { "/top.svg": { type: "image/svg+xml", body: svg("#0a0b0c") } }));

test("MP-08/MP-10 protocol 629: a followed link's new page gets its on-screen image while its off-screen rest streams", () => mirrored('<a href="/next">Go</a>', async ({ subscribe }) => {
  const viewer = await subscribe({ viewport_first: true }), wanted = r => Buffer.from(r.data_base64, "base64").toString().includes("#0d0e0f");
  const first = await viewer.next(), go = texts(first).get("Go");
  await viewer.input(first.sequence, { kind: "click", node_id: `n${Number(go.slice(1)) - 1}`, x: 5, y: 5 });
  let packet = await viewer.next(2000), early = false, guard = 0;
  while (!(packet.reset && packet.snapshot_viewport_complete) && guard++ < 100) packet = await viewer.next(300);
  assert.equal(packet.snapshot_complete, false, "the new page's off-screen part follows");
  while (!packet.snapshot_complete && guard++ < 400) { packet = await viewer.next(300); if (!packet.snapshot_complete && packet.resources.some(wanted)) early = true; }
  assert.equal(packet.snapshot_complete, true);
  assert(early, "the click on the previous page does not hold the new page's on-screen image behind every off-screen chunk");
}, { "/next": { type: "text/html", body: `<!doctype html><img src="/top.svg" width="40" height="40">${Array.from({ length: 3000 }, (_, i) => `<p>Paragraph ${i} <b>bold</b></p>`).join("")}` }, "/top.svg": { type: "image/svg+xml", body: svg("#0d0e0f") } }));
test("MP-08/MP-10 protocol 629: a subscription that did not ask gets a whole snapshot and no viewport flag", () => mirrored(article, async ({ next }) => {
  const first = await next();
  assert.equal(first.snapshot_complete, true);
  assert.equal("snapshot_viewport_complete" in first, false);
  assert.equal(viewportRows(first.nodes).some(row => row.extra.deferred), false);
}));
const visitedPage = `<style>a{color:rgb(0,0,255)} a:visited{color:rgb(255,0,0)}</style><p><a id="b" href="/b">B</a> <a id="other" href="/other">other</a> <a id="part" href="#section">part</a></p><h2 id="section">Part</h2>`;
const visitedRoutes = { "/b": { type: "text/html", body: "<!doctype html><p>B</p>" } };
const linkHrefs = packet => Object.fromEntries(viewportRows(packet.nodes).filter(row => ["b", "other", "part"].includes(row.attrs.id)).map(row => [row.attrs.id, [row.id, row.attrs.href]]));
// Follow A's link to B and come back, through the page itself (a renderer-started navigation, as a user's click).
const visitB = async evaluate => {
  const at = async (path, tries = 400) => { for (let i = 0; i < tries; i++) { if (await evaluate(`location.pathname === ${JSON.stringify(path)} && document.readyState === 'complete'`).catch(() => false) === true) return; await new Promise(resolve => setTimeout(resolve, 25)); } assert.fail(`MP-10: the page did not reach ${path}`); };
  await evaluate("document.getElementById('b').click(), true"); await at("/b");
  await evaluate("history.back(), true"); await at("/");
};
test("MIRROR-P3-EARLY-PAINT: the viewport records are complete once the document is parsed, not when its slowest subresource has loaded", () => mirrored(
  '<h1 id="t">Title</h1><p>text</p><img src="/slow.png" width="10" height="10">',
  async ({ subscribe, evaluate }) => {
    const first = await (await subscribe({ viewport_first: true })).next();
    assert.equal(await evaluate("document.readyState"), "interactive", "the slow image still holds the load event");
    assert.equal(first.snapshot_viewport_complete, true, "the viewer can hand over: the page's DOM is all here");
  }, { "/slow.png": { type: "image/png", body: "x", delay_ms: 20000 } }));

test("MIRROR-P3-NAV-REATTACH: a link followed while a credit waits answers that credit with the new document's reset, on the same subscription", () => mirrored(visitedPage, async ({ next, evaluate }) => {
  const first = await next(0, true);
  const waiting = next(4000);
  await new Promise(resolve => setTimeout(resolve, 300));
  await evaluate("document.getElementById('b').click(), true");
  const moved = await waiting;
  assert.equal(moved.reset, true, "the credit went on with the new document instead of failing as stale");
  assert.notEqual(moved.document_id, first.document_id);
  assert.equal(moved.base_sequence ?? null, null);
}, visitedRoutes));

test("MP-08/MP-10 protocol 629: a link the kernel saw visited from this origin is sent as an empty href to a subscription that asked", () => mirrored(visitedPage, async ({ subscribe, evaluate }) => {
  await visitB(evaluate);
  const first = await (await subscribe({ visited_links: true })).next();
  const hrefs = linkHrefs(first);
  assert.equal(hrefs.b?.[1], "", "A's link to the visited B draws :visited in the viewer");
  assert.equal(hrefs.other?.[1], "#", "an unvisited link keeps :link");
  assert.equal(hrefs.part?.[1], "#", "an unvisited fragment link keeps :link");
  const old = await (await subscribe()).next();
  assert.equal(linkHrefs(old).b?.[1], "#", "a subscription that did not ask never receives an empty href");
}, visitedRoutes));

test("MP-08/MP-10 protocol 629: a link visited after the snapshot re-marks without a reset", () => mirrored(visitedPage, async ({ subscribe, evaluate }) => {
  const viewer = await subscribe({ visited_links: true });
  const first = await viewer.next(), part = linkHrefs(first).part;
  assert.equal(part?.[1], "#");
  await evaluate("document.getElementById('part').click(), true");
  let marked = null;
  for (let i = 0; i < 20 && !marked; i++) {
    const packet = await viewer.next(500);
    assert.notEqual(packet.reset, true, "re-marking needs no reset");
    marked = packet.ops.find(op => op.op === "attr" && op.id === part[0] && op.name === "href");
  }
  assert.deepEqual(marked, { op: "attr", id: part[0], name: "href", value: "" });
}, visitedRoutes));

test("MP-08/MP-10 Row 1449: a 204 link click does not poison visited attribution for a subsequent typed navigation", () => mirrored(
  `<p><a id="no-content" href="/204">204</a></p>`,
  async ({ host, tab_id, generation, evaluate }) => {
    const port = new URL(await evaluate("location.href")).port;
    const originA = `http://127.0.0.1:${port}`, originB = `http://localhost:${port}`;
    await evaluate("document.getElementById('no-content').click(), true");
    await settle(300);
    await host.request({ op: "navigate", tab_id, generation, url: `${originB}/typed` });
    for (let i = 0; i < 40 && !host.visitedLinks.from(originB).length && host.visitedLinks.from(originA).length <= 1; i++) await settle(50);
    assert.deepEqual(host.visitedLinks.from(originA), [`${originA}/`], "204 link must not be marked visited and must not hijack originB");
    assert.deepEqual(host.visitedLinks.from(originB), [`${originB}/typed`], "typed navigation to localhost must count on localhost");
  },
  {
    "/204": { status: 204, type: "text/plain", body: "" },
    "/typed": { type: "text/html", body: "<!doctype html><p>Typed</p>" },
  },
));


// Row 1310: the same on a page scrolled before the resize: the frame a headed resize waits for is the one at the real scroll offset.
for (const [kind,scrolled] of [['click',0],['scroll',0],['click',600],['scroll',600]]) test(`MP-08/MP-10 resized iframe opaque region ${kind} reaches the real canvas${scrolled?' on a scrolled page':''}`,()=>mirrored(
  `<style>body{margin:0;height:${900+scrolled*3}px}</style><iframe src="http://localhost:PORT/region" style="position:absolute;left:1400px;top:${820+scrolled}px;width:100px;height:60px;border:0"></iframe><script>window.regionEvents=[];addEventListener("message",e=>regionEvents.push(e.data))</script>`,
  async ({host,tab_id,generation,next,subscription_id,evaluate})=>{
    if(scrolled){await evaluate(`scrollTo(0,${scrolled});scrollY`);assert.equal(await evaluate('scrollY'),scrolled);}
    await host.request({op:'resize',tab_id,generation,width:1610,height:900});
    let packet,region;
    for(let n=0;n<12&&!region;n++){
      packet=await next(300,n===0);
      region=[...(host.mirror.streams.get(subscription_id).regionRecords??[])].find(([id,record])=>record.kind==='tile'&&Number(id.slice(1))>=1e9)?.[0];
    }
    assert(region,'the opaque canvas belongs to an attached cross-origin frame');
    const tab=host.tabs.get(tab_id),scope=host.mirror.streams.get(subscription_id).scope,lease=await host.mirror.v2.regions.resolve({mirror_subscription_id:subscription_id,generation,document_id:tab.document_id,sequence:packet.sequence,region_id:region},scope);
    try{
      const resolved=await lease.resolveInput({kind,sequence:packet.sequence,x:4,y:8,...(kind==='scroll'?{delta_x:0,delta_y:120}:{})},scope);
      assert.deepEqual([resolved.input.x,resolved.input.y],[1404,828]);
      await resolved.guard();
      await host.request({op:'input',tab_id,generation,document_id:tab.document_id,input:resolved.input});
      for(let n=0;n<40&&!(await evaluate('regionEvents.length'));n++)await settle(25);
      assert.deepEqual(await evaluate('regionEvents'),[kind]);
    }finally{await lease.close();}
  },{'/region':{type:'text/html',body:'<!doctype html><style>body{margin:0}</style><canvas width="100" height="60"></canvas><script>const c=document.querySelector("canvas");c.getContext("2d").fillRect(0,0,100,60);c.onclick=()=>parent.postMessage("click","*");c.onwheel=e=>{e.preventDefault();parent.postMessage("scroll","*")}</script>'}}
));

// bbcframes: ad creatives sit in frames nested under the page's own frames (GPT slot, safeframe). Each nesting shape must reach the viewer as DOM, not as an opaque region.
const creativeIds = async next => { const seen = new Set(); for (let n = 0; n < 12; n++) { const packet = await next(n ? 400 : 0, n === 0); for (const nodes of [packet.nodes ?? [], ...packet.ops.filter(op => op.op === "children").map(op => op.nodes)]) for (const [, , attrs] of elements({ nodes })) if (attrs.id) seen.add(attrs.id); if (seen.has("creative")) break; await settle(150); } return seen; };
const creativePage = { type: "text/html", body: '<!doctype html><body><b id="creative">Truth matters</b>' };
test("bbcframes: a cross-origin frame inside a same-origin script-written slot frame is mirrored", () => mirrored(
  '<iframe id="slot" style="width:400px;height:120px"></iframe><script>const d=slot.contentDocument;d.open();d.write(\'<iframe src="http://localhost:PORT/creative" style="width:300px;height:90px"></iframe>\');d.close()</script>',
  async ({ next }) => { assert((await creativeIds(next)).has("creative"), "the creative inside the slot frame is DOM"); }, { "/creative": creativePage }));
test("bbcframes: a cross-origin frame inside a cross-origin frame is mirrored", () => mirrored(
  '<iframe src="http://localhost:PORT/outer" style="width:400px;height:200px"></iframe>',
  async ({ next }) => { assert((await creativeIds(next)).has("creative"), "the inner creative is DOM"); },
  { "/outer": { type: "text/html", body: '<!doctype html><body><iframe src="http://a.localhost:PORT/creative" style="width:300px;height:90px"></iframe>' }, "/creative": creativePage }));
test("bbcframes: a cross-origin frame inside a same-origin frame of a cross-origin frame is mirrored", () => mirrored(
  '<iframe src="http://localhost:PORT/outer" style="width:400px;height:200px"></iframe>',
  async ({ next }) => { assert((await creativeIds(next)).has("creative"), "the creative is DOM"); },
  { "/outer": { type: "text/html", body: '<!doctype html><body><iframe id="slot" style="width:350px;height:150px"></iframe><script>const d=slot.contentDocument;d.open();d.write(\'<iframe src="http://a.localhost:PORT/creative" style="width:300px;height:90px"></iframe>\');d.close()</script>' }, "/creative": creativePage }));
// Page script receives what a nested creative posts up through its hosts.
const relay = '<script>addEventListener("message",e=>parent.postMessage(e.data,"*"))</script>';
const nestedButton = { type: "text/html", body: '<!doctype html><body style="margin:0"><button id="creative" style="width:80px;height:30px" onclick="parent.postMessage(\'hit\',\'*\')">go</button><input id="field">' };
const nestedOuter = { type: "text/html", body: `<!doctype html><body style="margin:20px">${relay}<iframe src="http://a.localhost:PORT/creative" style="width:200px;height:100px;border:0"></iframe>` };
test("bbcframes: a click inside a nested cross-origin frame lands on its button", () => mirrored(
  '<script>window.hits=[];addEventListener("message",e=>hits.push(e.data))</script><iframe src="http://localhost:PORT/outer" style="margin:30px;width:400px;height:200px;border:0"></iframe>',
  async ({ next, evaluate, input }) => {
    await creativeIds(next);
    const snapshot = await next(0, true), [button] = elements(snapshot).find(([id, tag, attrs]) => tag === "button" && attrs.id === "creative" && Number(id.slice(1)) >= 2e9) ?? [];
    assert(button, "the nested frame's button is mirrored in its own slot");
    await input(snapshot.sequence, { kind: "click", node_id: button, x: 5, y: 5 });
    for (let n = 0; n < 20 && !(await evaluate("hits.length")); n++) await settle(50);
    assert.deepEqual(await evaluate("hits"), ["hit"]);
  }, { "/outer": nestedOuter, "/creative": nestedButton }));
test("bbcframes: typing reaches a field inside a nested cross-origin frame", () => mirrored(
  '<iframe src="http://localhost:PORT/outer" style="width:400px;height:200px"></iframe>',
  async ({ next, input }) => {
    await creativeIds(next);
    const snapshot = await next(0, true), [field] = elements(snapshot).find(([id, tag, attrs]) => tag === "input" && attrs.id === "field" && Number(id.slice(1)) >= 2e9) ?? [];
    assert(field, "the nested frame's field is mirrored in its own slot");
    await input(snapshot.sequence, { kind: "text", node_id: field, text: "hi" });
    const forms = []; for (let n = 0; n < 6 && !forms.length; n++) forms.push(...(await next(500)).ops.filter(op => op.op === "form").map(op => [op.id, op.form.value]));
    assert.deepEqual(forms, [[field, "hi"]]);
  }, { "/outer": nestedOuter, "/creative": nestedButton }));
test("bbcframes: a cross-origin frame added to a cross-origin frame later is mirrored", () => mirrored(
  '<iframe src="http://localhost:PORT/outer" style="width:400px;height:200px"></iframe>',
  async ({ next }) => { assert((await creativeIds(next)).has("creative"), "the late creative is DOM"); },
  { "/outer": { type: "text/html", body: '<!doctype html><body><p id="host">host</p><script>setTimeout(()=>{const f=document.createElement("iframe");f.src="http://a.localhost:PORT/creative";document.body.append(f)},700)</script>' }, "/creative": creativePage }));
test("bbcframes: a nested frame that navigates is mirrored again, and its host's navigation drops it", () => mirrored(
  '<iframe src="http://localhost:PORT/outer" style="width:400px;height:200px"></iframe>',
  async ({ next, evaluate }) => {
    assert((await creativeIds(next)).has("creative"));
    await evaluate("frames[0].postMessage('go','*');true");
    const seen = new Set(); for (let n = 0; n < 16 && !seen.has("second"); n++) { const packet = await next(400); for (const nodes of [packet.nodes ?? [], ...packet.ops.filter(op => op.op === "children").map(op => op.nodes)]) for (const [, , attrs] of elements({ nodes })) if (attrs.id) seen.add(attrs.id); }
    assert(seen.has("second"), "the navigated nested document is mirrored");
    await evaluate("frames[0].postMessage('leave','*');true");
    const host = new Set(); for (let n = 0; n < 16 && !host.has("left"); n++) { const packet = await next(400); for (const nodes of [packet.nodes ?? [], ...packet.ops.filter(op => op.op === "children").map(op => op.nodes)]) for (const [, , attrs] of elements({ nodes })) if (attrs.id) host.add(attrs.id); }
    assert(host.has("left"), "the host's new document replaces its nested frame");
  }, { "/outer": { type: "text/html", body: '<!doctype html><body><iframe id="n" src="http://a.localhost:PORT/creative"></iframe><script>addEventListener("message",e=>{if(e.data==="go")n.src="http://b.localhost:PORT/second";if(e.data==="leave")location.href="http://localhost:PORT/left"})</script>' }, "/creative": creativePage, "/second": { type: "text/html", body: '<!doctype html><b id="second">two</b>' }, "/left": { type: "text/html", body: '<!doctype html><b id="left">left</b>' } }));
test("bbcframes: frames nested deeper than the attach limit stay opaque regions", () => mirrored(
  '<iframe src="http://localhost:PORT/l1" style="width:400px;height:200px"></iframe>',
  async ({ next }) => {
    const seen = new Set(); for (let n = 0; n < 12; n++) { const packet = await next(n ? 400 : 0, n === 0); for (const nodes of [packet.nodes ?? [], ...packet.ops.filter(op => op.op === "children").map(op => op.nodes)]) for (const [, , attrs] of elements({ nodes })) if (attrs.id) seen.add(attrs.id); }
    assert(seen.has("l4"), "four levels are DOM"); assert(!seen.has("l5"), "the fifth level stays an opaque region");
  }, Object.fromEntries([1, 2, 3, 4, 5].map(level => [`/l${level}`, { type: "text/html", body: `<!doctype html><b id="l${level}">${level}</b>${level < 5 ? `<iframe src="http://${"abcd"[level - 1]}.localhost:PORT/l${level + 1}"></iframe>` : ""}` }]))));
test("bbcframes: a nested frame without area stays opaque and does not use the frame budget", () => mirrored(
  '<iframe src="http://localhost:PORT/outer" style="width:400px;height:200px"></iframe>',
  async ({ next, host, subscription_id }) => {
    assert((await creativeIds(next)).has("creative"), "the visible creative is DOM");
    const urls = [...host.mirror.streams.get(subscription_id).frames.values()].map(entry => new URL(entry.child.frame.url).pathname);
    assert.deepEqual(urls, ["/outer", "/creative"], "the 0x0 tracker frame is not attached");
  }, { "/outer": { type: "text/html", body: '<!doctype html><body><iframe src="http://b.localhost:PORT/tracker" style="border:0;width:0;height:0"></iframe><iframe src="http://a.localhost:PORT/creative" style="width:300px;height:90px"></iframe>' }, "/creative": creativePage, "/tracker": { type: "text/html", body: '<!doctype html><b id="tracker">t</b>' } }));
test("bbcframes: a web font used inside a nested cross-origin frame is delivered", () => mirrored(
  '<iframe src="http://localhost:PORT/outer" style="width:400px;height:200px"></iframe>',
  async ({ next }) => {
    const delivered = []; for (let n = 0; n < 12; n++) { const packet = await next(n ? 500 : 0, n === 0); delivered.push(...packet.resources.map(r => [r.key, r.mime_type])); if (delivered.some(([key, mime]) => mime === "font/woff2" && Number(key.slice(1)) >= 2e6)) break; }
    assert(delivered.some(([key, mime]) => mime === "font/woff2" && Number(key.slice(1)) >= 2e6), `the nested frame's font arrived in its own slot (${JSON.stringify(delivered)})`);
  }, { "/outer": nestedOuter2("/inner"), "/inner": { type: "text/html", body: '<!doctype html><style>@font-face{font-family:T;src:url(http://a.localhost:PORT/t.woff2) format("woff2")}b{font-family:T}</style><b id="creative">Truth matters</b>' }, "/t.woff2": { type: "font/woff2", headers: { "Access-Control-Allow-Origin": "*" }, body: "wOF2" + "\u0001".repeat(60) } }));
function nestedOuter2(path) { return { type: "text/html", body: `<!doctype html><body><iframe src="http://a.localhost:PORT${path}" style="width:300px;height:90px"></iframe>` }; }

// A src change replaces the mirror owner ID while Chrome keeps the same frame ID.
// Its old mapping must not drain the new owner's observer and rebase updates to retired IDs.
test("MP-08/MP-10: frame navigation retires the old owner before forwarding child mutations", () => mirrored(
  '<iframe id="f" src="http://localhost:PORT/quirks" style="width:600px;height:300px"></iframe>', async ({ next, evaluate, input, host, subscription_id }) => {
    await next();
    for (const mode of ['standards', 'quirks', 'standards']) {
      await evaluate(`document.querySelector('#f').src='http://localhost:'+location.port+'/${mode}';true`);
      let mounted, button;
      const rememberButton = packet => { for (const op of packet.ops) if (op.op === 'children') for (const [id, tag, attrs] of elements({ nodes: op.nodes })) if (tag === 'button' && attrs.id === 'counter') button = id; };
      for (let i = 0; i < 12 && !mounted; i++) {
        const packet = await next(500); rememberButton(packet);
        if (packet.ops.some(op => op.op === 'children' && elements({ nodes: op.nodes }).some(([, tag, attrs]) => tag === 'button' && attrs.id === 'counter'))) mounted = packet;
      }
      assert(mounted, 'the navigated child is published');
      // The parent's src mutation can follow the child's navigation snapshot by one credit.
      rememberButton(await next(500)); rememberButton(await next(500));
      const stream = host.mirror.streams.get(subscription_id);
      assert.equal(stream.frames.size, 1, 'one live owner drains this Chrome frame');
      assert(button, 'the live child button reached the viewer');
      await input(stream.issued, { kind: 'click', node_id: button, x: 20, y: 10 });
      let echoed = false;
      for (let i = 0; i < 6 && !echoed; i++) {
        const packet = await next(500);
        echoed = packet.ops.some(op => op.op === 'text' && op.text === '1');
      }
      assert(echoed, `${mode}: the counter mutation uses the live owner's IDs`);
    }
  }, Object.fromEntries(['quirks', 'standards'].map(mode => ['/' + mode, { type: 'text/html', body: (mode === 'standards' ? '<!doctype html>' : '') + '<body style="margin:0;font:16px sans-serif"><h3>' + mode + '</h3><button id="counter" onclick="count.textContent=Number(count.textContent)+1">Count click</button><span id="count">0</span></body>' }]))));

// MP-08 / MP-09 / MP-10 / MP-11: a verification rejection can replace the
// ancestor while keeping the actual field/form alive. Their mirror IDs stay live.
for (const viewportFirst of [false, true]) test(`MP-08/MP-10 verification ancestor replacement keeps live form records, viewportFirst=${viewportFirst}`, () => mirrored(
  '<svg style="display:none">' + '<path d="M0 0"/>'.repeat(6000) + '</svg><main id="challenge"><h1>Verify account</h1><form id="verify"><label for="code">Code</label><input id="code"><button>Verify</button><p role="alert"></p></form></main>', async ({ next, evaluate }) => {
    const first = await next(), seen = new Set();
    const introduce = rows => {
      let id = 0;
      for (const row of rows) {
        id += row[0];
        assert(!seen.has(id), 'an existing live form descendant must not be serialized under its own ID again');
        seen.add(id);
      }
    };
    introduce(first.nodes);
    assert(elements(first).some(([, tag, attrs]) => tag === 'input' && attrs.id === 'code'), 'visible code field is in the initial viewport');
    await evaluate(`const old=document.querySelector('#challenge'),replacement=document.createElement('main');replacement.id=old.id;old.before(replacement);while(old.firstChild)replacement.append(old.firstChild);old.remove();document.querySelector('[role=alert]').textContent='That code was not accepted';true`);
    let rejection = false;
    for (let i = 0; i < 30; i++) {
      const packet = await next(100);
      assert(!packet.reset, 'a live ancestor replacement is incremental');
      for (const op of packet.ops) {
        if (op.op === 'children') {
          introduce(op.nodes);
          rejection ||= op.nodes.some(row => row[2] === 0 && row[3] === 'That code was not accepted');
        } else if (op.op === 'text') rejection ||= op.text === 'That code was not accepted';
      }
      if (rejection && packet.snapshot_complete !== false) break;
    }
    assert(rejection, 'the visible site rejection travels without losing the live form');
  }, {}, viewportFirst ? { viewport_first: true } : {}));

// MIRROR-P2-FONTS-SUBSET: a face over 32 KiB travels as the glyphs the document shows; text that arrives later brings the glyphs it needs.
const liberation = readFileSync(new URL("./fixtures/fonts/LiberationSans-Regular.woff2", import.meta.url));
test("MIRROR-P2-FONTS-SUBSET: a subset font is sent again, under its key, when the document gains characters it lacks, and lays the new text out as the source does", () => mirrored(
  '<style>@font-face{font-family:T;src:url(/lib.woff2) format("woff2")}p{margin:0;font:24px T,monospace;white-space:pre}</style><p id="t">Hello world</p>', async ({ next, evaluate }) => {
    const fonts = [], collect = packet => fonts.push(...packet.resources.filter(r => r.mime_type === "font/woff2" && r.data_base64));
    collect(await next());
    for (let i = 0; i < 8 && !fonts.length; i++) collect(await next(500));
    assert.equal(fonts.length, 1, "MIRROR-P2-FONTS-SUBSET: the first delivery is the subset");
    assert(Buffer.from(fonts[0].data_base64, "base64").length < liberation.length / 3);
    const text = "Привет мир ąęłś";
    await evaluate(`document.querySelector('#t').textContent = ${JSON.stringify(text)}`);
    for (let i = 0; i < 12 && fonts.length < 2; i++) collect(await next(500));
    assert.equal(fonts.length, 2, "MIRROR-P2-FONTS-SUBSET: the characters the document gained travel with a new subset");
    assert.equal(fonts[1].key, fonts[0].key, "under the key the viewer already styles");
    assert.notEqual(fonts[1].resource_id, fonts[0].resource_id);
    const width = bytes => evaluate(`(async () => {
      const face = new FontFace('Probe', Uint8Array.from(atob(${JSON.stringify(bytes.toString("base64"))}), c => c.charCodeAt(0)).buffer); await face.load(); document.fonts.add(face);
      const probe = document.createElement('span'); probe.style.cssText = 'font:24px Probe,monospace;white-space:pre;position:absolute;left:-9999px'; probe.textContent = ${JSON.stringify(text)}; document.body.append(probe);
      const subset = probe.getBoundingClientRect().width; probe.style.fontFamily = 'T,monospace'; const source = probe.getBoundingClientRect().width; probe.remove();
      return { subset, source };
    })()`);
    const before = await width(Buffer.from(fonts[0].data_base64, "base64")), after = await width(Buffer.from(fonts[1].data_base64, "base64"));
    assert.notEqual(before.subset, before.source, "MIRROR-P2-FONTS-SUBSET: the first subset cannot show the new text as the source does");
    assert.equal(after.subset, after.source, "MIRROR-P2-FONTS-SUBSET: the new subset lays the new text out as the source face does");
  }, { "/lib.woff2": { type: "font/woff2", binary: liberation } }));

// Rows 497/489: offsetWidth rounds away the fractional border box. A native
// crop can then fit the page while exceeding the smaller mirrored surface.
test('Row 497: opaque tiles retain fractional untransformed border-box sizes', () => mirrored(
  '<style>body{margin:0}#v,#c{box-sizing:border-box;width:344.25px;height:612.25px}#c{transform:scale(.5)}#p{width:100.25px;height:50.25px;padding:1.125px;border:1px solid}</style><video id="v"></video><canvas id="c"></canvas><canvas id="p"></canvas>',
  async ({ next }) => {
    const snapshot = await next(); let id = 0;
    const records = snapshot.nodes.map(row => { id += row[0]; return { id: `n${id}`, attrs: row[3], ...(row[4] ?? {}) }; });
    for (const name of ['v', 'c']) assert.deepEqual(records.find(r => r.attrs?.id === name)?.size, [344.25, 612.25], name + ': CSS precision survives, independent of transform');
    assert.deepEqual(records.find(r => r.attrs?.id === 'p')?.size, [104.5, 54.5], 'content-box padding and border are included without rounding');
  }, {}, {}, { ...process.env, CHARIOX_KERNEL_BROWSER_HEADLESS: '1' }
));

test('Row 502: mute silences a Room Browser tab before and during media playback in real Chromium', () => mirrored(
  `<body style="margin:0"><video id="v" playsinline style="width:64px;height:36px"></video><script>
    window.startAudio = async () => {
      const ctx = new AudioContext();
      const osc = ctx.createOscillator();
      const dst = ctx.createMediaStreamDestination();
      osc.connect(dst); osc.start();
      const v = document.getElementById('v');
      v.srcObject = dst.stream;
      await v.play().catch(() => {});
      return ctx.state;
    };
  </script></body>`,
  async ({ host, tab_id, generation, evaluate }) => {
    const tab = host.tabs.get(tab_id);
    assert(tab, 'tab exists');
    assert.equal(host.tabState().tabs.find(t => t.tab_id === tab_id)?.muted, false, 'tab starts unmuted');

    // 1. Mute BEFORE playback starts.
    const mutedBefore = await host.request({ op: 'mute', tab_id, generation, muted: true });
    assert.equal(mutedBefore.tabs.find(t => t.tab_id === tab_id)?.muted, true, 'mute before playback sets muted=true');
    assert.deepEqual(await host.tabGroups.mutedTargets(), [tab.target_id], 'Chromium reports tab muted before playback');

    // 2. Start media playback while muted — tab stays muted.
    await evaluate('window.startAudio()');
    const reconciled = await host.reconcile();
    assert.equal(reconciled.tabs.find(t => t.tab_id === tab_id)?.muted, true, 'tab remains muted during playback');

    // 3. Unmute during playback -> muted=false, then mute again during playback -> muted=true.
    const unmuted = await host.request({ op: 'mute', tab_id, generation, muted: false });
    assert.equal(unmuted.tabs.find(t => t.tab_id === tab_id)?.muted, false, 'unmute during playback sets muted=false');
    assert.deepEqual(await host.tabGroups.mutedTargets(), [], 'Chromium reports tab unmuted');

    const mutedDuring = await host.request({ op: 'mute', tab_id, generation, muted: true });
    assert.equal(mutedDuring.tabs.find(t => t.tab_id === tab_id)?.muted, true, 'mute during playback sets muted=true');
    assert.deepEqual(await host.tabGroups.mutedTargets(), [tab.target_id], 'Chromium reports tab muted during playback');
  },
));

test('Row 1264: real Chromium reports audible=true during audio playback and clears audible on mute', () => mirrored(
  `<body style="margin:0"><button id="play">Play</button><script>
    window.startTone = async () => {
      const ctx = new AudioContext();
      await ctx.resume().catch(() => {});
      const osc = ctx.createOscillator();
      const gain = ctx.createGain();
      gain.gain.value = 0.25;
      osc.connect(gain);
      gain.connect(ctx.destination);
      osc.start();
      return ctx.state;
    };
  </script></body>`,
  async ({ host, tab_id, generation, evaluate }) => {
    assert.equal(host.tabState().tabs.find(t => t.tab_id === tab_id)?.audible, false, 'silent tab starts audible=false');
    await host.request({ op: 'input', tab_id, generation, input: { kind: 'click', x: 16, y: 16 } });
    const ctxState = await evaluate('window.startTone()');
    assert.equal(ctxState, 'running', 'AudioContext must be running');
    let sawAudible = false;
    for (let i = 0; i < 40; i++) {
      const state = await host.reconcile();
      if (state.tabs.find(t => t.tab_id === tab_id)?.audible === true) { sawAudible = true; break; }
      await new Promise(r => setTimeout(r, 100));
    }
    assert.equal(sawAudible, true, 'real Chromium must report audible=true while tab outputs audio');

    const muted = await host.request({ op: 'mute', tab_id, generation, muted: true });
    assert.equal(muted.tabs.find(t => t.tab_id === tab_id)?.muted, true, 'mute sets muted=true');
    assert.equal(muted.tabs.find(t => t.tab_id === tab_id)?.audible, false, 'mute clears audible=false');
  },
));

// Row 661: middle-clicking a link in the Room Browser (via DOM mirror or whole-page video coordinates) opens the
// destination in a new background tab while keeping the current tab active.
test('Row 661: middle-clicking a link opens it in a new background tab via mirror and page click', () => mirrored(
  '<a id="m" href="/bg-mirror" style="display:inline-block;padding:16px 24px">Mirror link</a><a id="p" href="/bg-page" style="display:inline-block;padding:16px 24px">Page link</a>',
  async ({ host, tab_id, generation, next, input, evaluate }) => {
    const snapshot = await next(); let id = 0;
    const records = snapshot.nodes.map(row => { id += row[0]; return { id: `n${id}`, attrs: row[3] }; });
    const mirrorLink = records.find(r => r.attrs?.id === 'm');
    assert.ok(mirrorLink, 'mirrored link node exists');
    await input(snapshot.sequence, { kind: 'click', node_id: mirrorLink.id, x: 10, y: 10, button: 'middle' });
    let state;
    for (let i = 0; i < 40; i++) {
      state = await host.request({ op: 'state' });
      if (state.tabs.some(t => t.url.endsWith('/bg-mirror'))) break;
      await settle(50);
    }
    assert.ok(state.tabs.some(t => t.url.endsWith('/bg-mirror')), 'mirror middle-click opens link in a new tab');
    assert.equal(state.active_tab_id, tab_id, 'mirror middle-click keeps the original tab active (background tab)');

    const box = await evaluate(`(() => { const r = document.getElementById('p').getBoundingClientRect(); return { x: Math.round(r.x + r.width / 2), y: Math.round(r.y + r.height / 2) }; })()`);
    await host.request({ op: 'input', tab_id, generation, document_id: host.tabs.get(tab_id).document_id, input: { kind: 'click', x: box.x, y: box.y, button: 'middle' } });
    for (let i = 0; i < 40; i++) {
      state = await host.request({ op: 'state' });
      if (state.tabs.some(t => t.url.endsWith('/bg-page'))) break;
      await settle(50);
    }
    assert.ok(state.tabs.some(t => t.url.endsWith('/bg-page')), 'whole-page video middle-click opens link in a new tab');
    assert.equal(state.active_tab_id, tab_id, 'whole-page middle-click keeps the original tab active');
  },
  {
    '/bg-mirror': { type: 'text/html', body: '<!doctype html><h1>BG MIRROR</h1>' },
    '/bg-page': { type: 'text/html', body: '<!doctype html><h1>BG PAGE</h1>' },
  }
));

test('Row 662: mirror right-click reports page-handled status, resolved link URL, editability, and safe selection', () => mirrored(
  `<body style="margin:0;font:16px sans-serif">
    <a id="lnk" href="/target" style="display:inline-block;padding:8px">Open target</a>
    <button id="custom" style="display:inline-block;padding:8px">Custom menu</button>
    <input id="txt" type="text" value="hello world" style="display:block;margin:8px;width:200px">
    <input id="pw" type="password" value="s3cr3t!" style="display:block;margin:8px;width:200px">
    <iframe id="cross" src="http://localhost:PORT/frame" style="display:block;width:220px;height:60px;border:0"></iframe>
    <script>
      document.querySelector('#custom').addEventListener('contextmenu', e => e.preventDefault());
    </script>
  </body>`,
  async ({ next, evaluate, input }) => {
    await settle(600);
    const snapshot = await next(600);
    const all = elements(snapshot);
    const byId = id => all.find(([, , attrs]) => attrs.id === id)?.[0];
    const linkId = byId('lnk'), customId = byId('custom'), txtId = byId('txt'), pwId = byId('pw');
    const crossLinkId = all.find(([id, , attrs]) => attrs.id === 'flnk' && Number(id.slice(1)) >= 1e9)?.[0];
    assert(linkId && customId && txtId && pwId && crossLinkId, `all targets mirrored: ${JSON.stringify({ linkId, customId, txtId, pwId, crossLinkId })}`);
    const origin = await evaluate('location.origin');

    // 1. Plain link: unhandled by page -> returns resolved http URL.
    const onLink = await input(snapshot.sequence, { kind: 'click', node_id: linkId, x: 12, y: 10, button: 'right' });
    assert.deepEqual(onLink.context_menu, { handled: false, link_url: `${origin}/target`, editable: false });

    // 2. Page custom contextmenu calling preventDefault(): handled === true so viewer does not open browser menu.
    const onCustom = await input(snapshot.sequence, { kind: 'click', node_id: customId, x: 12, y: 10, button: 'right' });
    assert.equal(onCustom.context_menu?.handled, true);

    // 3. Editable text field with selection: returns editable: true and selected text.
    await evaluate('(()=>{const el=document.querySelector("#txt");el.focus();el.setSelectionRange(0,5)})()');
    const onTxt = await input(snapshot.sequence, { kind: 'click', node_id: txtId, x: 12, y: 10, button: 'right' });
    assert.deepEqual(onTxt.context_menu, { handled: false, editable: true, selection_text: 'hello' });

    // 4. Password input with selection: editable: true, NEVER echoes password text.
    await evaluate('(()=>{const el=document.querySelector("#pw");el.focus();el.setSelectionRange(0,7)})()');
    const onPw = await input(snapshot.sequence, { kind: 'click', node_id: pwId, x: 12, y: 10, button: 'right' });
    assert.deepEqual(onPw.context_menu, { handled: false, editable: true });

    // 5. Cross-origin iframe link: resolves link URL relative to the frame's own origin.
    const port = new URL(origin).port;
    const onCross = await input(snapshot.sequence, { kind: 'click', node_id: crossLinkId, x: 12, y: 10, button: 'right' });
    assert.deepEqual(onCross.context_menu, { handled: false, link_url: `http://localhost:${port}/inside`, editable: false });
  },
  { '/frame': { type: 'text/html', body: '<!doctype html><body style="margin:0"><a id="flnk" href="/inside" style="display:inline-block;padding:8px">Frame link</a></body>' } },
));

// Row 662 review: a page listener that only stops the contextmenu's propagation keeps Chrome's own menu, so the viewer
// offers its menu; a listener that also cancels it is the page's own menu.
test('Row 662: a right click whose contextmenu the page only stops is not page-handled', () => mirrored(
  `<body style="margin:0"><a id="stop" href="/stop" style="display:block;width:120px;height:30px">stop</a><button id="own" style="display:block;width:120px;height:30px">own</button><script>window.ev=[];for (const [id, cancel] of [["stop", false], ["own", true]]) document.getElementById(id).addEventListener("contextmenu", e => { e.stopPropagation(); if (cancel) e.preventDefault(); ev.push(id + ":" + e.defaultPrevented); });</script></body>`,
  async ({ next, evaluate, input }) => {
    const snapshot = await next(), id = name => elements(snapshot).find(([, , attrs]) => attrs.id === name)?.[0];
    const origin = await evaluate('location.origin');
    const onStop = await input(snapshot.sequence, { kind: 'click', node_id: id('stop'), x: 5, y: 5, button: 'right' });
    assert.deepEqual(onStop.context_menu, { handled: false, link_url: `${origin}/stop`, editable: false }, 'stopped propagation is not a page menu');
    const onOwn = await input(snapshot.sequence, { kind: 'click', node_id: id('own'), x: 5, y: 5, button: 'right' });
    assert.equal(onOwn.context_menu?.handled, true, 'a stopped and cancelled contextmenu is the page menu');
    assert.deepEqual(await evaluate('ev'), ['stop:false', 'own:true'], 'the page saw both contextmenus');
  },
));

test("Row 745: signed_in_sites lists cookie sites without leaking values and sign_out_site clears only the chosen site in real Chrome", async () => {
  const receivedCookies = [];
  const server = createServer((req, res) => {
    receivedCookies.push({ host: req.headers.host, url: req.url, cookie: req.headers.cookie ?? "" });
    if (req.url === "/login") {
      res.writeHead(200, {
        "Content-Type": "text/html",
        "Set-Cookie": "auth_sid=super-secret-row745-token; HttpOnly; Path=/",
      });
      res.end("<script>localStorage.setItem('ls_token', 'secret-ls-value');</script><p>signed in</p>");
      return;
    }
    res.writeHead(200, { "Content-Type": "text/html" });
    res.end(`<p id="cookie-present">${(req.headers.cookie ?? "").includes("auth_sid") ? "yes" : "no"}</p>`);
  });
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  const port = server.address().port;
  const dir = await mkdtemp(path.join(process.env.CHARIOX_MDACCESS_DRILL_ROOT, "row745-"));
  const apps = await mkdtemp(path.join(process.env.CHARIOX_MDACCESS_DRILL_ROOT, "row745-apps-"));
  const host = new KernelBrowserHost(dir, { appStorageRoot: apps, chromium: new HostChromium(dir, { appStorageRoot: apps, environment: process.env }) });
  try {
    // Stopped browser must never auto-launch on signed_in_sites.
    const stoppedBefore = await host.request({ op: "signed_in_sites" });
    assert.deepEqual(stoppedBefore, { state: "stopped", sites: [] });
    assert.equal(host.browser, null, "signed_in_sites must not launch a stopped browser");

    const t1 = await host.request({ op: "open", url: `http://127.0.0.1:${port}/login` });
    const t2 = await host.request({ op: "open", url: `http://localhost:${port}/login` });
    const waitLogin = async (tabId, gen) => {
      for (let i = 0; i < 40; i++) {
        const listed = await host.request({ op: "signed_in_sites" });
        if (listed.sites.some(s => s.site === "127.0.0.1") && listed.sites.some(s => s.site === "localhost")) return listed;
        await new Promise(r => setTimeout(r, 100));
      }
      return host.request({ op: "signed_in_sites" });
    };
    const listed = await waitLogin(t1.tab_id, t1.generation);
    assert.equal(listed.state, "ready");
    assert.deepEqual(listed.sites, [
      { site: "127.0.0.1", cookie_count: 1 },
      { site: "localhost", cookie_count: 1 },
    ]);
    const serialized = JSON.stringify(listed);
    assert.equal(serialized.includes("super-secret-row745-token"), false, "cookie value must never be returned");
    assert.equal(serialized.includes("auth_sid"), false, "cookie name must never be returned");

    // Sign out of localhost only; 127.0.0.1 must stay signed in.
    const signedOut = await host.request({ op: "sign_out_site", site: "localhost" });
    assert.equal(signedOut.state, "ready");
    assert.equal(signedOut.site, "localhost");
    assert.equal(signedOut.cleared_cookies, 1);
    assert.deepEqual(signedOut.sites, [{ site: "127.0.0.1", cookie_count: 1 }]);

    // Verify in real Chrome that localhost lost both HttpOnly cookie and localStorage, while 127.0.0.1 kept its cookie.
    receivedCookies.length = 0;
    await host.request({ op: "navigate", tab_id: t2.tab_id, generation: t2.generation, url: `http://localhost:${port}/check` });
    await host.request({ op: "navigate", tab_id: t1.tab_id, generation: t1.generation, url: `http://127.0.0.1:${port}/check` });
    for (let i = 0; i < 40; i++) {
      if (receivedCookies.some(r => r.url === "/check" && r.host?.startsWith("localhost"))
        && receivedCookies.some(r => r.url === "/check" && r.host?.startsWith("127.0.0.1"))) break;
      await new Promise(r => setTimeout(r, 100));
    }
    const localCheck = receivedCookies.find(r => r.url === "/check" && r.host?.startsWith("localhost"));
    const ipCheck = receivedCookies.find(r => r.url === "/check" && r.host?.startsWith("127.0.0.1"));
    assert.ok(localCheck, "localhost check request ran");
    assert.ok(ipCheck, "127.0.0.1 check request ran");
    assert.equal(localCheck.cookie.includes("auth_sid"), false, "localhost HttpOnly cookie was cleared");
    assert.equal(ipCheck.cookie.includes("super-secret-row745-token"), true, "127.0.0.1 HttpOnly cookie stayed intact");

    const tab2 = host.tabs.get(t2.tab_id);
    const { connection, sessionId } = await host.browser.resolvePageTarget(tab2.target_id);
    const lsVal = await connection.send("Runtime.evaluate", { expression: "localStorage.getItem('ls_token')", returnByValue: true }, sessionId);
    assert.equal(lsVal?.result?.value, null, "localhost localStorage was cleared by sign_out_site");

    await host.request({ op: "stop" });
    const stoppedAfter = await host.request({ op: "signed_in_sites" });
    assert.deepEqual(stoppedAfter, { state: "stopped", sites: [] });
    assert.equal(host.browser, null, "signed_in_sites stays stopped after explicit stop");
  } finally {
    await host.stop().catch(() => {});
    await new Promise(resolve => server.close(resolve));
    await rm(dir, { recursive: true, force: true });
    await rm(apps, { recursive: true, force: true });
  }
});

// Row 745 review: a CHIPS cookie lives in its top-level site's partition. Network.deleteCookies without the cookie's
// partitionKey leaves it in place, so Sign out has to forward the key and report only what is really gone.
test("Row 745: sign_out_site removes a site's partitioned (CHIPS) cookie in real Chrome", async () => {
  const embedCookies = [];
  const server = createServer((req, res) => {
    if (req.url === "/top") {
      res.writeHead(200, { "Content-Type": "text/html", "Set-Cookie": "top_sid=row745-top; Path=/" });
      res.end(`<iframe src="http://localhost:${server.address().port}/embed"></iframe>`);
      return;
    }
    if (req.url === "/embed") {
      embedCookies.push(req.headers.cookie ?? "");
      res.writeHead(200, {
        "Content-Type": "text/html",
        "Set-Cookie": "chips_sid=row745-partitioned-secret; Secure; SameSite=None; Path=/; Partitioned",
      });
      res.end("<p>embedded</p>");
      return;
    }
    res.writeHead(404); res.end();
  });
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  const port = server.address().port;
  const dir = await mkdtemp(path.join(process.env.CHARIOX_MDACCESS_DRILL_ROOT, "row745-chips-"));
  const apps = await mkdtemp(path.join(process.env.CHARIOX_MDACCESS_DRILL_ROOT, "row745-chips-apps-"));
  const host = new KernelBrowserHost(dir, { appStorageRoot: apps, chromium: new HostChromium(dir, { appStorageRoot: apps, environment: process.env }) });
  const listed = async () => (await host.request({ op: "signed_in_sites" })).sites;
  try {
    const tab = await host.request({ op: "open", url: `http://127.0.0.1:${port}/top` });
    let sites = [];
    for (let i = 0; i < 50 && !sites.some(s => s.site === "localhost"); i++) {
      sites = await listed();
      if (!sites.some(s => s.site === "localhost")) await new Promise(r => setTimeout(r, 100));
    }
    assert.deepEqual(sites, [{ site: "127.0.0.1", cookie_count: 1 }, { site: "localhost", cookie_count: 1 }]);
    const { cookies } = await (await host.browser.ensureConnection()).send("Storage.getCookies");
    assert.ok(cookies.find(cookie => cookie.name === "chips_sid")?.partitionKey, "the embedded cookie is partitioned under the top-level site");

    const signedOut = await host.request({ op: "sign_out_site", site: "localhost" });
    assert.equal(signedOut.cleared_cookies, 1);
    assert.deepEqual(signedOut.sites, [{ site: "127.0.0.1", cookie_count: 1 }], "the partitioned cookie is gone and the other site stays");
    assert.deepEqual(await listed(), [{ site: "127.0.0.1", cookie_count: 1 }]);

    // The embedded site no longer receives its cookie in that partition.
    embedCookies.length = 0;
    await host.request({ op: "navigate", tab_id: tab.tab_id, generation: tab.generation, url: `http://127.0.0.1:${port}/top` });
    for (let i = 0; i < 50 && embedCookies.length === 0; i++) await new Promise(r => setTimeout(r, 100));
    assert.equal(embedCookies.length > 0, true, "the embed reloaded");
    assert.equal(embedCookies[0].includes("chips_sid"), false, "the partitioned cookie is not sent after Sign out");
  } finally {
    await host.stop().catch(() => {});
    await new Promise(resolve => server.close(resolve));
    await rm(dir, { recursive: true, force: true });
    await rm(apps, { recursive: true, force: true });
  }
});


test('row 1218 fix 4: regionBoxes excludes invisible, fullscreen-occluded, opaque-covered, and duplicate stacked canvas regions', () => mirrored(
  `<style>html,body{margin:0;padding:0;background:#000}
    #cin1,#cin2{position:fixed;left:0;top:0;width:400px;height:300px}
    #hid{position:fixed;left:420px;top:0;width:200px;height:150px;opacity:0}
    #hud{position:fixed;left:640px;top:0;width:120px;height:80px;pointer-events:none;z-index:10}
    #player{position:fixed;left:0;top:0;width:400px;height:300px;background:#000;z-index:5}
    #v{width:400px;height:300px;display:block}
    #bgv{position:fixed;left:420px;top:200px;width:200px;height:120px}
  </style>
  <canvas id="cin1" width="400" height="300"></canvas>
  <canvas id="cin2" width="400" height="300"></canvas>
  <canvas id="hid" width="200" height="150"></canvas>
  <canvas id="hud" width="120" height="80"></canvas>
  <div id="player"><video id="v"></video></div>
  <video id="bgv"></video>`,
  async ({ next, host, subscription_id, evaluate }) => {
    const first = await next();
    assert(!first.fallback);
    const idOf = domId => {
      let id = 0;
      for (const row of first.nodes) {
        id += row[0];
        if (row.some(v => v && typeof v === 'object' && !Array.isArray(v) && v.id === domId)) return `n${id}`;
      }
      return null;
    };
    const ids = {
      cin1: idOf('cin1'), cin2: idOf('cin2'), hid: idOf('hid'),
      hud: idOf('hud'), v: idOf('v'), bgv: idOf('bgv'),
    };
    for (const [k, val] of Object.entries(ids)) assert.ok(val, `missing mirrored id for ${k}`);
    const stream = host.mirror.streams.get(subscription_id);
    const tab = [...host.tabs.values()][0];

    // 1) Before fullscreen:
    //    - #hid (opacity:0) excluded by invisible()
    //    - #cin1 & #cin2 behind opaque #player (#000) excluded by occludedByOpaqueElement()
    //    - #hud (pointer-events:none on top of #000 body) MUST STAY INCLUDED!
    //    - #v and #bgv visible
    const boxes1 = (await host.mirror.v2.regionBoxes(stream, tab)).map(b => b.id);
    assert.equal(boxes1.includes(ids.hid), false, 'opacity:0 canvas must be excluded from regionBoxes');
    assert.equal(boxes1.includes(ids.cin1), false, 'canvas occluded behind opaque #player must be excluded');
    assert.equal(boxes1.includes(ids.cin2), false, 'second canvas occluded behind opaque #player must be excluded');
    assert.equal(boxes1.includes(ids.hud), true, 'pointer-events:none overlay canvas above dark body must NOT be excluded');
    assert.equal(boxes1.includes(ids.v), true, 'visible player video must stay included');
    assert.equal(boxes1.includes(ids.bgv), true, 'visible second video must stay included before fullscreen');

    // 2) Uncover #cin1 & #cin2 (hide #player): stacked identical-clip canvases must deduplicate to ONE region!
    await evaluate("document.getElementById('player').style.display='none';true");
    const boxes2 = (await host.mirror.v2.regionBoxes(stream, tab)).map(b => b.id);
    const cinCount = [ids.cin1, ids.cin2].filter(id => boxes2.includes(id)).length;
    assert.equal(cinCount, 1, `two identical-clip stacked canvases must deduplicate to 1 region, got ${cinCount}`);
    assert.equal(boxes2.includes(ids.cin2), true, 'topmost stacked canvas (#cin2) must win deduplication');

    // 3) Enter REAL Chromium fullscreen on #player (via userGesture) with #player visible again:
    //    EVERY tile outside #player (#cin1, #cin2, #hud, #bgv) must be excluded, leaving ONLY #v!
    const { connection, sessionId } = await host.browser.resolvePageTarget(tab.target_id);
    await connection.send('Runtime.evaluate', {
      expression: "(async()=>{const p=document.getElementById('player');p.style.display='block';await p.requestFullscreen();return Boolean(document.fullscreenElement===p);})()",
      awaitPromise: true,
      userGesture: true,
      returnByValue: true,
    }, sessionId);
    const boxes3 = (await host.mirror.v2.regionBoxes(stream, tab)).map(b => b.id);
    assert.deepEqual(boxes3, [ids.v], `fullscreenElement must leave only the fullscreen subtree's region (${ids.v}), got ${JSON.stringify(boxes3)}`);
  }));

test('row 1218 fix 5: replaceState, pushState, hashchange, subframe navigation, and input type mutation keep DirectVideoCapture region alive; real cross-document navigation retires it', async () => {
  const dir = await mkdtemp(path.join(process.env.CHARIOX_MDACCESS_DRILL_ROOT, 'fix5-samedoc-'));
  const apps = await mkdtemp(path.join(process.env.CHARIOX_MDACCESS_DRILL_ROOT, 'fix5-apps-'));
  const server = createServer((req, res) => {
    if (req.url?.startsWith('/sub')) {
      res.writeHead(200, { 'Content-Type': 'text/html' });
      res.end('<!doctype html><p>sub ' + req.url + '</p>');
      return;
    }
    if (req.url?.startsWith('/other')) {
      res.writeHead(200, { 'Content-Type': 'text/html' });
      res.end('<!doctype html><p>other document</p>');
      return;
    }
    res.writeHead(200, { 'Content-Type': 'text/html' });
    res.end(`<!doctype html><html><body style="margin:0;background:#000">
      <video id="v" muted autoplay playsinline style="position:fixed;left:0;top:0;width:320px;height:180px;display:block"></video>
      <iframe id="ad" src="/sub?0" style="position:fixed;left:0;top:200px;width:80px;height:30px"></iframe>
      <input id="inp" type="text" style="position:fixed;left:100px;top:200px">
      <script>
        const c = document.createElement('canvas'); c.width = 320; c.height = 180;
        const ctx = c.getContext('2d'); let n = 0;
        setInterval(() => { n++; ctx.fillStyle = n % 2 ? '#c00' : '#00c'; ctx.fillRect(0, 0, 320, 180); }, 33);
        const v = document.getElementById('v');
        v.srcObject = c.captureStream(30);
        v.play().catch(() => {});
      </script></body></html>`);
  });
  await new Promise(r => server.listen(0, '127.0.0.1', r));
  const { port } = server.address();
  const prevSw = process.env.CHARIOX_BROWSER_DISPLAY_SOFTWARE;
  process.env.CHARIOX_BROWSER_DISPLAY_SOFTWARE = '1';
  const host = new KernelBrowserHost(dir, { chromium: new HostChromium(dir, { appStorageRoot: apps }) });
  try {
    const started = await host.request({ op: 'start', observed_by: 'test', viewport: { width: 800, height: 600, device_scale_factor: 1 } });
    delete host.chromium.display;
    host.chromeWindows = { current: () => null };
    const gen = started.generation;
    const opened = await host.request({ op: 'open', url: `http://127.0.0.1:${port}/watch?v=1`, generation: gen, observed_by: 'test' });
    const tabId = opened.tab_id;
    await settle(600);
    const msub = await host.request({ op: 'mirror_subscribe', tab_id: tabId, generation: gen, wire: 2, device_scale_factor: 1, observed_by: 'test' });
    const stream = host.mirror.streams.get(msub.subscription_id);
    await host.request({ op: 'mirror_next', subscription_id: msub.subscription_id, generation: gen, after_sequence: 0, observed_by: 'test' });
    const tab = await host.displayTarget({ tab_id: tabId, generation: gen });
    const boxes = await host.mirror.v2.regionBoxes(stream, tab);
    const vidBox = boxes.find(b => b.media);
    assert.ok(vidBox, 'expected playing <video> region box');

    const sub = await host.request({
      op: 'display_subscribe', tab_id: tabId, generation: gen, device_scale_factor: 1,
      codecs: ['png', 'avc1.420033'], bitrate: 2_000_000,
      target: { kind: 'region', mirror_subscription_id: msub.subscription_id, document_id: stream.document_id, sequence: stream.issued, region_id: vidBox.id },
      observed_by: 'test',
    });
    const display = host.displays.get(sub.subscription_id);
    assert.ok(display?.regionSource, 'region display must be active');
    const sourceBefore = display.regionSource;

    // Trigger same-document SPA URL updates, hash change, subframe navigation, and input type mutation during playback.
    const { connection, sessionId } = await host.browser.resolvePageTarget(tab.target_id);
    await connection.send('Runtime.evaluate', {
      expression: `(() => {
        history.replaceState({ s: 1 }, '', '/watch?v=1&t=5');
        history.pushState({ s: 2 }, '', '/watch?v=1&t=10');
        location.hash = 't=15';
        document.getElementById('ad').src = '/sub?1';
        document.getElementById('inp').setAttribute('type', 'search');
        return location.href;
      })()`,
      returnByValue: true,
    }, sessionId);
    await settle(400);

    // Region must remain alive on the exact same subscription and source — no retirement!
    assert.equal(host.displays.get(sub.subscription_id), display, 'same-document URL/subframe/input events must keep the exact same region display');
    assert.equal(display.regionSource, sourceBefore, 'same-document events must not recreate the region source');
    assert.equal(display.regionSource.valid(), true, 'region source must remain valid across replaceState, pushState, hashchange, subframe nav, and input type change');
    assert.equal(await display.regionLease.isCurrent(), true, 'region lease must remain current');
    const credit = await host.request({ op: 'screenshot', display_subscription_id: sub.subscription_id, generation: gen, after_sequence: 0, observed_by: 'test' });
    assert.equal(credit.generation, gen);

    // Now perform a REAL cross-document navigation: region MUST retire!
    await host.request({ op: 'navigate', tab_id: tabId, generation: gen, url: `http://127.0.0.1:${port}/other`, observed_by: 'test' });
    await settle(250);
    assert.equal(display.regionSource.valid(), false, 'real cross-document navigation must invalidate the region source');
    await assert.rejects(
      host.request({ op: 'screenshot', display_subscription_id: sub.subscription_id, generation: gen, after_sequence: 0, observed_by: 'test' }),
      err => err?.code === 'user_domain_stale_reference',
    );
  } finally {
    if (prevSw === undefined) delete process.env.CHARIOX_BROWSER_DISPLAY_SOFTWARE;
    else process.env.CHARIOX_BROWSER_DISPLAY_SOFTWARE = prevSw;
    await host.stop().catch(() => {});
    await new Promise(resolve => server.close(resolve));
    await rm(dir, { recursive: true, force: true });
    await rm(apps, { recursive: true, force: true });
  }
});

test('row 1218 fix 6: blurred pointer-events:none ambient canvases stay out of regionBoxes and sameClip crossfade never evicts active canvas or video', () => mirrored(
  `<style>
    body{margin:0;background:#0f0f0f}
    #cinematics{position:fixed;left:40px;top:40px;width:480px;height:280px;pointer-events:none;filter:blur(40px);opacity:.45;z-index:1}
    #cinematics canvas{position:absolute;inset:0;width:100%;height:100%}
    #player{position:fixed;left:80px;top:60px;width:400px;height:226px;background:#000;z-index:2}
    #v{width:400px;height:226px;display:block}
    #stackWrap{position:fixed;left:560px;top:60px;width:120px;height:80px;pointer-events:none;z-index:2}
    #stackWrap canvas{position:absolute;inset:0;width:100%;height:100%}
  </style>
  <div id="cinematics">
    <canvas id="cin1" width="160" height="90" style="opacity:1"></canvas>
    <canvas id="cin2" width="160" height="90" style="opacity:0"></canvas>
  </div>
  <div id="player"><video id="v" muted autoplay playsinline></video></div>
  <div id="stackWrap">
    <canvas id="s1" width="120" height="80" style="opacity:1"></canvas>
    <canvas id="s2" width="120" height="80" style="opacity:0.25"></canvas>
  </div>
  <script>
    const draw = (id, color) => { const c = document.getElementById(id), g = c.getContext('2d'); g.fillStyle = color; g.fillRect(0, 0, c.width, c.height); };
    draw('cin1', '#402060'); draw('cin2', '#204060'); draw('s1', '#11aa44'); draw('s2', '#aa4411');
    const src = document.createElement('canvas'); src.width = 400; src.height = 226;
    const sg = src.getContext('2d'); sg.fillStyle = '#08c'; sg.fillRect(0, 0, 400, 226);
    const v = document.getElementById('v'); v.srcObject = src.captureStream(30); v.play().catch(() => {});
  </script>`,
  async ({ next, host, subscription_id, tab_id, evaluate }) => {
    await next();
    await settle(200);
    await next();
    const stream = host.mirror.streams.get(subscription_id);
    const tab = host.tabs.get(tab_id);
    const ids = await host.mirror.v2.evaluate(stream.world, `(() => {
      const obs = ${stream.world.ref};
      return {
        v: obs.idOfNode.call(document.getElementById('v')),
        cin1: obs.idOfNode.call(document.getElementById('cin1')),
        cin2: obs.idOfNode.call(document.getElementById('cin2')),
        s1: obs.idOfNode.call(document.getElementById('s1')),
        s2: obs.idOfNode.call(document.getElementById('s2')),
      };
    })()`);
    assert.ok(ids.v && ids.cin1 && ids.cin2 && ids.s1 && ids.s2);

    // 1) Blurred pointer-events:none #cinematics ambient canvases (larger than #player!) must NOT enter regionBoxes,
    //    while staying in opaqueBoxes so Mirror2's 1 Hz stills still render the ambient glow behind #player.
    const boxes = await host.mirror.v2.regionBoxes(stream, tab);
    const boxIds = boxes.map(b => b.id);
    assert.equal(boxIds.includes(ids.v), true, 'playing <video> must remain in regionBoxes');
    assert.equal(boxIds.includes(ids.cin1), false, 'blurred pointer-events:none #cinematics canvas must be excluded from regionBoxes');
    assert.equal(boxIds.includes(ids.cin2), false, 'hidden #cinematics canvas must be excluded from regionBoxes');
    const opaqueIds = (await host.mirror.v2.opaqueBoxes(stream.world, stream)).map(b => b.id);
    assert.equal(opaqueIds.includes(ids.cin1), true, 'visible #cinematics canvas must stay in opaqueBoxes for lossless stills');

    // 2) On non-blurred stacked pointer-events:none canvases, the higher-opacity canvas (s1=1 vs s2=0.25) must win
    //    instead of blindly evicting s1 in favor of later DOM sibling s2.
    assert.equal(boxIds.includes(ids.s1), true, 'higher-opacity stacked canvas s1 must stay in regionBoxes');
    assert.equal(boxIds.includes(ids.s2), false, 'lower-opacity duplicate canvas s2 must be deduplicated');

    // 3) Targeted regionBox measures the active <video> directly and reports missing when genuinely hidden.
    const hit = await host.mirror.v2.regionBox(stream, tab, ids.v);
    assert.equal(hit?.box?.id, ids.v, 'regionBox must return the live <video> geometry directly');
    await evaluate(`document.getElementById('v').style.opacity = '0'; true`);
    const gone = await host.mirror.v2.regionBox(stream, tab, ids.v);
    assert.equal(gone?.box, undefined, 'regionBox must report missing when <video> becomes opacity:0');
    assert.equal(gone?.missing, 'invisible');
  },
  {},
));

test('row 1218 fix 7: non-blurred pointer-events:none backdrop canvases behind #movie_player or playing <video> stay out of regionBoxes while front HUD canvas stays in', () => mirrored(
  `<style>
    body{margin:0;background:#0f0f0f}
    #cinematics{position:fixed;left:0;top:40px;width:910px;height:460px;pointer-events:none;z-index:auto}
    #cinematics canvas{position:absolute;inset:0;width:100%;height:100%}
    #cinHalo{position:fixed;left:0;top:20px;width:960px;height:500px;pointer-events:none;z-index:auto}
    #movie_player{position:fixed;left:0;top:40px;width:910px;height:460px;background:#000;z-index:0}
    .html5-video-container{position:relative;z-index:10;width:100%;height:100%}
    #v{position:absolute;left:46px;top:0;width:818px;height:460px;display:block}
    #hud{position:absolute;left:46px;top:0;width:200px;height:80px;pointer-events:none;z-index:20}
  </style>
  <canvas id="cinHalo" width="160" height="90"></canvas>
  <div id="cinematics"><canvas id="cin" width="160" height="90"></canvas></div>
  <div id="movie_player">
    <div class="html5-video-container"><video id="v" muted autoplay playsinline></video></div>
    <canvas id="hud" width="200" height="80"></canvas>
  </div>
  <script>
    for (const [id, c] of [['cin', '#402060'], ['cinHalo', '#204060'], ['hud', '#22cc66']]) {
      const el = document.getElementById(id), g = el.getContext('2d'); g.fillStyle = c; g.fillRect(0, 0, el.width, el.height);
    }
    const src = document.createElement('canvas'); src.width = 400; src.height = 226;
    const sg = src.getContext('2d'); sg.fillStyle = '#08c'; sg.fillRect(0, 0, 400, 226);
    const v = document.getElementById('v'); v.srcObject = src.captureStream(30); v.play().catch(() => {});
  </script>`,
  async ({ next, host, subscription_id, tab_id }) => {
    await next();
    await settle(200);
    await next();
    const stream = host.mirror.streams.get(subscription_id);
    const tab = host.tabs.get(tab_id);
    const ids = await host.mirror.v2.evaluate(stream.world, `(() => {
      const obs = ${stream.world.ref};
      return {
        v: obs.idOfNode.call(document.getElementById('v')),
        cin: obs.idOfNode.call(document.getElementById('cin')),
        cinHalo: obs.idOfNode.call(document.getElementById('cinHalo')),
        hud: obs.idOfNode.call(document.getElementById('hud')),
      };
    })()`);
    assert.ok(ids.v && ids.cin && ids.cinHalo && ids.hud);
    const boxes = (await host.mirror.v2.regionBoxes(stream, tab)).map(b => b.id);
    assert.equal(boxes.includes(ids.v), true, 'playing 818x460 <video> must remain in regionBoxes');
    assert.equal(boxes.includes(ids.cin), false, 'non-blurred 910x460 pointer-events:none #cinematics canvas behind opaque #movie_player must be excluded from regionBoxes');
    assert.equal(boxes.includes(ids.cinHalo), false, 'non-blurred pointer-events:none backdrop canvas extending behind playing <video> must be excluded from regionBoxes');
    assert.equal(boxes.includes(ids.hud), true, 'pointer-events:none HUD canvas painting IN FRONT of <video> must remain in regionBoxes');
    const opaqueIds = (await host.mirror.v2.opaqueBoxes(stream.world, stream)).map(b => b.id);
    assert.equal(opaqueIds.includes(ids.cinHalo), true, 'backdrop canvas stays in opaqueBoxes for 1 Hz Mirror2 stills');
  },
  {},
));

test('row 1218 fix 7: already-admitted canvas lease retires when opaque player or <video> appears above it', () => mirrored(
  `<style>
    body{margin:0;background:#0f0f0f}
    #cinematics{position:fixed;left:0;top:40px;width:910px;height:460px;pointer-events:none;z-index:auto}
    #cinematics canvas{position:absolute;inset:0;width:100%;height:100%}
    #cinHalo{position:fixed;left:0;top:20px;width:960px;height:500px;pointer-events:none;z-index:auto}
    #movie_player{position:fixed;left:0;top:40px;width:910px;height:460px;background:#000;z-index:0;display:none}
    .html5-video-container{position:relative;z-index:10;width:100%;height:100%}
    #v{position:absolute;left:46px;top:0;width:818px;height:460px;display:block}
    #hud{position:absolute;left:46px;top:0;width:200px;height:80px;pointer-events:none;z-index:20}
  </style>
  <canvas id="cinHalo" width="160" height="90"></canvas>
  <div id="cinematics"><canvas id="cin" width="160" height="90"></canvas></div>
  <div id="movie_player">
    <div class="html5-video-container"><video id="v" muted autoplay playsinline></video></div>
    <canvas id="hud" width="200" height="80"></canvas>
  </div>
  <script>
    for (const [id, c] of [['cin', '#402060'], ['cinHalo', '#204060'], ['hud', '#22cc66']]) {
      const el = document.getElementById(id), g = el.getContext('2d'); g.fillStyle = c; g.fillRect(0, 0, el.width, el.height);
    }
    const src = document.createElement('canvas'); src.width = 400; src.height = 226;
    const sg = src.getContext('2d'); sg.fillStyle = '#08c'; sg.fillRect(0, 0, 400, 226);
    const v = document.getElementById('v'); v.srcObject = src.captureStream(30); v.play().catch(() => {});
  </script>`,
  async ({ next, evaluate, host, subscription_id, generation, tab_id }) => {
    const first = await next();
    await settle(200);
    const ready = await next();
    const stream = host.mirror.streams.get(subscription_id);
    const tab = host.tabs.get(tab_id);
    const ids = await host.mirror.v2.evaluate(stream.world, `(() => {
      const obs = ${stream.world.ref};
      return {
        cin: obs.idOfNode.call(document.getElementById('cin')),
        cinHalo: obs.idOfNode.call(document.getElementById('cinHalo')),
      };
    })()`);
    assert.ok(ids.cin && ids.cinHalo);
    // Before #movie_player appears, both canvases are admitted and can hold active region leases.
    const beforeBoxes = (await host.mirror.v2.regionBoxes(stream, tab)).map(b => b.id);
    assert.equal(beforeBoxes.includes(ids.cin), true, 'uncovered canvas admitted before player appears');
    assert.equal(beforeBoxes.includes(ids.cinHalo), true, 'uncovered halo canvas admitted before player appears');
    const target = region_id => ({
      mirror_subscription_id: subscription_id,
      document_id: tab.document_id,
      generation,
      sequence: ready.sequence || first.sequence,
      region_id,
    });
    const cinLease = await host.mirror.v2.regions.resolve(target(ids.cin), stream.scope);
    const haloLease = await host.mirror.v2.regions.resolve(target(ids.cinHalo), stream.scope);
    assert.equal(await cinLease.isCurrent(), true);
    assert.equal(await haloLease.isCurrent(), true);

    // Now reveal opaque #movie_player with playing <video> and front #hud above both canvases.
    await evaluate(`document.getElementById('movie_player').style.display = 'block'; true`);
    await settle(150);
    await next();
    const liveIds = await host.mirror.v2.evaluate(stream.world, `(() => {
      const obs = ${stream.world.ref};
      return {
        v: obs.idOfNode.call(document.getElementById('v')),
        hud: obs.idOfNode.call(document.getElementById('hud')),
      };
    })()`);
    assert.ok(liveIds.v && liveIds.hud);

    // Targeted regionBox must exclude both covered/backdrop canvases and keep <video> + front #hud alive.
    const cinAfter = await host.mirror.v2.regionBox(stream, tab, ids.cin);
    const haloAfter = await host.mirror.v2.regionBox(stream, tab, ids.cinHalo);
    const vAfter = await host.mirror.v2.regionBox(stream, tab, liveIds.v);
    const hudAfter = await host.mirror.v2.regionBox(stream, tab, liveIds.hud);
    assert.equal(cinAfter?.missing, 'excluded', 'opaque-covered canvas must fail targeted measureRegion');
    assert.equal(haloAfter?.missing, 'excluded', 'behind-video backdrop canvas must fail targeted measureRegion');
    assert.equal(vAfter?.box?.id, liveIds.v, 'playing <video> must stay valid in targeted measureRegion');
    assert.equal(hudAfter?.box?.id, liveIds.hud, 'front HUD canvas must stay valid in targeted measureRegion');

    // Active leases on the now-excluded canvases must retire on validation.
    assert.equal(await cinLease.isCurrent(), false, 'opaque-covered canvas lease must retire');
    assert.equal(await haloLease.isCurrent(), false, 'behind-video backdrop canvas lease must retire');
  },
  {},
));

test('MP-08/MP-10/MP-11: DOM hydration delta carries pending pruned stylesheets in the same packet instead of leaving new classes unstyled behind large deferred sheets', () => {
  const pad = (prefix, count) => Array.from({ length: count }, (_, i) => `.${prefix}-${i}{margin:${i % 7}px;padding:1px;border-color:#123456}`).join('\n');
  const bigCss1 = `/* big1 */\n${pad('b1', 4200)}\n`;
  const bigCss2 = `/* big2 */\n${pad('b2', 4200)}\n`;
  const tableCss = `/* table */\n${pad('tb', 800)}\n.commit-msg{display:block;height:20px;overflow:hidden;white-space:nowrap;text-overflow:ellipsis}\n`;
  return mirrored(
    `<link rel="stylesheet" href="http://localhost:PORT/big1.css">
    <link rel="stylesheet" href="http://localhost:PORT/big2.css">
    <link rel="stylesheet" href="http://localhost:PORT/table.css">
    <table><tbody><tr id="row-1"><td>adapters/rust</td><td id="cell-1"></td></tr></tbody></table>`,
    async ({ next, evaluate }) => {
      const snap = await next();
      assert.equal(snap.reset, true);
      // Confirm table.css was pruned on first paint (the .commit-msg rule had no matching element yet).
      const snapCssText = [...(snap.nodes ?? []), ...(snap.ops ?? [])].map(x => x.css || '').join('\n')
        + Object.values(snap.sheets ?? {}).join('\n');
      assert.equal(snapCssText.includes('.commit-msg'), false, 'pruned first-paint snapshot omits unused .commit-msg rule');

      // Hydrate the commit message cell (exact GitHub TR#folder-row-1 hydration pattern).
      await evaluate(`(() => {
        const span = document.createElement('span');
        span.className = 'commit-msg';
        span.textContent = 'Landing: UI feedback, Browser, accounts, security and layout fidelity fixes across views';
        document.getElementById('cell-1').appendChild(span);
        return true;
      })()`);

      // Wait for the packet carrying the hydrated .commit-msg node.
      let hydratedPkt = null;
      const seenCss = new Set();
      const collectCss = pkt => {
        for (const op of pkt.ops ?? []) if (op.op === 'css') seenCss.add(op.css ?? pkt.sheets?.[op.css_ref] ?? '');
        for (const v of Object.values(pkt.sheets ?? {})) seenCss.add(v);
      };
      collectCss(snap);
      for (let i = 0; i < 6 && !hydratedPkt; i++) {
        const pkt = await next(400);
        collectCss(pkt);
        const hasCommitMsg = (pkt.ops ?? []).some(op => op.op === 'children' && JSON.stringify(op.nodes).includes('commit-msg'));
        if (hasCommitMsg) hydratedPkt = pkt;
      }
      assert.ok(hydratedPkt, 'hydration delta must arrive');
      const allDeliveredCss = [...seenCss].join('\n');
      assert.equal(allDeliveredCss.includes('.commit-msg'), true, 'hydrated .commit-msg node must not arrive ahead of its pruned stylesheet');
    },
    {
      '/big1.css': { type: 'text/css', body: bigCss1 },
      '/big2.css': { type: 'text/css', body: bigCss2 },
      '/table.css': { type: 'text/css', body: tableCss },
    },
  );
});

test('MP-08/MP-10 protocol 629: scrolling ahead during viewport-first continuation prioritizes visible deferred sections and on-screen nearImages', () => mirrored(
  `<style>*{margin:0;box-sizing:border-box}section{height:500px;overflow:hidden}.grid{height:480px}.card{height:460px}</style>${Array.from({ length: 40 }, (_, i) => `<section id="s${i}"><div class="grid"><article class="card"><h3>Section ${i} Heading</h3>${'<p>Filler paragraph text for deferred chunking.</p>'.repeat(16)}</article></div></section>`).join('')}`,
  async ({ subscribe, evaluate }) => {
    const viewer = await subscribe({ viewport_first: true });
    const first = await viewer.next();
    assert.equal(first.reset, true);
    assert.equal(first.snapshot_viewport_complete, true);
    assert.equal(first.snapshot_complete, false);
    const hasText = (pkt, needle) => (pkt.ops ?? []).some(op => op.op === 'children' && (op.nodes ?? []).some(row => typeof row[3] === 'string' && row[3].includes(needle)));

    // Scroll straight to Section 35 (y = 17500) while continuation is still in flight.
    await evaluate('window.scrollTo(0, 17500); true');
    // Skip any pre-scroll continuation packet or scroll-only echo packet (scroll echoes go alone for one credit before continuation resumes);
    // the very first continuation packet with `children` ops at/after scroll y >= 17000 must deliver Section 35 immediately.
    const hasChildren = pkt => (pkt.ops ?? []).some(op => op.op === 'children');
    let pkt1 = await viewer.next(1000), sawScroll = (pkt1.scroll?.[1] ?? 0) >= 17000, guard0 = 0;
    while ((!sawScroll || !hasChildren(pkt1)) && !pkt1.snapshot_complete && guard0++ < 10) {
      pkt1 = await viewer.next(1000);
      if ((pkt1.scroll?.[1] ?? 0) >= 17000) sawScroll = true;
    }
    assert.equal(sawScroll, true, 'scroll packet must arrive before snapshot completes');
    assert.equal(hasText(pkt1, 'Section 35 Heading'), true, 'scrolled-to nested Section 35 content must arrive in the very first post-scroll continuation packet instead of waiting on off-screen sections or breadth-first re-deferral');

    let p = pkt1, guard = 0;
    while (!p.snapshot_complete && guard++ < 50) p = await viewer.next(500);
    assert.equal(p.snapshot_complete, true, 'all remaining deferred sections still complete cleanly');
  },
  {},
));

// Row 2134: the far rest of a long page. Its text rows, and how often the observer measured an element for them.
const farRest = async (viewer, packet, onPacket = () => {}) => {
  const seen = new Map(), take = rows => { for (const row of rows) if (row[2] === 0) seen.set(row[3], seen.size); };
  take(packet.nodes ?? []);
  for (let guard = 0; !packet.snapshot_complete && guard < 2000; guard++) {
    packet = await viewer.next(300); assert.notEqual(packet.reset, true, 'the copy does not start anew'); assert(!packet.fallback);
    for (const op of packet.ops) if (op.op === 'children') take(op.nodes);
    await onPacket(seen);
  }
  assert.equal(packet.snapshot_complete, true, 'the rest arrives whole');
  return seen;
};
test('row 2134: the far entries of a long list arrive without measuring every waiting one for each one sent', () => mirrored(
  `<h1>List</h1><ul>${Array.from({ length: 4000 }, (_, i) => `<li>entry ${i}</li>`).join('')}</ul>`, async ({ host, subscribe }) => {
    const viewer = await subscribe({ viewport_first: true }), first = await viewer.next();
    assert.equal(first.snapshot_viewport_complete, true); assert.equal(first.snapshot_complete, false, 'the far entries follow');
    const { connection, sessionId, contextId } = host.mirror.streams.get(viewer.subscription_id).world;
    const inWorld = async expression => { const reply = await connection.send('Runtime.evaluate', { contextId, expression, returnByValue: true }, sessionId); assert(!reply.exceptionDetails); return reply.result.value; };
    await inWorld(`{const read=Element.prototype.getBoundingClientRect;globalThis.__rects=0;Element.prototype.getBoundingClientRect=function(){globalThis.__rects++;return read.call(this)}};true`);
    const seen = await farRest(viewer, first), rects = await inWorld('__rects');
    assert.deepEqual([...seen.keys()].filter(text => /^entry \d+$/.test(text)), Array.from({ length: 4000 }, (_, i) => `entry ${i}`), 'every entry once, the nearest first');
    assert(rects < 4000 * 40, `measured ${rects} times for 4000 entries`);
  }));

test('row 2134: a pane scrolled while the far rest streams gets what it shows next', () => mirrored(
  `<style>*{margin:0}#pane{height:300px;overflow:auto}li{height:30px}</style><div id="pane"><ul>${Array.from({ length: 6000 }, (_, i) => `<li>entry ${i}</li>`).join('')}</ul></div>`, async ({ subscribe, evaluate }) => {
    const viewer = await subscribe({ viewport_first: true }), first = await viewer.next();
    assert.equal(first.snapshot_complete, false, 'the far entries follow');
    let before = null;
    const seen = await farRest(viewer, first, async seen => { if (before !== null) return; before = -1; await evaluate(`new Promise(done=>{const pane=document.getElementById('pane');pane.addEventListener('scroll',()=>setTimeout(()=>done(true),0),{once:true});pane.scrollTop=5000*30})`); before = seen.size; });
    assert(seen.get('entry 5005') >= before, 'the pane was scrolled before its entry was sent');
    assert(seen.get('entry 5005') - before < 600, `the shown entry came ${seen.get('entry 5005') - before} entries after the scroll`);
    assert.equal(seen.size >= 6000, true);
  }));

test('MP-08/MP-10/MP-11: decoded same-origin Shadow DOM <img> falls back to element pixel readback when response body is evicted and uncacheable, without leaking tainted cross-origin pixels', async () => {
  const rgba = (w, h, r, g, b) => {
    const buf = Buffer.alloc(w * h * 4);
    for (let i = 0; i < buf.length; i += 4) { buf[i] = r; buf[i + 1] = g; buf[i + 2] = b; buf[i + 3] = 255; }
    return Buffer.from(encodePng(w, h, buf), 'base64');
  };
  const adPng = rgba(32, 32, 0x22, 0x88, 0xee);
  const crossPng = rgba(32, 32, 0xee, 0x22, 0x44);
  const retinaPng = rgba(200, 100, 0x33, 0xaa, 0x55);
  let adHits = 0, crossHits = 0, retinaHits = 0;
  const routes = {
    '/pimg/ad.png': {
      type: 'image/png',
      headers: { 'Cache-Control': 'no-store' },
      referer: '/',
      denied: { type: 'text/html', body: '<p>forbidden</p>' },
      get binary() { adHits++; return adHits === 1 ? adPng : Buffer.from('gone'); },
    },
    '/cross-ad.png': {
      type: 'image/png',
      headers: { 'Cache-Control': 'no-store' },
      referer: '/',
      denied: { type: 'text/html', body: '<p>forbidden</p>' },
      get binary() { crossHits++; return crossHits === 1 ? crossPng : Buffer.from('gone'); },
    },
    '/pimg/retina.png': {
      type: 'image/png',
      headers: { 'Cache-Control': 'no-store' },
      referer: '/',
      denied: { type: 'text/html', body: '<p>forbidden</p>' },
      get binary() { retinaHits++; return retinaHits === 1 ? retinaPng : Buffer.from('gone'); },
    },
  };
  await mirrored(
    `<div id="host"></div>
    <img id="retina-2x" srcset="/pimg/retina.png 2x">
    <script>
      const root = document.getElementById('host').attachShadow({ mode: 'open' });
      const ad = document.createElement('img');
      ad.id = 'shadow-ad'; ad.width = 176; ad.height = 176; ad.src = '/pimg/ad.png';
      const cross = document.createElement('img');
      cross.id = 'cross-tainted'; cross.width = 64; cross.height = 64; cross.src = 'http://localhost:PORT/cross-ad.png';
      root.append(ad, cross);
    </script>`,
    async ({ evaluate, host, subscribe }) => {
      let bothLoaded = false;
      for (let i = 0; i < 80; i++) {
        bothLoaded = await evaluate(`(() => {
          const r = document.getElementById('host').shadowRoot;
          const imgs = [...r.querySelectorAll('img')];
          const ret = document.getElementById('retina-2x');
          return imgs.length === 2 && imgs.every(im => im.complete && im.naturalWidth === 32)
            && ret && ret.complete && ret.naturalWidth === 100 && ret.naturalHeight === 50;
        })()`);
        if (bothLoaded) break;
        await settle(25);
      }
      assert.equal(bothLoaded, true, 'fixture Shadow DOM images and 2x srcset image must decode in Chrome');
      // Simulate 8 MB BrowserResponseBodies eviction AND Page.getResourceContent miss on a fresh viewer subscription.
      host.browser.responseBodies.clear();
      const origSend = host.browser.connection.send.bind(host.browser.connection);
      host.browser.connection.send = async (method, params, sessionId, opts) => {
        if (method === 'Page.getResourceContent') throw Object.assign(new Error('No resource with given URL found'), { code: -32000 });
        return origSend(method, params, sessionId, opts);
      };
      const viewer = await subscribe();
      const snap = await viewer.next();
      const decodedNodes = rows(snap.nodes);
      const shadowAdNode = decodedNodes.find(n => n.attrs?.id === 'shadow-ad');
      const crossNode = decodedNodes.find(n => n.attrs?.id === 'cross-tainted');
      const retinaNode = decodedNodes.find(n => n.attrs?.id === 'retina-2x');
      assert.ok(shadowAdNode?.res, 'shadow DOM same-origin <img> must carry resource key');
      assert.ok(crossNode?.res, 'shadow DOM cross-origin <img> must carry resource key');
      assert.ok(retinaNode?.res, '2x srcset <img> must carry resource key');
      assert.equal(retinaNode.attrs?.['chariox-density'], '2', '2x srcset <img> must preserve chariox-density=2');
      const received = new Map();
      for (const r of snap.resources ?? []) received.set(r.key, r);
      for (let i = 0; i < 10 && (!received.has(shadowAdNode.res) || !received.has(retinaNode.res)); i++) {
        const pkt = await viewer.next(300);
        for (const r of pkt.resources ?? []) received.set(r.key, r);
      }
      const adRes = received.get(shadowAdNode.res);
      assert.ok(adRes, 'evicted same-origin Shadow DOM <img> must materialize via decoded pixel readback');
      assert.equal(adRes.mime_type, 'image/webp', 'pixel readback must travel as wire-safe image/webp');
      assert.ok(Buffer.from(adRes.data_base64, 'base64').length > 32, 'materialized webp bytes must be non-empty');
      assert.equal(received.has(crossNode.res), false, 'tainted cross-origin <img> must never leak pixels via canvas readback');
      const retinaRes = received.get(retinaNode.res);
      assert.ok(retinaRes, 'evicted 2x srcset <img> must materialize via decoded pixel readback');
      assert.equal(retinaRes.mime_type, 'image/webp');
      const dims = await evaluate(`(async b64 => {
        const bytes = Uint8Array.from(atob(b64), c => c.charCodeAt(0));
        const bm = await createImageBitmap(new Blob([bytes], { type: 'image/webp' }));
        const out = [bm.width, bm.height]; bm.close(); return out;
      })(${JSON.stringify(retinaRes.data_base64)})`);
      assert.deepEqual(dims, [200, 100], 'evicted 2x srcset <img> must encode raw 200x100 bitmap pixels, not density-halved 100x50');
    },
    routes,
  );
});

test('MP-08/MP-10 Row 1449: clamped root scroll_to preserves viewer target instead of snapping back on later packets, while real page scrolls still apply', () => mirrored(
  `<style>html,body{margin:0;padding:0}#tall{height:1213px;background:linear-gradient(#eee,#ccc)}</style><div id="tall"></div>`,
  async ({ next, input, evaluate }) => {
    const first = await next();
    assert.deepEqual(first.scroll, [0, 0]);
    let lastScroll = first.scroll;
    const take = async () => {
      const p = await next(2000);
      if (p.scroll) lastScroll = p.scroll;
      return p;
    };
    const dims = await evaluate(`({ maxY: Math.max(0, document.documentElement.scrollHeight - window.innerHeight) })`);
    assert.ok(dims.maxY > 100, `expected scrollable document, got maxY=${dims.maxY}`);

    // Viewer at DPR2 or different OS font metrics has a slightly taller bottom (maxY + 34.5px) than the DPR1 kernel.
    const viewerBottom = dims.maxY + 34.5;
    await input(first.sequence, { kind: 'scroll_to', node_id: null, x: 0, y: viewerBottom });
    const kernelAfterClamp = await evaluate(`window.scrollY`);
    assert.ok(Math.abs(kernelAfterClamp - dims.maxY) <= 1.5, `kernel clamped to maxY=${dims.maxY}, got ${kernelAfterClamp}`);

    // A later unrelated DOM delta must NOT echo the kernel's lower clamped scrollY and snap the viewer backwards.
    await evaluate(`document.getElementById('tall').setAttribute('data-tick', '1'); true`);
    const afterDelta = await take();
    assert.equal(lastScroll[1], viewerBottom, `expected packet scroll[1] to preserve viewer bottom ${viewerBottom}, got ${lastScroll[1]}`);

    // Subsequent unrelated deltas stay at viewerBottom without snapping back.
    await evaluate(`document.getElementById('tall').setAttribute('data-tick', '2'); true`);
    const afterSecond = await take();
    assert.equal(lastScroll[1], viewerBottom, `second delta must keep viewer bottom ${viewerBottom}, got ${lastScroll[1]}`);

    // A genuine page-initiated scroll (e.g. Back to top) still propagates immediately.
    await evaluate(`window.scrollTo(0, 0); true`);
    const afterPageScroll = await take();
    assert.equal(lastScroll[1], 0, `page-initiated scroll back to 0 must propagate, got ${lastScroll[1]}`);

    // Non-clamped scroll_to at a DPR2 half-pixel (e.g. 120.5) also preserves the viewer's half-pixel position.
    await input(afterPageScroll.sequence, { kind: 'scroll_to', node_id: null, x: 0, y: 120.5 });
    await evaluate(`document.getElementById('tall').setAttribute('data-tick', '3'); true`);
    await take();
    assert.equal(lastScroll[1], 120.5, `expected half-pixel scroll_to 120.5 to be preserved, got ${lastScroll[1]}`);
  },
  {},
));

test("Row 1449: opaque video Mirror2 still encodes as WebP at full DPR 2 resolution while transparent video stays lossless PNG", () => mirrored(
  `<style>body{margin:0;background:#111}#v{display:block;width:640px;height:360px;object-fit:fill}#a{display:block;width:160px;height:90px;object-fit:fill}</style>` +
  `<video id="v" autoplay muted playsinline></video>` +
  `<video id="a" src="/alpha.webm" autoplay muted loop playsinline></video>` +
  `<script>` +
  `const c=document.createElement('canvas');c.width=1280;c.height=720;const g=c.getContext('2d');` +
  `const d=g.createImageData(c.width,c.height);` +
  `for(let y=0;y<c.height;y++)for(let x=0;x<c.width;x++){const i=(y*c.width+x)*4;d.data[i]=(x*13+y*7+(x^y)*3)&255;d.data[i+1]=(y*11+x*5)&255;d.data[i+2]=((x*3)^(y*17))&255;d.data[i+3]=255;}` +
  `g.putImageData(d,0,0);` +
  `const v=document.getElementById('v');v.srcObject=c.captureStream(10);v.play().catch(()=>{});` +
  `</script>`,
  async ({ host, next, evaluate, subscription_id }) => {
    for (let i = 0; i < 20; i++) {
      const ready = await evaluate(`document.getElementById('v').readyState >= 2 && document.getElementById('v').videoWidth === 1280 && document.getElementById('a').readyState >= 2`);
      if (ready) break;
      await settle(100);
    }
    const stills = new Map();
    const first = await next(1200);
    for (const tile of first.tiles ?? []) stills.set(tile.node_id, tile);
    const stream = host.mirror.streams.get(subscription_id);
    const ids = await host.mirror.v2.evaluate(stream.world, `(() => ({ v: ${stream.world.ref}.idOfNode.call(document.getElementById('v')), a: ${stream.world.ref}.idOfNode.call(document.getElementById('a')) }))()`);
    assert.ok(ids.v && ids.a, "both videos must be observed");
    for (let i = 0; i < 8 && (!stills.has(ids.v) || !stills.has(ids.a)); i++) {
      for (const tile of (await next(1200)).tiles) stills.set(tile.node_id, tile);
    }
    const opaqueTile = stills.get(ids.v);
    const alphaTile = stills.get(ids.a);
    assert.ok(opaqueTile, "opaque video must produce a Mirror2 still");
    assert.ok(alphaTile, "transparent video must produce a Mirror2 still");
    const opaqueBytes = Buffer.from(opaqueTile.data_base64, "base64");
    assert.equal(opaqueBytes.subarray(0, 4).toString("ascii"), "RIFF", "opaque video still must encode as RIFF/WEBP");
    assert.equal(opaqueBytes.subarray(8, 12).toString("ascii"), "WEBP", "opaque video still must encode as RIFF/WEBP");
    assert.ok(opaqueTile.data_base64.length < 300_000, `opaque video WebP must stay well below 512 KB PNG budget (got ${opaqueTile.data_base64.length})`);
    const alphaBytes = Buffer.from(alphaTile.data_base64, "base64");
    assert.deepEqual([...alphaBytes.subarray(0, 8)], [137, 80, 78, 71, 13, 10, 26, 10], "transparent video still must stay lossless PNG");
    const decodedAlpha = decodePng(alphaTile.data_base64, 1);
    assert(decodedAlpha.pixels.every((v, i) => i % 4 !== 3 || v === 0), "transparent video PNG keeps alpha=0");
  },
  { "/alpha.webm": alphaWebm },
  { device_scale_factor: 2 },
  { ...process.env, CHARIOX_KERNEL_BROWSER_HEADLESS: "1" },
));

test('Row 1449: unknown HTML input type omits attrs.type instead of fabricating type=text while password keeps type=text', () => mirrored(
  `<style>
    input[type="text"] { border: 2px solid rgb(200, 0, 0); height: 60px; }
    .search { border: 0; height: 70px; }
  </style>
  <input id="q" type="query" class="search" value="mit">
  <input id="pw" type="password" value="secret">
  <input id="t" type="text" value="plain">
  <input id="bare" value="bare">`,
  async ({ next, evaluate }) => {
    const first = await next();
    const byId = new Map(rows(first.nodes).filter(r => r.tag === 'input').map(r => [r.attrs?.id, r]));
    assert.equal(byId.get('q')?.attrs?.type, undefined, 'unknown input type must omit attrs.type so input[type=text] does not falsely match');
    assert.equal(byId.get('q')?.form?.value, 'mit');
    assert.equal(byId.get('pw')?.attrs?.type, 'text', 'password input stays type=text so login form input[type=text] styling keeps working');
    assert.equal(byId.get('pw')?.form?.value, '••••••');
    assert.equal(byId.get('t')?.attrs?.type, 'text');
    assert.equal(byId.get('bare')?.attrs?.type, undefined);

    // Dynamic attribute mutation: text -> unknown type must clear type attribute rather than leaving type="text".
    await evaluate(`document.getElementById('t').setAttribute('type', 'query'); document.getElementById('q').setAttribute('type', 'text'); true`);
    // The page's own change is sent after its next frame: ask with a wait, as a viewer does.
    const delta = await next(1000);
    const attrOps = (delta.ops ?? []).filter(op => op.op === 'attr' && op.name === 'type');
    const tOp = attrOps.find(op => op.id === byId.get('t').id);
    const qOp = attrOps.find(op => op.id === byId.get('q').id);
    assert.equal(tOp?.value, null, 'mutating type="text" to unknown type="query" must emit null to remove type attribute');
    assert.equal(qOp?.value, 'text', 'mutating unknown type="query" to type="text" must emit "text"');
  },
  {},
));

test('Row 1449: <link rel="preload" as="style"> and alternate stylesheet links mirror when rel mutates to stylesheet (same-origin, cross-origin, shadow DOM, and deactivation)', () => mirrored(
  '<link id="pre" rel="preload" as="style" href="/async.css">' +
  '<link id="xpre" rel="preload" as="style" href="http://localhost:PORT/xasync.css">' +
  '<link id="alt" rel="alternate stylesheet" href="/theme.css">' +
  '<style>#later { z-index: 2; }</style>' +
  '<p id="target">hello</p><div id="host"></div>' +
  '<script>const r = document.getElementById("host").attachShadow({ mode: "open" }); r.innerHTML = \'<link id="spre" rel="preload" as="style" href="/shadow.css"><span class="sh">in-shadow</span>\';</script>',
  async ({ next, evaluate }) => {
    const first = await next();
    assert.equal(first.reset, true);
    const initialWire = JSON.stringify([first.nodes, first.ops]);
    assert.doesNotMatch(initialWire, /rgb\(11, 22, 33\)/, 'preloaded sheet must not apply before rel becomes stylesheet');
    assert.doesNotMatch(initialWire, /rgb\(44, 55, 66\)/, 'cross-origin preloaded sheet must not apply before rel becomes stylesheet');
    assert.doesNotMatch(initialWire, /rgb\(77, 88, 99\)/, 'alternate sheet must not apply before rel becomes stylesheet');
    assert.doesNotMatch(initialWire, /rgb\(12, 34, 56\)/, 'shadow preloaded sheet must not apply before rel becomes stylesheet');

    // Flip all four links to rel="stylesheet" (the standard Lighthouse preload onload pattern).
    await evaluate(`(() => {
      document.getElementById('pre').rel = 'stylesheet';
      document.getElementById('xpre').rel = 'stylesheet';
      document.getElementById('alt').rel = 'stylesheet';
      document.getElementById('host').shadowRoot.getElementById('spre').rel = 'stylesheet';
      return true;
    })()`);

    let seen = '';
    for (let i = 0; i < 16; i++) {
      const p = await next(400);
      seen += JSON.stringify([p.ops, p.sheets]);
      if (
        seen.includes('rgb(11, 22, 33)') &&
        seen.includes('rgb(44, 55, 66)') &&
        seen.includes('rgb(77, 88, 99)') &&
        seen.includes('rgb(12, 34, 56)')
      ) break;
    }
    assert.match(seen, /rgb\(11, 22, 33\)/, 'same-origin preload link must mirror CSS when rel flips to stylesheet');
    assert.match(seen, /rgb\(44, 55, 66\)/, 'cross-origin preload link must mirror CSS when rel flips to stylesheet');
    assert.match(seen, /rgb\(77, 88, 99\)/, 'alternate stylesheet link must mirror CSS when rel flips to stylesheet');
    assert.match(seen, /rgb\(12, 34, 56\)/, 'shadow DOM preload link must mirror CSS when rel flips to stylesheet');

    // Removing `stylesheet` from `rel` (e.g. back to `preload`) detaches `link.sheet` in Chrome and clears its mirrored CSS.
    await evaluate(`document.getElementById('alt').rel = 'preload'; true`);
    let cleared = false;
    for (let i = 0; i < 8 && !cleared; i++) {
      const p = await next(400);
      for (const op of p.ops) if (op.op === 'css' && op.css === '') cleared = true;
    }
    assert.equal(cleared, true, 'deactivating a stylesheet link back to preload must clear its mirrored CSS');
  },
  {
    '/async.css': { type: 'text/css', body: '#target { color: rgb(11, 22, 33); }' },
    '/xasync.css': { type: 'text/css', body: '#target { background-color: rgb(44, 55, 66); }' },
    '/theme.css': { type: 'text/css', body: '#target { border-color: rgb(77, 88, 99); }' },
    '/shadow.css': { type: 'text/css', body: '.sh { color: rgb(12, 34, 56); }' },
  },
));

test('Row 1449: sizes="auto" travels as the layout rule it is, also when a script sets or removes it', () => mirrored(
  '<img id="wp" loading="lazy" sizes="auto, 600px" src="/a.svg" width="668" height="375"><img id="fixed" loading="lazy" sizes="600px" src="/a.svg"><img id="later" loading="lazy" src="/a.svg" chariox-sizes="auto">', async ({ next, evaluate }) => {
    const images = rows((await next()).nodes).filter(row => row.tag === 'img'), ids = new Map(images.map(row => [row.id, row.attrs.id]));
    const sizes = Object.fromEntries(images.map(row => [row.attrs.id, row.attrs['chariox-sizes'] ?? null]));
    assert.deepEqual(sizes, { wp: 'auto,', fixed: null, later: null }, 'the start the selectors read; a page cannot write the inert name itself');
    await evaluate("document.querySelector('#wp').sizes = '300px'; document.querySelector('#later').sizes = 'auto'");
    for (let i = 0; i < 20 && (sizes.wp !== null || sizes.later === null); i++) for (const op of (await next(200)).ops) if (op.op === 'attr' && op.name === 'chariox-sizes') sizes[ids.get(op.id)] = op.value;
    assert.deepEqual(sizes, { wp: null, fixed: null, later: 'auto' });
  }, { '/a.svg': { type: 'image/svg+xml', body: '<svg xmlns="http://www.w3.org/2000/svg" width="1200" height="674"/>' } }));

test('Row 1449: sizes="auto" resolves DPR 2 candidates and chariox-density per HTML spec (eager fallback, case-insensitive AUTO, media-conditioned auto, border-box & transformed content-box)', () => mirrored(
  '<img id="eAuto" width="100" height="50" style="width:100px" sizes="auto, (max-width: 800px) 100vw, 400px" srcset="/e-100.svg 100w, /e-1280.svg 1280w, /e-2560.svg 2560w">' +
  '<img id="eBefore" width="100" height="50" style="width:100px" sizes="(min-width: 1px) 300px, auto" srcset="/p-100.svg 100w, /p-300.svg 300w, /p-600.svg 600w">' +
  '<img id="lUpper" loading="lazy" style="width:200px" sizes="AUTO, 600px" srcset="/u-200.svg 200w, /u-400.svg 400w, /u-1200.svg 1200w">' +
  '<img id="lSecond" loading="lazy" style="width:200px" sizes="(max-width: 1px) 100px, auto" srcset="/s-200.svg 200w, /s-400.svg 400w, /s-2560.svg 2560w">' +
  '<img id="lMedia" loading="lazy" style="width:200px" sizes="(min-width: 1px) auto, 500px" srcset="/m-200.svg 200w, /m-400.svg 400w, /m-500.svg 500w, /m-1000.svg 1000w">' +
  '<img id="lBbox" loading="lazy" style="width:200px;padding:40px;border:20px solid black;box-sizing:border-box" sizes="auto" srcset="/b-80.svg 80w, /b-160.svg 160w, /b-400.svg 400w">' +
  '<img id="lScale" loading="lazy" style="width:200px;transform:scale(0.5);padding:20px;border:10px solid black;box-sizing:content-box" sizes="auto" srcset="/t-200.svg 200w, /t-260.svg 260w, /t-400.svg 400w">',
  async ({ next, evaluate }) => {
    const innerWidth = await evaluate('window.innerWidth');
    const ids = ['eAuto', 'eBefore', 'lUpper', 'lSecond', 'lMedia', 'lBbox', 'lScale'];
    const expected = ids.map(id => [id, '0000ff', id === 'eAuto' ? String(2560 / innerWidth) : '2']);
    assert.deepEqual(await settleImages(next, imageViews(await next(), ids), expected), expected);
  },
  {
    '/e-100.svg': SVG('111111'), '/e-1280.svg': SVG('ff0000'), '/e-2560.svg': SVG('0000ff'),
    '/p-100.svg': SVG('111111'), '/p-300.svg': SVG('ff0000'), '/p-600.svg': SVG('0000ff'),
    '/u-200.svg': SVG('ff0000'), '/u-400.svg': SVG('0000ff'), '/u-1200.svg': SVG('222222'),
    '/s-200.svg': SVG('ff0000'), '/s-400.svg': SVG('0000ff'), '/s-2560.svg': SVG('222222'),
    '/m-200.svg': SVG('111111'), '/m-400.svg': SVG('222222'), '/m-500.svg': SVG('ff0000'), '/m-1000.svg': SVG('0000ff'),
    '/b-80.svg': SVG('ff0000'), '/b-160.svg': SVG('0000ff'), '/b-400.svg': SVG('222222'),
    '/t-200.svg': SVG('ff0000'), '/t-260.svg': SVG('222222'), '/t-400.svg': SVG('0000ff'),
  },
  { device_scale_factor: 2 },
));

test('Row 1449: SVG <image> inside <defs>/<pattern>/<symbol>/<mask> streams bytes when its <svg> is near or a 0x0 shared def bank (and defers when its <svg> is far off-screen)', () => mirrored(
  '<svg width="0" height="0" style="position:absolute"><defs><symbol id="sharedSym" viewBox="0 0 40 40"><image id="symImg" href="/sym.svg" width="40" height="40"/></symbol></defs></svg>' +
  '<svg id="visSvg" width="80" height="80"><defs><pattern id="pat" width="1" height="1" patternContentUnits="objectBoundingBox"><image id="patImg" href="/pat.svg" width="1" height="1"/></pattern></defs><circle cx="40" cy="40" r="35" fill="url(#pat)"/></svg>' +
  '<svg width="40" height="40"><use href="#sharedSym" width="40" height="40"/></svg>' +
  '<div style="height:5000px"></div>' +
  '<img src="/sym.svg" width="40" height="40">' +
  '<svg id="farSvg" width="80" height="80"><defs><mask id="farMask"><image id="farImg" href="/far.svg" width="80" height="80"/></mask></defs><rect width="80" height="80" fill="red" mask="url(#farMask)"/></svg>',
  async ({ next, evaluate }) => {
    const delivered = new Set();
    const collect = pkt => {
      for (const r of pkt.resources ?? []) {
        const fill = /fill="#(\w+)"/.exec(Buffer.from(r.data_base64 ?? '', 'base64').toString())?.[1];
        if (fill) delivered.add(fill);
      }
    };
    collect(await next());
    for (let i = 0; i < 8 && !(delivered.has('00aa00') && delivered.has('0000ff')); i++) collect(await next(300));
    assert.ok(delivered.has('00aa00'), `visible <svg><defs><pattern><image> must stream bytes (got ${[...delivered]})`);
    assert.ok(delivered.has('0000ff'), `0x0 shared <svg><defs><symbol><image> must stream bytes (got ${[...delivered]})`);
    assert.ok(!delivered.has('ff0000'), `far off-screen <svg><defs><mask><image> must stay deferred before scrolling (got ${[...delivered]})`);

    await evaluate('window.scrollTo(0, 5000); true');
    for (let i = 0; i < 8 && !delivered.has('ff0000'); i++) collect(await next(300));
    assert.ok(delivered.has('ff0000'), `scrolling to off-screen <svg><defs><mask><image> must stream its bytes (got ${[...delivered]})`);
  },
  {
    '/pat.svg': SVG('00aa00'),
    '/sym.svg': SVG('0000ff'),
    '/far.svg': SVG('ff0000'),
  },
));

test('Row 1449: <input type="image" src="..."> streams its image resource on snapshot, src mutation, removal, empty src, and type switch', () => mirrored(
  '<input id="btn" type="image" src="/go.svg" width="40" height="20" alt="Go">' +
  '<input id="empty" type="image" src="" alt="Empty">' +
  '<input id="flip" type="text" src="/go2.svg">',
  async ({ next, evaluate }) => {
    const first = await next();
    const byId = new Map(rows(first.nodes).filter(r => r.tag === 'input' && r.attrs?.id).map(r => [r.attrs.id, r]));
    const delivered = new Map();
    const recordRes = pkt => {
      for (const r of pkt.resources ?? []) {
        const fill = /fill="#(\w+)"/.exec(Buffer.from(r.data_base64 ?? '', 'base64').toString())?.[1];
        if (fill) delivered.set(r.key, fill);
      }
      for (const op of pkt.ops ?? []) {
        if (op.op === 'children') {
          for (const row of rows(op.nodes ?? [])) if (row.tag === 'input' && row.attrs?.id) byId.set(row.attrs.id, row);
        }
        if (op.op === 'res') {
          for (const row of byId.values()) if (row.id === op.id) row.res = op.res;
        }
      }
    };
    recordRes(first);
    for (let i = 0; i < 8 && delivered.get(byId.get('btn')?.res) !== '00aa00'; i++) recordRes(await next(300));
    assert.equal(delivered.get(byId.get('btn')?.res), '00aa00', '<input type="image" src="/go.svg"> must stream /go.svg bytes');
    assert.equal(byId.get('empty')?.res ?? null, null, '<input type="image" src=""> must not set res');
    assert.equal(byId.get('flip')?.res ?? null, null, '<input type="text" src="..."> must not set res');

    await evaluate("document.getElementById('btn').setAttribute('src', '/go2.svg'); true");
    for (let i = 0; i < 8 && delivered.get(byId.get('btn')?.res) !== '0000ff'; i++) recordRes(await next(300));
    assert.equal(delivered.get(byId.get('btn')?.res), '0000ff', 'mutating src on <input type="image"> must stream new bytes');

    await evaluate("document.getElementById('btn').removeAttribute('src'); document.getElementById('flip').setAttribute('type', 'image'); true");
    for (let i = 0; i < 8 && (byId.get('btn')?.res !== null || delivered.get(byId.get('flip')?.res) !== '0000ff'); i++) recordRes(await next(300));
    assert.equal(byId.get('btn')?.res ?? null, null, 'removing src from <input type="image"> must clear res');
    assert.equal(delivered.get(byId.get('flip')?.res), '0000ff', 'switching <input type="text"> to type="image" must emit res and stream bytes');
  },
  {
    '/go.svg': SVG('00aa00'),
    '/go2.svg': SVG('0000ff'),
  },
));

test('Row 1449: ICO, BMP, and data:image/avif|x-icon|bmp images transcode/sniff and stream cleanly instead of dropping', () => {
  // Build a real 4x4 ICO containing an embedded PNG payload and a real 4x4 24-bit BMP.
  const pngBytes = Buffer.from(encodePng(4, 4, Buffer.alloc(4 * 4 * 4, 200)), 'base64');
  const icoHeader = Buffer.alloc(22);
  icoHeader.writeUInt16LE(0, 0); icoHeader.writeUInt16LE(1, 2); icoHeader.writeUInt16LE(1, 4);
  icoHeader[6] = 4; icoHeader[7] = 4; icoHeader.writeUInt16LE(1, 10); icoHeader.writeUInt16LE(32, 12);
  icoHeader.writeUInt32LE(pngBytes.length, 14); icoHeader.writeUInt32LE(22, 18);
  const icoBytes = Buffer.concat([icoHeader, pngBytes]);

  const bmpHeader = Buffer.alloc(54);
  bmpHeader.write('BM', 0, 'ascii');
  bmpHeader.writeUInt32LE(54 + 4 * 12, 2);
  bmpHeader.writeUInt32LE(54, 10);
  bmpHeader.writeUInt32LE(40, 14);
  bmpHeader.writeInt32LE(4, 18); bmpHeader.writeInt32LE(4, 22);
  bmpHeader.writeUInt16LE(1, 26); bmpHeader.writeUInt16LE(24, 28);
  bmpHeader.writeUInt32LE(4 * 12, 34);
  const bmpBytes = Buffer.concat([bmpHeader, Buffer.alloc(4 * 12, 0x77)]);

  // Valid ISOBMFF ftyp box with major brand 'mif1' and compatible brand 'avif'.
  const avifStub = Buffer.alloc(24);
  avifStub.writeUInt32BE(24, 0);
  avifStub.write('ftypmif1', 4, 'ascii');
  avifStub.write('mif1avif', 16, 'ascii');

  return mirrored(
    `<img id="httpIco" src="/fav.ico" width="16" height="16">` +
    `<img id="httpBmp" src="/tile.bmp" width="16" height="16">` +
    `<img id="dataIco" src="data:image/x-icon;base64,${icoBytes.toString('base64')}" width="16" height="16">` +
    `<img id="dataAvif" src="data:image/avif;base64,${avifStub.toString('base64')}" width="16" height="16">`,
    async ({ next }) => {
      const first = await next();
      const byId = new Map(rows(first.nodes).filter(r => r.tag === 'img' && r.attrs?.id).map(r => [r.attrs.id, r]));
      const delivered = new Map();
      const collect = pkt => {
        for (const r of pkt.resources ?? []) delivered.set(r.key, r.mime_type);
      };
      collect(first);
      const ready = () => ['httpIco', 'httpBmp', 'dataIco', 'dataAvif'].every(id => delivered.has(byId.get(id)?.res));
      for (let i = 0; i < 10 && !ready(); i++) collect(await next(300));
      assert.equal(delivered.get(byId.get('httpIco')?.res), 'image/webp', 'HTTP .ico must transcode to wire-safe image/webp');
      assert.equal(delivered.get(byId.get('httpBmp')?.res), 'image/webp', 'HTTP .bmp must transcode to wire-safe image/webp');
      assert.equal(delivered.get(byId.get('dataIco')?.res), 'image/webp', 'data:image/x-icon must transcode to wire-safe image/webp');
      assert.equal(delivered.get(byId.get('dataAvif')?.res), 'image/avif', 'data:image/avif (ftypmif1+avif) must sniff and stream as image/avif');
    },
    {
      '/fav.ico': { type: 'image/x-icon', binary: icoBytes },
      '/tile.bmp': { type: 'image/bmp', binary: bmpBytes },
    },
  );
});

test('Row 1449: morph() rebinds imageNodes for loaded()/loadedCount() and resets stale scroll offsets to [0, 0]', () => mirrored(
  `<div id="host"><img id="pic" src="/a.svg" width="20" height="20"><div id="scroller" style="overflow:auto;height:60px;width:120px"><div style="height:400px">item</div></div></div>`,
  async ({ next, evaluate, host, subscription_id }) => {
    const first = await next();
    const idOf = attrId => elements(first).find(([, , attrs]) => attrs.id === attrId)?.[0];
    const picId = idOf('pic'), scrollerId = idOf('scroller');
    assert(picId && scrollerId, 'initial img and scroller mirrored');

    // Scroll #scroller down so both Chrome and viewer hold a non-zero scrollTop.
    await evaluate(`document.getElementById('scroller').scrollTop = 180; true`);
    let sawScroll = false;
    for (let i = 0; i < 15 && !sawScroll; i++) {
      const p = await next(300).catch(() => null);
      if (p?.ops?.some(op => op.op === 'scroll' && op.id === scrollerId && op.scroll[1] === 180)) sawScroll = true;
    }
    assert(sawScroll, 'initial non-zero scroll op arrived');

    // Rebuild #host via innerHTML so morph() reuses both picId and scrollerId.
    // A data: image produces no Resource Timing entry, so loaded() only sees it via imageNodes.
    const dataSvg = 'data:image/svg+xml;base64,' + Buffer.from('<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20"><rect width="20" height="20" fill="blue"/></svg>').toString('base64');
    await evaluate(`(() => {
      document.getElementById('host').innerHTML =
        '<img id="pic" src=${JSON.stringify(dataSvg)} width="20" height="20">' +
        '<div id="scroller" style="overflow:auto;height:60px;width:120px"><div style="height:400px">fresh</div></div>';
      return true;
    })()`);

    let resKey = null, resetScroll = null;
    for (let i = 0; i < 12 && (!resKey || !resetScroll); i++) {
      const p = await next(300).catch(() => null);
      if (!p) continue;
      for (const op of p.ops ?? []) {
        if (op.op === 'res' && op.id === picId && op.res) resKey = op.res;
        if (op.op === 'scroll' && op.id === scrollerId) resetScroll = op.scroll;
      }
    }
    assert(resKey, 'morphed <img> emitted a new resource key');
    assert.deepEqual(resetScroll, [0, 0], 'morphed scroller must reset viewer scroll offset back to [0, 0]');

    // Wait for morphed <img> to be complete in Chrome, then verify observer.loaded() recognizes the morphed <img>.
    for (let i = 0; i < 30; i++) {
      if (await evaluate(`(() => { const i = document.getElementById('pic'); return i?.complete && i.naturalWidth > 0; })()`)) break;
      await settle(25);
    }
    const stream = host.mirror.streams.get(subscription_id);
    const loadedKeys = await host.mirror.v2.evaluate(stream.world, `${stream.world.ref}.loaded()`);
    assert(loadedKeys.includes(resKey), `observer.loaded() must include morphed <img> key ${resKey} (got ${JSON.stringify(loadedKeys)})`);
  },
  {
    '/a.svg': { type: 'image/svg+xml', body: '<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20"><rect width="20" height="20" fill="red"/></svg>' },
  },
));

test('Row 1449: viewport-first snapshot walks off-screen/hidden SVG paint servers and clips/masks/filters without <defs>', () => mirrored(
  `<style>body{margin:0}.spacer{height:2400px}</style>
   <svg width="100" height="100"><rect width="100" height="100" fill="url(#g1)" clip-path="url(#c1)" mask="url(#m1)" filter="url(#f1)"/></svg>
   <div class="spacer"></div>
   <div id="hidden-defs" style="display:none">
     <svg>
       <linearGradient id="g1"><stop offset="0%" stop-color="red"/></linearGradient>
       <radialGradient id="g2"><stop offset="0%" stop-color="blue"/></radialGradient>
       <clipPath id="c1"><rect width="50" height="50"/></clipPath>
       <mask id="m1"><rect width="100" height="100" fill="white"/></mask>
       <filter id="f1"><feGaussianBlur stdDeviation="2"/></filter>
       <pattern id="p1" width="10" height="10"><rect width="5" height="5"/></pattern>
       <marker id="k1" markerWidth="4" markerHeight="4"><path d="M0,0 L4,2 L0,4 Z"/></marker>
     </svg>
     <div id="still-deferred" style="display:none"><p>offscreen sibling</p></div>
   </div>`,
  async ({ subscribe }) => {
    const viewer = await subscribe({ viewport_first: true });
    const first = await viewer.next();
    assert.equal(first.reset, true);
    assert.equal(first.snapshot_viewport_complete, true);
    const rows = viewportRows(first.nodes);
    for (const defId of ['g1', 'g2', 'c1', 'm1', 'f1', 'p1', 'k1']) {
      assert(rows.some(r => r.attrs.id === defId), `first-paint viewport snapshot must include SVG definition #${defId}`);
    }
    const sibling = rows.find(r => r.attrs.id === 'still-deferred');
    assert(sibling?.extra.deferred, 'unrelated hidden sibling must remain deferred');
  },
  {},
));

test('Row 1449: nativeAbsentFonts discovers absent font families declared inside open and nested Shadow DOM trees', () => mirrored(
  `<div id="host"></div>
   <script>
     const outer = document.getElementById('host').attachShadow({ mode: 'open' });
     outer.innerHTML = '<style>.s1{font-family:"CharioxMissingOuterFont",sans-serif}</style><p class="s1">outer</p><div id="inner-host"></div>';
     const inner = outer.getElementById('inner-host').attachShadow({ mode: 'open' });
     inner.innerHTML = '<style>.s2{font-family:"CharioxMissingInnerFont",serif}</style><span class="s2">inner</span>';
   </script>`,
  async ({ subscribe }) => {
    const viewer = await subscribe({ font_requirements: true, font_absent: true });
    let absent = [];
    for (let i = 0; i < 20; i++) {
      const p = await viewer.next(300).catch(() => null);
      if (!p) continue;
      for (const op of p.ops ?? []) {
        if (op.op === 'fonts' && Array.isArray(op.absent)) absent = op.absent;
      }
      if (absent.includes('charioxmissingouterfont') && absent.includes('charioxmissinginnerfont')) break;
    }
    assert(absent.includes('charioxmissingouterfont'), `absent fonts must include open-shadow family (got ${JSON.stringify(absent)})`);
    assert(absent.includes('charioxmissinginnerfont'), `absent fonts must include nested-shadow family (got ${JSON.stringify(absent)})`);
  },
  {},
));

test('Row 1449: drain() immediately syncs programmatic value writes on focused inputs inside same-origin iframes', () => mirrored(
  `<iframe id="f" src="/child"></iframe><span id="tick">0</span>`,
  async ({ next, evaluate }) => {
    const snap = await next();
    const inputId = elements(snap).find(([, tag, attrs]) => tag === 'input' && attrs.id === 'fi')?.[0];
    assert(inputId, 'child iframe input mirrored');
    await evaluate(`(() => {
      const f = document.getElementById('f');
      const inp = f.contentDocument.getElementById('fi');
      inp.focus();
      return true;
    })()`);
    // Wait for focus packet to settle (well under the 2000 ms rotating form scan).
    let focused = false;
    for (let i = 0; i < 10 && !focused; i++) {
      const p = await next(300).catch(() => null);
      if (p?.focused === inputId) focused = true;
    }
    assert(focused, 'iframe input reported as focused');

    // Programmatically update value without an input event, alongside a DOM tick so drain() runs immediately.
    await evaluate(`(() => {
      document.getElementById('f').contentDocument.getElementById('fi').value = 'programmatic-45';
      document.getElementById('tick').textContent = '1';
      return true;
    })()`);
    const delta = await next(500);
    const formOp = (delta.ops ?? []).find(op => op.op === 'form' && op.id === inputId);
    assert.equal(formOp?.form?.value, 'programmatic-45', `same-drain form op must sync programmatic value inside same-origin iframe (ops: ${JSON.stringify(delta.ops)})`);
  },
  {
    '/child': { type: 'text/html', body: '<!doctype html><input id="fi" value="init">' },
  },
));

test('Row 1449: a later 503 response for an image URL never overwrites the valid 200 body in BrowserResponseBodies', () => mirrored(
  `<div id="slot"></div>`,
  async ({ next, evaluate }) => {
    await next();
    // Load the image off-DOM (200 no-store), then hit the same URL with a 503 no-store error,
    // and only then append the decoded <img> so materializeWorld reads from BrowserResponseBodies.
    const status = await evaluate(`(async () => {
      const img = new Image();
      img.width = 24; img.height = 24;
      await new Promise((resolve, reject) => { img.onload = resolve; img.onerror = reject; img.src = '/hero.svg'; });
      const res = await fetch('/hero.svg', { cache: 'no-store' });
      await res.text();
      const errStatus = res.status;
      document.getElementById('slot').appendChild(img);
      return errStatus;
    })()`);
    assert.equal(status, 503);
    const delivered = [];
    for (let i = 0; i < 12; i++) {
      const p = await next(400).catch(() => null);
      if (!p) continue;
      delivered.push(...(p.resources ?? []));
      if (delivered.some(r => Buffer.from(r.data_base64, 'base64').toString('utf8').includes('#112233'))) break;
    }
    assert(
      delivered.some(r => Buffer.from(r.data_base64, 'base64').toString('utf8').includes('#112233')),
      `valid 200 SVG body must still be delivered after later 503 response (got ${delivered.length} resources)`,
    );
  },
  (() => {
    let hits = 0;
    return {
      '/hero.svg': () => (++hits === 1
        ? { status: 200, type: 'image/svg+xml', headers: { 'Cache-Control': 'no-store' }, body: '<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24"><rect width="24" height="24" fill="#112233"/></svg>' }
        : { status: 503, type: 'text/html', headers: { 'Cache-Control': 'no-store' }, body: '<html>503 rate limited</html>' }),
    };
  })(),
));

test('Row 1449: regionShape clips position:fixed tiles inside fixed-containing-block overflow ancestors', () => mirrored(
  `<style>*{margin:0;box-sizing:border-box}
    .card{position:absolute;width:120px;height:60px;overflow:hidden}
    #wc{left:20px;top:20px;will-change:transform}
    #tr{left:20px;top:120px;translate:0px 0px}
    #plain{left:20px;top:220px;position:relative}
    #popWrap{left:20px;top:380px;width:60px;height:40px;transform:translate(0)}
    #pop{inset:auto;left:20px;top:380px;width:140px;height:80px;padding:0;border:0;overflow:hidden}
    canvas{position:fixed;width:240px;height:140px}
    #cWc{left:0;top:0}
    #cTr{left:0;top:0}
    #cPlain{left:20px;top:220px}
    #cPopFix{left:300px;top:380px;width:200px;height:90px}
    #cPopIn{position:static;display:block;width:200px;height:120px}
  </style>
  <div id="wc" class="card"><canvas id="cWc" width="240" height="140"></canvas></div>
  <div id="tr" class="card"><canvas id="cTr" width="240" height="140"></canvas></div>
  <div id="plain" class="card"><canvas id="cPlain" width="240" height="140"></canvas></div>
  <div id="popWrap" class="card">
    <div id="pop" popover="manual">
      <canvas id="cPopFix" width="200" height="90"></canvas>
      <canvas id="cPopIn" width="200" height="120"></canvas>
    </div>
  </div>
  <script>
    document.getElementById('pop').showPopover();
    for (const c of document.querySelectorAll('canvas')) { const x = c.getContext('2d'); x.fillStyle = '#336699'; x.fillRect(0, 0, c.width, c.height); }
  </script>`,
  async ({ next, host, subscription_id }) => {
    await next();
    const stream = host.mirror.streams.get(subscription_id);
    const shapes = await host.mirror.v2.evaluate(stream.world, `(() => {
      const obs = ${stream.world.ref};
      return {
        wc: [...obs.regionShape(obs.idOfNode.call(document.getElementById('cWc'))).clip],
        tr: [...obs.regionShape(obs.idOfNode.call(document.getElementById('cTr'))).clip],
        plain: [...obs.regionShape(obs.idOfNode.call(document.getElementById('cPlain'))).clip],
        popFix: [...obs.regionShape(obs.idOfNode.call(document.getElementById('cPopFix'))).clip],
        popIn: [...obs.regionShape(obs.idOfNode.call(document.getElementById('cPopIn'))).clip],
      };
    })()`);
    assert.deepEqual(shapes.wc, [20, 20, 120, 60], 'will-change:transform overflow:hidden must clip position:fixed canvas');
    assert.deepEqual(shapes.tr, [20, 120, 120, 60], 'translate overflow:hidden must clip position:fixed canvas');
    assert.deepEqual(shapes.plain, [20, 220, 240, 140], 'plain position:relative overflow:hidden must NOT clip position:fixed canvas');
    assert.deepEqual(shapes.popFix, [300, 380, 200, 90], 'position:fixed canvas inside open popover must escape outer transformed overflow:hidden wrapper');
    assert.deepEqual(shapes.popIn, [20, 380, 140, 80], 'in-flow canvas inside open popover must clip to popover box, not smaller outer wrapper');
  },
  {},
));

test('Row 1449: opaqueBoxes includes iframe padding in topBox and keeps cross-realm shadow fullscreen tiles visible', () => mirrored(
  `<style>*{margin:0;box-sizing:content-box}iframe{position:absolute;left:20px;top:30px;width:240px;height:160px;border:4px solid #333;padding:24px 0 0 32px}</style>
   <iframe id="child" src="/child.html"></iframe>`,
  async ({ next, host, subscription_id }) => {
    await next();
    const stream = host.mirror.streams.get(subscription_id);
    const out = await host.mirror.v2.evaluate(stream.world, `(() => {
      const obs = ${stream.world.ref};
      const frame = document.getElementById('child');
      const childDoc = frame.contentDocument;
      const hostEl = childDoc.getElementById('host');
      const srCanvas = hostEl.shadowRoot.getElementById('cShadow');
      const boxesBefore = obs.opaqueBoxes();
      const shadowId = obs.idOfNode.call(srCanvas);
      const beforeEntry = boxesBefore.find(b => b.id === shadowId);
      // Simulate childDoc.fullscreenElement === hostEl (same-origin iframe fullscreen host whose
      // canvas lives inside childDoc's ShadowRoot — a different realm's ShadowRoot!).
      Object.defineProperty(childDoc, 'fullscreenElement', { configurable: true, get: () => hostEl });
      const boxesDuringFs = obs.opaqueBoxes();
      const keptDuringFs = boxesDuringFs.some(b => b.id === shadowId);
      return { beforeBox: beforeEntry?.box ?? null, keptDuringFs };
    })()`);
    // iframe left(20) + border(4) + paddingLeft(32) + canvas left(10) = 66
    // iframe top(30) + border(4) + paddingTop(24) + canvas top(12) = 70
    assert.deepEqual(out.beforeBox, [66, 70, 80, 50], 'topBox must include iframe paddingLeft and paddingTop');
    assert.equal(out.keptDuringFs, true, 'canvas inside same-origin iframe ShadowRoot must not be fullscreen-occluded when its shadow host is fullscreenElement');
  },
  {
    '/child.html': {
      type: 'text/html',
      body: `<!doctype html><style>*{margin:0}</style><div id="host"></div><script>
        const host = document.getElementById('host');
        const sr = host.attachShadow({ mode: 'open' });
        sr.innerHTML = '<canvas id="cShadow" width="80" height="50" style="position:absolute;left:10px;top:12px;width:80px;height:50px"></canvas>';
        const c = sr.getElementById('cShadow');
        const ctx = c.getContext('2d'); ctx.fillStyle = '#228855'; ctx.fillRect(0, 0, 80, 50);
      </script>`,
    },
  },
));

test('Row 1449: distorted() flags CSS mask-image on video or ancestor to match viewer compositing()', () => mirrored(
  `<style>*{margin:0}
    video{display:block;width:160px;height:90px}
    #masked{mask-image:linear-gradient(black,transparent);-webkit-mask-image:linear-gradient(black,transparent)}
    #wrap{mask-image:linear-gradient(90deg,black,transparent);-webkit-mask-image:linear-gradient(90deg,black,transparent)}
  </style>
  <video id="masked" controls width="160" height="90"></video>
  <div id="wrap"><video id="child" controls width="160" height="90"></video></div>
  <video id="plain" controls width="160" height="90"></video>`,
  async ({ next, host, subscription_id }) => {
    await next();
    const stream = host.mirror.streams.get(subscription_id);
    const out = await host.mirror.v2.evaluate(stream.world, `(() => {
      const obs = ${stream.world.ref};
      return {
        masked: obs.regionShape(obs.idOfNode.call(document.getElementById('masked'))).distorted,
        child: obs.regionShape(obs.idOfNode.call(document.getElementById('child'))).distorted,
        plain: obs.regionShape(obs.idOfNode.call(document.getElementById('plain'))).distorted,
      };
    })()`);
    assert.equal(out.masked, 'mask', 'masked <video> must report distorted=mask');
    assert.equal(out.child, 'mask_ancestor', '<video> inside masked ancestor must report distorted=mask_ancestor');
    assert.equal(out.plain, false, 'unmasked <video> must stay distorted=false');
  },
  {},
));

test('Row 1449: right-click context menu resolves slotted Shadow DOM links/editables and SVG <a href>', () => mirrored(
  `<style>*{margin:0}span{display:inline-block;width:120px;height:28px}</style>
  <div id="linkHost"><span id="slottedLink">Article title</span></div>
  <div id="editHost"><span id="slottedEdit">Editable text</span></div>
  <svg width="120" height="30" style="display:block"><a href="/svg-article"><rect id="svgBox" width="120" height="30" fill="#224466"/></a></svg>
  <script>
    const lh = document.getElementById('linkHost').attachShadow({ mode: 'open' });
    lh.innerHTML = '<a href="/slotted-article" style="display:block"><slot></slot></a>';
    const eh = document.getElementById('editHost').attachShadow({ mode: 'open' });
    eh.innerHTML = '<div contenteditable="true" style="display:block"><slot></slot></div>';
  </script>`,
  async ({ next, evaluate, input }) => {
    const snapshot = await next(600);
    const all = elements(snapshot);
    const byId = id => all.find(([, , attrs]) => attrs.id === id)?.[0];
    const linkId = byId('slottedLink'), editId = byId('slottedEdit'), svgId = byId('svgBox');
    assert(linkId && editId && svgId, `expected targets mirrored: ${JSON.stringify({ linkId, editId, svgId })}`);
    const origin = await evaluate('location.origin');

    const onSlottedLink = await input(snapshot.sequence, { kind: 'click', node_id: linkId, x: 10, y: 10, button: 'right' });
    assert.equal(onSlottedLink.context_menu?.link_url, `${origin}/slotted-article`, 'slotted link inside Shadow DOM must resolve link_url');

    const onSvgLink = await input(snapshot.sequence, { kind: 'click', node_id: svgId, x: 10, y: 10, button: 'right' });
    assert.equal(onSvgLink.context_menu?.link_url, `${origin}/svg-article`, 'SVG <a href> must resolve link_url');

    const onSlottedEdit = await input(snapshot.sequence, { kind: 'click', node_id: editId, x: 10, y: 10, button: 'right' });
    assert.equal(onSlottedEdit.context_menu?.editable, true, 'slotted element inside Shadow DOM contenteditable must report editable=true');
  },
  {},
));

test('Row 1449: elementPixels respects object-fit none/scale-down, object-position, and letterbox opacity', () => mirrored(
  `<style>*{margin:0;box-sizing:border-box}
    canvas{display:block;width:120px;height:60px}
    #cPos{object-fit:cover;object-position:0% 0%}
    #cScaleDown{object-fit:scale-down;object-position:0% 0%}
    #cNone{object-fit:none;object-position:10px 5px}
  </style>
  <canvas id="cPos" width="120" height="120"></canvas>
  <canvas id="cScaleDown" width="20" height="20"></canvas>
  <canvas id="cNone" width="20" height="20"></canvas>
  <script>
    // #cPos (120x120 in 120x60 cover): top half red (#ff0000), bottom half blue (#0000ff).
    // With object-position: 0% 0%, the 120x60 still must be ALL RED (centered would mix red+blue!).
    const p = document.getElementById('cPos').getContext('2d');
    p.fillStyle = '#ff0000'; p.fillRect(0, 0, 120, 60);
    p.fillStyle = '#0000ff'; p.fillRect(0, 60, 120, 60);
    for (const id of ['cScaleDown', 'cNone']) {
      const ctx = document.getElementById(id).getContext('2d');
      ctx.fillStyle = '#00ff00'; ctx.fillRect(0, 0, 20, 20);
    }
  </script>`,
  async ({ next, host, subscription_id }) => {
    await next();
    const stream = host.mirror.streams.get(subscription_id);
    const out = await host.mirror.v2.evaluate(stream.world, `(async () => {
      const obs = ${stream.world.ref};
      const sample = async (id, sx, sy) => {
        const still = await obs.elementPixels(obs.idOfNode.call(document.getElementById(id)), 1, 200000);
        const img = new Image();
        await new Promise((res, rej) => { img.onload = res; img.onerror = rej; img.src = 'data:image/png;base64,' + still.data_base64; });
        const c = document.createElement('canvas'); c.width = img.width; c.height = img.height;
        const g = c.getContext('2d'); g.drawImage(img, 0, 0);
        return { opaque: still.opaque, px: [...g.getImageData(sx, sy, 1, 1).data] };
      };
      return {
        // Bottom row of #cPos (y=55): red [255,0,0,255] if object-position:0% 0%, blue [0,0,255,255] if centered!
        posBottom: await sample('cPos', 60, 55),
        // #cScaleDown (20x20 intrinsic in 120x60 at 0% 0%): (10,10) green, (30,30) transparent (scale-down must NOT upscale to 60x60!).
        sdInside: await sample('cScaleDown', 10, 10),
        sdOutside: await sample('cScaleDown', 30, 30),
        // #cNone (20x20 intrinsic at 10px 5px): (5,5) transparent, (15,15) green, (35,15) transparent.
        noneLeft: await sample('cNone', 5, 5),
        noneInside: await sample('cNone', 15, 15),
        noneRight: await sample('cNone', 35, 15),
      };
    })()`, true);
    assert.deepEqual(out.posBottom.px, [255, 0, 0, 255], 'object-position: 0% 0% must show top red half');
    assert.equal(out.posBottom.opaque, true, 'covering opaque source must stay opaque=true');
    assert.deepEqual(out.sdInside.px, [0, 255, 0, 255], 'object-fit: scale-down must draw 20x20 at (0,0)');
    assert.equal(out.sdOutside.px[3], 0, 'object-fit: scale-down must NOT upscale 20x20 source past intrinsic size');
    assert.equal(out.sdInside.opaque, false, 'letterboxed scale-down still must report opaque=false');
    assert.equal(out.noneLeft.px[3], 0, 'object-fit: none at 10px 5px must stay transparent left of 10px');
    assert.deepEqual(out.noneInside.px, [0, 255, 0, 255], 'object-fit: none at 10px 5px must draw green inside [10..30, 5..25]');
    assert.equal(out.noneRight.px[3], 0, 'object-fit: none must stay transparent right of 30px');
    assert.equal(out.noneInside.opaque, false, 'non-covering object-fit: none still must report opaque=false');
  },
  {},
));

test('Row 1449: coveredBy rejects rotated, ancestor-rotated, and offset object-position covers', () => mirrored(
  `<style>*{margin:0;box-sizing:border-box}
    canvas{position:absolute;width:120px;height:120px}
    #b1,#c1{left:20px;top:20px}
    #c1{object-fit:cover;object-position:40px 0px}
    #b2,#c2{left:180px;top:20px}
    #c2{width:180px;height:180px;left:150px;top:-10px;rotate:45deg}
    #b3{left:360px;top:20px}
    #rotWrap{position:absolute;left:330px;top:-10px;width:180px;height:180px;rotate:45deg}
    #c3{position:static;display:block;width:180px;height:180px}
    #b4,#c4{left:540px;top:20px}
    #c4{object-fit:cover;object-position:0% 0%}
  </style>
  <canvas id="b1" width="120" height="120"></canvas><canvas id="c1" width="120" height="120"></canvas>
  <canvas id="b2" width="120" height="120"></canvas><canvas id="c2" width="180" height="180"></canvas>
  <canvas id="b3" width="120" height="120"></canvas><div id="rotWrap"><canvas id="c3" width="180" height="180"></canvas></div>
  <canvas id="b4" width="120" height="120"></canvas><canvas id="c4" width="120" height="120"></canvas>
  <script>for (const c of document.querySelectorAll('canvas')) { const x = c.getContext('2d'); x.fillStyle = '#336699'; x.fillRect(0, 0, c.width, c.height); }</script>`,
  async ({ next, host, subscription_id }) => {
    await next();
    const stream = host.mirror.streams.get(subscription_id);
    const out = await host.mirror.v2.evaluate(stream.world, `(() => {
      const obs = ${stream.world.ref};
      const ids = Object.fromEntries(['b1','c1','b2','c2','b3','c3','b4','c4'].map(k => [k, obs.idOfNode.call(document.getElementById(k))]));
      const covers = obs.coveredBy(Object.values(ids));
      return {
        offsetCovered: Boolean(covers[ids.b1]),
        rotateCovered: Boolean(covers[ids.b2]),
        ancestorRotateCovered: Boolean(covers[ids.b3]),
        solidCovered: covers[ids.b4] === ids.c4,
      };
    })()`);
    assert.deepEqual(out, {
      offsetCovered: false,
      rotateCovered: false,
      ancestorRotateCovered: false,
      solidCovered: true,
    });
  },
  {},
));

test('row 1449: paintsBehind and occludedByOpaqueElement honor Shadow DOM slots, individual transforms, and cross-realm iframe ShadowRoot', () => mirrored(
  `<html><body style="margin:0;background:#fff">
      <!-- 1) Canvas slotted into z-index:10 shadow wrapper above z-index:5 opaque cover -->
      <div id="coverA" style="position:fixed;left:10px;top:10px;width:120px;height:80px;z-index:5;background:#000"></div>
      <div id="slotHost"><canvas id="slottedFront" slot="front" width="120" height="80" style="position:fixed;left:10px;top:10px;width:120px;height:80px;pointer-events:none;display:block"></canvas></div>

      <!-- 2) Canvas behind opaque cover slotted into opacity:0.5 shadow wrapper (not opaque!) -->
      <canvas id="underFade" width="120" height="80" style="position:fixed;left:150px;top:10px;width:120px;height:80px;pointer-events:none;display:block"></canvas>
      <div id="fadeHost"><div id="slottedCover" slot="cover" style="position:fixed;left:150px;top:10px;width:120px;height:80px;background:#000"></div></div>

      <!-- 3) Canvas with individual translate stacking context (tier 1) earlier in DOM than static opaque cover (tier 0) -->
      <canvas id="txFront" width="120" height="80" style="display:block;width:120px;height:80px;margin-left:290px;margin-top:10px;pointer-events:none;translate:0px 0px"></canvas>
      <div id="txBack" style="width:120px;height:80px;margin-left:290px;margin-top:-80px;background:#000"></div>

      <!-- 4) Same-origin iframe with ShadowRoot canvas inside z-index:10 host above z-index:5 sibling cover -->
      <iframe id="child" src="/child" style="position:fixed;left:10px;top:120px;width:120px;height:80px;border:0"></iframe>

      <!-- 5) Flat-tree slot reordering: canvas earlier in light DOM but slotted AFTER opaque cover -->
      <div id="orderHost">
        <canvas id="slotSecond" slot="second" width="120" height="80" style="position:fixed;left:290px;top:120px;width:120px;height:80px;pointer-events:none;display:block"></canvas>
        <div id="slotFirst" slot="first" style="position:fixed;left:290px;top:120px;width:120px;height:80px;background:#000"></div>
      </div>

      <!-- 6) Control: genuinely occluded canvas behind z-index:5 opaque cover -->
      <canvas id="trulyHidden" width="120" height="80" style="position:fixed;left:150px;top:120px;width:120px;height:80px;pointer-events:none;display:block"></canvas>
      <div id="solidCover" style="position:fixed;left:150px;top:120px;width:120px;height:80px;z-index:5;background:#000"></div>

      <script>
        const s1 = document.getElementById('slotHost').attachShadow({ mode: 'open' });
        s1.innerHTML = '<div style="position:relative;z-index:10"><slot name="front"></slot></div>';
        const s2 = document.getElementById('fadeHost').attachShadow({ mode: 'open' });
        s2.innerHTML = '<div style="opacity:0.5"><slot name="cover"></slot></div>';
        const s3 = document.getElementById('orderHost').attachShadow({ mode: 'open' });
        s3.innerHTML = '<slot name="first"></slot><slot name="second"></slot>';
        for (const id of ['slottedFront', 'underFade', 'txFront', 'slotSecond', 'trulyHidden']) {
          const ctx = document.getElementById(id).getContext('2d');
          ctx.fillStyle = '#09f'; ctx.fillRect(0, 0, 120, 80);
        }
      </script>
    </body></html>`,
  async ({ host, next, subscription_id }) => {
    await settle(250);
    await next();
    const stream = host.mirror.streams.get(subscription_id);
    const tab = [...host.tabs.values()][0];
    const ids = await host.mirror.v2.evaluate(stream.world, `(() => {
      const obs = ${stream.world.ref};
      const frameDoc = document.getElementById('child').contentDocument;
      const frameCanvas = frameDoc.getElementById('frameHost').shadowRoot.getElementById('frameCanvas');
      return {
        slottedFront: obs.idOfNode.call(document.getElementById('slottedFront')),
        underFade: obs.idOfNode.call(document.getElementById('underFade')),
        txFront: obs.idOfNode.call(document.getElementById('txFront')),
        frameCanvas: obs.idOfNode.call(frameCanvas),
        slotSecond: obs.idOfNode.call(document.getElementById('slotSecond')),
        trulyHidden: obs.idOfNode.call(document.getElementById('trulyHidden')),
      };
    })()`);
    for (const [k, v] of Object.entries(ids)) assert.ok(v, `missing mirrored id for ${k}`);

    const boxes = (await host.mirror.v2.regionBoxes(stream, tab)).map(b => b.id);
    assert.equal(boxes.includes(ids.slottedFront), true, 'canvas slotted into z-index:10 shadow wrapper must NOT be excluded by z-index:5 cover');
    assert.equal(boxes.includes(ids.underFade), true, 'canvas behind cover slotted into opacity:0.5 shadow wrapper must NOT be excluded');
    assert.equal(boxes.includes(ids.txFront), true, 'canvas with translate stacking context must NOT be excluded by static cover');
    assert.equal(boxes.includes(ids.frameCanvas), true, 'canvas inside same-origin iframe ShadowRoot must NOT be excluded by host or lower-z sibling cover');
    assert.equal(boxes.includes(ids.slotSecond), true, 'canvas slotted after opaque cover in flat tree must NOT be excluded');
    assert.equal(boxes.includes(ids.trulyHidden), false, 'control: genuinely occluded canvas behind opaque z-index:5 cover must stay excluded');
  },
  {
    '/child': {
      type: 'text/html',
      body: `<!doctype html><html><body style="margin:0;background:#fff">
        <div id="frameCover" style="position:fixed;left:0;top:0;width:120px;height:80px;z-index:5;background:#000"></div>
        <div id="frameHost" style="position:fixed;left:0;top:0;width:120px;height:80px;z-index:10;background:#000"></div>
        <script>
          const h = document.getElementById('frameHost');
          const sr = h.attachShadow({ mode: 'open' });
          const c = document.createElement('canvas');
          c.id = 'frameCanvas'; c.width = 120; c.height = 80;
          c.style.cssText = 'position:fixed;left:0;top:0;width:120px;height:80px;pointer-events:none;display:block';
          const ctx = c.getContext('2d'); ctx.fillStyle = '#0f0'; ctx.fillRect(0, 0, 120, 80);
          sr.appendChild(c);
        </script>
      </body></html>`,
    },
  },
));

test('row 1449: same-origin iframe <style> with @layer before delayed @import re-serializes when imported sheet loads', () => mirrored(
  '<iframe id="f" src="/frame" style="width:200px;height:100px;border:0"></iframe>',
  async ({ next, evaluate }) => {
    await next();
    await evaluate(`(() => {
      const doc = document.getElementById('f').contentDocument;
      const st = doc.createElement('style');
      st.textContent = '@layer base, theme;\\n@import url("/slow.css") layer(theme);\\n@layer base { #t { color: rgb(255, 0, 0); } }';
      doc.head.appendChild(st);
      return true;
    })()`);
    const packets = [];
    const hasBlue = () => packets.some(p =>
      (p.nodes ?? []).some(row => typeof row[4]?.css === 'string' && row[4].css.includes('rgb(0, 0, 255)')) ||
      (p.ops ?? []).some(op =>
        (op.op === 'css' && typeof op.css === 'string' && op.css.includes('rgb(0, 0, 255)')) ||
        (op.op === 'children' && (op.nodes ?? []).some(row => typeof row[4]?.css === 'string' && row[4].css.includes('rgb(0, 0, 255)')))
      )
    );
    const deadline = Date.now() + 2500;
    while (!hasBlue() && Date.now() < deadline) {
      const p = await next(400).catch(() => null);
      if (p) packets.push(p);
    }
    const sourceColor = await evaluate('getComputedStyle(document.getElementById("f").contentDocument.getElementById("t")).color');
    assert.equal(sourceColor, 'rgb(0, 0, 255)', 'source iframe element must receive the delayed @import color');
    assert.equal(hasBlue(), true, 'mirrored iframe <style> must re-serialize delayed @import after leading @layer statement');
  },
  {
    '/frame': {
      type: 'text/html',
      body: '<!doctype html><html><head></head><body><p id="t">hello</p></body></html>',
    },
    '/slow.css': {
      type: 'text/css',
      delay_ms: 400,
      body: '#t { color: rgb(0, 0, 255); }',
    },
  },
));

test('row 1449: frameStep refuses CSS rotate, flipped scale, 3D rotate, and rotated-ancestor iframes while allowing positive scale and translate3d', () => mirrored(
  `<html><body style="margin:0">
    <iframe id="rot" src="/btn" style="position:fixed;left:10px;top:10px;width:120px;height:60px;border:0;rotate:30deg"></iframe>
    <iframe id="flip" src="/btn" style="position:fixed;left:160px;top:10px;width:120px;height:60px;border:0;transform:scaleX(-1)"></iframe>
    <iframe id="flipProp" src="/btn" style="position:fixed;left:310px;top:10px;width:120px;height:60px;border:0;scale:-1 1"></iframe>
    <div style="position:fixed;left:10px;top:110px;rotate:25deg"><iframe id="rotAnc" src="/btn" style="width:120px;height:60px;border:0"></iframe></div>
    <iframe id="rot3d" src="/btn" style="position:fixed;left:310px;top:110px;width:120px;height:60px;border:0;transform:rotateY(45deg)"></iframe>
    <iframe id="scaled" src="/btn" style="position:fixed;left:160px;top:110px;width:120px;height:60px;border:0;transform:scale(0.5);transform-origin:0 0"></iframe>
    <div style="position:fixed;left:10px;top:210px;transform:translate3d(0,0,1px)"><iframe id="gpuFlat" src="/btn" style="width:120px;height:60px;border:0"></iframe></div>
    <div style="display:contents;rotate:30deg"><iframe id="contentsAnc" src="/btn" style="position:fixed;left:160px;top:210px;width:120px;height:60px;border:0"></iframe></div>
  </body></html>`,
  async ({ host, next, subscription_id }) => {
    await settle(250);
    await next();
    const stream = host.mirror.streams.get(subscription_id);
    const ids = await host.mirror.v2.evaluate(stream.world, `(() => {
      const obs = ${stream.world.ref};
      const btn = fid => obs.idOfNode.call(document.getElementById(fid).contentDocument.getElementById('b'));
      return { rot: btn('rot'), flip: btn('flip'), flipProp: btn('flipProp'), rotAnc: btn('rotAnc'), rot3d: btn('rot3d'), scaled: btn('scaled'), gpuFlat: btn('gpuFlat'), contentsAnc: btn('contentsAnc') };
    })()`);
    for (const [k, v] of Object.entries(ids)) assert.ok(v, `missing mirrored button id for ${k}`);

    const tryPoint = id => host.mirror.v2.evaluate(stream.world, `(() => {
      try { return { ok: true, pt: ${stream.world.ref}.point({ node_id: ${JSON.stringify(id)}, x: 10, y: 10 }) }; }
      catch (e) { return { ok: false, error: String(e?.message ?? e) }; }
    })()`);

    for (const name of ['rot', 'flip', 'flipProp', 'rotAnc', 'rot3d']) {
      const res = await tryPoint(ids[name]);
      assert.equal(res.ok, false, `${name} iframe must refuse point mapping, got ${JSON.stringify(res)}`);
      assert.match(res.error, /transformed frame/, `${name} iframe must report transformed frame`);
    }
    const okRes = await tryPoint(ids.scaled);
    assert.equal(okRes.ok, true, `positive-scaled iframe must still map points, got ${JSON.stringify(okRes)}`);
    assert.ok(okRes.pt.x >= 160 && okRes.pt.x <= 220 && okRes.pt.y >= 110 && okRes.pt.y <= 140, `scaled point out of bounds: ${JSON.stringify(okRes.pt)}`);
    const flatRes = await tryPoint(ids.gpuFlat);
    assert.equal(flatRes.ok, true, `translate3d(0,0,1px) ancestor iframe must still map points, got ${JSON.stringify(flatRes)}`);
    const contentsRes = await tryPoint(ids.contentsAnc);
    assert.equal(contentsRes.ok, true, `display:contents rotated ancestor must NOT block frame point mapping, got ${JSON.stringify(contentsRes)}`);
    assert.ok(contentsRes.pt.x >= 160 && contentsRes.pt.x <= 280 && contentsRes.pt.y >= 210 && contentsRes.pt.y <= 270, `contentsAnc point out of bounds: ${JSON.stringify(contentsRes.pt)}`);
  },
  {
    '/btn': {
      type: 'text/html',
      body: '<!doctype html><html><body style="margin:0"><button id="b" style="position:fixed;left:10px;top:10px;width:80px;height:30px">ok</button></body></html>',
    },
  },
));

test('row 1449: coveredBy rootPainter walks Shadow DOM slots and hosts for negative z-index tiles', () => mirrored(
  `<html><body style="margin:0;background:#fff">
    <!-- 1) z-index:-1 canvas slotted into z-index:10 shadow wrapper paints IN FRONT of z-index:1 opaque canvas -->
    <canvas id="bgCover" width="120" height="80" style="position:fixed;left:10px;top:10px;width:120px;height:80px;z-index:1;display:block"></canvas>
    <div id="fgHost"><canvas id="fgTile" slot="fg" width="120" height="80" style="position:fixed;left:10px;top:10px;width:120px;height:80px;z-index:-1;pointer-events:none;display:block"></canvas></div>

    <!-- 2) opaque canvas slotted into z-index:-2 shadow wrapper paints BEHIND root z-index:-1 canvas -->
    <canvas id="midTile" width="120" height="80" style="position:fixed;left:150px;top:10px;width:120px;height:80px;z-index:-1;pointer-events:none;display:block"></canvas>
    <div id="deepHost"><canvas id="deepCover" slot="deep" width="120" height="80" style="position:fixed;left:150px;top:10px;width:120px;height:80px;display:block"></canvas></div>

    <!-- 3) Control: root z-index:-1 canvas genuinely covered by z-index:4 opaque canvas -->
    <canvas id="realBg" width="120" height="80" style="position:fixed;left:290px;top:10px;width:120px;height:80px;z-index:-1;pointer-events:none;display:block"></canvas>
    <canvas id="realCover" width="120" height="80" style="position:fixed;left:290px;top:10px;width:120px;height:80px;z-index:4;display:block"></canvas>

    <script>
      const s1 = document.getElementById('fgHost').attachShadow({ mode: 'open' });
      s1.innerHTML = '<div style="position:relative;z-index:10"><slot name="fg"></slot></div>';
      const s2 = document.getElementById('deepHost').attachShadow({ mode: 'open' });
      s2.innerHTML = '<div style="position:relative;z-index:-2"><slot name="deep"></slot></div>';
      for (const [id, color] of [['bgCover', '#224466'], ['fgTile', '#00cc66'], ['midTile', '#cc6600'], ['deepCover', '#333399'], ['realBg', '#993333'], ['realCover', '#226622']]) {
        const ctx = document.getElementById(id).getContext('2d');
        ctx.fillStyle = color; ctx.fillRect(0, 0, 120, 80);
      }
    </script>
  </body></html>`,
  async ({ host, next, subscription_id }) => {
    await settle(250);
    await next();
    const stream = host.mirror.streams.get(subscription_id);
    const ids = await host.mirror.v2.evaluate(stream.world, `(() => {
      const obs = ${stream.world.ref};
      const get = id => obs.idOfNode.call(document.getElementById(id));
      return { bgCover: get('bgCover'), fgTile: get('fgTile'), midTile: get('midTile'), deepCover: get('deepCover'), realBg: get('realBg'), realCover: get('realCover') };
    })()`);
    for (const [k, v] of Object.entries(ids)) assert.ok(v, `missing mirrored id for ${k}`);

    const covers = await host.mirror.v2.evaluate(stream.world, `${stream.world.ref}.coveredBy(${JSON.stringify(Object.values(ids))})`);
    assert.equal(covers[ids.fgTile], undefined, `fgTile in z-index:10 shadow wrapper must NOT be covered by z-index:1 bgCover, got ${JSON.stringify(covers)}`);
    assert.equal(covers[ids.midTile], undefined, `midTile (z-index:-1) must NOT be covered by deepCover inside z-index:-2 shadow wrapper, got ${JSON.stringify(covers)}`);
    assert.equal(covers[ids.realBg], ids.realCover, `control: root z-index:-1 realBg must still be covered by z-index:4 realCover, got ${JSON.stringify(covers)}`);
  },
  {},
));

test('row 1449: point() zero-box fallback walks ShadowRoot.host and assignedSlot via flatAncestor', () => mirrored(
  `<html><body style="margin:0;width:800px;height:600px">
    <!-- 1) Top-level display:contents child of a ShadowRoot inside a boxed host button -->
    <div id="hostBtn" style="position:fixed;left:20px;top:30px;width:120px;height:40px"></div>

    <!-- 2) Slotted display:contents element inside a display:contents host whose ShadowRoot wraps <slot> in a boxed button -->
    <div id="slotHost" style="display:contents"><span id="slottedZero" style="display:contents"></span></div>

    <script>
      const s1 = document.getElementById('hostBtn').attachShadow({ mode: 'open' });
      s1.innerHTML = '<span id="shadowZero" style="display:contents"></span>';
      const s2 = document.getElementById('slotHost').attachShadow({ mode: 'open' });
      s2.innerHTML = '<button id="shadowBtn" style="position:fixed;left:200px;top:40px;width:120px;height:40px"><slot></slot></button>';
    </script>
  </body></html>`,
  async ({ host, next, subscription_id }) => {
    await settle(250);
    await next();
    const stream = host.mirror.streams.get(subscription_id);
    const ids = await host.mirror.v2.evaluate(stream.world, `(() => {
      const obs = ${stream.world.ref};
      const shadowZero = document.getElementById('hostBtn').shadowRoot.getElementById('shadowZero');
      return {
        shadowZero: obs.idOfNode.call(shadowZero),
        slottedZero: obs.idOfNode.call(document.getElementById('slottedZero')),
      };
    })()`);
    assert.ok(ids.shadowZero && ids.slottedZero, `missing mirrored ids: ${JSON.stringify(ids)}`);

    const pt1 = await host.mirror.v2.evaluate(stream.world, `${stream.world.ref}.point({ node_id: ${JSON.stringify(ids.shadowZero)}, x: 1, y: 1 })`);
    assert.ok(pt1.x >= 20 && pt1.x <= 140 && pt1.y >= 30 && pt1.y <= 70, `shadowZero must resolve to #hostBtn center (80,50), got ${JSON.stringify(pt1)}`);

    const pt2 = await host.mirror.v2.evaluate(stream.world, `${stream.world.ref}.point({ node_id: ${JSON.stringify(ids.slottedZero)}, x: 1, y: 1 })`);
    assert.ok(pt2.x >= 200 && pt2.x <= 320 && pt2.y >= 40 && pt2.y <= 80, `slottedZero must resolve to #shadowBtn center (260,60), got ${JSON.stringify(pt2)}`);
  },
  {},
));

test('row 1449: density-2 viewer evaluates <picture> source media, MIME parameters, and sizes media queries at viewer density', () => mirrored(
  `<picture><source media="(min-resolution: 2dppx)" srcset="/two.svg"><img id="pm" src="/one.svg" width="30" height="40"></picture>` +
  `<picture><source media="(max-resolution: 1dppx)" srcset="/one.svg"><img id="pmf" src="/two.svg" width="30" height="40"></picture>` +
  `<picture><source type="image/svg+xml; charset=utf-8" srcset="/one.svg 1x, /two.svg 2x"><img id="pt" src="/fallback.svg" width="30" height="40"></picture>` +
  `<img id="sz" srcset="/one.svg 30w, /two.svg 60w" sizes="(min-resolution: 2dppx) 30px, 15px" width="30" height="40">`,
  async ({ next }) => {
    const expected = [['pm', '0000ff', null], ['pmf', '0000ff', null], ['pt', '0000ff', '2'], ['sz', '0000ff', '2']];
    assert.deepEqual(await settleImages(next, imageViews(await next(), ['pm', 'pmf', 'pt', 'sz']), expected), expected);
  },
  DENSITY_ROUTES,
  { device_scale_factor: 2 },
));

test('row 1449: density-2 viewer preloads @media (min-resolution: 2dppx) and image-set MIME-param backgrounds inside Shadow DOM styles', () => mirrored(
  `<html><body>
    <div id="h1" style="width:40px;height:40px"></div>
    <div id="h2" style="width:40px;height:40px"></div>
    <script>
      const s1 = document.getElementById('h1').attachShadow({ mode: 'open' });
      s1.innerHTML = '<style>@media (min-resolution: 2dppx) { .hero { background-image: url("/shadow-hero-2x.svg"); } :host { background-image: url("/shadow-host-2x.svg"); } } .set { background-image: image-set(url("/set-1x.svg") 1x, url("/set-2x.svg") 2x type("image/svg+xml; charset=utf-8")); }</style><div class="hero" style="width:40px;height:40px"></div><div class="set" style="width:40px;height:40px"></div>';
      const s2 = document.getElementById('h2').attachShadow({ mode: 'open' });
      const sheet = new CSSStyleSheet();
      sheet.replaceSync('@media (min-resolution: 2dppx) { .adopted { background-image: url("/adopted-2x.svg"); } }');
      s2.adoptedStyleSheets = [sheet];
      s2.innerHTML = '<div class="adopted" style="width:40px;height:40px"></div>';
    </script>
  </body></html>`,
  async ({ next, requested }) => {
    const packets = [await next()];
    const deadline = Date.now() + 2500;
    const expected = ['/shadow-hero-2x.svg', '/shadow-host-2x.svg', '/adopted-2x.svg', '/set-2x.svg'];
    while (!expected.every(u => requested.includes(u)) && Date.now() < deadline) {
      const p = await next(300).catch(() => null);
      if (p) packets.push(p);
    }
    for (const u of expected) {
      assert.equal(requested.includes(u), true, `DPR 2 viewer must preload ${u}, requested=${JSON.stringify(requested)}`);
    }
  },
  {
    '/shadow-hero-2x.svg': SVG('0000ff'),
    '/shadow-host-2x.svg': SVG('00ff00'),
    '/adopted-2x.svg': SVG('ff00ff'),
    '/set-1x.svg': SVG('ff0000'),
    '/set-2x.svg': SVG('00ffff'),
  },
  { device_scale_factor: 2 },
));

test('row 1449: select() refuses same-root selections spanning a protected mask inside a ShadowRoot or slotted into <slot>', () => mirrored(
  `<html><body>
    <!-- 1) Light-DOM selection spanning across a Shadow host whose ShadowRoot holds a Vault-protected mask -->
    <p id="lBefore">Alpha</p><div id="vaultHost"></div><p id="lAfter">Omega</p>

    <!-- 2) Shadow-DOM selection spanning across <slot> where a Vault-protected mask is slotted from light DOM -->
    <div id="slotHost"><input id="slottedSecret" type="text" value="topsecret"></div>

    <!-- 3) Form host with header slot + shadow Vault mask + footer slot -->
    <div id="formHost"><p slot="top" id="fTop">Header</p><p slot="bot" id="fBot">Footer</p></div>

    <script>
      const s1 = document.getElementById('vaultHost').attachShadow({ mode: 'open' });
      s1.innerHTML = '<input id="shadowSecret" type="text" value="hidden">';
      const s2 = document.getElementById('slotHost').attachShadow({ mode: 'open' });
      s2.innerHTML = '<span id="sBefore">Start</span><slot></slot><span id="sAfter">End</span>';
      const s3 = document.getElementById('formHost').attachShadow({ mode: 'open' });
      s3.innerHTML = '<slot name="top"></slot><input id="formSecret" type="text" value="pw"><slot name="bot"></slot>';
    </script>
  </body></html>`,
  async ({ host, next, subscription_id }) => {
    await settle(200);
    await next();
    const stream = host.mirror.streams.get(subscription_id);
    await host.mirror.v2.evaluate(stream.world, `(() => {
      const obs = ${stream.world.ref};
      obs.protect.call(document.getElementById('vaultHost').shadowRoot.getElementById('shadowSecret'));
      obs.protect.call(document.getElementById('slottedSecret'));
      obs.protect.call(document.getElementById('formHost').shadowRoot.getElementById('formSecret'));
      return true;
    })()`);
    await next();
    const ids = await host.mirror.v2.evaluate(stream.world, `(() => {
      const obs = ${stream.world.ref};
      const s2 = document.getElementById('slotHost').shadowRoot;
      return {
        lBefore: obs.idOfNode.call(document.getElementById('lBefore').firstChild),
        lAfter: obs.idOfNode.call(document.getElementById('lAfter').firstChild),
        sBefore: obs.idOfNode.call(s2.getElementById('sBefore').firstChild),
        sAfter: obs.idOfNode.call(s2.getElementById('sAfter').firstChild),
        fTop: obs.idOfNode.call(document.getElementById('fTop').firstChild),
        fBot: obs.idOfNode.call(document.getElementById('fBot').firstChild),
      };
    })()`);
    for (const [k, v] of Object.entries(ids)) assert.ok(v, `missing mirrored text id for ${k}`);

    const trySelect = (a, ao, b, bo) => host.mirror.v2.evaluate(stream.world, `(() => {
      try { return { ok: ${stream.world.ref}.select({ anchor_id: ${JSON.stringify(a)}, anchor_offset: ${ao}, focus_id: ${JSON.stringify(b)}, focus_offset: ${bo} }) }; }
      catch (e) { return { ok: false, error: String(e?.message ?? e) }; }
    })()`);

    // Protected-crossing selections must all be refused.
    const lightSpan = await trySelect(ids.lBefore, 0, ids.lAfter, 5);
    assert.equal(lightSpan.ok, false, `light selection spanning ShadowRoot mask must be refused, got ${JSON.stringify(lightSpan)}`);
    assert.match(lightSpan.error, /intersects protected content/);

    const shadowSpan = await trySelect(ids.sBefore, 0, ids.sAfter, 3);
    assert.equal(shadowSpan.ok, false, `shadow selection spanning slotted mask must be refused, got ${JSON.stringify(shadowSpan)}`);
    assert.match(shadowSpan.error, /intersects protected content/);

    const slotSpan = await trySelect(ids.fTop, 0, ids.fBot, 6);
    assert.equal(slotSpan.ok, false, `light selection spanning top->bot slots across shadow password must be refused, got ${JSON.stringify(slotSpan)}`);
    assert.match(slotSpan.error, /intersects protected content/);

    // Controls: selections not crossing any mask (including inside a sibling slot of #formHost) must succeed.
    const safeLight = await trySelect(ids.lBefore, 0, ids.lBefore, 5);
    assert.equal(safeLight.ok, true, `safe light selection must succeed, got ${JSON.stringify(safeLight)}`);
    const safeShadow = await trySelect(ids.sBefore, 0, ids.sBefore, 5);
    assert.equal(safeShadow.ok, true, `safe shadow selection must succeed, got ${JSON.stringify(safeShadow)}`);
    const safeSlotHeader = await trySelect(ids.fTop, 0, ids.fTop, 6);
    assert.equal(safeSlotHeader.ok, true, `safe selection inside header slot of host with sibling shadow password must succeed, got ${JSON.stringify(safeSlotHeader)}`);
  },
  {},
));

test('MP-08/MP-10 Row 1449: BrowserResponseBodies reads same-origin iframe and srcdoc no-store stylesheets and images with intact UTF-8', () => mirrored(
  `<iframe id="f1" src="/child.html" style="width:200px;height:80px;border:0"></iframe>
   <iframe id="f2" srcdoc="<link rel=stylesheet href=http://localhost:PORT/sd.css><p id=sd>S</p>" style="width:200px;height:80px;border:0"></iframe>`,
  async ({ host, subscription_id, next, evaluate }) => {
    const packet = await next();
    const stream = host.mirror.streams.get(subscription_id);
    const port = await evaluate('location.port');
    const childCssUrl = `http://localhost:${port}/child.css`;
    const sdCssUrl = `http://localhost:${port}/sd.css`;
    const childImgUrl = `http://127.0.0.1:${port}/child.png`;
    const sheets = host.browser.responseBodies.stylesheets(stream.world);
    assert.ok(sheets.includes(childCssUrl), `stylesheets(world) must include same-origin iframe CDN stylesheet; got ${JSON.stringify(sheets)}`);
    assert.ok(sheets.includes(sdCssUrl), `stylesheets(world) must include same-origin srcdoc CDN stylesheet; got ${JSON.stringify(sheets)}`);
    const source1 = stream.world.sheetSources?.get(childCssUrl);
    const source2 = stream.world.sheetSources?.get(sdCssUrl);
    assert.ok(source1?.includes('→'), `child.css source must be populated via BrowserResponseBodies prefetch with UTF-8 arrow; got ${JSON.stringify(source1)}`);
    assert.ok(source2?.includes('★'), `sd.css source must be populated via BrowserResponseBodies prefetch with UTF-8 star; got ${JSON.stringify(source2)}`);
    // Load a fresh no-store image inside the same-origin iframe and verify BrowserResponseBodies reads it directly.
    await evaluate(`new Promise((resolve, reject) => {
      const doc = document.getElementById('f1').contentDocument;
      const img = doc.createElement('img');
      img.onload = () => resolve(true);
      img.onerror = () => reject(new Error('img load failed'));
      img.src = '/child.png';
      doc.body.appendChild(img);
    })`);
    const img1 = await host.browser.responseBodies.read(stream.world, childImgUrl);
    assert.ok(img1 && img1.length > 20, 'same-origin iframe no-store PNG must read from BrowserResponseBodies');
    const allCss = JSON.stringify([...(packet.nodes ?? []), ...(packet.ops ?? [])]);
    assert.ok(allCss.includes('→'), `mirrored iframe CSS must preserve UTF-8 arrow`);
    assert.ok(allCss.includes('★'), `mirrored srcdoc CSS must preserve UTF-8 star`);

    // Simulate attaching to an already-loaded tab (no Page.frameNavigated replay for top):
    // clear tracked frames, re-run real configurePageTargetSession(..., seedFrame=true),
    // then dynamically append a new same-origin iframe loading a no-store stylesheet.
    const tabId = host.tabs.keys().next().value;
    const targetId = host.tabs.get(tabId).target_id;
    host.browser.responseBodies.drop(stream.world.sessionId);
    host.browser.pageFramesByTarget.delete(targetId);
    host.browser.documentIdsByTarget.delete(targetId);
    await host.browser.configurePageTargetSession(stream.world.connection, stream.world.sessionId, targetId, true);
    await evaluate(`new Promise((resolve, reject) => {
      const f = document.createElement('iframe');
      f.onload = () => resolve(true);
      f.onerror = () => reject(new Error('late iframe load failed'));
      f.src = '/late.html';
      document.body.appendChild(f);
    })`);
    const lateCssUrl = `http://localhost:${port}/late.css`;
    const lateSheets = host.browser.responseBodies.stylesheets(stream.world);
    assert.ok(lateSheets.includes(lateCssUrl), `after cold attach seeding, stylesheets(world) must include dynamically appended iframe stylesheet; got ${JSON.stringify(lateSheets)}`);
    const lateCss = (await host.browser.responseBodies.read(stream.world, lateCssUrl))?.toString('utf8');
    assert.ok(lateCss?.includes('✓'), `after cold attach seeding, read(world, late.css) must return UTF-8 body; got ${JSON.stringify(lateCss)}`);
  },
  {
    '/child.html': {
      type: 'text/html',
      headers: { 'Cache-Control': 'no-store' },
      body: `<!doctype html><link rel="stylesheet" href="http://localhost:PORT/child.css"><p class="b">Hi</p>`,
    },
    '/child.css': {
      type: 'text/css; charset=utf-8',
      headers: { 'Cache-Control': 'no-store' },
      body: `.b{color:rgb(12,34,56)}.b::after{content:"→"}`,
    },
    '/sd.css': {
      type: 'text/css; charset=utf-8',
      headers: { 'Cache-Control': 'no-store' },
      body: `#sd::after{content:"★"}`,
    },
    '/late.html': {
      type: 'text/html',
      headers: { 'Cache-Control': 'no-store' },
      body: `<!doctype html><link rel="stylesheet" href="http://localhost:PORT/late.css"><p class="l">Late</p>`,
    },
    '/late.css': {
      type: 'text/css; charset=utf-8',
      headers: { 'Cache-Control': 'no-store' },
      body: `.l::after{content:"✓"}`,
    },
    '/child.png': {
      type: 'image/png',
      headers: { 'Cache-Control': 'no-store' },
      binary: Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAQAAAAECAYAAACp8Z5+AAAAFklEQVR42mP8z8BQz0AEYBxVSF+FABJADveWkH6oAAAAAElFTkSuQmCC', 'base64'),
    },
  },
));


test('MP-08/MP-10 Row 1449: fullscreenOccluded handles Shadow DOM fullscreenElement, slotted canvases, and cross-realm iframes', () => mirrored(
  `<style>body{margin:0}canvas{display:block;width:120px;height:80px}</style>
   <div id="host"><canvas id="slottedPlayer" width="120" height="80"></canvas></div>
   <canvas id="outsideCanvas" width="120" height="80"></canvas>
   <iframe id="fr" allowfullscreen style="width:200px;height:140px;border:0" srcdoc="<!doctype html><style>body{margin:0}canvas{display:block;width:120px;height:80px}</style><div id=ifHost></div>"></iframe>
   <script>
     const draw = c => { const g = c.getContext('2d'); g.fillStyle = '#08c'; g.fillRect(0, 0, c.width, c.height); };
     draw(document.getElementById('slottedPlayer'));
     draw(document.getElementById('outsideCanvas'));
     const sr = document.getElementById('host').attachShadow({ mode: 'open' });
     sr.innerHTML = '<div id="fsBox"><slot></slot></div><canvas id="ambient" style="position:fixed;left:0;top:0;width:120px;height:80px" width="120" height="80"></canvas>';
     draw(sr.getElementById('ambient'));
     window.addEventListener('load', () => {
       const fdoc = document.getElementById('fr').contentDocument;
       const fsr = fdoc.getElementById('ifHost').attachShadow({ mode: 'open' });
       fsr.innerHTML = '<canvas id="ifShadowCanvas" width="120" height="80"></canvas>';
       draw(fsr.getElementById('ifShadowCanvas'));
     });
   </script>`,
  async ({ host, subscription_id, tab_id, next }) => {
    await next();
    const stream = host.mirror.streams.get(subscription_id);
    const { connection, sessionId } = await host.browser.resolvePageTarget(host.tabs.get(tab_id).target_id);
    const userEval = async expression => {
      const reply = await connection.send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true, userGesture: true }, sessionId);
      assert(!reply.exceptionDetails, `userEval failed: ${reply.exceptionDetails?.exception?.description}`);
      return reply.result.value;
    };

    // 1) Enter real fullscreen on #fsBox INSIDE #host.shadowRoot:
    //    - #slottedPlayer (slotted into #fsBox) must stay visible (NOT occluded)
    //    - #ambient (sibling inside SAME #host.shadowRoot outside #fsBox) MUST be occluded
    //    - #outsideCanvas (outside #host) MUST be occluded
    const fs1 = await userEval(`(async () => {
      const sr = document.getElementById('host').shadowRoot;
      await sr.getElementById('fsBox').requestFullscreen();
      return { docFs: document.fullscreenElement?.id ?? null, srFs: sr.fullscreenElement?.id ?? null };
    })()`);
    assert.equal(fs1.docFs, 'host');
    assert.equal(fs1.srFs, 'fsBox');
    const boxes1 = await host.mirror.evaluate(stream.world, `(() => {
      const obs = ${stream.world.ref};
      const ids = new Set(obs.regionBoxes().map(b => b.id));
      const sr = document.getElementById('host').shadowRoot;
      return {
        slottedIn: ids.has(obs.idOfNode.call(document.getElementById('slottedPlayer'))),
        ambientIn: ids.has(obs.idOfNode.call(sr.getElementById('ambient'))),
        outsideIn: ids.has(obs.idOfNode.call(document.getElementById('outsideCanvas'))),
      };
    })()`);
    assert.equal(boxes1.slottedIn, true, 'slotted canvas inside Shadow DOM fullscreenElement must NOT be occluded');
    assert.equal(boxes1.ambientIn, false, 'sibling canvas inside same ShadowRoot outside fullscreenElement MUST be occluded');
    assert.equal(boxes1.outsideIn, false, 'outside canvas MUST be occluded');
    await userEval(`document.exitFullscreen()`);

    // 2) Enter real fullscreen on #ifHost inside same-origin <iframe>:
    //    - #ifShadowCanvas inside #ifHost.shadowRoot (cross-realm ShadowRoot!) must NOT be occluded
    const fs2 = await userEval(`(async () => {
      const fdoc = document.getElementById('fr').contentDocument;
      await fdoc.getElementById('ifHost').requestFullscreen();
      return { fFs: fdoc.fullscreenElement?.id ?? null };
    })()`);
    assert.equal(fs2.fFs, 'ifHost');
    const boxes2 = await host.mirror.evaluate(stream.world, `(() => {
      const obs = ${stream.world.ref};
      const ids = new Set(obs.regionBoxes().map(b => b.id));
      const fdoc = document.getElementById('fr').contentDocument;
      const c = fdoc.getElementById('ifHost').shadowRoot.getElementById('ifShadowCanvas');
      return { ifShadowIn: ids.has(obs.idOfNode.call(c)) };
    })()`);
    assert.equal(boxes2.ifShadowIn, true, 'canvas inside cross-realm iframe ShadowRoot under iframe fullscreenElement must NOT be occluded');
    await userEval(`document.getElementById('fr').contentDocument.exitFullscreen()`);
  },
  {},
));


test('MP-08/MP-10 Row 1449: observer focus() and blur() support delegatesFocus Shadow hosts while still refusing real redirects', () => mirrored(
  `<div id="dfHost" tabindex="0"></div>
   <div id="nestedOuter" tabindex="0"></div>
   <div id="noDfHost" tabindex="0"></div>
   <div id="mixedOuter" tabindex="0"></div>
   <button id="redirBtn">Redir</button>
   <button id="otherBtn">Other</button>
   <script>
     const sr1 = document.getElementById('dfHost').attachShadow({ mode: 'open', delegatesFocus: true });
     sr1.innerHTML = '<input id="dfInput" type="text">';

     const outerSr = document.getElementById('nestedOuter').attachShadow({ mode: 'open', delegatesFocus: true });
     outerSr.innerHTML = '<div id="nestedInner" tabindex="0"></div>';
     const innerSr = outerSr.getElementById('nestedInner').attachShadow({ mode: 'open', delegatesFocus: true });
     innerSr.innerHTML = '<input id="nestedInput" type="text">';

     const noDfHost = document.getElementById('noDfHost');
     const noDfSr = noDfHost.attachShadow({ mode: 'open', delegatesFocus: false });
     noDfSr.innerHTML = '<input id="noDfInput" type="text">';
     noDfHost.addEventListener('focus', () => noDfSr.getElementById('noDfInput').focus());

     const mixedSr = document.getElementById('mixedOuter').attachShadow({ mode: 'open', delegatesFocus: true });
     mixedSr.innerHTML = '<div id="mixedInner" tabindex="0"></div>';
     const mixedInner = mixedSr.getElementById('mixedInner');
     const mixedInnerSr = mixedInner.attachShadow({ mode: 'open', delegatesFocus: false });
     mixedInnerSr.innerHTML = '<input id="mixedInput" type="text">';
     mixedInner.addEventListener('focus', () => mixedInnerSr.getElementById('mixedInput').focus());

     document.getElementById('redirBtn').addEventListener('focus', () => document.getElementById('otherBtn').focus());
   </script>`,
  async ({ host, subscription_id, next }) => {
    await next();
    const stream = host.mirror.streams.get(subscription_id);
    const out = await host.mirror.evaluate(stream.world, `(() => {
      const obs = ${stream.world.ref};
      const idOf = el => obs.idOfNode.call(el);
      const tryFocus = el => { try { return { ok: obs.focus({ node_id: idOf(el) }), active: document.activeElement?.id ?? null }; } catch (e) { return { ok: false, err: e.message }; } };
      const dfHost = document.getElementById('dfHost');
      const r1 = tryFocus(dfHost);
      const b1 = obs.blur({ node_id: idOf(dfHost) });
      const afterB1 = document.activeElement?.id ?? null;

      const nestedOuter = document.getElementById('nestedOuter');
      const r2 = tryFocus(nestedOuter);
      const b2 = obs.blur({ node_id: idOf(nestedOuter) });
      const afterB2 = document.activeElement?.id ?? null;

      const r3 = tryFocus(document.getElementById('redirBtn'));
      const r4 = tryFocus(document.getElementById('noDfHost'));
      const r5 = tryFocus(document.getElementById('mixedOuter'));
      return { r1, b1, afterB1, r2, b2, afterB2, r3, r4, r5 };
    })()`);

    assert.equal(out.r1.ok, true, `delegatesFocus host focus() must succeed; got ${JSON.stringify(out.r1)}`);
    assert.equal(out.b1, true, 'delegatesFocus host blur() must return true');
    assert.equal(out.afterB1, '', 'delegatesFocus host blur() must clear activeElement');
    assert.equal(out.r2.ok, true, `nested delegatesFocus host focus() must succeed; got ${JSON.stringify(out.r2)}`);
    assert.equal(out.b2, true, 'nested delegatesFocus host blur() must return true');
    assert.equal(out.afterB2, '', 'nested delegatesFocus host blur() must clear activeElement');
    assert.equal(out.r3.ok, false, 'real focus redirect to sibling button must still refuse');
    assert.match(out.r3.err ?? '', /mirror2 focus redirected/);
    assert.equal(out.r4.ok, false, 'non-delegatesFocus host redirecting into shadow must still refuse');
    assert.match(out.r4.err ?? '', /mirror2 focus redirected/);
    assert.equal(out.r5.ok, false, 'delegatesFocus host over non-delegatesFocus redirecting inner host must still refuse');
    assert.match(out.r5.err ?? '', /mirror2 focus redirected/);
  },
  {},
));


test('Row 1449: observer point/clip distinguishes will-change token boundaries, will-change:contain, and :fullscreen top-layer escape', () => mirrored(
  `<style>
    body { margin: 0; }
    .wrap { margin: 20px; width: 200px; height: 60px; overflow: hidden; }
    .fixedBtn { position: fixed; left: 320px; top: 40px; width: 100px; height: 30px; }
    .absBtn { position: absolute; left: 320px; top: 120px; width: 100px; height: 30px; }
  </style>
  <div class="wrap" style="will-change: transform-origin"><button id="bOrigin" class="fixedBtn">Origin</button></div>
  <div class="wrap" style="will-change: perspective-origin"><button id="bPersp" class="absBtn">Persp</button></div>
  <div class="wrap" style="will-change: contain-intrinsic-size"><button id="bCis" class="fixedBtn" style="top: 80px">Cis</button></div>
  <div class="wrap" style="will-change: opacity, contain"><button id="bContain" class="fixedBtn">Contain</button></div>
  <div id="fsWrap" style="position: relative; overflow: hidden; transform: translateZ(0); width: 100px; height: 50px; margin-left: 20px">
    <div id="fsBox" style="width: 100px; height: 50px; background: #222">
      <button id="fsBtn" style="position: absolute; left: 500px; top: 300px; width: 100px; height: 40px">FS</button>
    </div>
  </div>`,
  async ({ next, host, subscription_id, tab_id }) => {
    await next();
    const stream = host.mirror.streams.get(subscription_id);
    const tab = host.tabs.get(tab_id);
    const probePoint = (id, x, y) => host.mirror.v2.evaluate(stream.world, `(() => {
      const obs = ${stream.world.ref};
      const el = document.getElementById(${JSON.stringify(id)});
      const nodeId = obs.idOfNode.call(el);
      try {
        return { ok: true, pt: obs.point({ node_id: nodeId, x: ${x}, y: ${y} }) };
      } catch (error) {
        return { ok: false, message: String(error?.message || error) };
      }
    })()`);

    // 1) Hyphenated will-change tokens must NOT trap fixed/absolute children.
    const rOrigin = await probePoint('bOrigin', 50, 15);
    assert.equal(rOrigin.ok, true, `will-change:transform-origin must not clip fixed child: ${rOrigin.message}`);
    assert.deepEqual([rOrigin.pt.x, rOrigin.pt.y], [370, 55]);

    const rPersp = await probePoint('bPersp', 50, 15);
    assert.equal(rPersp.ok, true, `will-change:perspective-origin must not clip absolute child: ${rPersp.message}`);
    assert.deepEqual([rPersp.pt.x, rPersp.pt.y], [370, 135]);

    const rCis = await probePoint('bCis', 50, 15);
    assert.equal(rCis.ok, true, `will-change:contain-intrinsic-size must not clip fixed child: ${rCis.message}`);
    assert.deepEqual([rCis.pt.x, rCis.pt.y], [370, 95]);

    // 2) will-change:contain DOES establish a fixed containing block and clips outside overflow:hidden.
    const rContain = await probePoint('bContain', 50, 15);
    assert.equal(rContain.ok, false, 'will-change:contain must clip fixed child outside overflow:hidden');
    assert.match(rContain.message, /mirror2 offscreen node/);

    // 3) Before fullscreen, #fsBtn is clipped by #fsWrap (100x50 overflow:hidden).
    const rFsBefore = await probePoint('fsBtn', 50, 20);
    assert.equal(rFsBefore.ok, false, 'before fullscreen, #fsBtn must stay clipped by #fsWrap');
    assert.match(rFsBefore.message, /mirror2 offscreen node/);

    // 4) Enter real fullscreen via CDP userGesture -> #fsBtn escapes #fsWrap clip.
    const { connection, sessionId } = await host.browser.resolvePageTarget(tab.target_id);
    const fsEnter = await connection.send('Runtime.evaluate', {
      expression: `(async () => { const b = document.getElementById('fsBox'); await b.requestFullscreen(); return document.fullscreenElement?.id || null; })()`,
      awaitPromise: true,
      returnByValue: true,
      userGesture: true,
    }, sessionId);
    assert.equal(fsEnter.exceptionDetails, undefined);
    assert.equal(fsEnter.result.value, 'fsBox', 'real Fullscreen API entered #fsBox');

    const rFsAfter = await probePoint('fsBtn', 50, 20);
    assert.equal(rFsAfter.ok, true, `fullscreen descendant must escape ancestor overflow:hidden: ${rFsAfter.message}`);
    assert.deepEqual([rFsAfter.pt.x, rFsAfter.pt.y], [550, 320]);
  },
  {},
));

test('Row 1449: Shadow DOM scroller prepareScroll fences slotted canvas lease in real Chrome while sparing same-shadow and external canvases', () => mirrored(
  `<style>body { margin: 0; display: flex; gap: 16px; }</style>
  <div id="scrollHost"><canvas id="slottedCanvas" width="120" height="80" style="display:block;width:120px;height:80px"></canvas></div>
  <canvas id="extCanvas" width="120" height="80" style="display:block;width:120px;height:80px"></canvas>
  <script>
    const draw = (c, color) => { const g = c.getContext('2d'); g.fillStyle = color; g.fillRect(0, 0, c.width, c.height); };
    draw(document.getElementById('slottedCanvas'), '#2563eb');
    draw(document.getElementById('extCanvas'), '#16a34a');
    const sr = document.getElementById('scrollHost').attachShadow({ mode: 'open' });
    sr.innerHTML = '<div style="display:flex;gap:12px"><div id="scroller" style="width:160px;height:100px;overflow:auto"><div style="height:400px"><slot></slot></div></div><canvas id="sibShadowCanvas" width="120" height="80" style="display:block;width:120px;height:80px"></canvas></div>';
    draw(sr.getElementById('sibShadowCanvas'), '#d97706');
  </script>`,
  async ({ next, host, subscription_id, generation, tab_id }) => {
    const first = await next();
    await settle(150);
    const ready = await next().catch(() => first);
    const stream = host.mirror.streams.get(subscription_id);
    const tab = host.tabs.get(tab_id);
    const ids = await host.mirror.v2.evaluate(stream.world, `(() => {
      const obs = ${stream.world.ref};
      const sr = document.getElementById('scrollHost').shadowRoot;
      return {
        scroller: obs.idOfNode.call(sr.getElementById('scroller')),
        slotted: obs.idOfNode.call(document.getElementById('slottedCanvas')),
        sibShadow: obs.idOfNode.call(sr.getElementById('sibShadowCanvas')),
        ext: obs.idOfNode.call(document.getElementById('extCanvas')),
      };
    })()`);
    assert(ids.scroller && ids.slotted && ids.sibShadow && ids.ext, `all ids mirrored: ${JSON.stringify(ids)}`);
    const seq = ready.sequence || first.sequence;
    const mkTarget = region_id => ({ mirror_subscription_id: subscription_id, document_id: tab.document_id, generation, sequence: seq, region_id });
    const leases = {};
    const ended = { slotted: 0, sibShadow: 0, ext: 0 };
    try {
      for (const key of ['slotted', 'sibShadow', 'ext']) {
        const lease = await host.mirror.v2.regions.resolve(mkTarget(ids[key]), stream.scope);
        lease.attachDisplay({ subscription_id: `disp-${key}`, observed_by: stream.scope, tab_id, endLease() { ended[key]++; }, close() {} });
        leases[key] = lease;
      }
      const watched = host.mirror.v2.regions.prepareScroll(stream, ids.scroller);
      assert.deepEqual(watched, [ids.slotted], 'Shadow DOM scroller must watch slotted light-DOM canvas only');
      assert.equal(ended.slotted, 1, 'slotted canvas direct lease must end on Shadow DOM container scroll');
      assert.equal(ended.sibShadow, 0, 'same-shadow sibling canvas outside scroller must stay untouched');
      assert.equal(ended.ext, 0, 'external sibling canvas must stay untouched');
    } finally {
      for (const lease of Object.values(leases)) await lease.close();
    }
  },
  {},
));

test('Row 1449: external SVG sprite preserves root <svg> attributes and CDATA <style>/<text> while stripping embedded javascript:', () => mirrored(
  '<svg width="40" height="40"><use id="u" href="/sprite-cdata.svg#icon" width="40" height="40"/></svg>',
  async ({ next, evaluate }) => {
    await new Promise(resolve => setTimeout(resolve, 300));
    const packets = [await next()];
    const use = rows(packets[0].nodes).find(r => r.tag === 'use');
    assert.equal(use?.attrs?.href, '#icon');
    assert.match(use?.res ?? '', /^r[0-9]+$/);
    for (let i = 0; i < 6 && !packets.some(p => p.resources.some(r => r.key === use.res)); i++) packets.push(await next(1000));
    const res = packets.flatMap(p => p.resources).find(r => r.key === use.res);
    assert.ok(res?.data_base64, 'sanitized SVG sprite resource must arrive');
    const text = Buffer.from(res.data_base64, 'base64').toString('utf8');

    // Parse in real Chrome DOMParser to verify valid XML, root attributes, CDATA text/style, and viewer-validator compatibility.
    const parsed = await evaluate(`(() => {
      const xml = ${JSON.stringify(text)};
      const doc = new DOMParser().parseFromString(xml, 'image/svg+xml');
      const root = doc.documentElement;
      const nodes = [root, ...root.querySelectorAll('*')];
      const badNodeTypes = [];
      const badAttrs = [];
      for (const el of nodes) {
        for (const ch of el.childNodes) if (ch.nodeType !== 1 && ch.nodeType !== 3) badNodeTypes.push(ch.nodeType);
        for (const { name, value } of el.attributes) {
          const lower = name.toLowerCase();
          if (lower.startsWith('on') || /javascript:/i.test(value) || /evil\\.test/i.test(value)) badAttrs.push([name, value]);
        }
      }
      return {
        tag: root?.localName,
        ns: root?.namespaceURI,
        parserError: !!doc.querySelector('parsererror'),
        rootId: root?.getAttribute('id'),
        rootViewBox: root?.getAttribute('viewBox'),
        rootFill: root?.getAttribute('fill'),
        rootStroke: root?.getAttribute('stroke'),
        rootStrokeWidth: root?.getAttribute('stroke-width'),
        rootClass: root?.getAttribute('class'),
        rootStyle: root?.getAttribute('style') ?? '',
        styleText: doc.querySelector('style')?.textContent ?? '',
        labelText: doc.querySelector('text')?.textContent ?? '',
        badNodeTypes,
        badAttrs,
      };
    })()`);

    assert.equal(parsed.parserError, false, `sprite XML must parse cleanly: ${text}`);
    assert.equal(parsed.tag, 'svg');
    assert.equal(parsed.ns, 'http://www.w3.org/2000/svg');
    assert.equal(parsed.rootId, 'root-badge', `root <svg id> must be preserved (${text})`);
    assert.equal(parsed.rootViewBox, '0 0 24 24', 'root <svg viewBox> must be preserved');
    assert.equal(parsed.rootFill, 'none', 'root <svg fill> must be preserved');
    assert.equal(parsed.rootStroke, 'currentColor', 'root <svg stroke> must be preserved');
    assert.equal(parsed.rootStrokeWidth, '2', 'root <svg stroke-width> must be preserved');
    assert.equal(parsed.rootClass, 'icon-set', 'root <svg class> must be preserved');
    assert.match(parsed.rootStyle, /color:\s*rgb\(12,\s*34,\s*56\)/, `root <svg style> must preserve safe rules (${parsed.rootStyle})`);
    assert.match(parsed.styleText, /\.st0\s*\{\s*fill:\s*rgb\(10,\s*120,\s*200\)/, `CDATA <style> rule must survive (${parsed.styleText})`);
    assert.equal(parsed.labelText, 'OK', `CDATA <text> content must survive (${parsed.labelText})`);
    assert.deepEqual(parsed.badNodeTypes, [], 'emitted sprite must contain only element/text nodes');
    assert.deepEqual(parsed.badAttrs, [], `emitted sprite must strip on*, embedded javascript:, and evil.test (${JSON.stringify(parsed.badAttrs)})`);
    assert.ok(!text.includes('evil.test'), 'external URLs in root style and CDATA style must be stripped');
    assert.ok(!/javascript:/i.test(text), 'embedded javascript: substrings must be stripped so viewer validator accepts sprite');
  },
  {
    '/sprite-cdata.svg': {
      type: 'image/svg+xml',
      body: '<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg" id="root-badge" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" class="icon-set" style="color: rgb(12, 34, 56); background: url(http://evil.test/root.png)" onclick="alert(1)" data-note="see javascript:alert(1)"><style><![CDATA[.st0{fill:rgb(10,120,200)} .bad{background:url(http://evil.test/cdata.png)}]]></style><symbol id="icon" viewBox="0 0 24 24"><path class="st0" d="M2 2 L22 22" data-desc="prefix javascript:bad"/><text><![CDATA[OK]]></text></symbol></svg>',
    },
  },
));

test('Row 1449: Shadow DOM wrapper attr mutations end direct leases and break steadiness for slotted canvas in real Chrome', () => mirrored(
  `<style>body{margin:0;position:relative}</style>
   <div id="host" style="position:absolute;left:10px;top:10px">
     <canvas id="slotted" width="80" height="60" style="display:block;width:80px;height:60px"></canvas>
   </div>
   <canvas id="external" width="80" height="60" style="position:absolute;left:240px;top:10px;display:block;width:80px;height:60px"></canvas>
   <script>
     const host = document.getElementById('host');
     const sr = host.attachShadow({ mode: 'open' });
     sr.innerHTML = '<div id="wrap" style="padding:4px"><slot></slot></div><canvas id="shadowSib" width="80" height="60" style="display:block;margin-top:12px;width:80px;height:60px"></canvas>';
     for (const c of [document.getElementById('slotted'), document.getElementById('external'), sr.getElementById('shadowSib')]) {
       const g = c.getContext('2d'); g.fillStyle = '#08a'; g.fillRect(0, 0, 80, 60);
     }
     window.__sr = sr;
   </script>`,
  async ({ host, subscription_id, generation, next, evaluate }) => {
    await next();
    await evaluate(`document.body.setAttribute('data-ready', '1'); true`);
    const warm = await next(1000);
    const stream = host.mirror.streams.get(subscription_id);
    const ids = await host.mirror.v2.evaluate(stream.world, `(() => {
      const obs = ${stream.world.ref};
      return {
        slotted: obs.idOfNode.call(document.getElementById('slotted')),
        shadowSib: obs.idOfNode.call(document.getElementById('host').shadowRoot.getElementById('shadowSib')),
        external: obs.idOfNode.call(document.getElementById('external')),
      };
    })()`);
    assert.ok(ids.slotted && ids.shadowSib && ids.external);

    const open = async (region_id, subId) => {
      const lease = await host.mirror.v2.regions.resolve({
        mirror_subscription_id: subscription_id, generation, document_id: stream.document_id, sequence: warm.sequence, region_id,
      }, stream.scope);
      let ended = 0;
      const disp = { subscription_id: subId, observed_by: stream.scope, tab_id: stream.tab_id, endLease: () => { ended++; }, close() {} };
      host.displays.set(subId, disp);
      lease.attachDisplay(disp);
      return { lease, disp, ended: () => ended };
    };
    const slotted = await open(ids.slotted, 'disp-slotted');
    const shadowSib = await open(ids.shadowSib, 'disp-shadow');
    const external = await open(ids.external, 'disp-external');
    try {
      // 1. Non-layout attribute mutation on Shadow DOM wrapper around <slot> breaks steadiness for slotted canvas only.
      await evaluate(`window.__sr.getElementById('wrap').setAttribute('data-state', 'active'); true`);
      await next(1000);
      assert.equal(slotted.lease.isSteady(), false, 'slotted canvas must break steadiness on shadow wrapper data-state attr');
      assert.equal(shadowSib.lease.isSteady(), true, 'same-shadow sibling canvas must stay steady');
      assert.equal(external.lease.isSteady(), true, 'external sibling canvas must stay steady');
      assert.equal(await slotted.lease.publishCurrent(), true);
      assert.equal(slotted.lease.isSteady(), true);

      // 2. Layout-affecting style mutation on Shadow DOM wrapper ends slotted direct lease and retires moved crop, sparing siblings.
      await evaluate(`window.__sr.getElementById('wrap').style.transform = 'translateX(40px)'; true`);
      await next(1000);
      await stream.chain;
      assert.ok(slotted.ended() >= 1, 'slotted canvas direct lease must end on shadow wrapper transform style mutation');
      assert.equal(slotted.lease.isAlive(), false, 'slotted canvas lease must retire after shadow wrapper moves it');
      assert.equal(shadowSib.ended(), 0, 'same-shadow sibling direct lease must stay active');
      assert.equal(shadowSib.lease.isAlive(), true, 'same-shadow sibling lease must stay alive');
      assert.equal(external.ended(), 0, 'external sibling direct lease must stay active');
      assert.equal(external.lease.isAlive(), true, 'external sibling lease must stay alive');
    } finally {
      for (const item of [slotted, shadowSib, external]) {
        await item.lease.close().catch(() => {});
        host.displays.delete(item.disp.subscription_id);
      }
    }
  },
  {},
));

test('Row 1449: first non-scroll delta after snapshot and navigation keeps direct region leases alive while real scrolls end them', () => mirrored(
  `<style>body{margin:0;height:2000px}</style>
   <div id="hud">0:00</div>
   <canvas id="c" width="120" height="80" style="display:block;width:120px;height:80px"></canvas>
   <script>const g=document.getElementById('c').getContext('2d');g.fillStyle='#0a8';g.fillRect(0,0,120,80);</script>`,
  async ({ host, subscription_id, generation, next, evaluate }) => {
    const openCanvas = async (seq, subId) => {
      const stream = host.mirror.streams.get(subscription_id);
      const cid = await host.mirror.v2.evaluate(stream.world, `${stream.world.ref}.idOfNode.call(document.getElementById('c'))`);
      assert.ok(cid, 'canvas mirror id must exist');
      const lease = await host.mirror.v2.regions.resolve({
        mirror_subscription_id: subscription_id, generation, document_id: stream.document_id, sequence: seq, region_id: cid,
      }, stream.scope);
      let ended = 0;
      const disp = { subscription_id: subId, observed_by: stream.scope, tab_id: stream.tab_id, endLease: () => { ended++; }, close() {} };
      host.displays.set(subId, disp);
      lease.attachDisplay(disp);
      return { lease, disp, ended: () => ended };
    };

    // 1. Fresh snapshot at [0,0]: first non-scroll HUD delta must NOT tear down the direct lease.
    const snap1 = await next();
    const r1 = await openCanvas(snap1.sequence, 'disp-p1');
    let r2 = null;
    try {
      await evaluate(`document.getElementById('hud').textContent = '0:01'; true`);
      await next(1000);
      assert.equal(r1.ended(), 0, 'first non-scroll delta after snapshot must not end direct region lease');
      assert.equal(r1.lease.isSteady(), true, 'first non-scroll delta after snapshot must keep lease steady');

      // 2. Real page scroll to [0, 120] MUST end direct region lease.
      await evaluate(`window.scrollTo(0, 120); true`);
      await next(1000);
      assert.ok(r1.ended() >= 1, 'real page scroll must end direct region lease');
      await r1.lease.close();
      host.displays.delete(r1.disp.subscription_id);

      // 3. Navigate to /page2 (reset at [0,0]): stale page1 pageScroll [0,120] must NOT leak and kill page2 lease on first HUD delta.
      await evaluate(`location.href = '/page2'; true`).catch(() => {});
      for (let i = 0; i < 400 && await evaluate(`location.pathname === '/page2' && document.readyState === 'complete'`).catch(() => false) !== true; i++) await settle(25);
      await host.request({ op: 'state' });
      let snap2 = await next(4000);
      for (let i = 0; i < 8 && !(snap2.reset && !snap2.fallback); i++) snap2 = await next(4000);
      assert.equal(snap2.reset, true, 'navigation must emit reset snapshot');
      assert.ok(!snap2.fallback, 'page2 snapshot must not be fallback');
      r2 = await openCanvas(snap2.sequence, 'disp-p2');

      await evaluate(`document.getElementById('hud').textContent = 'ready'; true`);
      await next(1000);
      assert.equal(r2.ended(), 0, 'first non-scroll delta after navigation must not inherit prior page scroll and end direct lease');
      assert.equal(r2.lease.isSteady(), true, 'first non-scroll delta after navigation must keep lease steady');

      // 4. Scrolling page2 to the exact prior page1 scroll offset [0, 120] MUST still be detected and end the lease.
      await evaluate(`window.scrollTo(0, 120); true`);
      await next(1000);
      assert.ok(r2.ended() >= 1, 'real scroll on page2 to prior page1 scroll offset must end direct lease');
    } finally {
      for (const item of [r1, r2]) {
        if (!item) continue;
        await item.lease.close().catch(() => {});
        host.displays.delete(item.disp.subscription_id);
      }
    }
  },
  {
    '/page2': {
      type: 'text/html',
      body: `<!doctype html><style>body{margin:0;height:2000px}</style><div id="hud">p2</div><canvas id="c" width="120" height="80" style="display:block;width:120px;height:80px"></canvas><script>const g=document.getElementById('c').getContext('2d');g.fillStyle='#c40';g.fillRect(0,0,120,80);</script>`,
    },
  },
));

test('Row 1449: opaque CSS Color 4 overlays (oklch, display-p3) exclude covered canvases while translucent and /none overlays do not', () => mirrored(
  `<style>
     body { margin: 0; position: relative; }
     canvas, .cover { position: absolute; width: 100px; height: 80px; display: block; }
     #cOklch, #ovOklch { left: 10px; top: 10px; }
     #cP3, #ovP3 { left: 130px; top: 10px; }
     #cSemi, #ovSemi { left: 250px; top: 10px; }
     #cNone, #ovNone { left: 370px; top: 10px; }
     #ovOklch { background: oklch(0.25 0.05 260); }
     #ovP3 { background: color(display-p3 0.1 0.2 0.3); }
     #ovSemi { background: oklch(0.25 0.05 260 / 0.5); }
     #ovNone { background: oklch(0.25 0.05 260 / none); }
   </style>
   <canvas id="cOklch" width="100" height="80"></canvas><div id="ovOklch" class="cover"></div>
   <canvas id="cP3" width="100" height="80"></canvas><div id="ovP3" class="cover"></div>
   <canvas id="cSemi" width="100" height="80"></canvas><div id="ovSemi" class="cover"></div>
   <canvas id="cNone" width="100" height="80"></canvas><div id="ovNone" class="cover"></div>
   <script>
     for (const id of ['cOklch', 'cP3', 'cSemi', 'cNone']) {
       const g = document.getElementById(id).getContext('2d');
       g.fillStyle = '#08a'; g.fillRect(0, 0, 100, 80);
     }
   </script>`,
  async ({ host, subscription_id, tab_id, next }) => {
    await next();
    const stream = host.mirror.streams.get(subscription_id);
    const tab = host.tabs.get(tab_id);
    const ids = await host.mirror.v2.evaluate(stream.world, `(() => {
      const obs = ${stream.world.ref};
      return {
        oklch: obs.idOfNode.call(document.getElementById('cOklch')),
        p3: obs.idOfNode.call(document.getElementById('cP3')),
        semi: obs.idOfNode.call(document.getElementById('cSemi')),
        noneAlpha: obs.idOfNode.call(document.getElementById('cNone')),
      };
    })()`);
    assert.ok(ids.oklch && ids.p3 && ids.semi && ids.noneAlpha);

    const rOklch = await host.mirror.v2.regionBox(stream, tab, ids.oklch);
    const rP3 = await host.mirror.v2.regionBox(stream, tab, ids.p3);
    const rSemi = await host.mirror.v2.regionBox(stream, tab, ids.semi);
    const rNone = await host.mirror.v2.regionBox(stream, tab, ids.noneAlpha);

    assert.equal(rOklch?.missing, 'excluded', 'opaque oklch() overlay must exclude covered canvas');
    assert.equal(rP3?.missing, 'excluded', 'opaque color(display-p3 ...) overlay must exclude covered canvas');
    assert.equal(rSemi?.box?.id, ids.semi, 'translucent oklch(... / 0.5) overlay must keep canvas visible');
    assert.equal(rNone?.box?.id, ids.noneAlpha, 'transparent oklch(... / none) overlay must keep canvas visible');
  },
  {},
));

test('MP-08/MP-10 Row 1449: programmatic blur in light DOM, Shadow DOM, and same-origin iframe wakes observer and clears focused', () => mirrored(
  `<button id="lightBtn" type="button">Light</button>
   <div id="host"></div>
   <iframe id="sub" src="/sub" style="width:240px;height:80px;border:0"></iframe>
   <script>
     const sr = document.getElementById('host').attachShadow({ mode: 'open' });
     sr.innerHTML = '<button id="shadowBtn" type="button">Shadow</button>';
   </script>`,
  async ({ next, evaluate }) => {
    await new Promise(resolve => setTimeout(resolve, 400));
    const snap = await next(3000);
    assert.equal(snap.reset, true);
    // Wait for any initial post-snapshot settle packet so waitDrain(500) is genuinely idle.
    await new Promise(resolve => setTimeout(resolve, 600));
    const waitFocused = async (wantNonNull, label, trigger) => {
      const pending = next(1500);
      await new Promise(resolve => setTimeout(resolve, 40));
      const t0 = performance.now();
      await trigger();
      const pkt = await pending;
      const elapsedMs = Math.round(performance.now() - t0);
      assert.equal(wantNonNull ? pkt.focused !== null : pkt.focused === null, true, `${label}: expected focused ${wantNonNull ? '!== null' : '=== null'}, got ${pkt.focused} (${elapsedMs} ms)`);
      assert.ok(elapsedMs < 300, `${label}: must wake immediately via focusin/focusout instead of waiting out 500 ms poll (took ${elapsedMs} ms)`);
      return pkt.focused;
    };

    // 1. Light DOM button focus -> programmatic blur (must wake immediately via focusout, not wait for 500ms poll).
    const lightId = await waitFocused(true, 'light focus', () => evaluate(`document.getElementById('lightBtn').focus(); true`));
    assert.ok(lightId);
    assert.equal(await waitFocused(false, 'light blur', () => evaluate(`document.getElementById('lightBtn').blur(); true`)), null);

    // 2. Shadow DOM button focus -> programmatic blur.
    const shadowId = await waitFocused(true, 'shadow focus', () => evaluate(`document.getElementById('host').shadowRoot.getElementById('shadowBtn').focus(); true`));
    assert.ok(shadowId && shadowId !== lightId);
    assert.equal(await waitFocused(false, 'shadow blur', () => evaluate(`document.getElementById('host').shadowRoot.getElementById('shadowBtn').blur(); true`)), null);

    // 3. Same-origin iframe button focus -> programmatic blur.
    const frameBtnId = await waitFocused(true, 'iframe focus', () => evaluate(`document.getElementById('sub').contentDocument.getElementById('frameBtn').focus(); true`));
    assert.ok(frameBtnId && frameBtnId !== lightId && frameBtnId !== shadowId);
    assert.equal(await waitFocused(false, 'iframe blur', () => evaluate(`document.getElementById('sub').contentDocument.getElementById('frameBtn').blur(); true`)), null);
  },
  { '/sub': { type: 'text/html', body: '<!doctype html><button id="frameBtn" type="button">Frame</button>' } },
));

test('MP-08/MP-10 Row 1449: first-paint cross-origin sheet shared with same-origin child iframe prunes against each document root', () => {
  const pad = Array.from({ length: 1200 }, (_, i) => `.unused-pad-${i}{margin:${i % 10}px;padding:1px}`).join('\n');
  const sharedCss = `.top-only{color:rgb(10,20,30)}\n.frame-only{background:rgb(40,50,60)}\n${pad}`;
  return mirrored(
    `<link rel="stylesheet" href="http://localhost:PORT/shared.css">
     <div class="top-only">top</div>
     <iframe id="sub" src="/child" style="width:240px;height:120px;border:0"></iframe>`,
    async ({ next }) => {
      await new Promise(resolve => setTimeout(resolve, 400));
      const snap = await next(3000);
      assert.equal(snap.reset, true);
      const nodes = new Map();
      let id = 0;
      for (const row of snap.nodes) { id += row[0]; nodes.set(`n${id}`, { kind: row[1], tag: row[2], attrs: row[3] ?? {}, parent: row[4] ? `n${row[4]}` : null, css: row[5] }); }
      const cssById = new Map();
      for (const [nid, rec] of nodes) if (rec.tag === 'style' && rec.css) cssById.set(nid, rec.css);
      for (const op of snap.ops ?? []) if (op.op === 'css' && typeof op.css === 'string') cssById.set(op.id, op.css);
      // Collect additional css ops if deferred to next immediate packet, stopping once both style nodes are populated.
      const styleIds = [...nodes.entries()].filter(([, rec]) => rec.tag === 'style').map(([nid]) => nid);
      for (let i = 0; i < 4 && styleIds.some(sid => !cssById.has(sid)); i++) {
        const pkt = await next(800);
        for (const op of pkt.ops ?? []) if (op.op === 'css' && typeof op.css === 'string') cssById.set(op.id, op.css);
      }
      const allCss = [...cssById.values()];
      assert.ok(allCss.length >= 2, `expected both top and child iframe stylesheets (got ${allCss.length})`);
      assert.ok(allCss.some(text => text.includes('.top-only')), 'top document sheet must keep .top-only');
      assert.ok(allCss.some(text => text.includes('.frame-only')), `same-origin child iframe sheet must keep .frame-only instead of reusing top-document prune (${allCss.map(s => s.slice(0, 80)).join(' | ')})`);
    },
    {
      '/shared.css': { type: 'text/css', body: sharedCss },
      '/child': { type: 'text/html', body: '<!doctype html><link rel="stylesheet" href="http://localhost:PORT/shared.css"><div class="frame-only">child</div>' },
    },
  );
});

test('MP-08/MP-10 Row 1449: initial snapshot collects ShadowRoot WAAPI fill:forwards styles and arms timer for running ShadowRoot WAAPI', () => mirrored(
  `<div id="host"></div>
   <script>
     const sr = document.getElementById('host').attachShadow({ mode: 'open' });
     sr.innerHTML = '<div id="done" style="width:80px;height:40px;opacity:0">Done</div><div id="run" style="width:80px;height:40px;opacity:0">Run</div>';
     sr.getElementById('done').animate([{ opacity: 0 }, { opacity: 1 }], { duration: 1, fill: 'forwards' });
     sr.getElementById('run').animate([{ opacity: 0.1 }, { opacity: 0.9 }], { duration: 2000, fill: 'forwards' });
   </script>`,
  async ({ next }) => {
    await new Promise(resolve => setTimeout(resolve, 100));
    const snap = await next(3000);
    assert.equal(snap.reset, true);
    const parsed = rows(snap.nodes);
    const doneRec = parsed.find(r => r.attrs?.id === 'done');
    const runRec = parsed.find(r => r.attrs?.id === 'run');
    assert.ok(doneRec && runRec, 'both Shadow DOM animated elements must be in snapshot');
    assert.match(doneRec.attrs?.style ?? '', /opacity\s*:\s*1\b/, `ShadowRoot fill:forwards WAAPI style must be present on initial snapshot (got ${JSON.stringify(doneRec.attrs?.style)})`);
    assert.match(runRec.attrs?.style ?? '', /opacity\s*:\s*0\.[1-9]/, `ShadowRoot running WAAPI style must be present on initial snapshot (got ${JSON.stringify(runRec.attrs?.style)})`);

    // Running ShadowRoot WAAPI animation must wake via armed waapiTimer (~100ms) without waiting out 500ms poll.
    const t0 = performance.now();
    const tick = await next(1500);
    const dt = Math.round(performance.now() - t0);
    const runOp = (tick.ops ?? []).find(op => op.op === 'attr' && op.id === runRec.id && op.name === 'style');
    assert.ok(runOp, `running ShadowRoot WAAPI must emit style update op (dt=${dt} ms)`);
    assert.ok(dt < 350, `running ShadowRoot WAAPI must tick promptly via waapiTimer instead of 500 ms poll (took ${dt} ms)`);
  },
  {},
));

test('MP-10: density-2 viewer preloads @media (min-resolution: 2dppx) nested inside CSS Nesting and @scope rules', () => mirrored(
  `<style>
    .hero {
      width: 30px; height: 40px;
      background-image: url("/one.svg");
      @media (min-resolution: 2dppx) {
        background-image: url("/nested-2x.svg");
        &.featured { background-image: url("/feat-2x.svg"); }
        &.absent { background-image: url("/absent-2x.svg"); }
      }
    }
    @scope (.card) {
      @media (min-resolution: 2dppx) {
        :scope { background-image: url("/scope-2x.svg"); }
        > .icon { background-image: url("/icon-2x.svg"); }
      }
    }
    @scope (.missing) {
      @media (min-resolution: 2dppx) {
        :scope { background-image: url("/missing-scope-2x.svg"); }
        .icon { background-image: url("/outside-scope-2x.svg"); }
      }
    }
  </style>
  <link rel="stylesheet" href="http://localhost:PORT/cross-nested.css">
  <div class="hero featured"></div>
  <div class="card"><span class="icon"></span></div>
  <div class="cross-box"></div>`,
  async ({ next, requested }) => {
    const delivered = [];
    const fills = () => new Set(delivered.map(r => /fill="#(\w+)"/.exec(Buffer.from(r.data_base64, 'base64').toString())?.[1]).filter(Boolean));
    const expected = ['112233', '223344', '334455', '445566', '556677'];
    for (let i = 0; i < 24 && !expected.every(c => fills().has(c)); i++) {
      delivered.push(...(await next(400)).resources);
    }
    const got = fills();
    for (const color of expected) {
      assert.equal(got.has(color), true, `expected 2x CSS resource #${color} to arrive (got: ${[...got].join(',')})`);
    }
    assert.equal(requested.includes('/absent-2x.svg'), false, 'unmatched nested selector &.absent must not preload');
    assert.equal(requested.includes('/missing-scope-2x.svg'), false, 'unmatched @scope (.missing) :scope must not preload');
    assert.equal(requested.includes('/outside-scope-2x.svg'), false, 'ordinary .icon inside absent @scope (.missing) must not match .icon outside scope');
  },
  {
    ...DENSITY_ROUTES,
    '/nested-2x.svg': SVG('112233'),
    '/feat-2x.svg': SVG('223344'),
    '/scope-2x.svg': SVG('334455'),
    '/icon-2x.svg': SVG('445566'),
    '/x-nested-2x.svg': SVG('556677'),
    '/absent-2x.svg': SVG('aa0000'),
    '/missing-scope-2x.svg': SVG('bb0000'),
    '/outside-scope-2x.svg': SVG('cc0000'),
    '/cross-nested.css': {
      type: 'text/css',
      body: '.cross-box { background-image: url("/one.svg"); @media (min-resolution: 2dppx) { background-image: url("/x-nested-2x.svg"); } }',
    },
  },
  { device_scale_factor: 2 },
));

test('MP-10: first-paint CSS pruning preserves CSSStyleRule blocks with matching nested rules (:is, :not, @media, @scope) while pruning unused nested blocks', () => {
  const mkSheet = (prefix, r1, r2, r3, r4) => [
    Array.from({ length: 1200 }, (_, i) => `.${prefix}-pad-unused-${i} { color: rgb(10, 20, 30); }`).join('\n'),
    `.${prefix}-present-base { display: block; }`,
    `.${prefix}-absent-is { color: red; :is(.present, &) { background-color: rgb(${r1}, 2, 3); } }`,
    `.${prefix}-absent-not { color: red; .other:not(&) { border-top-width: ${r2}px; } }`,
    `.${prefix}-absent-media { color: red; @media (min-width: 1px) { :is(.present, &) { padding-left: ${r3}px; } } }`,
    `.${prefix}-absent-scope { color: red; @scope (.present) { :scope { margin-top: ${r4}px; } } }`,
    `.${prefix}-absent-unused { color: red; &.child { opacity: 0.5; } @media (min-width: 1px) { color: blue; } }`,
  ].join('\n');
  const sameCss = mkSheet('same', 11, 17, 21, 29);
  const crossCss = mkSheet('cross', 31, 37, 41, 49);
  assert(sameCss.length > 36 * 1024 && crossCss.length > 36 * 1024, 'fixture sheets must exceed 32 KB FIRST_PAINT_SHEET threshold');
  return mirrored(
    `<link rel="stylesheet" href="/nested-same.css"><link rel="stylesheet" href="http://localhost:PORT/nested-cross.css"><div class="present same-present-base cross-present-base">p</div><div class="other">o</div>`,
    async ({ next }) => {
      await new Promise(resolve => setTimeout(resolve, 300));
      const first = JSON.stringify(await next(0, true));
      // Same-origin sheet (observer pruned())
      assert.equal(first.includes('same-pad-unused-0'), false, 'same-origin sheet must be first-paint pruned');
      assert.match(first, /rgb\(11,\s*2,\s*3\)/, 'same-origin must preserve nested :is(.present, &)');
      assert.match(first, /17px/, 'same-origin must preserve nested .other:not(&)');
      assert.match(first, /21px/, 'same-origin must preserve nested @media :is(.present, &)');
      assert.match(first, /29px/, 'same-origin must preserve nested @scope (.present)');
      assert.equal(first.includes('same-absent-unused'), false, 'same-origin must still prune unused nested rule');
      // Cross-origin sheet (kernel cssRules() / prunedCss() / ruleSelectors())
      assert.equal(first.includes('cross-pad-unused-0'), false, 'cross-origin sheet must be first-paint pruned');
      assert.match(first, /rgb\(31,\s*2,\s*3\)/, 'cross-origin must preserve nested :is(.present, &)');
      assert.match(first, /37px/, 'cross-origin must preserve nested .other:not(&)');
      assert.match(first, /41px/, 'cross-origin must preserve nested @media :is(.present, &)');
      assert.match(first, /49px/, 'cross-origin must preserve nested @scope (.present)');
      assert.equal(first.includes('cross-absent-unused'), false, 'cross-origin must still prune unused nested rule');
    },
    {
      '/nested-same.css': { type: 'text/css', body: sameCss },
      '/nested-cross.css': { type: 'text/css', body: crossCss },
    },
  );
});

test('MP-10/MP-11: mirrorResourceType delivers SVGs with >512-byte license comments, post-DOCTYPE comments, and Illustrator DTD subsets', () => mirrored(
  `<img id="lic" src="/license.svg" width="30" height="40">
   <img id="post" src="/post-doctype.svg" width="30" height="40">
   <img id="dtd" src="/illustrator-dtd.svg" width="30" height="40">`,
  async ({ next }) => {
    const view = imageViews(await next(), ['lic', 'post', 'dtd']);
    const expected = [['lic', '114477', null], ['post', '225588', null], ['dtd', '336699', null]];
    assert.deepEqual(await settleImages(next, view, expected), expected);
  },
  {
    '/license.svg': {
      type: 'image/svg+xml',
      body: `<?xml version="1.0" encoding="UTF-8"?>\n<!-- ${'Apache License 2.0 header padding '.repeat(30)}-->\n<svg xmlns="http://www.w3.org/2000/svg" width="30" height="40"><path fill="#114477" d="M0 0h30v40H0z"/></svg>`,
    },
    '/post-doctype.svg': {
      type: 'image/svg+xml',
      body: `<?xml version="1.0"?>\n<!DOCTYPE svg PUBLIC "-//W3C//DTD SVG 1.1//EN" "http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd">\n<!-- Generator: Inkscape -->\n<?xml-stylesheet type="text/css" href="x.css"?>\n<svg xmlns="http://www.w3.org/2000/svg" width="30" height="40"><path fill="#225588" d="M0 0h30v40H0z"/></svg>`,
    },
    '/illustrator-dtd.svg': {
      type: 'image/svg+xml',
      body: `<?xml version="1.0" encoding="utf-8"?>\n<!DOCTYPE svg PUBLIC "-//W3C//DTD SVG 1.1//EN" "http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd" [\n  <!ENTITY ns_svg "http://www.w3.org/2000/svg">\n]>\n<svg xmlns="http://www.w3.org/2000/svg" width="30" height="40"><path fill="#336699" d="M0 0h30v40H0z"/></svg>`,
    },
  },
));

test('Row 1449: SVG stack :target pinning handles dotted/colon fragment IDs and preserves ::target-text, :target-within, url(), strings, and comments', () => {
  const stack = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><style>/* :target comment */
svg > [id] { display: none; }
svg > [id]:target { display: inline; }
.icon\\: { display: none; }
.icon\\::target { display: inline; }
::target-text { fill: red; }
g:target-within { opacity: 0.5; }
.lbl::after { content: ":target"; }
#dot { fill: url(#paint:target); }</style><defs><linearGradient id="paint:target"><stop offset="0" stop-color="#00aa00"/></linearGradient></defs><rect id="icon.home" width="24" height="24" fill="url(#paint:target)"/><circle id="ui:dot" cx="12" cy="12" r="10" fill="url(#paint:target)"/></svg>`;
  return mirrored(
    `<img id="a" src="/stack.svg#icon.home" width="24" height="24"><img id="b" src="/stack.svg#ui:dot" width="24" height="24">`,
    async ({ next }) => {
      const resources = new Map();
      const deadline = Date.now() + 5000;
      while (Date.now() < deadline && resources.size < 2) {
        const packet = await next(500);
        for (const r of packet.resources ?? []) {
          if (r.mime_type === 'image/svg+xml' && r.data_base64) {
            const text = Buffer.from(r.data_base64, 'base64').toString('utf8');
            if (text.includes('icon.home') && text.includes('ui:dot')) resources.set(r.key, text);
          }
        }
      }
      assert.equal(resources.size, 2, 'both fragmented SVG stack variants must materialize');
      const bodies = [...resources.values()];
      const home = bodies.find(s => s.includes('svg > [id][id="icon.home"]'));
      const dot = bodies.find(s => s.includes('svg > [id][id="ui:dot"]'));
      assert.ok(home, 'dotted fragment #icon.home must pin :target to [id="icon.home"]');
      assert.ok(dot, 'colon fragment #ui:dot must pin :target to [id="ui:dot"]');
      assert.ok(home.includes('.icon\\:[id="icon.home"] { display: inline; }'), ':target after escaped colon must pin for #icon.home');
      assert.ok(dot.includes('.icon\\:[id="ui:dot"] { display: inline; }'), ':target after escaped colon must pin for #ui:dot');
      for (const svg of [home, dot]) {
        assert.ok(svg.includes('/* :target comment */'), 'CSS comment must stay untouched');
        assert.ok(svg.includes('::target-text { fill: red; }'), '::target-text pseudo-element must stay untouched');
        assert.ok(svg.includes('g:target-within { opacity: 0.5; }'), ':target-within must stay untouched');
        assert.ok(svg.includes('content: ":target";'), 'quoted string must stay untouched');
        assert.ok(svg.includes('fill: url(#paint:target);'), 'url(#paint:target) must stay untouched');
      }
    },
    { '/stack.svg': { type: 'image/svg+xml', body: stack } },
  );
});

test('MP-08/MP-10 Row 1449: navigation committing mid-Mirror2.world() retries on the destination document instead of failing with uniqueContextId not found', () => mirrored(
  '<title>Start</title><p>start</p>',
  async ({ host, next, evaluate, tab_id, generation }) => {
    const first = await next();
    assert.equal(first.reset, true);
    const origin = await evaluate('location.origin');
    await host.request({ op: 'navigate', tab_id, generation, url: `${origin}/bounce` });
    const bounceDoc = host.tabs.get(tab_id).document_id;
    const origEnsure = host.browser.ensureFocusWorld.bind(host.browser);
    let hookFired = false;
    host.browser.ensureFocusWorld = async (connection, sessionId, targetId, frame, opts) => {
      const world = await origEnsure(connection, sessionId, targetId, frame, opts);
      if (!hookFired && frame?.loaderId === bounceDoc) {
        hookFired = true;
        delete world.mirror2Installed;
        const moved = host.browser.whenDocumentMoves(targetId, bounceDoc);
        await connection.send('Page.navigate', { url: `${origin}/final` }, sessionId);
        await moved.promise;
      }
      return world;
    };
    try {
      const pkt = await next(1000);
      assert.equal(hookFired, true, 'fixture must trigger real Chrome navigation mid-world()');
      assert.equal(pkt.reset, true);
      assert.equal(pkt.fallback ?? null, null);
      assert.ok(JSON.stringify(pkt.nodes).includes('arrived-final'), 'same mirror_next credit must deliver destination document');
    } finally {
      host.browser.ensureFocusWorld = origEnsure;
    }
  },
  {
    '/bounce': { type: 'text/html', body: '<!doctype html><title>Bounce</title><p>bounce</p>' },
    '/final': { type: 'text/html', body: '<!doctype html><title>Final</title><main id="dest">arrived-final</main>' },
  },
));

test('MP-08/MP-10 Row 1449: detaching a sibling cross-origin iframe does not break Mirror2.regionBoxes for a live cross-origin iframe', () => mirrored(
  `<style>body{margin:0}iframe{border:0;display:block}</style>
   <iframe id="ad" src="http://localhost:PORT/ad" width="200" height="120"></iframe>
   <iframe id="player" src="http://localhost:PORT/player" width="320" height="180"></iframe>`,
  async ({ host, next, evaluate, subscription_id, tab_id }) => {
    for (let i = 0; i < 40 && host.mirror.streams.get(subscription_id)?.frames?.size < 2; i++) {
      await next(150);
    }
    const stream = host.mirror.streams.get(subscription_id);
    const tab = host.tabs.get(tab_id);
    assert.equal(stream.frames.size, 2, 'fixture: both cross-origin iframes must be attached');
    const before = await host.mirror.v2.regionBoxes(stream, tab);
    assert.equal(before.length, 2, 'both cross-origin iframes initially report their canvas regions');

    // Remove the first cross-origin iframe so Chrome detaches its OOPIF session BEFORE the next mirror drain forgets it.
    await evaluate('document.getElementById("ad").remove(); true');
    await settle(150);
    const after = await host.mirror.v2.regionBoxes(stream, tab);
    assert.equal(after.length, 1, 'remaining live cross-origin iframe region must still be returned after sibling OOPIF detaches');
    assert.equal(Math.round(after[0].box[2]), 240);
    assert.equal(Math.round(after[0].box[3]), 120);
  },
  {
    '/ad': { type: 'text/html', body: '<!doctype html><body style="margin:0"><canvas id="c1" width="160" height="90"></canvas><script>const g=c1.getContext("2d");g.fillStyle="#c33";g.fillRect(0,0,160,90);</script></body>' },
    '/player': { type: 'text/html', body: '<!doctype html><body style="margin:0"><canvas id="c2" width="240" height="120"></canvas><script>const g=c2.getContext("2d");g.fillStyle="#28a";g.fillRect(0,0,240,120);</script></body>' },
  },
));

test('MP-08/MP-10 Row 1449: mirrored cross-origin CSS preserves rules after @import comments/strings/semicolon-URLs and rewrites escaped-colon :target', () => mirrored(
  `<link rel="stylesheet" href="http://localhost:PORT/sheet.css">
   <div id="hero" class="hero">Hero</div>
   <div id="badge" class="badge">Badge</div>
   <div id="icon" class="icon:">Icon</div>`,
  async ({ next }) => {
    let css = '';
    for (let i = 0; i < 12; i++) {
      const pkt = await next(250);
      for (const op of pkt.ops) if (op.op === 'css' && typeof op.css === 'string') css += op.css;
      for (const val of Object.values(pkt.sheets ?? {})) if (typeof val === 'string') css += val;
      if (css.includes('rgb(1, 2, 3)') && css.includes('chariox-target')) break;
    }
    assert.ok(!/@import/i.test(css), 'sanitized CSS must not retain raw @import');
    assert.match(css, /\.hero\s*\{\s*color:\s*rgb\(1,\s*2,\s*3\);/, 'rule after @import comment must survive');
    assert.match(css, /\.next\s*\{\s*display:\s*grid;/, 'rule after @import string must survive');
    assert.match(css, /\.icon\\:\[chariox-target\]\s*\{\s*color:\s*rgb\(4,\s*5,\s*6\);/, 'escaped colon + :target must rewrite');
  },
  {
    '/sheet.css': {
      type: 'text/css',
      body: [
        '@import "http://localhost:PORT/a;b.css";',
        '/* note: avoid @import in production */',
        '.hero { color: rgb(1, 2, 3); }',
        '.badge::after { content: "use @import safely"; color: green; }',
        '.next { display: grid; }',
        '.icon\\::target { color: rgb(4, 5, 6); }',
      ].join('\n'),
    },
    '/a;b.css': { type: 'text/css', body: '.imported { opacity: 1; }' },
  },
));

test('MP-08/MP-10/MP-11: decoded images emit chariox-intrinsic, pending/broken omit it, and replacement/error/srcset stay consistent', () => {
  const rectSvg = (w, h, fill) => ({ type: 'image/svg+xml', body: `<svg xmlns="http://www.w3.org/2000/svg" width="${w}" height="${h}"><rect width="${w}" height="${h}" fill="#${fill}"/></svg>` });
  return mirrored(
    `<img id="loaded" src="/a.svg"><img id="broken" src="/missing.svg" chariox-intrinsic="888x888"><img id="retina" srcset="/one.svg 1x, /two.svg 2x" src="/one.svg">${LAZY_BELOW_VIEW}<img id="pending" loading="lazy" src="/slow.svg" chariox-intrinsic="999x999">`,
    async ({ next, evaluate }) => {
      const snap = await next();
      const byId = new Map(rows(snap.nodes).filter(r => r.tag === 'img' && r.attrs?.id).map(r => [r.attrs.id, r]));
      const state = new Map([...byId.entries()].map(([domId, rec]) => [domId, { id: rec.id, res: rec.res ?? null, intrinsic: rec.attrs['chariox-intrinsic'] ?? null, density: rec.attrs['chariox-density'] ?? null }]));
      const byNode = new Map([...state.values()].map(s => [s.id, s]));
      const apply = packet => {
        for (const op of packet.ops ?? []) {
          const entry = byNode.get(op.id);
          if (!entry) continue;
          if (op.op === 'res') entry.res = op.res;
          if (op.op === 'attr' && op.name === 'chariox-intrinsic') entry.intrinsic = op.value;
          if (op.op === 'attr' && op.name === 'chariox-density') entry.density = op.value;
        }
      };
      const waitFor = async pred => {
        for (let i = 0; i < 20 && !pred(); i++) apply(await next(300));
        assert.ok(pred(), 'expected image state transition');
      };

      assert.equal(state.get('loaded').intrinsic, '240x160', 'decoded image carries intrinsic size');
      assert.equal(state.get('pending').intrinsic, null, 'source-pending lazy image omits intrinsic size and strips spoofed value');
      assert.equal(state.get('broken').intrinsic, null, 'broken 404 image omits intrinsic size and strips spoofed value');

      // DPR 2 viewer swaps to 2x candidate (400x240 -> 200x120 CSS px); scrolling lazy image into view decodes it.
      await waitFor(() => state.get('retina').density === '2');
      assert.equal(state.get('retina').intrinsic, '200x120', '2x srcset candidate divides physical size by density');
      await evaluate("document.getElementById('pending').scrollIntoView(); true");
      await waitFor(() => state.get('pending').intrinsic === '300x180');

      // Replace loaded image with another decoded image, then with a 404 broken image, then removeAttribute('src').
      await evaluate("document.getElementById('loaded').src = '/b.svg'; true");
      await waitFor(() => state.get('loaded').intrinsic === '400x200');
      const resB = state.get('loaded').res;
      await evaluate("document.getElementById('loaded').src = '/missing2.svg'; true");
      await waitFor(() => state.get('loaded').intrinsic === null && state.get('loaded').res !== resB);
      await evaluate("document.getElementById('loaded').src = '/a.svg'; true");
      await waitFor(() => state.get('loaded').intrinsic === '240x160');
      await evaluate("document.getElementById('loaded').removeAttribute('src'); true");
      await waitFor(() => state.get('loaded').intrinsic === null && state.get('loaded').res === null);
    },
    {
      '/a.svg': rectSvg(240, 160, '179378'),
      '/b.svg': rectSvg(400, 200, 'c86420'),
      '/slow.svg': rectSvg(300, 180, '2060a8'),
      '/one.svg': rectSvg(200, 100, '2255aa'),
      '/two.svg': rectSvg(400, 240, 'aa2255'),
    },
    { device_scale_factor: 2 },
  );
});

test('Row 2546: viewBox-only SVG images emit ratio-only chariox-intrinsic ("W:H") while sized SVGs and raster PNGs keep definite ("WxH")', () => {
  const b64Wide = Buffer.from('<svg viewBox="0 0 600 300" xmlns="http://www.w3.org/2000/svg"><rect width="600" height="300"/></svg>').toString('base64');
  const png150 = Buffer.from(encodePng(150, 150, Buffer.alloc(150 * 150 * 4, 255)), 'base64');
  return mirrored(
    `<style>.c{width:41px}</style>`
    + `<div class="c"><img id="data_vb" src="data:image/svg+xml,%3csvg%20viewBox='0%200%20300%20300'%20xmlns='http://www.w3.org/2000/svg'%3e%3crect%20width='300'%20height='300'/%3e%3c/svg%3e"></div>`
    + `<div class="c"><img id="data_b64_vb" src="data:image/svg+xml;base64,${b64Wide}"></div>`
    + `<div class="c"><img id="data_style_pct" src="data:image/svg+xml,%3csvg%20style='width:100%25'%20viewBox='0%200%20300%20300'%20xmlns='http://www.w3.org/2000/svg'%3e%3crect%20width='300'%20height='300'/%3e%3c/svg%3e"></div>`
    + `<div class="c"><img id="data_style_px" src="data:image/svg+xml,%3csvg%20style='width:150px;height:150px'%20viewBox='0%200%20300%20300'%20xmlns='http://www.w3.org/2000/svg'%3e%3crect%20width='300'%20height='300'/%3e%3c/svg%3e"></div>`
    + `<div class="c"><img id="ext_vb" src="/vb.svg"></div>`
    + `<div class="c"><img id="ext_pct" src="/pct.svg"></div>`
    + `<div class="c"><img id="ext_sized" src="/sized.svg"></div>`
    + `<div class="c"><img id="ext_png" src="/box.png"></div>`
    + `<div class="c"><img id="ext_png_clamped" style="max-width:100%;height:auto" src="/box.png"></div>`,
    async ({ next }) => {
      const snap = await next();
      const intrinsicById = Object.fromEntries(rows(snap.nodes).filter(r => r.tag === 'img' && r.attrs?.id).map(r => [r.attrs.id, r.attrs['chariox-intrinsic'] ?? null]));
      assert.equal(intrinsicById.data_vb, '150:150', 'URI-encoded viewBox-only data SVG emits ratio-only intrinsic');
      assert.equal(intrinsicById.data_b64_vb, '300:150', 'base64 viewBox-only data SVG emits ratio-only intrinsic');
      assert.equal(intrinsicById.data_style_pct, '150:150', 'percentage inline style on data SVG emits ratio-only intrinsic');
      assert.equal(intrinsicById.data_style_px, '150x150', 'definite pixel inline style on data SVG keeps definite intrinsic');
      assert.equal(intrinsicById.ext_vb, '150:150', 'external viewBox-only SVG emits ratio-only intrinsic');
      assert.equal(intrinsicById.ext_pct, '150:150', 'external percentage-sized SVG emits ratio-only intrinsic');
      assert.equal(intrinsicById.ext_sized, '150x150', 'external SVG with definite width/height keeps definite intrinsic');
      assert.equal(intrinsicById.ext_png, '150x150', 'raster 150x150 PNG keeps definite intrinsic');
      assert.equal(intrinsicById.ext_png_clamped, '150x150', 'clamped raster 150x150 PNG keeps definite intrinsic');
    },
    {
      '/vb.svg': { type: 'image/svg+xml', body: '<svg viewBox="0 0 300 300" xmlns="http://www.w3.org/2000/svg"><rect width="300" height="300"/></svg>' },
      '/pct.svg': { type: 'image/svg+xml', body: '<svg width="100%" height="100%" viewBox="0 0 300 300" xmlns="http://www.w3.org/2000/svg"><rect width="300" height="300"/></svg>' },
      '/sized.svg': { type: 'image/svg+xml', body: '<svg width="150" height="150" viewBox="0 0 150 150" xmlns="http://www.w3.org/2000/svg"><rect width="150" height="150"/></svg>' },
      '/box.png': { type: 'image/png', binary: png150 },
    },
  );
});

test('MP-08/MP-10/MP-11: above-the-fold layout mutation while scrolled reconciles Blink anchored scroll promptly without forcing sync layout on the urgent echo', () => mirrored(
  `<style>*{margin:0}#ad{height:0;overflow:hidden}.p{height:100px}</style><div class="p">Top</div><div id="ad"></div>${Array.from({ length: 30 }, (_, i) => `<div id="p${i}" class="p">P${i}</div>`).join('')}`,
  async ({ next, evaluate }) => {
    await next();
    await evaluate('window.scrollTo(0, 1200); true');
    for (let i = 0; i < 6; i++) {
      const p = await next(250);
      if (p.scroll?.[1] === 1200) break;
    }
    // Park a credit before the in-page timer mutates #ad so drain() runs immediately on the mutation.
    const parked = next(1500);
    await evaluate("setTimeout(() => { document.getElementById('ad').style.height = '250px'; }, 40); true");
    let adPacket = await parked;
    for (let i = 0; i < 5 && !(adPacket.ops ?? []).some(op => op.op === 'attr' && op.name === 'style'); i++) {
      adPacket = await next(500);
    }
    assert.ok((adPacket.ops ?? []).some(op => op.op === 'attr' && op.name === 'style'), 'ad expansion style op received');
    let scrollY = adPacket.scroll?.[1];
    for (let i = 0; i < 4 && scrollY !== 1450; i++) {
      const p = await next(500);
      if (p.scroll) scrollY = p.scroll[1];
    }
    assert.equal(scrollY, 1450, 'Blink anchored scrollY must reconcile promptly after above-the-fold DOM expansion');
  },
  {},
));

test("Row 1449: repeated shadow-root adoptedStyleSheets over 16 MB raw stay under CDP reply limit without observer_unavailable fallback", () => mirrored(
  `<div id="hosts"></div><script>` +
  `const css = '.ibm-marker{color:rgb(225,29,72)}' + Array.from({length: 2500}, (_, i) => \`.c4d-rule-\${i}{padding:\${i%16}px;margin:\${i%8}px;border-width:1px;background-color:#fafafa}\`).join('');` +
  `const shared = new CSSStyleSheet(); shared.replaceSync(css);` +
  `const hosts = document.getElementById('hosts');` +
  `for (let i = 0; i < 120; i++) { const el = document.createElement('div'); const sr = el.attachShadow({ mode: 'open' }); sr.adoptedStyleSheets = [shared]; sr.innerHTML = '<span class="ibm-marker">ok</span>'; hosts.appendChild(el); }` +
  `window.__updateSheet = () => shared.replaceSync('.ibm-marker{color:rgb(16,185,129)}' + css.slice(32));` +
  `</script>`,
  async ({ next, evaluate }) => {
    const first = await next(5000);
    assert.equal(first.fallback, undefined, `must not fall back to video (${first.fallback})`);
    assert.equal(first.reset, true);
    const shadows = (first.nodes ?? []).filter(row => row[2] === 2);
    assert.equal(shadows.length, 120, 'all 120 shadow roots must mirror');
    const refs = new Set(shadows.map(row => row[4]?.adopted?.[0]?.ref).filter(Boolean));
    assert.equal(refs.size, 1, 'all 120 shadow roots must share one deduplicated sheet ref');
    const [digest] = [...refs];
    assert.ok(first.sheets?.[digest]?.includes('rgb(225, 29, 72)'), 'deduplicated sheet text must carry the rule');

    // Mutate the shared adopted sheet via replaceSync -> drain() must pick up the updated CSS without stale cache or CDP overflow.
    await evaluate('window.__updateSheet(); true');
    let updated = null;
    for (let i = 0; i < 6 && !updated; i++) {
      const p = await next(1000);
      assert.equal(p.fallback, undefined, `drain must not fall back (${p.fallback})`);
      const op = (p.ops ?? []).find(o => o.op === 'adopted' && o.sheets?.[0]?.ref && p.sheets?.[o.sheets[0].ref]?.includes('rgb(16, 185, 129)'));
      if (op) updated = p;
    }
    assert.ok(updated, 'updated adoptedStyleSheet via replaceSync must arrive on drain without stale cache');
  },
  {},
  {},
  { ...process.env, CHARIOX_KERNEL_BROWSER_HEADLESS: "1" },
));

test('Row 1449: in-viewport images stream ahead of off-screen horizontal carousel images under tight packet budget', () => {
  const paddedSvg = (label, color, padBytes) => {
    const head = `<svg xmlns="http://www.w3.org/2000/svg" width="400" height="300"><rect width="400" height="300" fill="${color}"/><text x="20" y="60" fill="#fff">${label}</text><!--`;
    const tail = '--></svg>';
    return head + 'x'.repeat(Math.max(0, padBytes - head.length - tail.length)) + tail;
  };
  // Each off-screen carousel image is ~100 KiB (~133 KiB base64), so 4 of them exceed the 256 KiB packet budget.
  // Without viewport-area priority, the off-screen Row 1 carousel cards starve the visible Row 2 hero & card.
  const files = {
    '/img/off1.svg': { type: 'image/svg+xml', body: paddedSvg('OFF1', '#111', 100_000) },
    '/img/off2.svg': { type: 'image/svg+xml', body: paddedSvg('OFF2', '#222', 100_000) },
    '/img/off3.svg': { type: 'image/svg+xml', body: paddedSvg('OFF3', '#333', 100_000) },
    '/img/off4.svg': { type: 'image/svg+xml', body: paddedSvg('OFF4', '#444', 100_000) },
    '/img/vis-card.svg': { type: 'image/svg+xml', body: paddedSvg('VIS_CARD', '#08c', 40_000) },
    '/img/vis-hero.svg': { type: 'image/svg+xml', body: paddedSvg('VIS_HERO', '#c40', 40_000) },
  };
  return mirrored(
    `<style>
      body { margin: 0; overflow-x: hidden; }
      .off { position: absolute; top: 40px; width: 160px; height: 160px; }
      #vis-card { position: absolute; left: 40px; top: 480px; width: 180px; height: 120px; }
      #vis-hero { position: absolute; left: 40px; top: 80px; width: 640px; height: 320px; }
    </style>
    <img class="off" style="left:1350px" src="/img/off1.svg">
    <img class="off" style="left:1520px" src="/img/off2.svg">
    <img class="off" style="left:1690px" src="/img/off3.svg">
    <img class="off" style="left:1860px" src="/img/off4.svg">
    <img id="vis-card" src="/img/vis-card.svg">
    <img id="vis-hero" src="/img/vis-hero.svg">`,
    async ({ next }) => {
      await settle(400);
      const firstImageKeys = [];
      for (let i = 0; i < 8 && firstImageKeys.length === 0; i++) {
        const packet = await next(1000);
        for (const r of packet.resources ?? []) {
          if (r.mime_type === 'image/svg+xml' && r.data_base64) {
            const text = Buffer.from(r.data_base64, 'base64').toString('utf8');
            const m = text.match(/fill="#fff">([^<]+)</);
            if (m) firstImageKeys.push(m[1]);
          }
        }
      }
      assert.equal(firstImageKeys[0], 'VIS_HERO', `largest visible hero must arrive first (got ${JSON.stringify(firstImageKeys)})`);
      assert.equal(firstImageKeys[1], 'VIS_CARD', `second visible card must arrive before off-screen carousel images (got ${JSON.stringify(firstImageKeys)})`);
    },
    files,
  );
});

test('Row 1449: observer nearImages separates visibility:hidden and opacity:0 images so visible hero photos stream first', () => mirrored(
  `<style>
    body { margin: 0; }
    .hidden-menu { visibility: hidden; position: fixed; top: 10px; left: 10px; }
    .zero-opacity { opacity: 0; }
    img { display: block; width: 300px; height: 200px; }
  </style>
  <div class="hidden-menu"><img id="rollover" src="/rollover.svg"></div>
  <div class="zero-opacity"><img id="fade" src="/fade.svg"></div>
  <main><img id="hero" src="/hero.svg"></main>
  <iframe style="position:absolute;top:3000px;left:0;width:320px;height:220px;border:0" srcdoc="<body style='margin:0'><img id='framed' src='/framed.svg' style='display:block;width:300px;height:200px'></body>"></iframe>`,
  async ({ next, host, subscription_id }) => {
    const first = await next();
    const images = rows(first.nodes).filter(r => r.tag === 'img');
    for (let i = 0; i < 10 && !images.some(r => r.attrs?.id === 'framed'); i++) images.push(...((await next(200)).ops ?? []).filter(op => op.op === 'children').flatMap(op => rows(op.nodes)).filter(r => r.tag === 'img'));
    const byId = new Map(images.map(r => [r.attrs?.id, r]));
    const stream = host.mirror.streams.get(subscription_id);
    const view = await host.mirror.v2.evaluate(stream.world, `${stream.world.ref}.nearImages(800)`);
    const nearKeys = new Set(view.near.map(([k]) => k));
    const hiddenKeys = new Set((view.hidden ?? []).map(([k]) => k));
    assert.equal(nearKeys.has(byId.get('hero').res), true, 'visible hero image must be in view.near');
    assert.equal(nearKeys.has(byId.get('rollover').res), false, 'visibility:hidden image must not be in visible view.near');
    assert.equal(nearKeys.has(byId.get('fade').res), false, 'opacity:0 ancestor image must not be in visible view.near');
    assert.equal(hiddenKeys.has(byId.get('rollover').res), true, 'visibility:hidden image must be tracked in view.hidden');
    assert.equal(hiddenKeys.has(byId.get('fade').res), true, 'opacity:0 image must be tracked in view.hidden');
    const areaOf = id => view.near.find(([key]) => key === byId.get(id).res)?.[3];
    assert.ok(areaOf('hero') > 0, 'an image on screen reports the area it shows');
    assert.equal(areaOf('framed'), 0, 'an image at the top of a frame that is itself off screen shows nothing');
    assert.equal(view.near[0][0], byId.get('hero').res, 'what the screen shows comes first');
  },
  {
    '/rollover.svg': { type: 'image/svg+xml', body: '<svg xmlns="http://www.w3.org/2000/svg" width="300" height="200"><rect width="300" height="200" fill="#111"/></svg>' },
    '/fade.svg': { type: 'image/svg+xml', body: '<svg xmlns="http://www.w3.org/2000/svg" width="300" height="200"><rect width="300" height="200" fill="#222"/></svg>' },
    '/hero.svg': { type: 'image/svg+xml', body: '<svg xmlns="http://www.w3.org/2000/svg" width="300" height="200"><rect width="300" height="200" fill="#09f"/></svg>' },
    '/framed.svg': { type: 'image/svg+xml', body: '<svg xmlns="http://www.w3.org/2000/svg" width="300" height="200"><rect width="300" height="200" fill="#f90"/></svg>' },
  },
));

test('Row 1449: first-paint CSS pruning keeps Tailwind escaped brackets/parens/hashes/variants, quoted attrs, non-ASCII, and newline combinators', () => mirrored(
  `<meta charset="utf-8"><link rel="stylesheet" href="/tw.css">
   <div class="w-[120px] bg-[#123456] bg-(--brand) [&_svg]:size-4 dark:hover:text-white md:before:block sm:focus:ring café" id="résumé">
     <svg></svg>
     <a class="attr-hit" data-x="a) b:hover" href="/x">link</a>
   </div>
   <section><span class="ml-hit">a</span><span class="ml-hit">b</span><span class="ml-hit">c</span></section>`,
  async ({ next, host, subscription_id }) => {
    const first = await next();
    const style = first.nodes.find(row => row[2] === 'style');
    const css = style?.[4]?.css ?? first.sheets?.[style?.[4]?.css_ref] ?? '';
    assert(css.length > 0, 'first-paint stylesheet present');
    for (const [label, needle] of [
      ['arbitrary width [120px]', 'rgb(11, 12, 13)'],
      ['arbitrary hex color [#123456]', 'rgb(14, 15, 16)'],
      ['Tailwind v4 (--brand)', 'rgb(17, 18, 19)'],
      ['arbitrary variant [&_svg]:size-4', 'rgb(20, 21, 22)'],
      ['escaped dark:hover variant', 'rgb(23, 24, 25)'],
      ['escaped md:before variant', 'rgb(26, 27, 28)'],
      ['escaped sm:focus variant', 'rgb(29, 30, 31)'],
      ['quoted paren/colon attr selector', 'rgb(32, 33, 34)'],
      ['non-ASCII class .café', 'rgb(35, 36, 37)'],
      ['non-ASCII id #résumé', 'rgb(38, 39, 40)'],
      ['newline descendant combinator', 'rgb(41, 42, 43)'],
    ]) {
      assert(css.includes(needle), `first-paint pruned CSS must keep ${label} (${needle})`);
    }
    assert(!css.includes('rgb(99, 98, 97)'), 'unused Tailwind/filler rules must still be pruned on first paint');

    // Cross-origin raw selector pruning (usedSelectors) preserves raw whitespace combinators & escapes too.
    const stream = host.mirror.streams.get(subscription_id);
    const bits = await host.mirror.v2.evaluate(stream.world, `${stream.world.ref}.usedSelectors(${JSON.stringify(style[4] ? `n${first.nodes.reduce((n, row) => (row === style ? -n - row[0] : n < 0 ? n : n + row[0]), 0) * -1}` : 'n1')}, ${JSON.stringify([
      '.w-\\[120px\\]',
      '.bg-\\[\\#123456\\]',
      '.bg-\\(--brand\\)',
      '.\\[\\&_svg\\]\\:size-4',
      '.dark\\:hover\\:text-white:hover',
      '.md\\:before\\:block::before',
      '.sm\\:focus\\:ring:focus',
      'a[data-x="a) b:hover"].attr-hit',
      '.café',
      '#résumé',
      'section\n.ml-hit',
      'section\t.ml-hit',
      '.w-\\[999px\\]',
      '.dark\\:hover\\:text-black:hover',
    ])})`);
    assert.equal(bits, '11111111111100', `usedSelectors bitmask should keep all 12 matched raw selectors and prune both unused ones (got ${bits})`);
  },
  {
    '/tw.css': {
      type: 'text/css; charset=utf-8',
      body: [
        '.w-\\[120px\\]{color:rgb(11, 12, 13)}',
        '.bg-\\[\\#123456\\]{color:rgb(14, 15, 16)}',
        '.bg-\\(--brand\\){color:rgb(17, 18, 19)}',
        '.\\[\\&_svg\\]\\:size-4{color:rgb(20, 21, 22)}',
        '.dark\\:hover\\:text-white:hover{color:rgb(23, 24, 25)}',
        '.md\\:before\\:block::before{color:rgb(26, 27, 28)}',
        '.sm\\:focus\\:ring:focus{color:rgb(29, 30, 31)}',
        'a[data-x="a) b:hover"].attr-hit{color:rgb(32, 33, 34)}',
        '.café{color:rgb(35, 36, 37)}',
        '#résumé{color:rgb(38, 39, 40)}',
        'section\n.ml-hit{color:rgb(41, 42, 43)}',
        '.w-\\[999px\\]{color:rgb(99, 98, 97)}',
        '.dark\\:hover\\:text-black:hover{color:rgb(99, 98, 97)}',
        ...Array.from({ length: 2000 }, (_, i) => `.unused-${i}{color:rgb(99, 98, 97)}`),
      ].join('\n'),
    },
  },
));

test('MP-08/MP-10 Row 1449: observer regionShape clips fixed regions under modern CSS containing blocks and escapes top-layer dialogs', () => mirrored(
  `<style>
    body{margin:0}
    .c{margin:16px;width:120px;height:60px;overflow:hidden}
    .f{position:fixed;left:0;top:0;width:200px;height:100px;display:block}
  </style>
  <div class="c" id="cTrans" style="translate:0 0"><canvas class="f" id="fTrans" width="200" height="100"></canvas></div>
  <div class="c" id="cWc" style="will-change:transform"><canvas class="f" id="fWc" width="200" height="100"></canvas></div>
  <div class="c" id="cPlain"><canvas class="f" id="fPlain" width="200" height="100"></canvas></div>
  <div class="c" id="cWcOrigin" style="will-change:transform-origin"><canvas class="f" id="fWcOrigin" width="200" height="100"></canvas></div>
  <div class="c" id="cDlg" style="width:60px;height:40px"><dialog id="dlg" style="padding:0;border:0;margin:0;width:180px;height:90px"><canvas id="cModal" width="180" height="90" style="display:block;width:180px;height:90px"></canvas></dialog></div>
  <div id="cContents" style="display:contents;rotate:30deg"><div style="margin:16px;width:110px;height:50px;overflow:hidden"><canvas id="fContents" width="200" height="100" style="display:block;width:200px;height:100px"></canvas></div></div>
  <script>
    for (const c of document.querySelectorAll('canvas')) { const g = c.getContext('2d'); g.fillStyle = '#08c'; g.fillRect(0, 0, c.width, c.height); }
    document.getElementById('dlg').showModal();
  </script>`,
  async ({ host, subscription_id, next }) => {
    await next();
    const stream = host.mirror.streams.get(subscription_id);
    const shapes = await host.mirror.evaluate(stream.world, `(() => {
      const obs = ${stream.world.ref};
      const shape = id => obs.regionShape(obs.idOfNode.call(document.getElementById(id)));
      return {
        trans: shape('fTrans').clip,
        wc: shape('fWc').clip,
        plain: shape('fPlain').clip,
        wcOrigin: shape('fWcOrigin').clip,
        modal: shape('cModal').clip,
        contents: shape('fContents').clip,
      };
    })()`);
    assert.equal(Math.round(shapes.trans[2]), 120, `translate:0 0 + overflow:hidden must clip fixed canvas to 120px, got ${JSON.stringify(shapes.trans)}`);
    assert.equal(Math.round(shapes.wc[2]), 120, `will-change:transform + overflow:hidden must clip fixed canvas to 120px, got ${JSON.stringify(shapes.wc)}`);
    assert.equal(Math.round(shapes.plain[2]), 200, `plain overflow:hidden must NOT clip position:fixed canvas, got ${JSON.stringify(shapes.plain)}`);
    assert.equal(Math.round(shapes.wcOrigin[2]), 200, `will-change:transform-origin must NOT clip position:fixed canvas, got ${JSON.stringify(shapes.wcOrigin)}`);
    assert.equal(Math.round(shapes.modal[2]), 180, `canvas inside top-layer showModal() dialog must escape ancestor overflow:hidden (60px), got ${JSON.stringify(shapes.modal)}`);
    assert.equal(Math.round(shapes.contents[2]), 110, `display:contents;rotate:30deg ancestor must not disable inner overflow:hidden clip, got ${JSON.stringify(shapes.contents)}`);
  },
  {},
));


test('Row 1449: mirror right-click resolves slotted Shadow DOM links and redacts slotted Shadow DOM secrets', () => mirrored(
  `<body style="margin:0;font:16px sans-serif">
    <div id="card"><span id="slotLabel" style="display:inline-block;padding:8px">Slotted link</span></div>
    <div id="outerCard"><span id="nestedLabel" style="display:inline-block;padding:8px">Nested slot link</span></div>
    <a href="/outer-link" style="display:inline-block"><div id="overrideCard"><span id="innerWins" style="display:inline-block;padding:8px">Inner wins</span></div></a>
    <a href="/light-outer" style="display:inline-block"><div id="plainCard"><span id="lightCtrl" style="display:inline-block;padding:8px">Light outer</span></div></a>
    <div id="jsCard"><span id="jsLabel" style="display:inline-block;padding:8px">JS link</span></div>
    <div id="secHost"><span id="slottedSecret" style="display:inline-block;padding:8px">sk_test_SlottedShadowMask</span></div>
    <script>
      const attach = (el, html) => { const sr = el.attachShadow({ mode: 'open' }); sr.innerHTML = html; return sr; };
      attach(document.getElementById('card'), '<a href="/slotted" style="display:inline-block;padding:4px"><slot></slot></a>');
      const outerSr = attach(document.getElementById('outerCard'), '<div id="innerHost"><slot></slot></div>');
      attach(outerSr.getElementById('innerHost'), '<a href="/nested-slot" style="display:inline-block;padding:4px"><slot></slot></a>');
      attach(document.getElementById('overrideCard'), '<a href="/inner-wins" style="display:inline-block;padding:4px"><slot></slot></a>');
      attach(document.getElementById('plainCard'), '<span style="display:inline-block;padding:4px"><slot></slot></span>');
      attach(document.getElementById('jsCard'), '<a href="javascript:void(0)" style="display:inline-block;padding:4px"><slot></slot></a>');
      attach(document.getElementById('secHost'), '<code id="secWrap" style="display:inline-block;padding:4px"><slot></slot></code>');
    </script>
  </body>`,
  async ({ next, evaluate, input, host }) => {
    const tab = [...host.tabs.values()][0];
    const { connection, sessionId } = await host.browser.resolvePageTarget(tab.target_id);
    // Register Shadow DOM <code id="secWrap"> as a Vault-protected secret container (VAUDIT S3).
    const secObj = await connection.send('Runtime.evaluate', {
      expression: 'document.getElementById("secHost").shadowRoot.getElementById("secWrap")',
      returnByValue: false,
    }, sessionId);
    const { node: secDesc } = await connection.send('DOM.describeNode', { objectId: secObj.result.objectId }, sessionId);
    const secretVal = 'sk_test_SlottedShadowMask';
    const value_hash = createHash('sha256').update(secretVal).digest('hex');
    await host.protect({
      values: [secretVal],
      targets: [{ kind: 'browser', target_id: tab.target_id, document_id: tab.document_id, node_ref: `backend:${secDesc.backendNodeId}`, value_hash, fill_revision: 1 }],
    });

    await settle(200);
    const snapshot = await next(0, true);
    const all = elements(snapshot);
    const byId = id => all.find(([, , attrs]) => attrs.id === id)?.[0];
    const ids = {
      slotLabel: byId('slotLabel'),
      nestedLabel: byId('nestedLabel'),
      innerWins: byId('innerWins'),
      lightCtrl: byId('lightCtrl'),
      jsLabel: byId('jsLabel'),
      slottedSecret: byId('slottedSecret'),
    };
    assert(Object.values(ids).every(Boolean), `all targets mirrored: ${JSON.stringify(ids)}`);
    const origin = await evaluate('location.origin');

    // 1. Slotted light-DOM child inside Shadow DOM <a href="/slotted"> resolves link_url.
    const onSlotted = await input(snapshot.sequence, { kind: 'click', node_id: ids.slotLabel, x: 10, y: 10, button: 'right' });
    assert.deepEqual(onSlotted.context_menu, { handled: false, link_url: `${origin}/slotted`, editable: false });

    // 2. Double-nested Shadow DOM slot resolves inner shadow <a href="/nested-slot">.
    const onNested = await input(snapshot.sequence, { kind: 'click', node_id: ids.nestedLabel, x: 10, y: 10, button: 'right' });
    assert.deepEqual(onNested.context_menu, { handled: false, link_url: `${origin}/nested-slot`, editable: false });

    // 3. Innermost composed Shadow DOM <a href="/inner-wins"> wins over enclosing light <a href="/outer-link">.
    const onInner = await input(snapshot.sequence, { kind: 'click', node_id: ids.innerWins, x: 10, y: 10, button: 'right' });
    assert.deepEqual(onInner.context_menu, { handled: false, link_url: `${origin}/inner-wins`, editable: false });

    // 4. Control: light DOM <a href="/light-outer"> wrapping non-link Shadow host still resolves.
    const onLight = await input(snapshot.sequence, { kind: 'click', node_id: ids.lightCtrl, x: 10, y: 10, button: 'right' });
    assert.deepEqual(onLight.context_menu, { handled: false, link_url: `${origin}/light-outer`, editable: false });

    // 5. Control: non-HTTP javascript: link inside Shadow DOM stays omitted.
    const onJs = await input(snapshot.sequence, { kind: 'click', node_id: ids.jsLabel, x: 10, y: 10, button: 'right' });
    assert.deepEqual(onJs.context_menu, { handled: false, editable: false });

    // 6. Security: selecting light-DOM text slotted into a Shadow DOM Vault-masked container MUST NOT leak selection_text.
    await evaluate(`(() => {
      const t = document.getElementById('slottedSecret').firstChild;
      const sel = window.getSelection();
      sel.setBaseAndExtent(t, 0, t, t.length);
    })()`);
    const onSecret = await input(snapshot.sequence, { kind: 'click', node_id: ids.slottedSecret, x: 10, y: 10, button: 'right' });
    assert.deepEqual(onSecret.context_menu, { handled: false, editable: false }, 'slotted text inside Shadow DOM mask must never echo selection_text');
  },
  {},
));

test('Row 1449: observer textCodePoints and nativeAbsentFonts pierce open Shadow DOM and same-origin iframes without reading password values', () => mirrored(
  `<meta charset="utf-8"><style>body { margin: 0; font-family: sans-serif; }</style>
  <div id="iconHost"></div>
  <input id="pw" type="password" value="&#xe955;" placeholder="Pass">
  <iframe id="sameFrame" srcdoc="<!doctype html><meta charset=utf-8><style>i::before{content:'\\e902'}</style><p>&#xe903;<i></i></p>"></iframe>
  <script>
    const sr = document.getElementById('iconHost').attachShadow({ mode: 'open' });
    sr.innerHTML = '<style>.ico{font-family:"CharioxAbsentShadowFace1449",sans-serif}.ico::before{content:"\\\\e901"}</style><span class="ico">Hi</span>';
  </script>`,
  async ({ next, host, subscription_id }) => {
    await settle(150);
    const snap = await next(500);
    const stream = host.mirror.streams.get(subscription_id);
    const cps = await host.mirror.v2.evaluate(stream.world, `${stream.world.ref}.textCodePoints()`);
    const cpSet = new Set(cps);
    assert.equal(cpSet.has(0xe901), true, 'Shadow DOM ::before icon glyph U+E901 must be collected by textCodePoints');
    assert.equal(cpSet.has(0xe902), true, 'same-origin iframe ::before icon glyph U+E902 must be collected by textCodePoints');
    assert.equal(cpSet.has(0xe903), true, 'same-origin iframe text glyph U+E903 must be collected by textCodePoints');
    assert.equal(cpSet.has(0xe955), false, 'password input value must not leak codepoints into textCodePoints');

    // Verify nativeAbsentFonts reports the absent family declared only inside open Shadow DOM (arrives after the 400 ms stacks settle).
    const absent = new Set((snap.ops ?? []).filter(op => op.op === 'fonts').flatMap(op => op.absent ?? []));
    for (let i = 0; i < 4 && !absent.has('charioxabsentshadowface1449'); i++) {
      const p = await next(1000).catch(() => null);
      if (!p) break;
      for (const op of p.ops ?? []) if (op.op === 'fonts') for (const f of op.absent ?? []) absent.add(f);
    }
    assert.equal(absent.has('charioxabsentshadowface1449'), true, `Shadow DOM absent font family must be reported, got ${JSON.stringify([...absent])}`);
  },
  {},
  { font_requirements: true, font_absent: true },
));

test('MP-08/MP-10 Row 1449: <picture><source> without sizes inherits <img sizes> and accepts MIME type parameters at DPR 2', () => mirrored(
  `<picture>
     <source type="image/svg+xml; charset=utf-8" srcset="/hero-400.svg 400w, /hero-800.svg 800w">
     <img id="hero" src="/fallback.svg" sizes="400px">
   </picture>
   <picture>
     <source type="image/svg+xml" srcset="/plain-400.svg 400w, /plain-800.svg 800w">
     <img id="plain" src="/fallback.svg" sizes="400px">
   </picture>
   <picture>
     <source type="image/svg+xml" sizes="300px" srcset="/card-300.svg 300w, /card-600.svg 600w">
     <img id="card" src="/fallback.svg" sizes="100px">
   </picture>`,
  async ({ next }) => {
    const view = imageViews(await next(), ['hero', 'plain', 'card']);
    const expected = [['hero', '800800', '2'], ['plain', '900900', '2'], ['card', '600600', '2']];
    assert.deepEqual(await settleImages(next, view, expected), expected);
  },
  {
    '/fallback.svg': SVG('111111'),
    '/hero-400.svg': SVG('400400'),
    '/hero-800.svg': SVG('800800'),
    '/plain-400.svg': SVG('500500'),
    '/plain-800.svg': SVG('900900'),
    '/card-300.svg': SVG('300300'),
    '/card-600.svg': SVG('600600'),
  },
  { device_scale_factor: 2 },
));

test('MP-10/MP-11: image-set() with parenthesized URLs, bare strings, parameterized type(), and quoted content strings sanitizes and preloads 2x at DPR 2', () => mirrored(
  `<link rel="stylesheet" href="http://localhost:PORT/imgset.css">
   <div class="wiki"></div>
   <div class="paren"></div>
   <div class="typed"></div>
   <div class="quoted"></div>`,
  async ({ next }) => {
    const delivered = [];
    const sheets = [];
    const fills = () => new Set(delivered.map(r => /fill="#(\w+)"/.exec(Buffer.from(r.data_base64, 'base64').toString())?.[1]).filter(Boolean));
    const expected = ['11aa22', '33bb44', '55cc66'];
    for (let i = 0; i < 24 && !expected.every(c => fills().has(c)); i++) {
      const p = await next(400);
      delivered.push(...p.resources);
      for (const s of Object.values(p.sheets ?? {})) sheets.push(s);
      for (const op of p.ops ?? []) if (op.op === 'css') sheets.push(op.css);
    }
    const got = fills();
    for (const color of expected) {
      assert.equal(got.has(color), true, `expected 2x image-set resource #${color} to arrive (got: ${[...got].join(',')})`);
    }
    const allCss = sheets.join('\n');
    assert.equal(allCss.includes('Icon_(2x).svg'), false, 'raw image-set 2x URL must be sanitized to mr:rN');
    assert.equal(allCss.includes('b_(2x).svg'), false, 'raw image-set URL after ) in quoted string must be sanitized to mr:rN');
    assert.equal(allCss.includes("image-set('literal' 1x)"), true, 'image-set() inside quoted content string must not be rewritten');
  },
  {
    '/Icon_(1x).svg': SVG('aa1111'),
    '/Icon_(2x).svg': SVG('11aa22'),
    '/a).svg': SVG('aa2222'),
    '/b_(2x).svg': SVG('33bb44'),
    '/t1.svg': SVG('aa3333'),
    '/t2.svg': SVG('55cc66'),
    '/imgset.css': {
      type: 'text/css',
      body: [
        '.wiki { --bg-wiki: image-set(url("/Icon_(1x).svg") 1x, "/Icon_(2x).svg" 2x); width: 30px; height: 40px; background-image: var(--bg-wiki); }',
        '.paren { --bg-paren: image-set("/a).svg" 1x, "/b_(2x).svg" 2x); width: 30px; height: 40px; background-image: var(--bg-paren); }',
        '.typed { width: 30px; height: 40px; background-image: image-set(linear-gradient(rgb(1, 2, 3), rgb(4, 5, 6)) 1x, url("/t2.svg") 2x type("image/svg+xml; charset=utf-8")); }',
        `.quoted::before { content: "image-set('literal' 1x)"; }`,
      ].join('\n'),
    },
  },
  { device_scale_factor: 2 },
));

test('Row 1449: in-viewport hero image arrives before pruned first-paint full CSS backfill while off-screen near image follows', () => {
  // Build a >40 KiB stylesheet (above FIRST_PAINT_SHEET = 32 KiB) with unused rules so reset prunes it and defers fullPending=1.
  const unusedRules = Array.from({ length: 1200 }, (_, i) => `.unused-rule-${i} { padding: ${i % 16}px; color: #123456; }`).join('\n');
  const css = `body { margin: 0; } #hero { position: absolute; left: 20px; top: 20px; width: 320px; height: 180px; } #below { position: absolute; left: 20px; top: 1100px; width: 320px; height: 180px; }\n${unusedRules}`;
  const svg = (label, color) => `<svg xmlns="http://www.w3.org/2000/svg" width="320" height="180"><rect width="320" height="180" fill="${color}"/><text x="20" y="60" fill="#fff">${label}</text></svg>`;
  return mirrored(
    `<link rel="stylesheet" href="/app.css"><img id="hero" src="/hero.svg"><img id="below" src="/below.svg">`,
    async ({ next }) => {
      await settle(400);
      const p1 = await next();
      assert.equal(p1.reset, true, 'first packet is reset');
      const p2 = await next(1000);
      const p2Imgs = (p2.resources ?? []).filter(r => r.mime_type === 'image/svg+xml' && r.data_base64).map(r => Buffer.from(r.data_base64, 'base64').toString('utf8'));
      assert.equal(p2Imgs.some(t => t.includes('>HERO<')), true, `pkt 2 must deliver in-viewport HERO image ahead of unused full CSS (ops=${JSON.stringify((p2.ops ?? []).map(o => o.op))})`);
      assert.equal(p2Imgs.some(t => t.includes('>BELOW<')), false, 'off-screen near image must not preempt full CSS backfill');
      assert.equal((p2.ops ?? []).some(o => o.op === 'css'), false, 'pkt 2 must not bundle unused full CSS backfill with viewport image');

      const p3 = await next(1000);
      assert.equal((p3.ops ?? []).some(o => o.op === 'css'), true, 'pkt 3 delivers pruned full CSS backfill right after viewport image');

      const p4 = await next(1000);
      const p4Imgs = (p4.resources ?? []).filter(r => r.mime_type === 'image/svg+xml' && r.data_base64).map(r => Buffer.from(r.data_base64, 'base64').toString('utf8'));
      assert.equal(p4Imgs.some(t => t.includes('>BELOW<')), true, 'pkt 4 delivers off-screen near image after full CSS');
    },
    {
      '/app.css': { type: 'text/css', body: css },
      '/hero.svg': { type: 'image/svg+xml', body: svg('HERO', '#c40') },
      '/below.svg': { type: 'image/svg+xml', body: svg('BELOW', '#08c') },
    },
  );
});

test('Row 1449: author attribute mutation activating an initially pruned selector (a[href^="https:"]) flushes full CSS immediately', () => {
  const unusedRules = Array.from({ length: 1200 }, (_, i) => `.unused-attr-rule-${i} { padding: ${i % 16}px; color: #123456; }`).join('\n');
  const css = `body { margin: 0; } #hero { width: 320px; height: 180px; } a[href^="https:"] { display: none; }\n${unusedRules}`;
  const svg = '<svg xmlns="http://www.w3.org/2000/svg" width="320" height="180"><rect width="320" height="180" fill="#c40"/></svg>';
  return mirrored(
    `<link rel="stylesheet" href="/app.css"><a id="ext" href="/rel">link</a><img id="hero" src="/hero.svg">`,
    async ({ next, evaluate }) => {
      await settle(400);
      const p1 = await next();
      assert.equal(p1.reset, true);
      // Mutate href to activate the initially pruned a[href^="https:"] rule while #hero image is still pending.
      await evaluate(`document.getElementById('ext').setAttribute('href', 'https://example.test/ext'); true`);
      const p2 = await next(1000);
      const cssOps = (p2.ops ?? []).filter(o => o.op === 'css');
      assert.equal(cssOps.length > 0, true, 'pkt 2 must flush pruned full CSS immediately with the href mutation');
      const fullCss = cssOps.map(o => o.css ?? p2.sheets?.[o.css_ref] ?? '').join('\n');
      assert.match(fullCss, /chariox-href\^=\\?"https:/, 'flushed full CSS contains the newly matching a[href^="https:"] rule');
    },
    {
      '/app.css': { type: 'text/css', body: css },
      '/hero.svg': { type: 'image/svg+xml', body: svg },
    },
  );
});

// Rows 1667 & 1768: plain Chrome keeps the current page usable while a slow next page loads. Clicks, focus, keys and
// text go live to the still-shown document via Input.* and never leak into the next document when it commits.
const leavingPage = '<a id="go" href="/slow">go on</a><input id="f" autofocus>';
const beginLeaving = async ({ next, evaluate, requested }) => {
  const snapshot = await next(), [field] = elements(snapshot).find(([, tag]) => tag === "input");
  await evaluate("setTimeout(() => document.querySelector('#go').click(), 0)");
  for (let i = 0; i < 200 && !requested.includes("/slow"); i++) await settle(10);
  return { snapshot, field };
};
const timed = async work => { const at = performance.now(); const outcome = await work.then(() => "taken", error => hostFailureMessage(error)); return { outcome, ms: performance.now() - at }; };
test("Row 1768: while a slow next page loads clicks and typing go live to the shown page, a passing pointer costs nothing and a new address goes at once", () => mirrored(leavingPage, async context => {
  const { snapshot, field } = await beginLeaving(context), { input, host, tab_id, generation } = context;
  for (const action of [{ kind: "click", node_id: field, x: 5, y: 5 }, { kind: "text", node_id: field, text: "Z" }, { kind: "key", key: "Enter" }]) {
    const { outcome, ms } = await timed(input(snapshot.sequence, action));
    assert.equal(outcome, "taken", `${action.kind}: delivered live to the still-shown document`); assert.ok(ms < 1500, `${action.kind} was answered in ${ms} ms`);
  }
  const move = await timed(input(snapshot.sequence, { kind: "move", node_id: field, x: 5, y: 5 }));
  assert.equal(move.outcome, "taken"); assert.ok(move.ms < 1500, `a move was answered in ${move.ms} ms`);
  assert.equal(host.busyInputs.parked("adapter"), 0);
  const at = performance.now(), origin = new URL(host.tabs.get(tab_id).url).origin;
  await host.request({ op: "navigate", tab_id, generation, url: `${origin}/elsewhere` });
  for (let i = 0; i < 200 && await context.evaluate("location.pathname").catch(() => "") !== "/elsewhere"; i++) await settle(20);
  assert.ok(performance.now() - at < 3000, `the new address was there after ${performance.now() - at} ms`);
  assert.equal(await context.evaluate("document.querySelector('input').value"), "", "nothing leaks into the next page by itself");
}, { "/slow": { type: "text/html", body: "<!doctype html><title>next</title><input autofocus>", delay_ms: 30000 }, "/elsewhere": { type: "text/html", body: "<!doctype html><title>elsewhere</title><input autofocus>" } }));
test("Row 1768: typing while a load comes to nothing lands live on the page that stays, and so during a second one", () => mirrored(leavingPage, async context => {
  const { snapshot, field } = await beginLeaving(context), { input, evaluate, requested } = context;
  const first = await timed(input(snapshot.sequence, { kind: "text", node_id: field, text: "Z" }));
  assert.equal(first.outcome, "taken"); assert.ok(first.ms < 1500, `first text took ${first.ms} ms`);
  for (let i = 0; i < 100 && await evaluate("document.querySelector('#f').value").catch(() => "") !== "Z"; i++) await settle(50);
  assert.equal(await evaluate("document.querySelector('#f').value"), "Z");
  requested.length = 0; await evaluate("setTimeout(() => document.querySelector('#go').click(), 0)"); for (let i = 0; i < 200 && !requested.includes("/slow"); i++) await settle(10);
  const second = await timed(input(snapshot.sequence, { kind: "text", node_id: field, text: "q" }));
  assert.equal(second.outcome, "taken"); assert.ok(second.ms < 1500, `second text took ${second.ms} ms`);
  for (let i = 0; i < 100 && await evaluate("document.querySelector('#f').value").catch(() => "") !== "Zq"; i++) await settle(50);
  assert.equal(await evaluate("document.querySelector('#f').value"), "Zq");
}, { "/slow": { type: "text/html", body: "", status: 204, delay_ms: 4000 } }));
test("Row 1768: a page that stayed after a load that came to nothing and is busy for 8 s later keeps typing, each letter once", () => mirrored(leavingPage, async context => {
  const { snapshot, field } = await beginLeaving(context), { input, evaluate, host } = context, type = text => timed(input(snapshot.sequence, { kind: "text", node_id: field, text }));
  assert.equal((await type("a")).outcome, "taken");
  for (let i = 0; i < 100 && await evaluate("document.querySelector('#f').value").catch(() => "") !== "a"; i++) await settle(50);
  assert.equal(await evaluate("document.querySelector('#f').value"), "a", "the page that stays takes typing live");
  await evaluate("setTimeout(() => { for (const end = Date.now() + 8000; Date.now() < end;); }, 0)"); await settle(100);
  const first = await type("b"), second = await type("c");
  assert.deepEqual([first.outcome, second.outcome], ["taken", "taken"], "kept for the page, not refused again and again"); assert.ok(second.ms < 1500, `the letter behind it waited ${second.ms} ms`);
  for (let i = 0; i < 200 && host.busyInputs.parked("adapter"); i++) await settle(50);
  assert.equal(await evaluate("document.querySelector('#f').value"), "abc");
}, { "/slow": { type: "text/html", body: "", status: 204, delay_ms: 2000 } }));
test("Row 1768: a closed connection does not count as a page that is being left", () => mirrored(leavingPage, async context => {
  await beginLeaving(context);
  const { host, tab_id } = context, command = { tab_id, document_id: host.tabs.get(tab_id).document_id, input: { kind: "mirror", action: { kind: "scroll_to", node_id: null, x: 0, y: 100 } } };
  assert.equal(await host.leaving(command), true);
  const { connection } = host.browser; host.browser.connection = { isOpen: () => false };
  try { assert.equal(await host.leaving(command), false); } finally { host.browser.connection = connection; }
}, { "/slow": { type: "text/html", body: "<!doctype html><title>next</title>", delay_ms: 6000 } }));
// Row 1835: a scroll waited for that page too, 5 s, and everything else in the Browser behind it.
const tallLeavingPage = `${leavingPage}<div style="height:4000px">tall</div>`;
const held = host => [...host.busyInputs.queues.values()].reduce((count, queue) => count + queue.entries.length, 0);
test("Row 1835: scrolling a page that is being left is answered at once and holds nothing up", () => mirrored(tallLeavingPage, async context => {
  const { snapshot, field } = await beginLeaving(context), { input, host, tab_id, generation } = context;
  for (const y of [100, 200, 300]) { const { outcome, ms } = await timed(input(snapshot.sequence, { kind: "scroll_to", node_id: null, x: 0, y })); assert.equal(outcome, "taken"); assert.ok(ms < 1500, `a scroll was answered in ${ms} ms`); }
  assert.equal(held(host), 1, "only the newest place waits");
  assert.equal((await timed(input(snapshot.sequence, { kind: "text", node_id: field, text: "Z" }))).outcome, "taken", "typing goes live to the still-shown document");
  const at = performance.now(), origin = new URL(host.tabs.get(tab_id).url).origin;
  await host.request({ op: "navigate", tab_id, generation, url: `${origin}/elsewhere` });
  for (let i = 0; i < 200 && await context.evaluate("location.pathname").catch(() => "") !== "/elsewhere"; i++) await settle(20);
  assert.ok(performance.now() - at < 3000, `the new address was there after ${performance.now() - at} ms`);
  for (let i = 0; i < 60 && held(host); i++) await settle(50);
  assert.equal(held(host), 0); assert.equal(await context.evaluate("scrollY"), 0, "the next page stands at its top");
}, { "/slow": { type: "text/html", body: "<!doctype html><title>next</title>", delay_ms: 30000 }, "/elsewhere": { type: "text/html", body: '<!doctype html><title>elsewhere</title><div style="height:4000px">tall</div>' } }));
// A scroll and a form choice both wait for the page in Tab A while its next page takes 30 s.
const leavingForm = `${leavingPage}<input id="c" type="checkbox"><div style="height:4000px">tall</div>`;
const holdBoth = async context => {
  const { input, host, next, evaluate, requested } = context; let snapshot, fields = [];
  for (let i = 0; i < 100 && fields.length < 2; i++) { snapshot = await next(0, true); fields = snapshot.nodes ? elements(snapshot).filter(([, tag]) => tag === "input") : []; }
  await evaluate("setTimeout(() => document.querySelector('#go').click(), 0)"); for (let i = 0; i < 200 && !requested.includes("/slow"); i++) await settle(10);
  const [box] = fields[1];
  for (const action of [{ kind: "scroll_to", node_id: null, x: 0, y: 300 }, { kind: "set", node_id: box, checked: true }]) { const { outcome, ms } = await timed(input(snapshot.sequence, action)); assert.equal(outcome, "taken"); assert.ok(ms < 1500, `${action.kind} was answered in ${ms} ms`); }
  assert.equal(held(host), 2);
};
const slowNext = { "/slow": { type: "text/html", body: "<!doctype html><title>next</title>", delay_ms: 30000 } };
test("Row 1835: what waits for a page being left in one Tab holds up neither another Tab nor its state", () => mirrored(leavingForm, async context => {
  const { host, tab_id } = context, origin = new URL(host.tabs.get(tab_id).url).origin;
  await context.next(); const other = await host.request({ op: "open", url: `${origin}/other` }), generation = other.generation;
  await host.request({ op: "show_tab", tab_id, generation }).catch(() => {});
  await holdBoth(context);
  const state = await timed(host.request({ op: "state" }).then(reply => assert.equal(reply.parked_input, undefined))); assert.equal(state.outcome, "taken"); assert.ok(state.ms < 1500, `the state was read in ${state.ms} ms`);
  await host.request({ op: "show_tab", tab_id: other.tab_id, generation }).catch(() => {});
  const { subscription_id } = await host.request({ op: "mirror_subscribe", tab_id: other.tab_id, generation, device_scale_factor: 1, wire: 2 });
  const packet = await host.request({ op: "mirror_next", subscription_id, generation, after_sequence: 0, drift_nodes: [], wait_ms: 0 });
  const copy = packet.encoding === "deflate" ? JSON.parse(inflateRawSync(Buffer.from(packet.packet_base64, "base64"), { finishFlush: zlib.Z_SYNC_FLUSH })) : packet, [button] = elements(copy).find(([, tag]) => tag === "button");
  const read = async expression => { const { connection, sessionId } = await host.browser.resolvePageTarget(host.tabs.get(other.tab_id).target_id); return (await connection.send("Runtime.evaluate", { expression, returnByValue: true }, sessionId)).result.value; };
  const click = await timed(host.request({ op: "input", tab_id: other.tab_id, generation, document_id: host.tabs.get(other.tab_id).document_id, input: { kind: "mirror", subscription_id, sequence: packet.sequence, action: { kind: "click", node_id: button, x: 5, y: 5 } } }));
  assert.equal(click.outcome, "taken"); assert.ok(click.ms < 2500, `the click was answered in ${click.ms} ms`);
  assert.equal(await read("document.title"), "clicked", "and it is done, not only noted"); assert.equal(held(host), 2, "the first Tab still waits");
}, { ...slowNext, "/other": { type: "text/html", body: '<!doctype html><title>other</title><button onclick="document.title=\'clicked\'">press</button>' } }));
test("Row 1835: Back leaves a page that is being left at once, whatever waits for that page", () => mirrored(leavingForm, async context => {
  const { host, tab_id, generation, evaluate } = context, origin = new URL(host.tabs.get(tab_id).url).origin, at = async path => { for (let i = 0; i < 250 && await evaluate("location.pathname + document.readyState").catch(() => "") !== `${path}complete`; i++) await settle(20); assert.equal(await evaluate("location.pathname"), path); };
  await host.request({ op: "navigate", tab_id, generation, url: `${origin}/before` }); await at("/before");
  await host.request({ op: "navigate", tab_id, generation, url: `${origin}/` }); await at("/");
  await holdBoth(context);
  const started = performance.now(), back = await timed(host.request({ op: "input", tab_id, generation, input: { kind: "key", key: "BrowserBack" } }));
  assert.equal(back.outcome, "taken"); await at("/before"); assert.ok(performance.now() - started < 4000, `the page before was there after ${performance.now() - started} ms`);
  for (let i = 0; i < 60 && held(host); i++) await settle(50); assert.equal(held(host), 0, "nothing waits for a page that is gone");
}, { ...slowNext, "/before": { type: "text/html", body: "<!doctype html><title>before</title>" } }));
test("Row 1835: a scroll kept while the page was being left still counts when the copy was rebuilt meanwhile", () => mirrored(tallLeavingPage, async context => {
  const { snapshot } = await beginLeaving(context), { input, evaluate, host } = context, stream = [...host.mirror.streams.values()][0];
  assert.equal((await timed(input(snapshot.sequence, { kind: "scroll_to", node_id: null, x: 0, y: 300 }))).outcome, "taken");
  stream.resetAt = stream.issued + 1; // what an observation does that got no answer for 5 s
  const at = performance.now(); while (performance.now() - at < 9000 && await evaluate("scrollY") !== 300) await settle(50);
  assert.equal(await evaluate("scrollY"), 300); assert.ok(snapshot.sequence < stream.resetAt);
  assert.equal(host.busyInputs.parked("adapter"), 0);
}, { "/slow": { type: "text/html", body: "", status: 204, delay_ms: 3000 } }));

// Row 1870: a rebuilt copy numbers its elements anew. A scroll inside the page or a form choice still means the element its viewer saw.
const listForm = '<div id="list" style="height:80px;width:200px;overflow:auto"><div style="height:2000px">long</div></div><p id="around"><select id="s"><option>one<option>two<option>three</select></p><input id="c" type="date"><input id="d" type="date">';
const byId = (snapshot, id) => elements(snapshot).find(([, , attrs]) => attrs.id === id)[0];
const scrollOf = async (next, id) => { for (let i = 0; i < 20; i++) { const op = (await next(200)).ops?.findLast(op => op.op === "scroll" && op.id === id); if (op) return op.scroll; } };
const chosen = 'JSON.stringify([document.querySelector("#list")?.scrollTop, document.querySelector("#s")?.selectedIndex, document.querySelector("#c")?.value, document.querySelector("#d")?.value])';
test("Row 1870: a scroll in a list and a form choice from before a rebuilt copy reach the same elements", () => mirrored(listForm, async ({ next, input, evaluate }) => {
  const first = await next(0, true), [list, select, day] = ["list", "s", "c"].map(id => byId(first, id));
  await evaluate("document.body.prepend(...Array.from({ length: 7 }, () => document.createElement('hr')))");
  const second = await next(0, true); assert.notEqual(byId(second, "list"), list, "the numbers moved"); const now = byId(second, "list");
  for (const action of [{ kind: "scroll_to", node_id: list, x: 0, y: 500 }, { kind: "set", node_id: select, selected_index: 2 }, { kind: "set", node_id: day, value: "2026-01-02" }]) assert.equal((await timed(input(first.sequence, action))).outcome, "taken", action.kind);
  assert.equal(await evaluate(chosen), '[500,2,"2026-01-02",""]');
  assert.notEqual((await timed(input(first.sequence, { kind: "text", node_id: day, text: "x" }))).outcome, "taken", "typing still needs the copy of now");
  assert.deepEqual(await scrollOf(next, now), [0, 500], "the rebuilt copy, made before the scroll, is told of it");
}));
test("Row 1870: a scroll of the whole page from before a rebuilt copy is shown in that copy too", () => mirrored('<div style="height:4000px">tall</div>', async ({ next, input, evaluate }) => {
  const first = await next(0, true); await next(0, true);
  assert.equal((await timed(input(first.sequence, { kind: "scroll_to", node_id: null, x: 0, y: 300 }))).outcome, "taken"); assert.equal(await evaluate("scrollY"), 300);
  let scroll; for (let i = 0; i < 20 && scroll?.[1] !== 300; i++) scroll = (await next(200)).scroll;
  assert.deepEqual(scroll, [0, 300]);
}));
for (const [what, change] of [["is gone", "document.querySelector('#s').remove()"], ["stands inside other elements", "document.body.append(document.querySelector('#s'))"], ["was replaced by one that looks the same", "document.querySelector('#s').replaceWith(document.querySelector('#s').cloneNode(true))"]])
  test(`Row 1870: a form choice from before a rebuilt copy is refused when its element ${what}`, () => mirrored(listForm, async ({ next, input, evaluate }) => {
    const first = await next(0, true), select = byId(first, "s");
    await evaluate(change); await next(0, true);
    assert.notEqual((await timed(input(first.sequence, { kind: "set", node_id: select, selected_index: 2 }))).outcome, "taken");
    await settle(4500); assert.equal(await evaluate("document.querySelector('#s')?.selectedIndex ?? 0"), 0);
  }));
const refill = labels => `(() => { const s = document.querySelector("#s"); s.replaceChildren(...${JSON.stringify(labels)}.map(label => new Option(label))); })()`;
for (const [what, change, taken] of [
  ["whose options were refilled with others", refill(["one", "two", "four"]), false], ["whose options stand in another order", refill(["three", "one", "two"]), false],
  ["whose option got another text", "document.querySelector('#s').options[2].firstChild.data = 'four'", false], ["whose options were built again with the same words", refill(["one", "two", "three"]), true],
]) test(`Row 1870: a choice from before a rebuilt copy, in a list ${what}, is ${taken ? "taken" : "refused"}`, () => mirrored(listForm, async ({ next, input, evaluate }) => {
  const first = await next(0, true), select = byId(first, "s"), pick = { kind: "set", node_id: select, selected_index: 2 };
  await evaluate(change); await next(0, true);
  assert.equal((await timed(input(first.sequence, pick))).outcome === "taken", taken); assert.equal(await evaluate("document.querySelector('#s').selectedIndex"), taken ? 2 : 0);
}));
test("Row 1870: a choice from before a rebuilt copy is refused when its list had changed before that, after the viewer looked", () => mirrored(listForm, async ({ next, input, evaluate }) => {
  const first = await next(0, true); await evaluate(refill(["one", "two", "four"]));
  for (let i = 0; i < 20 && !(await next(200)).ops.some(op => op.op === "children"); i++);
  await next(0, true);
  assert.notEqual((await timed(input(first.sequence, { kind: "set", node_id: byId(first, "s"), selected_index: 2 }))).outcome, "taken"); assert.equal(await evaluate("document.querySelector('#s').selectedIndex"), 0);
}));
test("Row 1870: a scroll in a list and a choice below the fold are kept before the rebuilt copy has reached them", () => mirrored(`${Array.from({ length: 400 }, (_, i) => `<div><p>paragraph ${i}</p><p><b>more</b> of it</p></div>`).join("")}<div><div>${listForm}</div></div>`, async ({ next, input, evaluate }) => {
  const ids = {}, find = nodes => { for (const [id, , attrs] of elements({ nodes })) if (["list", "s"].includes(attrs?.id)) ids[attrs.id] = id; };
  let packet = await next(0, true); find(packet.nodes);
  for (let i = 0; i < 200 && !(ids.list && ids.s && packet.snapshot_complete); i++) { packet = await next(200); for (const op of packet.ops) if (op.op === "children") find(op.nodes); }
  const { list, s: select } = ids; assert.ok(list && select, "the viewer saw both"); delete ids.list; delete ids.s;
  const second = await next(0, true); find(second.nodes); assert.deepEqual(ids, {}, "the rebuilt copy starts without them");
  for (const action of [{ kind: "scroll_to", node_id: list, x: 0, y: 500 }, { kind: "set", node_id: select, selected_index: 2 }]) assert.equal((await timed(input(packet.sequence, action))).outcome, "taken", action.kind);
  assert.equal(await evaluate(chosen), '[500,2,"",""]');
  let scroll; const look = nodes => { for (const { id, extra } of viewportRows(nodes)) if (id === ids.list && extra.scroll) scroll = extra.scroll; };
  for (let i = 0; i < 200 && !scroll; i++) { packet = await next(200); for (const op of packet.ops) { if (op.op === "children") { find(op.nodes); look(op.nodes); } if (op.op === "scroll" && op.id === ids.list) scroll = op.scroll; } }
  assert.deepEqual(scroll, [0, 500], "and shows the list where it stands");
}, {}, { viewport_first: true }));
test("Row 1870: what was scrolled and chosen while a next page took 12 s and did not come is there afterwards", () => mirrored(`<a id="go" href="/slow">go on</a>${listForm}`, async context => {
  const { next, input, evaluate, requested, host } = context, snapshot = await next(0, true), [list, select, day] = ["list", "s", "c"].map(id => byId(snapshot, id));
  await evaluate("setTimeout(() => document.querySelector('#go').click(), 0)"); for (let i = 0; i < 200 && !requested.includes("/slow"); i++) await settle(10);
  for (const action of [{ kind: "scroll_to", node_id: list, x: 0, y: 500 }, { kind: "set", node_id: select, selected_index: 2 }, { kind: "set", node_id: day, value: "2026-01-02" }]) { const { outcome, ms } = await timed(input(snapshot.sequence, action)); assert.equal(outcome, "taken", action.kind); assert.ok(ms < 1500, `${action.kind} was answered in ${ms} ms`); }
  let resets = 0; const until = performance.now() + 25000;
  while (performance.now() < until && await Promise.race([evaluate(chosen), settle(500)]) !== '[500,2,"2026-01-02",""]') { const packet = await next(100).catch(() => null); if (packet?.reset) resets++; await settle(100); }
  assert.equal(await evaluate(chosen), '[500,2,"2026-01-02",""]'); assert.equal(host.busyInputs.parked("adapter"), 0);
  assert.equal(resets, 0, "the copy stayed live without a timeout reset");
}, { "/slow": { type: "text/html", body: "", status: 204, delay_ms: 12000 } }));

test("Row 1835: after a load that comes to nothing the page that stays stands where it was scrolled to, and so after a second one", () => mirrored(tallLeavingPage, async context => {
  const { snapshot, field } = await beginLeaving(context), { input, evaluate, requested, host } = context, to = y => timed(input(snapshot.sequence, { kind: "scroll_to", node_id: null, x: 0, y }));
  const stands = async y => { const at = performance.now(); while (performance.now() - at < 9000) { if (await evaluate("scrollY") === y) return true; await settle(50); } return false; };
  for (const y of [100, 300]) { const { outcome, ms } = await to(y); assert.equal(outcome, "taken"); assert.ok(ms < 1500, `a scroll was answered in ${ms} ms`); }
  assert.ok(await stands(300), "the newest place arrives once the page answers again");
  requested.length = 0; await evaluate("setTimeout(() => document.querySelector('#go').click(), 0)"); for (let i = 0; i < 200 && !requested.includes("/slow"); i++) await settle(10);
  assert.ok((await to(700)).ms < 1500); assert.ok(await stands(700));
  assert.equal(host.busyInputs.parked("adapter"), 0); assert.equal((await timed(input(snapshot.sequence, { kind: "text", node_id: field, text: "a" }))).outcome, "taken"); assert.equal(await evaluate("document.querySelector('#f').value"), "a");
}, { "/slow": { type: "text/html", body: "", status: 204, delay_ms: 3000 } }));

test("Row 2532: agent foreground open/navigate grants one-document audible playback in a fresh Chrome profile while next page, background tab, decorative muted media, and popup stay silent", async () => {
  // Build a valid 0.8s 440 Hz 16-bit mono PCM WAV in memory so Chrome decodes real audible sound.
  const sampleRate = 8000, samples = Math.floor(sampleRate * 0.8), dataBytes = samples * 2;
  const wav = Buffer.alloc(44 + dataBytes);
  wav.write("RIFF", 0); wav.writeUInt32LE(36 + dataBytes, 4); wav.write("WAVE", 8);
  wav.write("fmt ", 12); wav.writeUInt32LE(16, 16); wav.writeUInt16LE(1, 20); wav.writeUInt16LE(1, 22);
  wav.writeUInt32LE(sampleRate, 24); wav.writeUInt32LE(sampleRate * 2, 28); wav.writeUInt16LE(2, 32); wav.writeUInt16LE(16, 34);
  wav.write("data", 36); wav.writeUInt32LE(dataBytes, 40);
  for (let i = 0; i < samples; i++) wav.writeInt16LE(Math.round(Math.sin(2 * Math.PI * 440 * i / sampleRate) * 16000), 44 + i * 2);

  const server = createServer((req, res) => {
    const u = new URL(req.url, "http://127.0.0.1");
    if (u.pathname === "/tone.wav") {
      res.writeHead(200, { "Content-Type": "audio/wav", "Content-Length": wav.length, "Cache-Control": "no-store" });
      res.end(wav);
      return;
    }
    if (u.pathname === "/autoplay") {
      res.writeHead(200, { "Content-Type": "text/html", "Cache-Control": "no-store" });
      res.end(`<!doctype html><audio id="a" src="/tone.wav" autoplay loop></audio>`);
      return;
    }
    if (u.pathname === "/muted-fallback") {
      res.writeHead(200, { "Content-Type": "text/html", "Cache-Control": "no-store" });
      res.end(`<!doctype html><audio id="a" src="/tone.wav" loop></audio><script>
        const a = document.getElementById('a');
        a.play().catch(() => { a.muted = true; a.play().catch(() => {}); });
      </script>`);
      return;
    }
    if (u.pathname === "/decorative-muted") {
      res.writeHead(200, { "Content-Type": "text/html", "Cache-Control": "no-store" });
      res.end(`<!doctype html><audio id="a" src="/tone.wav" autoplay muted loop></audio>`);
      return;
    }
    if (u.pathname === "/popup-opener") {
      const target = u.searchParams.get("target") || "";
      res.writeHead(200, { "Content-Type": "text/html", "Cache-Control": "no-store" });
      res.end(`<!doctype html><body style="margin:0"><button id="open-pop" style="position:fixed;left:0;top:0;width:240px;height:120px">Open</button><script>document.getElementById('open-pop').addEventListener('click', () => { window.open(${JSON.stringify(target)}, '_blank'); });</script></body>`);
      return;
    }
    res.writeHead(404); res.end();
  });
  await new Promise(resolve => server.listen(0, "0.0.0.0", resolve));
  const port = server.address().port;
  const dir = await mkdtemp(path.join(process.env.CHARIOX_MDACCESS_DRILL_ROOT, "row2532-autoplay-"));
  const apps = await mkdtemp(path.join(process.env.CHARIOX_MDACCESS_DRILL_ROOT, "row2532-apps-"));
  const host = new KernelBrowserHost(dir, { appStorageRoot: apps, chromium: new HostChromium(dir, { appStorageRoot: apps, environment: process.env }) });
  const evalTab = async (tabId, expression) => {
    const tab = host.tabs.get(tabId);
    const { connection, sessionId } = await host.browser.resolvePageTarget(tab.target_id);
    const r = await connection.send("Runtime.evaluate", { expression, returnByValue: true }, sessionId);
    return r?.result?.value;
  };
  const readAudio = (tabId) => evalTab(tabId, `(() => {
    const a = document.getElementById('a');
    return a ? { paused: a.paused, muted: a.muted, defaultMuted: a.defaultMuted, currentTime: a.currentTime, active: Boolean(navigator.userActivation?.hasBeenActive) } : null;
  })()`);
  const waitAudio = async (tabId, predicate, ms = 4000) => {
    const deadline = Date.now() + ms;
    let last = null;
    while (Date.now() < deadline) {
      last = await readAudio(tabId);
      if (last && predicate(last)) return last;
      await settle(100);
    }
    return last;
  };
  const sampleOpusStream = async (tabId, generation, durationMs = 1200) => {
    if (!host.tabGroups) return null;
    const sub = await host.request({ op: "audio_subscribe", tab_id: tabId, generation });
    let frames = 0, nonSilentFrames = 0, totalBytes = 0;
    const deadline = Date.now() + durationMs;
    try {
      while (Date.now() < deadline) {
        // As the kernel's own entry answers audio_next: a wait for sound does not queue behind the Tab's requests.
        const batch = await host.audio.next({ subscription_id: sub.subscription_id, wait_ms: Math.min(350, Math.max(50, deadline - Date.now())) });
        for (const frame of batch.frames ?? []) {
          const bytes = Buffer.from(frame.data_base64, "base64").byteLength;
          frames++;
          totalBytes += bytes;
          if (bytes > 10) nonSilentFrames++;
        }
      }
    } finally {
      await host.request({ op: "audio_unsubscribe", subscription_id: sub.subscription_id }).catch(() => {});
    }
    return { frames, nonSilentFrames, totalBytes };
  };
  try {
    // 1. Agent foreground open (_bring_to_front: true) starts audible immediately in a fresh profile.
    const fg = await host.request({ op: "open", url: `http://127.0.0.1:${port}/autoplay`, focused_agent: true, _bring_to_front: true });
    const fgState = await waitAudio(fg.tab_id, s => !s.paused && !s.muted && s.currentTime > 0);
    assert.equal(fgState?.paused, false, `foreground _bring_to_front open must play: ${JSON.stringify(fgState)}`);
    assert.equal(fgState?.muted, false, `foreground _bring_to_front open must be unmuted: ${JSON.stringify(fgState)}`);
    assert.ok((fgState?.currentTime ?? 0) > 0, `foreground audio must advance: ${JSON.stringify(fgState)}`);
    assert.equal(fgState?.active, true, "userActivation.hasBeenActive set for this requested document");
    const fgStream = await sampleOpusStream(fg.tab_id, fg.generation, 1500);
    if (fgStream) assert.ok(fgStream.nonSilentFrames >= 5, `Browser Opus stream must carry audible frames on foreground open: ${JSON.stringify(fgStream)}`);

    // 2. Agent foreground navigate (_bring_to_front: true) to muted-fallback page recovers unmuted playback.
    await host.request({ op: "navigate", tab_id: fg.tab_id, generation: fg.generation, url: `http://localhost:${port}/muted-fallback`, focused_agent: true, _bring_to_front: true });
    const fbState = await waitAudio(fg.tab_id, s => !s.paused && !s.muted && s.currentTime > 0);
    assert.equal(fbState?.paused, false, `foreground muted-fallback must play: ${JSON.stringify(fbState)}`);
    assert.equal(fbState?.muted, false, `foreground muted-fallback must be unmuted: ${JSON.stringify(fbState)}`);
    assert.ok((fbState?.currentTime ?? 0) > 0);
    const fbStream = await sampleOpusStream(fg.tab_id, fg.generation, 1500);
    if (fbStream) assert.ok(fbStream.nonSilentFrames >= 5, `Browser Opus stream must carry audible frames after muted-fallback recovery: ${JSON.stringify(fbStream)}`);

    // 3. Permission ends at the next page: ordinary navigation without _bring_to_front stays blocked.
    await host.request({ op: "navigate", tab_id: fg.tab_id, generation: fg.generation, url: `http://127.0.0.2:${port}/autoplay` });
    await settle(600);
    const nextState = await readAudio(fg.tab_id);
    assert.equal(nextState?.paused, true, `next page without _bring_to_front must stay blocked by Chrome autoplay policy: ${JSON.stringify(nextState)}`);
    assert.equal(nextState?.active, false, "next page must not inherit user activation");
    const nextStream = await sampleOpusStream(fg.tab_id, fg.generation, 900);
    if (nextStream) assert.equal(nextStream.nonSilentFrames, 0, `next page Browser Opus stream must stay silent: ${JSON.stringify(nextStream)}`);

    // 4. Decorative muted media (<audio autoplay muted>) stays muted even with _bring_to_front: true.
    await host.request({ op: "navigate", tab_id: fg.tab_id, generation: fg.generation, url: `http://127.0.0.1:${port}/decorative-muted`, focused_agent: true, _bring_to_front: true });
    const decoState = await waitAudio(fg.tab_id, s => !s.paused && s.currentTime > 0);
    assert.equal(decoState?.muted, true, `decorative muted media must remain muted: ${JSON.stringify(decoState)}`);
    assert.equal(decoState?.defaultMuted, true);
    const decoStream = await sampleOpusStream(fg.tab_id, fg.generation, 900);
    if (decoStream) assert.equal(decoStream.nonSilentFrames, 0, `decorative muted media stream must stay silent: ${JSON.stringify(decoStream)}`);

    // 5. Regular Room agent background open (no _bring_to_front) stays silent.
    const bg = await host.request({ op: "open", url: `http://127.0.0.3:${port}/autoplay`, focused_agent: true });
    await settle(600);
    const bgState = await readAudio(bg.tab_id);
    assert.equal(bgState?.paused, true, `background agent tab must stay silent: ${JSON.stringify(bgState)}`);
    assert.equal(bgState?.active, false);
    const bgStream = await sampleOpusStream(bg.tab_id, bg.generation, 900);
    if (bgStream) assert.equal(bgStream.nonSilentFrames, 0, `background agent tab stream must stay silent: ${JSON.stringify(bgStream)}`);

    // 6. Pop-up opened by a page stays silent (gets no playback grant).
    await host.request({ op: "navigate", tab_id: fg.tab_id, generation: fg.generation, url: `http://127.0.0.1:${port}/popup-opener?target=${encodeURIComponent(`http://127.0.0.4:${port}/autoplay`)}` });
    for (let i = 0; i < 50; i++) {
      if (await evalTab(fg.tab_id, "document.readyState === 'complete' && !!document.getElementById('open-pop')")) break;
      await settle(50);
    }
    const beforeIds = new Set(host.tabs.keys());
    await host.request({ op: "input", tab_id: fg.tab_id, generation: fg.generation, input: { kind: "click", x: 100, y: 40 } });
    let popTabId = null;
    for (let i = 0; i < 40 && !popTabId; i++) {
      const st = await host.request({ op: "state" });
      for (const t of st.tabs ?? []) if (!beforeIds.has(t.tab_id)) { popTabId = t.tab_id; break; }
      if (!popTabId) await settle(100);
    }
    assert.ok(popTabId, "popup tab opened");
    await settle(600);
    const popState = await readAudio(popTabId);
    assert.equal(popState?.paused, true, `popup tab must stay silent: ${JSON.stringify(popState)}`);
    assert.equal(popState?.active, false);
    const popStream = await sampleOpusStream(popTabId, host.generation, 900);
    if (popStream) assert.equal(popStream.nonSilentFrames, 0, `popup stream must stay silent: ${JSON.stringify(popStream)}`);
  } finally {
    await host.stop().catch(() => {});
    await new Promise(resolve => server.close(resolve));
    await rm(dir, { recursive: true, force: true });
    await rm(apps, { recursive: true, force: true });
  }
});

test("Row 2564: scrolling a new card under a stationary pointer refreshes both JS mouseenter (.hover) and CSS :hover on the kernel page", () => mirrored(
  `<style>
    body { margin: 0; }
    .card { width: 400px; height: 400px; margin: 20px; display: block; }
    .card .img { width: 200px; height: 200px; background: #369; transform: scale(1); }
    .card.js-hover .img { transform: scale(1.1); }
    .tc-card:hover .img { transform: scale(1.03); }
    .tc-card:hover .title { text-decoration: underline; }
  </style>
  <div id="c1" class="card"><div class="img"></div><a class="title">Top card</a></div>
  <div id="c2" class="card mit-card"><div class="img"></div><a class="title">MIT card</a></div>
  <div id="c3" class="card tc-card"><div class="img"></div><a class="title">TC card</a></div>
  <div id="c4" class="card tc-card"><div class="img"></div><a class="title">Bottom card</a></div>
  <div style="height: 1200px"></div>
  <script>
    const mit = document.getElementById("c2");
    mit.addEventListener("mouseenter", () => mit.classList.add("js-hover"));
    mit.addEventListener("mouseleave", () => mit.classList.remove("js-hover"));
  </script>`,
  async ({ next, input, evaluate }) => {
    const snapshot = await next(0, true);
    const c1 = byId(snapshot, "c1");
    // Hover on top card at (100, 120) — viewport point stays fixed while cards scroll underneath.
    await input(snapshot.sequence, { kind: "move", node_id: c1, x: 80, y: 100 });
    assert.equal(await evaluate("document.getElementById('c2').classList.contains('js-hover')"), false);

    // Scroll MIT card (#c2, top=420) under (100, 120) -> JS mouseenter fires once scrolling settles (.js-hover + scale(1.1)).
    await input(snapshot.sequence, { kind: "scroll_to", node_id: null, x: 0, y: 400 });
    for (let i = 0; i < 40 && !(await evaluate("document.getElementById('c2').classList.contains('js-hover')")); i++) await settle(15);
    assert.equal(await evaluate("document.getElementById('c2').classList.contains('js-hover')"), true, "MIT pattern: mouseenter adds .js-hover after scroll_to settles");
    assert.equal(await evaluate("getComputedStyle(document.querySelector('#c2 .img')).transform"), "matrix(1.1, 0, 0, 1.1, 0, 0)");

    // Scroll TechCrunch card (#c3, top=840) under (100, 120) -> #c2 leaves and #c3 matches CSS :hover once scrolling settles (scale(1.03) + underline).
    await input(snapshot.sequence, { kind: "scroll_to", node_id: null, x: 0, y: 820 });
    for (let i = 0; i < 40 && !(await evaluate("document.getElementById('c3').matches(':hover')")); i++) await settle(15);
    assert.equal(await evaluate("document.getElementById('c2').classList.contains('js-hover')"), false, "mouseleave clears previous card on scroll_to");
    assert.equal(await evaluate("document.getElementById('c3').matches(':hover')"), true, "TechCrunch pattern: :hover matches newly arrived card after scroll_to settles");
    assert.equal(await evaluate("getComputedStyle(document.querySelector('#c3 .img')).transform"), "matrix(1.03, 0, 0, 1.03, 0, 0)");
    assert.match(await evaluate("getComputedStyle(document.querySelector('#c3 .title')).textDecorationLine"), /underline/);

    // After pointer leaves, scrolling #c4 under that point must NOT hover #c4.
    await input(snapshot.sequence, { kind: "leave" });
    await input(snapshot.sequence, { kind: "scroll_to", node_id: null, x: 0, y: 1240 });
    await settle(150);
    assert.equal(await evaluate("document.getElementById('c4').matches(':hover')"), false, "scroll_to after leave must not hover");
  }));

test("Row 2553: constructed adoptedStyleSheets recover raw source per sheet without colliding on identical lossy CSSOM text", () => mirrored(
  `<div id="first"></div><div id="second"></div><div id="both"></div><div id="later"></div><script>
    const sFirst = new CSSStyleSheet();
    sFirst.replaceSync(".card { background: var(--first); background-size: cover; }");
    const sSecond = new CSSStyleSheet();
    sSecond.replaceSync(".card { background: var(--second); background-size: cover; }");
    const first = document.getElementById("first").attachShadow({ mode: "open" });
    first.innerHTML = '<div class="card" style="--first: linear-gradient(rgb(12, 34, 56), rgb(20, 40, 80))">10 C</div>';
    first.adoptedStyleSheets = [sFirst];
    const second = document.getElementById("second").attachShadow({ mode: "open" });
    second.innerHTML = '<div class="card" style="--second: linear-gradient(rgb(80, 20, 10), rgb(120, 40, 20))">20 C</div>';
    second.adoptedStyleSheets = [sSecond];
    const both = document.getElementById("both").attachShadow({ mode: "open" });
    both.innerHTML = '<div class="card">both</div>';
    both.adoptedStyleSheets = [sFirst, sSecond];
    window.__sFirst = sFirst;
  </script>`,
  async ({ next, evaluate }) => {
    const sheetsByDigest = new Map();
    const resolveSheet = item => typeof item === "string" ? item : item?.ref ? (sheetsByDigest.get(item.ref) ?? "") : "";
    const hostIdByDomId = new Map();
    const shadowByHostId = new Map();
    const adoptedByShadow = new Map();
    const recordPacket = packet => {
      for (const [digest, text] of Object.entries(packet.sheets ?? {})) sheetsByDigest.set(digest, text);
      const trackNodes = (rows, contextParent) => {
        const ids = [];
        let num = 0;
        for (let i = 0; i < (rows?.length ?? 0); i++) {
          const row = rows[i];
          num += row[0];
          const id = `n${num}`;
          ids.push(id);
          const parentId = row[1] ? ids[i - row[1]] : contextParent;
          const tagOrKind = row[2], attrs = row[3], extra = row[4];
          if (typeof tagOrKind === "string" && attrs && typeof attrs === "object" && attrs.id) hostIdByDomId.set(attrs.id, id);
          if (tagOrKind === 2) {
            if (parentId) shadowByHostId.set(parentId, id);
            if (Array.isArray(extra?.adopted)) adoptedByShadow.set(id, extra.adopted.map(resolveSheet));
          }
        }
      };
      if (packet.nodes) trackNodes(packet.nodes, null);
      for (const op of packet.ops ?? []) {
        if (op.op === "children") trackNodes(op.nodes, op.id);
        if (op.op === "adopted" && Array.isArray(op.sheets)) adoptedByShadow.set(op.id, op.sheets.map(resolveSheet));
      }
    };
    const sheetsOf = domId => adoptedByShadow.get(shadowByHostId.get(hostIdByDomId.get(domId))) ?? [];
    recordPacket(await next(0, true));
    for (let i = 0; i < 8 && !(sheetsOf("first")[0]?.includes("var(--first)") && sheetsOf("second")[0]?.includes("var(--second)")); i++) {
      recordPacket(await next(300));
    }
    const firstCss = sheetsOf("first"), secondCss = sheetsOf("second"), bothCss = sheetsOf("both");
    assert.equal(firstCss.length, 1, `first shadow must have 1 adopted sheet, got: ${JSON.stringify(firstCss)}`);
    assert.ok(firstCss[0].includes("var(--first)") && !firstCss[0].includes("var(--second)") && !/background-image:\s*;/.test(firstCss[0]),
      `first shadow must keep var(--first) without colliding with second, got: ${JSON.stringify(firstCss)}`);
    assert.equal(secondCss.length, 1, `second shadow must have 1 adopted sheet, got: ${JSON.stringify(secondCss)}`);
    assert.ok(secondCss[0].includes("var(--second)") && !secondCss[0].includes("var(--first)") && !/background-image:\s*;/.test(secondCss[0]),
      `second shadow must keep var(--second) without colliding with first, got: ${JSON.stringify(secondCss)}`);
    assert.equal(bothCss.length, 2, `combined shadow must have 2 adopted sheets, got: ${JSON.stringify(bothCss)}`);
    assert.ok(bothCss[0].includes("var(--first)") && bothCss[1].includes("var(--second)"),
      `combined shadow must preserve distinct sources in order, got: ${JSON.stringify(bothCss)}`);

    // In-place replaceSync to another var() with identical lossy CSSOM output must update only that sheet.
    await evaluate(`(() => {
      window.__sFirst.replaceSync(".card { background: var(--updated); background-size: cover; }");
      const later = document.getElementById("later").attachShadow({ mode: "open" });
      later.innerHTML = '<div class="card">later</div>';
      const sLater = new CSSStyleSheet();
      sLater.replaceSync(".card { background: var(--later); background-size: cover; }");
      later.adoptedStyleSheets = [sLater];
    })()`);
    for (let i = 0; i < 12 && !(sheetsOf("first")[0]?.includes("var(--updated)") && sheetsOf("later")[0]?.includes("var(--later)")); i++) {
      recordPacket(await next(300));
    }
    assert.ok(sheetsOf("first")[0]?.includes("var(--updated)") && !/background-image:\s*;/.test(sheetsOf("first")[0]),
      `in-place replaceSync must update first shadow to var(--updated), got: ${JSON.stringify(sheetsOf("first"))}`);
    assert.ok(sheetsOf("second")[0]?.includes("var(--second)") && !sheetsOf("second")[0]?.includes("var(--updated)"),
      `second shadow must stay var(--second) after first updated, got: ${JSON.stringify(sheetsOf("second"))}`);
    assert.ok(sheetsOf("both")[0]?.includes("var(--updated)") && sheetsOf("both")[1]?.includes("var(--second)"),
      `combined shadow must update slot 0 while keeping slot 1 intact, got: ${JSON.stringify(sheetsOf("both"))}`);
    assert.ok(sheetsOf("later")[0]?.includes("var(--later)") && !/background-image:\s*;/.test(sheetsOf("later")[0]),
      `dynamically adopted colliding shadow sheet must recover var(--later), got: ${JSON.stringify(sheetsOf("later"))}`);
  },
));

test("Row 2520: half-written form text survives real Browser restart without saving passwords, OTPs, or clobbering site drafts", async () => {
  const root = await mkdtemp(path.join(process.env.CHARIOX_MDACCESS_DRILL_ROOT, "row2520-form-"));
  const apps = await mkdtemp(path.join(process.env.CHARIOX_MDACCESS_DRILL_ROOT, "row2520-apps-"));
  const formHtml = `<!doctype html><form id="composer">
    <input id="subject" name="subject" type="text">
    <textarea id="body" name="body"></textarea>
    <input id="pwd" name="password" type="password">
    <input id="otp" name="code" type="text" autocomplete="one-time-code">
    <input id="siteDraft" name="siteDraft" type="text">
  </form><script>
    window.__events = [];
    const wire = el => {
      el.addEventListener("input", () => window.__events.push("input:" + el.id + ":" + el.value));
      el.addEventListener("change", () => window.__events.push("change:" + el.id + ":" + el.value));
    };
    for (const id of ["subject", "body", "siteDraft"]) wire(document.getElementById(id));
    const saved = localStorage.getItem("site_draft");
    if (saved) document.getElementById("siteDraft").value = saved;
    setTimeout(() => {
      const late = document.createElement("textarea");
      late.id = "lateBody";
      late.name = "lateBody";
      wire(late);
      document.getElementById("composer").append(late);
    }, 350);
  </script>`;
  const server = createServer((req, res) => {
    res.setHeader("Content-Type", "text/html");
    if (req.url === "/done") { res.end("<!doctype html><p>submitted</p>"); return; }
    res.end(formHtml);
  });
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  const formUrl = `http://127.0.0.1:${server.address().port}/compose`;
  const makeHost = () => {
    const h = new KernelBrowserHost(root, { appStorageRoot: apps, chromium: new HostChromium(root, { appStorageRoot: apps, environment: process.env }) });
    if (process.platform === "linux") { h.chromium.scale = 1; h.viewport = () => hostViewport(false); }
    return h;
  };
  const evalIn = async (h, tabId, expression) => {
    const { connection, sessionId } = await h.browser.resolvePageTarget(h.tabs.get(tabId).target_id);
    const reply = await connection.send("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true }, sessionId);
    assert(!reply.exceptionDetails, `eval failed: ${reply.exceptionDetails?.exception?.description}`);
    return reply.result.value;
  };
  const waitLoaded = async (h, tabId) => {
    for (let i = 0; i < 200; i++) {
      if (await evalIn(h, tabId, "location.pathname === '/compose' && document.readyState === 'complete'").catch(() => false) === true) return;
      await settle(25);
    }
    throw new Error("Row 2520 fixture page did not load");
  };
  let host = makeHost();
  try {
    // 1. Clean stop/start restart preserves subject + body + async-mounted lateBody, excludes password + OTP, and preserves site localStorage draft.
    const opened = await host.request({ op: "open", url: formUrl });
    await waitLoaded(host, opened.tab_id);
    for (let i = 0; i < 60 && !await evalIn(host, opened.tab_id, "Boolean(document.getElementById('lateBody'))"); i++) await settle(25);
    await evalIn(host, opened.tab_id, `(() => {
      document.getElementById("subject").value = "Quarterly plan";
      document.getElementById("body").value = "Half-written notes\\nline 2";
      document.getElementById("lateBody").value = "Async composer paragraph";
      document.getElementById("pwd").value = "super-secret-password";
      document.getElementById("otp").value = "654321";
      localStorage.setItem("site_draft", "from-site-storage");
      document.getElementById("siteDraft").value = "older-value";
      return true;
    })()`);
    await host.stop();
    const savedText = await readFile(path.join(root, "tabs.json"), "utf8");
    assert.ok(!savedText.includes("super-secret-password"), "password field must never be written to tabs.json");
    assert.ok(!savedText.includes("654321"), "one-time-code field must never be written to tabs.json");

    host = makeHost();
    await host.start();
    await waitLoaded(host, opened.tab_id);
    let state;
    for (let i = 0; i < 80; i++) {
      state = await evalIn(host, opened.tab_id, `({
        subject: document.getElementById("subject").value,
        body: document.getElementById("body").value,
        lateBody: document.getElementById("lateBody")?.value ?? null,
        pwd: document.getElementById("pwd").value,
        otp: document.getElementById("otp").value,
        siteDraft: document.getElementById("siteDraft").value,
        events: window.__events,
      })`);
      if (state.subject === "Quarterly plan" && state.body === "Half-written notes\nline 2" && state.lateBody === "Async composer paragraph") break;
      await settle(50);
    }
    assert.equal(state.subject, "Quarterly plan");
    assert.equal(state.body, "Half-written notes\nline 2");
    assert.equal(state.lateBody, "Async composer paragraph", "async-mounted field restores after immediate fields");
    assert.equal(state.pwd, "", "password stays empty after restart");
    assert.equal(state.otp, "", "OTP stays empty after restart");
    assert.equal(state.siteDraft, "from-site-storage", "site-saved localStorage draft is not overwritten");
    assert.ok(state.events.includes("input:subject:Quarterly plan") && state.events.includes("change:body:Half-written notes\nline 2") && state.events.includes("input:lateBody:Async composer paragraph"));

    // 2. Sudden Chromium crash (SIGKILL) after debounced post-input checkpoint still restores the latest unsaved text.
    host.formDraftCheckpointMs = 100;
    await evalIn(host, opened.tab_id, `(() => { const b = document.getElementById("body"); b.focus(); b.value = "Saved before crash"; return true; })()`);
    const liveTab = host.tabs.get(opened.tab_id);
    await host.request({ op: "input", tab_id: opened.tab_id, generation: host.generation, document_id: liveTab.document_id, input: { kind: "key", key: "!" } });
    for (let i = 0; i < 40; i++) {
      const disk = await readFile(path.join(root, "tabs.json"), "utf8");
      if (disk.includes("Saved before crash")) break;
      await settle(50);
    }
    assert.ok((await readFile(path.join(root, "tabs.json"), "utf8")).includes("Saved before crash"), "debounced checkpoint wrote draft before crash");
    const crashPid = host.chromium.child?.pid;
    assert.ok(Number.isInteger(crashPid) && crashPid > 0, "real Chromium PID exists");
    process.kill(crashPid, "SIGKILL");
    for (let i = 0; i < 80 && host.isBrowserLive(); i++) await settle(50);
    await host.stop().catch(() => {});
    host = makeHost();
    await host.start();
    await waitLoaded(host, opened.tab_id);
    let afterCrash = "";
    for (let i = 0; i < 80; i++) {
      afterCrash = await evalIn(host, opened.tab_id, `document.getElementById("body").value`);
      if (afterCrash.includes("Saved before crash")) break;
      await settle(50);
    }
    assert.ok(afterCrash.includes("Saved before crash"), `crash recovery restored draft (got ${JSON.stringify(afterCrash)})`);

    // 3. Once the async field has also mounted and restored, clearing the form and restarting does not resurrect old text.
    for (let i = 0; i < 80; i++) {
      const lateVal = await evalIn(host, opened.tab_id, `document.getElementById("lateBody")?.value ?? null`);
      if (lateVal === "Async composer paragraph" && !host.formDrafts.pendingFor(opened.tab_id)) break;
      await settle(50);
    }
    assert.equal(await evalIn(host, opened.tab_id, `document.getElementById("lateBody")?.value`), "Async composer paragraph");
    await evalIn(host, opened.tab_id, `document.getElementById("subject").value = ""; document.getElementById("body").value = ""; document.getElementById("lateBody").value = ""; localStorage.removeItem("site_draft"); document.getElementById("siteDraft").value = ""; true`);
    await host.stop();
    assert.equal(JSON.parse(await readFile(path.join(root, "tabs.json"), "utf8")).tabs[0].form_draft, undefined);
    host = makeHost();
    await host.start();
    await waitLoaded(host, opened.tab_id);
    await settle(300);
    assert.equal(await evalIn(host, opened.tab_id, `document.getElementById("subject").value + "|" + document.getElementById("body").value`), "|");
  } finally {
    await host.stop().catch(() => {});
    if (host.chromium.browserUser) await rm(host.chromium.browserUser.root, { recursive: true, force: true });
    await new Promise(resolve => server.close(resolve));
    await rm(root, { recursive: true, force: true });
    await rm(apps, { recursive: true, force: true });
  }
});

test("initial mirror reset waits for render-blocking stylesheet before first paint instead of shipping unstyled FOUC", () => mirrored(
  `<title>Start</title><a id="go" href="/styled">go</a>`,
  async ({ next, evaluate }) => {
    const startPkt = await next(0, true);
    const navStarted = performance.now();
    await evaluate("setTimeout(() => document.querySelector('#go').click(), 0)");
    let first = null;
    while (performance.now() - navStarted < 10_000) {
      const pkt = await next(2500);
      if (pkt.reset && !pkt.fallback && pkt.document_id !== startPkt.document_id) {
        first = pkt;
        break;
      }
    }
    const elapsedMs = performance.now() - navStarted;
    assert.ok(first, "must receive non-fallback reset packet for /styled");
    assert.ok(elapsedMs < 3000, `must not wait for non-matching print.css (took ${Math.round(elapsedMs)} ms)`);
    assert.equal(first.snapshot_viewport_complete, true, "first packet must arrive viewport-complete after render-blocking main.css loads");
    const serialized = JSON.stringify(first.nodes) + JSON.stringify(first.ops ?? []) + JSON.stringify(first.sheets ?? {});
    assert.ok(/height:\s*40px/.test(serialized), "first reset packet must already include delayed render-blocking main.css rules (no unstyled FOUC)");
  },
  {
    "/styled": {
      type: "text/html",
      body: `<!doctype html><head><title>Styled</title></head><body><h1>Title</h1><link rel="stylesheet" href="/main.css"><link rel="stylesheet" media="print" href="/print.css">${Array.from({ length: 40 }, (_, i) => `<div class="card"><h2>Card ${i}</h2><p>Item ${i}</p></div>`).join("")}</body>`,
    },
    "/main.css": { type: "text/css", body: "body{margin:0}.card{display:inline-block;width:100px;height:40px;overflow:hidden}", delay_ms: 900 },
    "/print.css": { type: "text/css", body: "body{color:#000}", delay_ms: 4000 },
  },
  { viewport_first: true }
));

test("Row 3138: <picture><source> width/height mirror Chrome dimensions at 1440, 390, and across resizes", () => mirrored(
  `<style>body{margin:0}</style>
   <picture><source media="(min-width: 500px)" srcset="/wm-wide.svg" width="84" height="29"><img id="wm" src="/wm-icon.svg" width="25" height="25"></picture>
   <picture><source media="(min-width: 500px)" srcset="/mw-wide.svg" width="80" height="31"><img id="mw" src="/mw-icon.svg" width="25" height="25"></picture>
   <picture><source media="(max-width: 500px)" srcset="/wm-icon.svg" width="25" height="25"><img id="rev" src="/wm-wide.svg" width="84" height="29"></picture>
   <picture><source media="(min-width: 500px)" srcset="/big.svg" width="88"><img id="wonly" src="/wm-icon.svg" width="25" height="25"></picture>
   <picture><source media="(min-width: 500px)" srcset="/wm-wide.svg" width="84" height="29"><img id="same" src="/wm-wide.svg" width="25" height="25"></picture>`,
  async ({ next, host, evaluate, tab_id, generation }) => {
    const attrsById = new Map();
    const idByDomId = new Map();
    const absorb = pkt => {
      if (pkt.reset) {
        attrsById.clear();
        idByDomId.clear();
        for (const rec of rows(pkt.nodes ?? [])) {
          if (rec.tag === "img" && rec.attrs?.id) {
            idByDomId.set(rec.attrs.id, rec.id);
            attrsById.set(rec.id, { width: rec.attrs.width ?? null, height: rec.attrs.height ?? null });
          }
        }
      }
      for (const op of pkt.ops ?? []) {
        if (op.op === "attr" && (op.name === "width" || op.name === "height") && attrsById.has(op.id)) {
          attrsById.get(op.id)[op.name] = op.value;
        }
      }
    };
    const dims = domId => attrsById.get(idByDomId.get(domId));
    const waitMatch = async expected => {
      const matches = () => Object.entries(expected).every(([k, v]) => dims(k)?.width === v[0] && dims(k)?.height === v[1]);
      for (let i = 0; i < 12 && !matches(); i++) absorb(await next(400));
      assert.deepEqual(
        Object.fromEntries(Object.keys(expected).map(k => [k, [dims(k)?.width ?? null, dims(k)?.height ?? null]])),
        expected,
      );
    };

    await host.request({ op: "resize", tab_id, generation, width: 1440, height: 900 });
    absorb(await next(0, true));
    await waitMatch({ wm: ["84", "29"], mw: ["80", "31"], rev: ["84", "29"], wonly: ["88", null], same: ["84", "29"] });
    assert.deepEqual(await evaluate(`["wm","mw","rev","wonly","same"].map(id => { const r = document.getElementById(id).getBoundingClientRect(); return [Math.round(r.width), Math.round(r.height)]; })`), [[84, 29], [80, 31], [84, 29], [88, 44], [84, 29]]);

    await host.request({ op: "resize", tab_id, generation, width: 390, height: 844 });
    await waitMatch({ wm: ["25", "25"], mw: ["25", "25"], rev: ["25", "25"], wonly: ["25", "25"], same: ["25", "25"] });
    assert.deepEqual(await evaluate(`["wm","mw","rev","wonly","same"].map(id => { const r = document.getElementById(id).getBoundingClientRect(); return [Math.round(r.width), Math.round(r.height)]; })`), [[25, 25], [25, 25], [25, 25], [25, 25], [25, 25]]);

    await host.request({ op: "resize", tab_id, generation, width: 1440, height: 900 });
    await waitMatch({ wm: ["84", "29"], mw: ["80", "31"], rev: ["84", "29"], wonly: ["88", null], same: ["84", "29"] });
  },
  {
    "/wm-wide.svg": { type: "image/svg+xml", body: `<svg xmlns="http://www.w3.org/2000/svg" width="84" height="29" viewBox="0 0 84 29"><rect width="84" height="29" fill="#224488"/></svg>` },
    "/wm-icon.svg": { type: "image/svg+xml", body: `<svg xmlns="http://www.w3.org/2000/svg" width="25" height="25" viewBox="0 0 25 25"><rect width="25" height="25" fill="#882244"/></svg>` },
    "/mw-wide.svg": { type: "image/svg+xml", body: `<svg xmlns="http://www.w3.org/2000/svg" width="80" height="31" viewBox="0 0 80 31"><rect width="80" height="31" fill="#226644"/></svg>` },
    "/mw-icon.svg": { type: "image/svg+xml", body: `<svg xmlns="http://www.w3.org/2000/svg" width="25" height="25" viewBox="0 0 25 25"><rect width="25" height="25" fill="#664422"/></svg>` },
    "/big.svg": { type: "image/svg+xml", body: `<svg xmlns="http://www.w3.org/2000/svg" width="160" height="80" viewBox="0 0 160 80"><rect width="160" height="80" fill="#446688"/></svg>` },
  },
));
