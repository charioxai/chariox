// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 3230: dynamic infinite-scroll shadow-root catalog with queued slow images and repeated
// sub-2KB component adoptedStyleSheets must never stall DOM updates on duplicate
// Network.loadNetworkResource fetches or bloat scroll deltas with repeated CSS.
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

// Valid 1x1 PNG bytes for delayed thumbnails.
const PNG_1X1 = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+X2S8AAAAASUVORK5CYII=",
  "base64",
);

test("Row 3230: slow queued images in dynamic shadow-root catalog do not trigger duplicate fetches or stall scroll DOM deltas", async () => {
  const root = await mkdtemp(path.join(process.env.CHARIOX_MDACCESS_DRILL_ROOT, "mirror2-r3230-"));
  const apps = await mkdtemp(path.join(process.env.CHARIOX_MDACCESS_DRILL_ROOT, "mirror2-r3230-apps-"));
  const thumbHits = new Map();
  const releaseQueue = [];

  const CARD_CSS = [
    ".card { display: flex; flex-direction: column; width: 220px; height: 220px; background: #5a5a5a; color: #fff; border-radius: 6px; padding: 8px; box-sizing: border-box; }",
    ".thumb { width: 100%; height: 150px; object-fit: cover; background: #333; }",
    ".title { font: 600 14px/1.3 sans-serif; margin-top: 8px; }",
  ].join("\n");
  assert.ok(CARD_CSS.length >= 128 && CARD_CSS.length < 2048);

  const html = `<!doctype html><html><head><meta charset="utf-8"><style>
    body { margin: 0; font-family: sans-serif; background: #fff; }
    #grid { display: grid; grid-template-columns: repeat(4, 220px); gap: 16px; padding: 16px; }
  </style></head><body><div id="grid"></div><script>
    const sharedSheet = new CSSStyleSheet();
    sharedSheet.replaceSync(${JSON.stringify(CARD_CSS)});
    class CatalogCard extends HTMLElement {
      constructor() {
        super();
        const sr = this.attachShadow({ mode: "open" });
        sr.adoptedStyleSheets = [sharedSheet];
        sr.innerHTML = '<div class="card"><img class="thumb"><div class="title"></div></div>';
      }
      setData(idx, slow) {
        const sr = this.shadowRoot;
        sr.querySelector(".title").textContent = "Item #" + idx;
        sr.querySelector(".thumb").src = slow ? ("/slow-thumb/" + idx) : ("/fast-thumb/" + idx);
      }
    }
    customElements.define("catalog-card", CatalogCard);
    const grid = document.getElementById("grid");
    let count = 0;
    function appendBatch(n, slow) {
      for (let i = 0; i < n; i++) {
        const el = document.createElement("catalog-card");
        grid.appendChild(el);
        el.setData(++count, slow);
      }
    }
    appendBatch(24, false);
    window.__count = () => count;
    window.addEventListener("scroll", () => {
      if (window.scrollY > 300 && count < 48) appendBatch(24, true);
      if (window.scrollY > 900 && count < 72) appendBatch(24, false);
    });
  </script></body></html>`;

  const server = createServer((req, res) => {
    if (req.url === "/") {
      res.writeHead(200, { "content-type": "text/html; charset=utf-8" });
      res.end(html);
      return;
    }
    if (req.url.startsWith("/fast-thumb/")) {
      res.writeHead(200, { "content-type": "image/png", "cache-control": "public, max-age=60" });
      res.end(PNG_1X1);
      return;
    }
    if (req.url.startsWith("/slow-thumb/")) {
      thumbHits.set(req.url, (thumbHits.get(req.url) ?? 0) + 1);
      // Hold headers past INFLIGHT_FALLBACK_WAIT_MS (4000ms) until released.
      releaseQueue.push(() => {
        if (!res.writableEnded) {
          res.writeHead(200, { "content-type": "image/png", "cache-control": "public, max-age=60" });
          res.end(PNG_1X1);
        }
      });
      return;
    }
    res.writeHead(404);
    res.end();
  });
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  const origin = `http://127.0.0.1:${server.address().port}`;

  const host = new KernelBrowserHost(root, {
    appStorageRoot: apps,
    chromium: new HostChromium(root, { appStorageRoot: apps, environment: process.env }),
  });
  if (process.platform === "linux") {
    host.chromium.scale = 1;
    host.viewport = () => hostViewport(false);
  }

  try {
    const opened = await host.request({ op: "open", url: `${origin}/` });
    const { subscription_id } = await host.request({
      op: "mirror_subscribe", tab_id: opened.tab_id, generation: opened.generation,
      device_scale_factor: 1, wire: 2, viewport_width: 1280, viewport_height: 800,
    });
    let seq = 0, ctx = Buffer.alloc(0);
    const next = async (wait_ms = 400) => {
      const raw = await host.request({
        op: "mirror_next", subscription_id, generation: opened.generation,
        after_sequence: seq, drift_nodes: [], wait_ms,
      });
      seq = raw.sequence;
      if (raw.reset) ctx = Buffer.alloc(0);
      let pkt = raw;
      if (raw.encoding === "deflate") {
        ctx = Buffer.concat([ctx, Buffer.from(raw.packet_base64, "base64")]);
        const out = inflateRawSync(ctx, { finishFlush: zlib.Z_SYNC_FLUSH });
        pkt = { ...raw, ...JSON.parse(out.subarray(out.length - raw.packet_bytes).toString("utf8")) };
      }
      return pkt;
    };

    // Initial snapshot must load cleanly; verify sheet interning after exercising the in-flight
    // slow-image stall check so both halves of the fix are asserted even on failure.
    const init = await next(500);
    assert.equal(init.reset, true);
    const initSheets = Object.values(init.sheets ?? {});

    // Scroll down to trigger the slow-thumb batch (24 queued images held > 4s without headers).
    const { connection, sessionId } = await host.browser.resolvePageTarget(host.tabs.get(opened.tab_id).target_id);
    await connection.send("Runtime.evaluate", { expression: "window.scrollTo(0, 400)" }, sessionId);
    await new Promise(r => setTimeout(r, 400));
    const batchPkt = await next(500);

    // Verify slow requests were actually queued in flight (non-vacuous check) and fast-forward
    // startedAt past INFLIGHT_FALLBACK_WAIT_MS (4000ms) while still awaiting response headers.
    let slowQueued = 0;
    for (const entry of host.browser.responseBodies.requests.values()) {
      for (const u of entry.urls) {
        if (u.includes("/slow-thumb/")) {
          entry.startedAt = Date.now() - 10_000;
          slowQueued++;
        }
      }
    }
    assert.ok(slowQueued >= 6, `expected at least 6 in-flight /slow-thumb/ requests, saw ${slowQueued}`);
    const stream = host.mirror.streams.get(subscription_id);
    let slowResources = 0;
    for (const entry of stream.resources.values()) {
      if (entry.url.includes("/slow-thumb/")) {
        entry.pendingUntil = Date.now() - 1;
        slowResources++;
      }
    }
    assert.ok(slowResources >= 6, `expected at least 6 stream resources for /slow-thumb/, saw ${slowResources}`);

    // Trigger another DOM growth batch while the slow thumbnails are still queued past 4s:
    // mirror_next must ship the new DOM delta immediately without launching duplicate Network.loadNetworkResource fetches!
    await connection.send("Runtime.evaluate", { expression: "window.scrollTo(0, 1000)" }, sessionId);
    await new Promise(r => setTimeout(r, 250));
    const t0 = Date.now();
    const growPkt = await next(400);
    const growDt = Date.now() - t0;
    assert.ok(growDt < 2000, `DOM growth delta stalled ${growDt}ms while slow images were queued in flight`);
    assert.ok((growPkt.ops?.length ?? 0) > 0, "new scroll batch DOM ops must arrive promptly");

    // Server must never have received a duplicate fetch for any /slow-thumb/ URL!
    const dupes = [...thumbHits.entries()].filter(([, n]) => n > 1);
    assert.deepEqual(dupes, [], `in-flight slow images triggered duplicate Network.loadNetworkResource fetches: ${JSON.stringify(dupes)}`);

    // Repeated sub-2KB component adoptedStyleSheets must be interned once and reused across batches.
    assert.ok(initSheets.some(css => css.includes(".card")), "repeated sub-2KB shadow-root adoptedStyleSheets must be interned in packet.sheets");
    assert.equal(batchPkt.sheets, undefined, "subsequent shadow-root cards must reuse interned sheet digest without resending CSS");

    // Bring all 24 slow-batch rows into near-viewport range, release the held responses,
    // and verify every slow thumbnail delivers its real bytes once its page request finishes.
    await connection.send("Runtime.evaluate", { expression: "window.scrollTo(0, 1400)" }, sessionId);
    let gotSlow = 0;
    const seenSlow = new Set();
    const deadline = Date.now() + 6000;
    while (gotSlow < 24 && Date.now() < deadline) {
      while (releaseQueue.length) releaseQueue.shift()();
      const p = await next(300);
      for (const r of (p.resources ?? [])) {
        const u = stream.resources.get(r.key)?.url;
        if (u?.includes("/slow-thumb/") && !seenSlow.has(u)) {
          seenSlow.add(u);
          gotSlow++;
        }
      }
    }
    assert.equal(gotSlow, 24, `all 24 slow thumbnails must deliver real bytes once their page requests finish (got ${gotSlow})`);
  } finally {
    while (releaseQueue.length) releaseQueue.shift()();
    await host.stop().catch(() => {});
    if (host.chromium.browserUser) await rm(host.chromium.browserUser.root, { recursive: true, force: true }).catch(() => {});
    await new Promise(resolve => server.close(resolve));
    await rm(root, { recursive: true, force: true }).catch(() => {});
    await rm(apps, { recursive: true, force: true }).catch(() => {});
  }
});
