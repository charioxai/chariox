// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Version 7 scroll-gated mirror2 backfill + quiet continuation invariants on real Chromium.
import test from "node:test";
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { inflateRawSync, constants as zlib } from "node:zlib";
import { mkdtemp, rm } from "node:fs/promises";
import path from "node:path";
import { KernelBrowserHost } from "./kernel-browser-host.mjs";
import { hostViewport } from "./kernel-browser-geometry.mjs";
import { HostChromium } from "./kernel-browser-process.mjs";

assert(process.env.CHARIOX_MDACCESS_DRILL_ROOT, "MP-11: explicit disposable drill root required");

const pause = ms => new Promise(resolve => setTimeout(resolve, ms));

function makeMirrorState() {
  const nodes = new Map();
  const children = new Map();
  let rootId = null;

  const ingestRows = (rows, fallbackParent = null) => {
    const out = [];
    let prev = 0;
    const KINDS = [null, "document", "shadow", "frame", "mask", "tile"];
    for (let i = 0; i < (rows ?? []).length; i++) {
      const [delta, back, head, attrs, extra] = rows[i];
      const idNum = prev + delta;
      prev = idNum;
      const id = `n${idNum}`;
      const parent = back ? out[i - back].id : fallbackParent;
      const rec = head === 0
        ? { id, parent, kind: "text", text: attrs ?? "" }
        : {
            ...(extra ?? {}),
            id,
            parent,
            kind: typeof head === "string" ? "element" : (KINDS[head] ?? "other"),
            ...(typeof head === "string" ? { tag: head } : {}),
            attrs: attrs && typeof attrs === "object" ? attrs : {},
          };
      out.push(rec);
      nodes.set(id, rec);
      if (!children.has(id)) children.set(id, []);
      if (parent && children.has(parent) && !children.get(parent).includes(id)) children.get(parent).push(id);
    }
  };

  const apply = packet => {
    if (packet.reset) {
      nodes.clear();
      children.clear();
      rootId = packet.root ?? "n1";
      ingestRows(packet.nodes, null);
    }
    for (const op of packet.ops ?? []) {
      if (op.op === "children") {
        ingestRows(op.nodes, op.id);
        children.set(op.id, [...op.children]);
        if (!op.partial && nodes.has(op.id)) nodes.get(op.id).deferred = null;
      } else if (op.op === "text" && nodes.has(op.id)) {
        nodes.get(op.id).text = op.text;
      } else if (op.op === "attr" && nodes.has(op.id)) {
        const attrs = nodes.get(op.id).attrs ??= {};
        if (op.value === null) delete attrs[op.name];
        else attrs[op.name] = op.value;
      }
    }
    if (packet.snapshot_complete === true) {
      for (const rec of nodes.values()) rec.deferred = null;
    }
  };

  const findByIdAttr = attrId => {
    for (const rec of nodes.values()) if (rec.attrs?.id === attrId) return rec;
    return null;
  };
  const allText = () => {
    const out = [];
    const walk = id => {
      const rec = nodes.get(id);
      if (!rec) return;
      if (rec.kind === "text") out.push(rec.text);
      for (const cid of children.get(id) ?? []) walk(cid);
    };
    if (rootId) walk(rootId);
    return out.join("");
  };
  const preOrderAttr = (tags, attr = "id") => {
    const out = [];
    const set = new Set(tags);
    const walk = id => {
      const rec = nodes.get(id);
      if (!rec) return;
      if (rec.kind === "element" && set.has(rec.tag) && rec.attrs?.[attr]) out.push(rec.attrs[attr]);
      for (const cid of children.get(id) ?? []) walk(cid);
    };
    if (rootId) walk(rootId);
    return out;
  };
  const deferredCount = () => [...nodes.values()].filter(r => r.deferred && r.deferred[4] !== null).length;

  return { nodes, children, apply, findByIdAttr, allText, preOrderAttr, deferredCount };
}

