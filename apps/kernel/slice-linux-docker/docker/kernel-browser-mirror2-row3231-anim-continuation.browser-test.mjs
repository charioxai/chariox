// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 3231: continuous SVG rAF animations, unused @font-face declarations, and background
// XHR/fetch beacons must not re-run nearImages()/textCodePoints()/Page.getResourceTree on
// every packet or starve below-the-fold DOM continuation and IntersectionObserver reveals.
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

// Valid 1x1 PNG bytes for an off-screen image so stream.resources has a pending image below the fold.
const PNG_1X1 = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+X2S8AAAAASUVORK5CYII=",
  "base64",
);

test("Row 3231: SVG animation churn and background beacons do not thrash nearImages/fonts/resourceTree or delay scroll reveals", async () => {
  const root = await mkdtemp(path.join(process.env.CHARIOX_MDACCESS_DRILL_ROOT, "mirror2-r3231-"));
  const apps = await mkdtemp(path.join(process.env.CHARIOX_MDACCESS_DRILL_ROOT, "mirror2-r3231-apps-"));

  const unusedFontFaces = Array.from({ length: 12 }, (_, i) =>
    `@font-face { font-family: "UnusedCJK${i}"; src: url("/unused-font-${i}.woff2") format("woff2"); }`
  ).join("\n");

  const html = `<!doctype html><html><head><meta charset="utf-8"><style>
    ${unusedFontFaces}
    body { margin: 0; font-family: sans-serif; background: #fdfeec; }
    .hero { height: 700px; background: #001e2b; color: #fff; padding: 32px; position: relative; }
    .spacer { height: 1800px; }
    .logos-band { padding: 48px; min-height: 300px; }
    .reveal { opacity: 0; transition: opacity 0.1s; }
    .reveal.visible { opacity: 1; }
    .offscreen-img { margin-top: 3200px; width: 120px; height: 80px; }
  </style></head><body>
    <div class="hero">
      <h1>Hero</h1>
      <svg width="200" height="200" viewBox="0 0 200 200">
        <g id="spinner-a" transform="rotate(0 100 100)"><circle cx="100" cy="40" r="8" fill="#00ed64"/></g>
        <g id="spinner-b" transform="rotate(0 100 100)"><circle cx="100" cy="160" r="8" fill="#00ed64"/></g>
      </svg>
    </div>
    <div class="spacer"></div>
    <section class="logos-band">
      <h2>Trusted by enterprises</h2>
      <div id="logo-reveal" class="reveal"><img id="logo-img" src="/logo.png" width="120" height="40" alt="Customer Logo"></div>
    </section>
    <img class="offscreen-img" src="/far-below.png" width="120" height="80" alt="Far">
    <script>
      let angle = 0;
      const a = document.getElementById("spinner-a");
      const b = document.getElementById("spinner-b");
      let last = 0;
      function tick(ts) {
        if (ts - last >= 33) {
          last = ts;
          angle = (angle + 1.5) % 360;
          a.setAttribute("transform", "rotate(" + angle.toFixed(1) + " 100 100)");
          b.setAttribute("transform", "rotate(" + (-angle).toFixed(1) + " 100 100)");
        }
        requestAnimationFrame(tick);
      }
      requestAnimationFrame(tick);

      // Periodic unrelated analytics beacons (fetch) while idling.
      let beaconN = 0;
      setInterval(() => {
        if (beaconN < 12) fetch("/beacon?n=" + (++beaconN)).catch(() => {});
      }, 100);

      // Scroll-triggered IntersectionObserver reveal (like mongodb.com VS&Co band).
      const target = document.getElementById("logo-reveal");
      new IntersectionObserver(entries => {
        for (const e of entries) {
          if (e.isIntersecting) target.classList.add("visible");
        }
      }, { threshold: 0.1 }).observe(target);
    </script>
  </body></html>`;

  const server = createServer((req, res) => {
    if (req.url === "/") {
      res.writeHead(200, { "content-type": "text/html; charset=utf-8" });
      res.end(html);
      return;
    }
    if (req.url === "/logo.png" || req.url === "/far-below.png") {
      res.writeHead(200, { "content-type": "image/png", "cache-control": "public, max-age=60" });
      res.end(PNG_1X1);
      return;
    }
    if (req.url.startsWith("/beacon")) {
      res.writeHead(200, { "content-type": "application/json" });
      res.end('{"ok":true}');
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
      device_scale_factor: 1, wire: 2, viewport_width: 1280, viewport_height: 700,
    });
    const m = host.mirror.v2;
    const stream = host.mirror.streams.get(subscription_id);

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

    // Initial snapshot + let first resource pass finish so steady-state idle begins.
    const init = await next(500);
    assert.equal(init.reset, true);
    for (let i = 0; i < 3; i++) await next(250);

    // Instrument steady-state idle while 30fps SVG rotation + fetch beacons run.
    let nearImagesCalls = 0, resourceTreeCalls = 0, fontDirtySets = 0;
    const origEval = m.evaluate.bind(m);
    m.evaluate = async function (world, expr, ...rest) {
      if (typeof expr === "string" && expr.includes(".nearImages(")) nearImagesCalls++;
      return origEval(world, expr, ...rest);
    };
    const origTree = m.resourceTree.bind(m);
    m.resourceTree = async function (...args) {
      resourceTreeCalls++;
      return origTree(...args);
    };
    stream.fontsDirty = false;

    // Pump 12 steady-state animation packets (each has 2 SVG transform attr ops + concurrent fetch beacons).
    for (let i = 0; i < 12; i++) {
      await new Promise(r => setTimeout(r, 45));
      await next(250);
      if (stream.fontsDirty) {
        fontDirtySets++;
        stream.fontsDirty = false;
      }
    }

    assert.equal(fontDirtySets, 0, `SVG transform animation must not mark fontsDirty (triggered ${fontDirtySets} times)`);
    assert.ok(nearImagesCalls <= 1, `SVG transform animation must not re-run nearImages() every packet (called ${nearImagesCalls} times across 12 packets)`);
    assert.ok(resourceTreeCalls <= 1, `unrelated fetch beacons must not re-probe unloaded @font-face via Page.getResourceTree (called ${resourceTreeCalls} times across 12 packets)`);

    // Now scroll down to y=2400 (logos band) and verify IntersectionObserver reveal class arrives promptly!
    const { connection, sessionId } = await host.browser.resolvePageTarget(host.tabs.get(opened.tab_id).target_id);
    await connection.send("Runtime.evaluate", { expression: "window.scrollTo(0, 2400)" }, sessionId);
    let sawVisible = false;
    const deadline = Date.now() + 2000;
    while (!sawVisible && Date.now() < deadline) {
      const p = await next(250);
      for (const op of p.ops ?? []) {
        if (op.op === "attr" && op.name === "class" && typeof op.value === "string" && op.value.includes("visible")) {
          sawVisible = true;
        }
      }
    }
    assert.equal(sawVisible, true, "scroll-triggered IntersectionObserver reveal (.visible) must arrive promptly");
  } finally {
    await host.stop().catch(() => {});
    if (host.chromium.browserUser) await rm(host.chromium.browserUser.root, { recursive: true, force: true }).catch(() => {});
    await new Promise(resolve => server.close(resolve));
    await rm(root, { recursive: true, force: true }).catch(() => {});
    await rm(apps, { recursive: true, force: true }).catch(() => {});
  }
});