async function mirrored(html, run, routes = {}, initialOptions = { viewport_first: true }) {
  const root = await mkdtemp(path.join(process.env.CHARIOX_MDACCESS_DRILL_ROOT, "mirror2-v7-"));
  const server = createServer((request, response) => {
    const port = String(server.address().port);
    const route = routes[request.url];
    if (route) {
      response.setHeader("Content-Type", route.type);
      response.end(route.body.replaceAll("PORT", port));
      return;
    }
    response.setHeader("Content-Type", "text/html; charset=utf-8");
    response.end(`<!doctype html>${html.replaceAll("PORT", port)}`);
  });
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  const apps = await mkdtemp(path.join(process.env.CHARIOX_MDACCESS_DRILL_ROOT, "apps-"));
  const host = new KernelBrowserHost(root, { appStorageRoot: apps, chromium: new HostChromium(root, { appStorageRoot: apps }) });
  if (process.platform === "linux") { host.chromium.scale = 1; host.viewport = () => hostViewport(false); }
  try {
    const opened = await host.request({ op: "open", url: `http://127.0.0.1:${server.address().port}/` });
    const evaluate = async expression => {
      const { connection, sessionId } = await host.browser.resolvePageTarget(host.tabs.get(opened.tab_id).target_id);
      const reply = await connection.send("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true }, sessionId);
      assert(!reply.exceptionDetails, `evaluate failed: ${reply.exceptionDetails?.exception?.description}`);
      return reply.result.value;
    };
    for (let i = 0; i < 400 && await evaluate("location.protocol === 'http:' && document.readyState === 'complete'").catch(() => false) !== true; i++) await pause(25);
    await host.request({ op: "state" });
    const subscribe = async (extra = { viewport_first: true }) => {
      const { subscription_id } = await host.request({ op: "mirror_subscribe", tab_id: opened.tab_id, generation: opened.generation, device_scale_factor: 1, wire: 2, ...extra });
      let applied = 0, context = Buffer.alloc(0);
      const state = makeMirrorState();
      const next = async (wait_ms = 0, reset = false, extraCmd = {}) => {
        let packet = await host.request({ op: "mirror_next", subscription_id, generation: opened.generation, after_sequence: reset ? 0 : applied, drift_nodes: [], wait_ms, ...extraCmd });
        applied = packet.sequence;
        if (packet.reset) context = Buffer.alloc(0);
        if (packet.encoding === "deflate") {
          context = Buffer.concat([context, Buffer.from(packet.packet_base64, "base64")]);
          const out = inflateRawSync(context, { finishFlush: zlib.Z_SYNC_FLUSH });
          packet = { ...JSON.parse(out.subarray(out.length - packet.packet_bytes)), resources: packet.resources ?? [], tiles: packet.tiles ?? [] };
        }
        const full = { ops: [], resources: [], tiles: [], ...packet };
        state.apply(full);
        return full;
      };
      const input = async (sequence, action) => host.request({
        op: "input", tab_id: opened.tab_id, generation: opened.generation,
        document_id: host.tabs.get(opened.tab_id).document_id,
        input: { kind: "mirror", subscription_id, sequence, action },
      });
      return { next, input, state, subscription_id, generation: opened.generation };
    };
    const sub = await subscribe(initialOptions);
    await run({ ...sub, evaluate, host, subscribe, tab_id: opened.tab_id, port: server.address().port });
  } finally {
    await host.stop();
    if (host.chromium.browserUser) await rm(host.chromium.browserUser.root, { recursive: true, force: true });
    await new Promise(resolve => server.close(resolve));
    await rm(root, { recursive: true, force: true });
    await rm(apps, { recursive: true, force: true });
  }
}

function cardsHtml(count = 250, extraHead = "", extraTail = "") {
  const cards = Array.from({ length: count }, (_, i) =>
    `<section class="card" id="card-${i}" style="height:200px;box-sizing:border-box;padding:8px;"><h2 id="h-${i}">Heading ${i}</h2><p class="body">Card body text number ${i} unique-needle-${i}</p><button id="btn-${i}">Action ${i}</button></section>`
  ).join("");
  return `<style>body{margin:0;font:16px sans-serif}.card{display:block}</style>${extraHead}<header id="hdr">Top Header</header><nav id="nav">Nav</nav><main id="main">${cards}</main><footer id="ftr">Bottom Footer</footer>${extraTail}`;
}

test("v7 scroll-gated: off-band cards stay deferred while idle initially and do not drain whole page", () => mirrored(cardsHtml(250), async ({ next, state }) => {
  const first = await next(0, true);
  assert.equal(first.snapshot_viewport_complete, true, "viewport is complete in packet 1");
  assert.equal(first.snapshot_complete, false, "off-band cards remain deferred");
  assert.ok(state.deferredCount() > 150, `expected >150 deferred cards, got ${state.deferredCount()}`);
  // Drain immediate band (2 screens) only; far cards must NOT drain without scrolling or materialize.
  for (let i = 0; i < 6; i++) await next(100);
  assert.ok(!state.allText().includes("unique-needle-240"), "card 240 stays unmaterialized while sitting at top");
  assert.ok(state.deferredCount() > 100, `far cards remain deferred (${state.deferredCount()})`);
}));

test("v7 invariant 1a + 2: materialize:true flushes all deferred subtrees for Ctrl+F search and Ctrl+A select-all/copy", () => mirrored(cardsHtml(220), async ({ next, state, evaluate }) => {
  await next(0, true);
  assert.ok(!state.allText().includes("unique-needle-219"), "bottom card is initially deferred");
  let complete = false;
  for (let i = 0; i < 40 && !complete; i++) {
    const p = await next(200, false, i === 0 ? { materialize: true } : {});
    if (p.snapshot_complete === true) complete = true;
  }
  assert.equal(complete, true, "materialize:true drives snapshot to snapshot_complete:true");
  assert.equal(state.deferredCount(), 0, "no deferred placeholders remain after materialize");
  const mirrorText = state.allText();
  assert.ok(mirrorText.includes("unique-needle-0") && mirrorText.includes("unique-needle-219"), "first and last needles are present for search and copy");
  const chromeCount = await evaluate("document.querySelectorAll('.card').length");
  assert.equal(chromeCount, 220);
  for (const idx of [0, 50, 120, 219]) {
    assert.ok(mirrorText.includes(`Card body text number ${idx} unique-needle-${idx}`), `card ${idx} text preserved`);
  }
}));

test("v7 invariant 1b: page's own search filter hiding cards above pulls a deferred card into viewport and materializes it", () => mirrored(cardsHtml(220), async ({ next, state, evaluate }) => {
  await next(0, true);
  assert.ok(!state.allText().includes("unique-needle-200"), "card 200 starts deferred");
  // Simulate the page's own search hiding cards 0..199 with ZERO scroll event.
  await evaluate("for (let i = 0; i < 200; i++) document.getElementById('card-' + i).style.display = 'none'; true");
  let found = false;
  for (let i = 0; i < 20 && !found; i++) {
    await next(250);
    if (state.allText().includes("unique-needle-200")) found = true;
  }
  assert.equal(found, true, "card 200 materializes immediately after in-page filter moves it into viewport");
}));

test("v7 invariant 4: jump to a #hash heading far below the fold materializes it immediately", () => mirrored(cardsHtml(240), async ({ next, state, evaluate }) => {
  await next(0, true);
  assert.ok(!state.allText().includes("unique-needle-225"), "card 225 starts deferred");
  await evaluate("location.hash = '#card-225'; true");
  let found = false;
  for (let i = 0; i < 20 && !found; i++) {
    await next(250);
    if (state.allText().includes("unique-needle-225")) found = true;
  }
  assert.equal(found, true, "#card-225 materializes immediately on hash jump");
  assert.ok(!state.allText().includes("unique-needle-110"), "middle cards far from target stayed deferred");
}));

test("v7 invariant 5: returning to a scrolled tab restores exact scroll position and materializes that viewport first", () => mirrored(cardsHtml(240), async ({ evaluate, subscribe }) => {
  await evaluate("window.scrollTo(0, 24000); true");
  await pause(80);
  const sub = await subscribe({ viewport_first: true });
  const first = await sub.next(0, true);
  assert.equal(first.snapshot_viewport_complete, true);
  assert.ok(Math.abs((first.scroll?.[1] ?? 0) - 24000) <= 2, `scroll restored to ~24000, got ${JSON.stringify(first.scroll)}`);
  // Around y=24000 (card ~120) must be materialized right away!
  assert.ok(sub.state.allText().includes("unique-needle-120"), "visible card at restored scroll position is materialized in packet 1");
  assert.ok(!sub.state.allText().includes("unique-needle-5"), "top off-band cards stay deferred");
  assert.ok(!sub.state.allText().includes("unique-needle-235"), "bottom off-band cards stay deferred");
}));

test("v7 invariant 6: dragging scrollbar straight to the end materializes the bottom without walking the middle", () => mirrored(cardsHtml(240), async ({ next, input, state, evaluate }) => {
  const first = await next(0, true);
  assert.ok(!state.allText().includes("unique-needle-239"), "last card starts deferred");
  const maxY = await evaluate("document.scrollingElement.scrollHeight - window.innerHeight");
  await input(first.sequence, { kind: "scroll_to", node_id: null, x: 0, y: maxY });
  let found = false;
  for (let i = 0; i < 20 && !found; i++) {
    await next(250);
    if (state.allText().includes("unique-needle-239")) found = true;
  }
  assert.equal(found, true, "bottom card 239 materializes immediately after scroll_to end");
  assert.ok(!state.allText().includes("unique-needle-120"), "middle card 120 stayed deferred");
}));

test("v7 invariant 7: zooming out / enlarging viewport materializes newly visible deferred cards", () => mirrored(cardsHtml(120), async ({ next, state, host, tab_id }) => {
  const first = await next(0, true);
  const beforeDeferred = state.deferredCount();
  // Drain initial band at default height
  for (let i = 0; i < 4; i++) await next(100);
  const textBefore = state.allText();
  // Enlarge viewport vertically (equivalent to zooming out so more cards fit)
  await host.request({ op: "resize", tab_id, generation: first.generation, width: 1280, height: 2600 });
  let grew = false;
  for (let i = 0; i < 15 && !grew; i++) {
    await next(200);
    if (state.allText().length > textBefore.length + 100 || state.deferredCount() < beforeDeferred) grew = true;
  }
  assert.equal(grew, true, "enlarged/zoomed-out viewport materializes newly visible cards");
}));

test("v7 invariant 8: a page that grows dynamically while scrolling materializes newly appended cards", () => mirrored(cardsHtml(100), async ({ next, input, state, evaluate }) => {
  const first = await next(0, true);
  const y1 = await evaluate("document.scrollingElement.scrollHeight - window.innerHeight");
  await input(first.sequence, { kind: "scroll_to", node_id: null, x: 0, y: y1 });
  for (let i = 0; i < 12 && !state.allText().includes("unique-needle-99"); i++) await next(200);
  assert.ok(state.allText().includes("unique-needle-99"), "initial bottom card materialized");
  // Dynamically grow the page by 60 more cards while at the bottom, then scroll further down.
  await evaluate(`(() => {
    const main = document.getElementById('main');
    for (let i = 100; i < 160; i++) {
      const s = document.createElement('section');
      s.className = 'card'; s.id = 'card-' + i; s.style.cssText = 'height:200px;box-sizing:border-box;padding:8px;';
      s.innerHTML = '<h2 id="h-' + i + '">Heading ' + i + '</h2><p>Grown unique-needle-' + i + '</p>';
      main.appendChild(s);
    }
    return true;
  })()`);
  const y2 = await evaluate("document.scrollingElement.scrollHeight - window.innerHeight");
  await input(first.sequence, { kind: "scroll_to", node_id: null, x: 0, y: y2 });
  let found = false;
  for (let i = 0; i < 20 && !found; i++) {
    await next(200);
    if (state.allText().includes("unique-needle-159")) found = true;
  }
  assert.equal(found, true, "newly appended cards materialize as user scrolls down");
}));

test("v7 invariant 9: a same-origin iframe placed far below the fold materializes its inner document when scrolled into view", () => mirrored(
  cardsHtml(120, "", `<div id="frame-wrap" style="height:300px"><iframe id="sub" src="/child" style="width:100%;height:260px;border:0"></iframe></div>`),
  async ({ next, input, state, evaluate }) => {
    const first = await next(0, true);
    assert.ok(!state.allText().includes("IFRAME_INNER_NEEDLE"), "off-screen iframe content starts deferred");
    const y = await evaluate("document.getElementById('frame-wrap').getBoundingClientRect().top + window.scrollY");
    await input(first.sequence, { kind: "scroll_to", node_id: null, x: 0, y: Math.max(0, y - 100) });
    let found = false;
    for (let i = 0; i < 25 && !found; i++) {
      await next(200);
      if (state.allText().includes("IFRAME_INNER_NEEDLE")) found = true;
    }
    assert.equal(found, true, "same-origin iframe inner document materializes once scrolled into band");
  },
  { "/child": { type: "text/html; charset=utf-8", body: "<!doctype html><body><p>IFRAME_INNER_NEEDLE</p></body>" } }
));

test("v7 invariant 10: moving keyboard focus (Tab / focus) into a deferred subtree promotes and materializes it", () => mirrored(cardsHtml(220), async ({ next, state, evaluate }) => {
  await next(0, true);
  assert.equal(state.findByIdAttr("btn-205"), null, "btn-205 inside deferred card starts unmaterialized");
  // Focus even with preventScroll:true to prove ancestor promotion works even before scroll!
  await evaluate("document.getElementById('btn-205').focus({ preventScroll: true }); true");
  let focusedRec = null;
  for (let i = 0; i < 20 && !focusedRec; i++) {
    const p = await next(250);
    const rec = state.findByIdAttr("btn-205");
    if (rec && p.focused === rec.id) focusedRec = rec;
  }
  assert.ok(focusedRec, "focused button inside deferred subtree is promoted, materialized, and reported as focused");
}));

test("v7 invariant 11: screen reader landmark and heading DOM order stays strictly identical to Chrome before and after materialization", () => mirrored(cardsHtml(120), async ({ next, state, evaluate }) => {
  await next(0, true);
  const chromeLandmarks = await evaluate("[...document.querySelectorAll('header,nav,main,section,footer')].map(e => e.id)");
  assert.deepEqual(
    state.preOrderAttr(["header", "nav", "main", "section", "footer"]),
    chromeLandmarks,
    "deferred containers keep exact landmark/section DOM order from packet 1"
  );
  // Scroll to bottom first, then materialize everything out of visual order — DOM order must still match Chrome 100%!
  await evaluate("window.scrollTo(0, 20000); true");
  for (let i = 0; i < 4; i++) await next(150);
  let complete = false;
  for (let i = 0; i < 40 && !complete; i++) {
    const p = await next(200, false, i === 0 ? { materialize: true } : {});
    if (p.snapshot_complete === true) complete = true;
  }
  assert.equal(complete, true);
  const chromeAll = await evaluate("[...document.querySelectorAll('header,nav,main,section,h2,footer')].map(e => e.id)");
  assert.deepEqual(
    state.preOrderAttr(["header", "nav", "main", "section", "h2", "footer"]),
    chromeAll,
    "all landmarks, sections, and headings remain in exact Chrome document order"
  );
}));

test("v7 review P2-1: asymmetric scroll band (velocity lead) materializes leading side even when an opposite-side deferred box is closer", () => mirrored(cardsHtml(220), async ({ next, state, evaluate }) => {
  await next(0, true);
  // Jump to the middle, then scroll rapidly downward so below-band leads (up to 10vh) while above-band stays 2vh.
  // Cards just past 2vh above are closer than cards at 3-5vh below; asymmetric band must still materialize below!
  await evaluate("window.scrollTo(0, 12000); true");
  await pause(60);
  await evaluate("window.scrollTo(0, 13600); true");
  await pause(60);
  await evaluate("window.scrollTo(0, 15400); true");
  // Wait for leading-side cards ~3.5vh below y=15400 (~15400 + 844 + 2800 = ~19044 -> card-95) to materialize.
  // Keep one more downward scroll step in flight if the first packet took close to the 400ms velocity window.
  let hitLeading = false;
  for (let i = 0; i < 18 && !hitLeading; i++) {
    if (i === 1) await evaluate("window.scrollTo(0, 15600); true");
    await next(150);
    if (state.allText().includes("unique-needle-95")) hitLeading = true;
  }
  assert.equal(hitLeading, true, "leading downward band materializes cards beyond 2vh below without starvation from closer out-of-band cards above");
}));

test("v7 review P2-2 & P2-3: multi-chunk deferred container releases kept placeholder on close and snapshot_viewport_complete stays monotonic", () => mirrored(
  (() => {
    // Place a single tall deferred wrapper far below the fold whose inner child container holds 1200 rows (> 128 KB),
    // plus another deferred card even further below so snapshot_complete stays false after the wrapper closes.
    const inner = Array.from({ length: 1200 }, (_, i) => `<p class="row" data-r="${i}">Big row ${i} ${"x".repeat(120)}</p>`).join("");
    const topCards = Array.from({ length: 40 }, (_, i) => `<section class="card" id="card-${i}" style="height:200px"><h2>Card ${i}</h2></section>`).join("");
    const tailCards = Array.from({ length: 60 }, (_, i) => `<section class="card" id="tail-${i}" style="height:200px"><h2>Tail ${i}</h2></section>`).join("");
    return `<html><body style="margin:0"><main id="main">${topCards}<div id="big-wrap" style="min-height:2400px"><div id="big-inner">${inner}</div></div>${tailCards}</main></body></html>`;
  })(),
  async ({ next, state, evaluate }) => {
    const first = await next(0, true);
    assert.equal(first.snapshot_viewport_complete, true, "initial packet reaches viewport complete");
    const wrapRec = state.findByIdAttr("big-wrap");
    assert.ok(wrapRec && wrapRec.deferred, "big-wrap starts deferred");
    await evaluate("document.getElementById('big-wrap').scrollIntoView(); true");
    let sawPartial = false, released = false, regressed = false;
    for (let i = 0; i < 30; i++) {
      const p = await next(200);
      if (p.snapshot_viewport_complete === false) regressed = true;
      for (const op of p.ops ?? []) if (op.op === "children" && op.id === wrapRec.id && op.partial === true) sawPartial = true;
      if (state.nodes.get(wrapRec.id)?.deferred === null) { released = true; break; }
    }
    assert.equal(regressed, false, "snapshot_viewport_complete never regresses back to false during multi-chunk continuation");
    assert.equal(released, true, "multi-chunk deferred container big-wrap releases its deferred placeholder once closed");
    assert.ok(sawPartial || state.allText().includes("Big row 1199"), "big-wrap streamed completely across chunks");
    assert.ok(state.deferredCount() > 0, "tail cards remain deferred (snapshot_complete still false)");
  }
));

test("v7 review P2-4: focusin on deferred control wakes parked waitDrain immediately and layout-change reveal wakes without 500ms stall", () => mirrored(
  cardsHtml(220, "", `<div id="reveal-host" style="position:fixed;top:10px;left:10px;display:none;height:120px;width:200px"><p>REVEAL_NEEDLE_OK</p></div>`),
  async ({ next, state, evaluate }) => {
    await next(0, true);
    // (a) Focus a deferred button when nothing is focused while a 2000ms long-poll is ALREADY parked.
    const parked = next(2000);
    await pause(80);
    const t0 = Date.now();
    await evaluate("document.getElementById('btn-205').focus({ preventScroll: true }); true");
    const woke = await parked;
    const elapsed = Date.now() - t0;
    assert.ok(elapsed < 800, `parked waitDrain woke promptly on deferred focusin (${elapsed} ms)`);
    let hasBtn = Boolean(state.findByIdAttr("btn-205"));
    for (let i = 0; i < 8 && !hasBtn; i++) {
      await next(150);
      if (state.findByIdAttr("btn-205")) hasBtn = true;
    }
    assert.equal(hasBtn, true, "deferred button materialized promptly after focusin wake");
    assert.ok(woke, "parked packet received");

    // (b) Trigger a DOM mutation inside rankLater's throttle window and reveal a display:none deferred container.
    await evaluate("document.body.setAttribute('data-probe', '1'); true");
    await next(150);
    await evaluate("document.getElementById('reveal-host').style.display = 'block'; true");
    let revealed = false;
    for (let i = 0; i < 8 && !revealed; i++) {
      await next(120);
      if (state.allText().includes("REVEAL_NEEDLE_OK")) revealed = true;
    }
    assert.equal(revealed, true, "revealed display:none -> block container materializes promptly");
  }
));

test("v7 review r2 P2-2: readyState loading->interactive mid-walk does not throw in reprioritize() or strand root document walk", async () => {
  let releaseHold = null, markHoldHit = null;
  const holdReady = new Promise(resolve => { releaseHold = resolve; });
  const holdHit = new Promise(resolve => { markHoldHit = resolve; });
  const cards = Array.from({ length: 3000 }, (_, i) =>
    `<section class="card" id="ld-card-${i}" style="height:200px"><h2>Load Card ${i}</h2><p>${"a".repeat(320)} needle-ld-${i}</p></section>`
  ).join("");
  const server = createServer((req, res) => {
    if (req.url === "/hold.js") {
      markHoldHit();
      res.writeHead(200, { "content-type": "application/javascript", "cache-control": "no-store" });
      holdReady.then(() => { res.end("window.__heldDone = true;"); });
      return;
    }
    res.writeHead(200, { "content-type": "text/html; charset=utf-8", "cache-control": "no-store" });
    res.write(`<!doctype html><html><body style="margin:0"><main id="main">${cards}</main><script src="/hold.js"></script>`);
    holdReady.then(() => { res.end("</body></html>"); });
  });
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  const root = await mkdtemp(path.join(process.env.CHARIOX_MDACCESS_DRILL_ROOT, "mirror2-sg-ld-"));
  const apps = await mkdtemp(path.join(process.env.CHARIOX_MDACCESS_DRILL_ROOT, "apps-ld-"));
  const host = new KernelBrowserHost(root, { appStorageRoot: apps, chromium: new HostChromium(root, { appStorageRoot: apps }) });
  if (process.platform === "linux") { host.chromium.scale = 1; host.viewport = () => hostViewport(false); }
  try {
    const url = `http://127.0.0.1:${server.address().port}/`;
    const opened = await host.request({ op: "open", url });
    await Promise.race([holdHit, pause(5000)]);
    const sub = await host.request({ op: "mirror_subscribe", tab_id: opened.tab_id, generation: opened.generation, device_scale_factor: 1, wire: 2, viewport_first: true });
    let applied = 0, context = Buffer.alloc(0);
    const next = async (wait_ms = 250) => {
      let packet = await host.request({ op: "mirror_next", subscription_id: sub.subscription_id, generation: opened.generation, after_sequence: applied, drift_nodes: [], wait_ms });
      applied = packet.sequence;
      if (packet.reset) context = Buffer.alloc(0);
      if (packet.encoding === "deflate") {
        context = Buffer.concat([context, Buffer.from(packet.packet_base64, "base64")]);
        const out = inflateRawSync(context, { finishFlush: zlib.Z_SYNC_FLUSH });
        packet = { ...JSON.parse(out.subarray(out.length - packet.packet_bytes)), resources: packet.resources ?? [], tiles: packet.tiles ?? [] };
      }
      return packet;
    };
    const first = await next(1500);
    assert.ok(!first.fallback, `initial loading packet must not fallback: ${first.fallback}`);
    assert.equal(first.snapshot_complete, false, "initial loading packet yields mid-walk with stack[0].node === document");
    // Release the blocking script so readyState transitions 'loading' -> 'interactive' mid-walk
    // while stack[0].node is still document, then drain continuation packets through reprioritize().
    releaseHold();
    let sawViewportComplete = Boolean(first.snapshot_viewport_complete);
    let fallbackReason = null;
    for (let i = 0; i < 30; i++) {
      const p = await next(300);
      if (p.fallback) { fallbackReason = p.fallback; break; }
      if (p.snapshot_viewport_complete) sawViewportComplete = true;
      if (sawViewportComplete && i >= 6) break;
    }
    assert.equal(fallbackReason, null, `loading->interactive mid-walk must not throw in reprioritize() or fallback (got ${fallbackReason})`);
    assert.equal(sawViewportComplete, true, "root document walk reaches snapshot_viewport_complete without getting stranded on later");
    await host.request({ op: "mirror_close", subscription_id: sub.subscription_id, generation: opened.generation }).catch(() => {});
  } finally {
    releaseHold?.();
    await host.stop();
    if (host.chromium.browserUser) await rm(host.chromium.browserUser.root, { recursive: true, force: true });
    server.closeAllConnections?.();
    await new Promise(resolve => server.close(resolve));
    await rm(root, { recursive: true, force: true });
    await rm(apps, { recursive: true, force: true });
  }
});

test("v7 review r2 P2-3: deferred container emptied while deferred or holding only unserialized children releases kept placeholder on close", () => mirrored(
  (() => {
    const topCards = Array.from({ length: 40 }, (_, i) => `<section class="card" id="top-${i}" style="height:200px"><h2>Top ${i}</h2></section>`).join("");
    const tailCards = Array.from({ length: 60 }, (_, i) => `<section class="card" id="tail-${i}" style="height:200px"><h2>Tail ${i}</h2></section>`).join("");
    return `<html><body style="margin:0"><main id="main">${topCards}<div id="empty-later" style="height:260px"><p>will be emptied</p></div><div id="comment-only" style="height:260px"><!-- ignored comment --><script>window.__noop = 1;</script></div>${tailCards}</main></body></html>`;
  })(),
  async ({ next, state, evaluate }) => {
    await next(0, true);
    const emptyRec = state.findByIdAttr("empty-later");
    const commentRec = state.findByIdAttr("comment-only");
    assert.ok(emptyRec && emptyRec.deferred, "empty-later starts deferred");
    assert.ok(commentRec && commentRec.deferred, "comment-only starts deferred");
    // Empty #empty-later while it is still off-band and deferred.
    await evaluate("document.getElementById('empty-later').replaceChildren(); true");
    await next(150);
    // Scroll both containers into view so the observer walks and closes them with zero emitted children.
    await evaluate("document.getElementById('empty-later').scrollIntoView(); true");
    let emptyReleased = false, commentReleased = false;
    for (let i = 0; i < 16; i++) {
      await next(150);
      if (state.nodes.get(emptyRec.id)?.deferred === null) emptyReleased = true;
      if (state.nodes.get(commentRec.id)?.deferred === null) commentReleased = true;
      if (emptyReleased && commentReleased) break;
    }
    assert.equal(emptyReleased, true, "emptied-while-deferred container emits closing non-partial children op and releases kept placeholder");
    assert.equal(commentReleased, true, "unserialized-children-only deferred container emits closing non-partial children op and releases kept placeholder");
    assert.ok(state.deferredCount() > 0, "tail cards remain deferred (snapshot_complete still false)");
  }
));