test("Row 3231: filtering fetch/XHR/beacon/script from loadedCount never loses a late font or picture loaded by script", async () => {
  const root = await mkdtemp(path.join(process.env.CHARIOX_MDACCESS_DRILL_ROOT, "mirror2-r3231-late-"));
  const apps = await mkdtemp(path.join(process.env.CHARIOX_MDACCESS_DRILL_ROOT, "mirror2-r3231-late-apps-"));
  // Minimal valid WOFF2 header bytes (magic wOF2 + valid size fields, passes mirrorResourceType('font')).
  const FAKE_WOFF2 = Buffer.concat([Buffer.from("wOF2", "ascii"), Buffer.alloc(64, 0)]);

  const html = `<!doctype html><html><head><meta charset="utf-8"><style>
    @font-face { font-family: "LateScriptFont"; src: url("/late-asset?kind=font") format("woff2"); }
    body { margin: 0; font-family: sans-serif; }
    .hidden-bg { display: none; width: 40px; height: 40px; background-image: url("/late-asset?kind=pic"); }
    .shown-bg { display: block; width: 40px; height: 40px; background-image: url("/late-asset?kind=pic"); }
    .late-text { font-family: "LateScriptFont", sans-serif; }
  </style></head><body>
    <div id="box" class="hidden-bg"></div>
    <div id="txt">hello</div>
  </body></html>`;

  const server = createServer((req, res) => {
    if (req.url === "/") {
      res.writeHead(200, { "content-type": "text/html; charset=utf-8" });
      res.end(html);
      return;
    }
    if (req.url === "/late-asset?kind=pic") {
      res.writeHead(200, { "content-type": "image/png", "cache-control": "public, max-age=60" });
      res.end(PNG_1X1);
      return;
    }
    if (req.url === "/late-asset?kind=font") {
      res.writeHead(200, { "content-type": "font/woff2", "cache-control": "public, max-age=60" });
      res.end(FAKE_WOFF2);
      return;
    }
    if (req.url.startsWith("/beacon")) {
      res.writeHead(200, { "content-type": "application/json" });
      res.end('{"ok":true}');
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
      device_scale_factor: 1, wire: 2, viewport_width: 1280, viewport_height: 700,
    });
    const stream = host.mirror.streams.get(subscription_id);
    const world = stream.world ?? await host.mirror.v2.world(host.tabs.get(opened.tab_id), subscription_id);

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

    // Initial snapshot + first materialize marks both unused /late-asset?kind=pic and ?kind=font as state:'waiting'.
    await next(500);
    await next(300);
    const latePic = [...stream.resources.values()].find(r => r.url.includes("kind=pic"));
    const lateFont = [...stream.resources.values()].find(r => r.url.includes("kind=font"));
    assert.ok(latePic && lateFont, "both late CSS image and @font-face must be registered in stream.resources");
    assert.equal(latePic.state, "waiting");
    assert.equal(lateFont.state, "waiting");

    const { connection, sessionId } = await host.browser.resolvePageTarget(host.tabs.get(opened.tab_id).target_id);
    const readLoadedCount = async () => host.mirror.v2.evaluate(stream.world ?? world, `${(stream.world ?? world).ref}.loadedCount()`);

    // Clear Resource Timing buffer first (simulating a full >250-entry buffer) so loadedCount()
    // depends strictly on PerformanceObserver + newly arriving entries.
    await connection.send("Runtime.evaluate", { expression: "performance.clearResourceTimings()" }, sessionId);
    const countBeforeBeacons = await readLoadedCount();
    // Unrelated fetch + XHR beacons must NOT increment loadedCount().
    await connection.send("Runtime.evaluate", {
      expression: `(async () => {
        await fetch("/beacon?a=1");
        await new Promise(r => { const x = new XMLHttpRequest(); x.open("GET", "/beacon?b=2"); x.onload = r; x.send(); });
        performance.clearResourceTimings();
      })()`,
      awaitPromise: true,
    }, sessionId);
    await new Promise(r => setTimeout(r, 80));
    const countAfterBeacons = await readLoadedCount();
    assert.equal(countAfterBeacons, countBeforeBeacons, "unrelated fetch/XHR beacons must not bump loadedCount()");

    // Simulate responseBodies eviction / cache-only hit so delivery relies strictly on loadedCount() + cached/ResourceTiming.
    const rb = host.browser.responseBodies;
    rb.hasLoaded = () => false;
    rb.read = async () => null;

    // Script loads both extensionless tracked URLs via fetch() and clears Resource Timing buffer immediately
    // (mirroring a >250-entry full buffer where only PerformanceObserver retains the entry).
    await connection.send("Runtime.evaluate", {
      expression: `(async () => {
        await fetch("/late-asset?kind=pic");
        await fetch("/late-asset?kind=font");
        await new Promise(r => setTimeout(r, 80));
        performance.clearResourceTimings();
      })()`,
      awaitPromise: true,
    }, sessionId);
    await new Promise(r => setTimeout(r, 80));

    const countAfterScriptLoad = await readLoadedCount();
    assert.ok(
      countAfterScriptLoad > countAfterBeacons,
      `script-loaded tracked font/picture must increment loadedCount() even after clearResourceTimings() (${countAfterScriptLoad} <= ${countAfterBeacons})`,
    );

    // Reveal elements referencing the script-loaded assets and verify both materialize cleanly!
    await connection.send("Runtime.evaluate", {
      expression: `(() => {
        document.getElementById("box").className = "shown-bg";
        document.getElementById("txt").className = "late-text";
      })()`,
    }, sessionId);

    // Verify both late script-loaded resources materialize and deliver their bytes!
    let gotPic = false, gotFont = false;
    const deadline = Date.now() + 3000;
    while ((!gotPic || !gotFont) && Date.now() < deadline) {
      const p = await next(250);
      for (const r of (p.resources ?? [])) {
        if (r.key === latePic.key) gotPic = true;
        if (r.key === lateFont.key) gotFont = true;
      }
    }
    assert.equal(gotPic, true, "late script-loaded picture must be delivered (never lost)");
    assert.equal(gotFont, true, "late script-loaded font must be delivered (never lost)");
  } finally {
    await host.stop().catch(() => {});
    if (host.chromium.browserUser) await rm(host.chromium.browserUser.root, { recursive: true, force: true }).catch(() => {});
    await new Promise(resolve => server.close(resolve));
    await rm(root, { recursive: true, force: true }).catch(() => {});
    await rm(apps, { recursive: true, force: true }).catch(() => {});
  }
});

test("Row 3231: translating an SVG ancestor of an offscreen <image> into view invalidates nearImages and delivers the image", async () => {
  const root = await mkdtemp(path.join(process.env.CHARIOX_MDACCESS_DRILL_ROOT, "mirror2-r3231-svgimg-"));
  const apps = await mkdtemp(path.join(process.env.CHARIOX_MDACCESS_DRILL_ROOT, "mirror2-r3231-svgimg-apps-"));

  const html = `<!doctype html><html><head><meta charset="utf-8"><style>
    body { margin: 0; }
    svg { display: block; width: 1200px; height: 600px; overflow: visible; }
  </style></head><body>
    <svg viewBox="0 0 1200 600" width="1200" height="600">
      <g id="deco" transform="rotate(0 50 50)"><path d="M10 10 L90 90" stroke="#00684a" stroke-width="4"/></g>
      <g id="carrier" transform="translate(2400, 0)">
        <image id="svg-pic" href="/offscreen-svg.png" x="0" y="0" width="120" height="80"/>
      </g>
    </svg>
  </body></html>`;

  const server = createServer((req, res) => {
    if (req.url === "/") {
      res.writeHead(200, { "content-type": "text/html; charset=utf-8" });
      res.end(html);
      return;
    }
    if (req.url === "/offscreen-svg.png") {
      res.writeHead(200, { "content-type": "image/png", "cache-control": "public, max-age=60" });
      res.end(PNG_1X1);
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
      device_scale_factor: 1, wire: 2, viewport_width: 1280, viewport_height: 700,
    });
    const stream = host.mirror.streams.get(subscription_id);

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

    // Wait for initial snapshot + idle nearStamp cache while <image> sits >800px offscreen (x=2400).
    await next(500);
    for (let i = 0; i < 3; i++) await next(250);
    const svgPic = [...stream.resources.values()].find(r => r.url.includes("offscreen-svg.png"));
    assert.ok(svgPic, "SVG <image> resource must be registered in stream.resources");
    assert.equal(svgPic.sent, false, "offscreen SVG <image> at x=2400 should not be materialized yet");
    assert.ok(stream.nearStamp, "nearStamp should be cached while <image> is offscreen");

    // Translate the ancestor <g id="carrier"> into view by changing ONLY its transform attribute.
    const { connection, sessionId } = await host.browser.resolvePageTarget(host.tabs.get(opened.tab_id).target_id);
    await connection.send("Runtime.evaluate", {
      expression: `document.getElementById("carrier").setAttribute("transform", "translate(40, 40)")`,
    }, sessionId);

    let delivered = false;
    const deadline = Date.now() + 3000;
    while (!delivered && Date.now() < deadline) {
      const p = await next(250);
      if ((p.resources ?? []).some(r => r.key === svgPic.key)) delivered = true;
    }
    assert.equal(delivered, true, "SVG <image> translated into view by ancestor <g transform> must be delivered");
  } finally {
    await host.stop().catch(() => {});
    if (host.chromium.browserUser) await rm(host.chromium.browserUser.root, { recursive: true, force: true }).catch(() => {});
    await new Promise(resolve => server.close(resolve));
    await rm(root, { recursive: true, force: true }).catch(() => {});
    await rm(apps, { recursive: true, force: true }).catch(() => {});
  }
});
