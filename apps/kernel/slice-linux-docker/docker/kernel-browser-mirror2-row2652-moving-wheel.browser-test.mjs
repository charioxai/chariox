// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2652: wheel scrolling over a moving / recycling strip (chariox-wheel subtree and pageWheel)
// through the real KernelBrowserHost and Mirror2Viewer must match plain Chrome with zero dropped notches.
import test from "node:test";
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { mkdtemp, rm } from "node:fs/promises";
import path from "node:path";
import { KernelBrowserHost } from "./kernel-browser-host.mjs";
import { HostChromium } from "./kernel-browser-process.mjs";

const { build } = await import(process.env.ESBUILD_MODULE);
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE);

const W = 1280, H = 640;

const bundleResult = await build({
  entryPoints: [path.resolve("packages/ui-shell/src/kernel/browser-mirror2.ts")],
  bundle: true, format: "iife", globalName: "Mirror2Mod", write: false,
});
const BUNDLE_CODE = bundleResult.outputFiles[0].text;

async function withMirrorAndPlain(html, fn, { inputDelayMs = 0 } = {}) {
  const drillRoot = process.env.CHARIOX_MDACCESS_DRILL_ROOT || "/tmp";
  const root = await mkdtemp(path.join(drillRoot, "mirror2-r2652-"));
  const apps = await mkdtemp(path.join(drillRoot, "mirror2-r2652-apps-"));
  const pageServer = createServer((req, res) => {
    res.writeHead(200, { "content-type": "text/html; charset=utf-8" });
    res.end(html);
  });
  const viewerServer = createServer((req, res) => {
    if (req.url === "/bundle.js") {
      res.writeHead(200, { "content-type": "application/javascript" });
      res.end(BUNDLE_CODE);
      return;
    }
    res.writeHead(200, { "content-type": "text/html; charset=utf-8" });
    res.end(`<!doctype html><html><head><style>*{margin:0;padding:0;box-sizing:border-box}#mount{width:${W}px;height:${H}px;position:relative}#mount iframe{width:${W}px !important;height:${H}px !important;border:0;display:block}</style></head><body style="overflow:hidden"><div id="mount"></div><script src="/bundle.js"></script></body></html>`);
  });
  await Promise.all([
    new Promise(r => pageServer.listen(0, "127.0.0.1", r)),
    new Promise(r => viewerServer.listen(0, "127.0.0.1", r)),
  ]);
  const pageUrl = `http://127.0.0.1:${pageServer.address().port}/`;
  const viewerUrl = `http://127.0.0.1:${viewerServer.address().port}/`;

  const host = new KernelBrowserHost(root, {
    appStorageRoot: apps,
    chromium: new HostChromium(root, { appStorageRoot: apps, environment: process.env }),
  });
  host.chromium.scale = 1;
  host.viewport = () => ({ css_width: W, css_height: H, desktop_pixel_width: W, desktop_pixel_height: H, device_scale_factor: 1 });

  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE || process.env.CHARIOX_TEST_CHROMIUM,
    headless: true,
    args: ["--disable-dev-shm-usage", "--no-sandbox"],
  });

  try {
    const opened = await host.request({ op: "open", url: "about:blank" });
    const tabId = opened.tab_id, gen = opened.generation;
    const viewerPage = await browser.newPage({ viewport: { width: W, height: H }, deviceScaleFactor: 1 });
    const scrollErrors = [];
    await viewerPage.exposeFunction("__hostRequest", async envelope => {
      let req = envelope?.KernelBrowser?.command ?? envelope;
      if (req?.op === "mirror_input") {
        if (inputDelayMs > 0) await new Promise(r => setTimeout(r, inputDelayMs));
        req = { op: "input", tab_id: req.tab_id, generation: req.generation, document_id: req.document_id, input: { kind: "mirror", document_id: req.document_id, subscription_id: req.subscription_id, sequence: req.sequence, action: req.action } };
      }
      try {
        const res = await host.request(req);
        return { ok: true, res: { KernelBrowser: { result: res } } };
      } catch (e) {
        if (req?.input?.action?.kind === "scroll") scrollErrors.push(e?.message ?? String(e));
        return { ok: false, err: { message: e?.message ?? String(e), code: e?.code } };
      }
    });
    await viewerPage.goto(viewerUrl, { waitUntil: "load" });
    await viewerPage.evaluate(async ({ tabId, gen, W, H }) => {
      const transport = { protocolVersion: 1050, async request(req) { const out = await window.__hostRequest(req); if (!out.ok) throw new Error(out.err.message); return out.res; } };
      window.__m2Handle = await window.Mirror2Mod.attachBrowserMirror2(transport, document.getElementById("mount"), { tab_id: tabId, generation: gen, layout_width: W, layout_height: H, device_scale_factor: 1 }, {});
    }, { tabId, gen, W, H });

    await host.request({ op: "navigate", tab_id: tabId, generation: gen, url: pageUrl });
    await new Promise(r => setTimeout(r, 1500));

    const { connection, sessionId } = await host.browser.resolvePageTarget(host.tabs.get(tabId).target_id);
    const evalReal = async expr => {
      const r = await connection.send("Runtime.evaluate", { expression: expr, returnByValue: true }, sessionId);
      return r.result?.value;
    };
    const plainPage = await browser.newPage({ viewport: { width: W, height: H }, deviceScaleFactor: 1 });
    await plainPage.goto(pageUrl, { waitUntil: "load" });
    await plainPage.waitForTimeout(300);

    await fn({ viewerPage, plainPage, evalReal, scrollErrors });
  } finally {
    await browser.close().catch(() => {});
    await host.stop().catch(() => {});
    pageServer.closeAllConnections?.();
    viewerServer.closeAllConnections?.();
    await new Promise(r => pageServer.close(r));
    await new Promise(r => viewerServer.close(r));
    if (host.chromium.browserUser) await rm(host.chromium.browserUser.root, { recursive: true, force: true }).catch(() => {});
    await rm(root, { recursive: true, force: true }).catch(() => {});
    await rm(apps, { recursive: true, force: true }).catch(() => {});
  }
}

test("Row 2652: wheeling down across a running chariox-wheel logo strip matches plain Chrome without dropping notches", async () => {
  const html = `<!doctype html><html><head><meta charset="utf-8"><style>
    body { margin: 0; font-family: sans-serif; }
    .hero { height: 500px; background: #f4f6fb; padding: 40px; }
    .strip { overflow: hidden; height: 80px; width: 1200px; margin: 0 auto; background: #eef; position: relative; }
    .track { display: flex; gap: 24px; list-style: none; margin: 0; padding: 12px 0; will-change: transform; }
    .item { flex: 0 0 180px; height: 56px; overflow: hidden; background: #fff; border: 1px solid #ccd; display: flex; align-items: center; justify-content: center; }
    .below { height: 3600px; background: linear-gradient(#fff, #dde); }
  </style></head><body>
    <div class="hero"><h1>Hero</h1></div>
    <div class="strip" id="strip"><ul class="track" id="track"></ul></div>
    <div class="below">Below</div>
    <script>
      const track = document.getElementById("track");
      for (let i = 0; i < 20; i++) {
        const li = document.createElement("li");
        li.className = "item";
        li.innerHTML = '<svg width="140" height="36"><rect width="140" height="36" fill="#5469d4"/></svg>';
        track.appendChild(li);
      }
      // Non-passive horizontal carousel listener (vertical wheel falls through to page scroll, like Stripe's logo-carousel).
      document.getElementById("strip").addEventListener("wheel", e => {
        if (Math.abs(e.deltaX) > Math.abs(e.deltaY)) e.preventDefault();
      }, { passive: false });
      let x = 0;
      function tick() {
        x = (x - 3) % 1200;
        track.style.transform = "translateX(" + x + "px)";
        requestAnimationFrame(tick);
      }
      requestAnimationFrame(tick);
    </script>
  </body></html>`;

  await withMirrorAndPlain(html, async ({ viewerPage, plainPage, evalReal, scrollErrors }) => {
    // Wait until chariox-wheel="1" has been discovered and applied on #strip.
    const hasWheel = await viewerPage.waitForFunction(
      () => !!document.querySelector("#mount iframe")?.contentDocument?.querySelector('#strip[chariox-wheel="1"]'),
      null,
      { timeout: 5000 },
    );
    assert.ok(hasWheel, "strip must carry chariox-wheel=1");

    const burst = async page => {
      await page.mouse.move(640, 317);
      await new Promise(r => setTimeout(r, 100));
      for (let i = 0; i < 10; i++) { await page.mouse.wheel(0, 120); await new Promise(r => setTimeout(r, 70)); }
      await new Promise(r => setTimeout(r, 600));
      const down = await page.evaluate(() => Math.round((document.querySelector("#mount iframe")?.contentWindow ?? window).scrollY));
      for (let i = 0; i < 6; i++) { await page.mouse.wheel(0, 120); await new Promise(r => setTimeout(r, 70)); }
      await new Promise(r => setTimeout(r, 600));
      const more = await page.evaluate(() => Math.round((document.querySelector("#mount iframe")?.contentWindow ?? window).scrollY));
      for (let i = 0; i < 10; i++) { await page.mouse.wheel(0, -120); await new Promise(r => setTimeout(r, 70)); }
      await new Promise(r => setTimeout(r, 600));
      const up = await page.evaluate(() => Math.round((document.querySelector("#mount iframe")?.contentWindow ?? window).scrollY));
      return [down, more, up];
    };

    const plainPos = await burst(plainPage);
    const viewerPos = await burst(viewerPage);
    const realUp = await evalReal("Math.round(window.scrollY)");
    assert.deepEqual(plainPos, [1200, 1920, 720], "plain Chrome baseline must match 10/6/-10 wheel notches");
    assert.deepEqual(scrollErrors, [], `forwarded wheel must not fail: ${scrollErrors.join("; ")}`);
    assert.deepEqual(viewerPos, plainPos, `mirror viewer scroll ${JSON.stringify(viewerPos)} must match plain Chrome ${JSON.stringify(plainPos)}`);
    assert.equal(realUp, plainPos[2], "kernel real page scrollY must match viewer and plain Chrome");
  });
});

test("Row 2652: wheeling while resting over a fast-moving and recycling strip on a pageWheel document never drops notches", async () => {
  const html = `<!doctype html><html><head><meta charset="utf-8"><style>
    body { margin: 0; font-family: sans-serif; }
    .strip { margin-top: 240px; height: 140px; width: 1280px; overflow: hidden; position: relative; background: #eef; }
    .card { position: absolute; top: 10px; width: 160px; height: 120px; overflow: hidden; background: #635bff; color: #fff; }
    .tall { height: 3500px; }
  </style></head><body>
    <div class="strip" id="strip"></div>
    <div class="tall"></div>
    <script>
      window.addEventListener("wheel", () => {}, { passive: false });
      const strip = document.getElementById("strip");
      let seq = 0, items = [];
      function spawn(left) {
        const el = document.createElement("div");
        el.className = "card";
        el.textContent = "Logo " + (++seq);
        el.style.left = left + "px";
        strip.appendChild(el);
        items.push({ el, left });
      }
      for (let x = 0; x < 1440; x += 180) spawn(x);
      // Rapidly slide items left off-screen and detach/recycle them under the resting mouse.
      setInterval(() => {
        for (const it of items) {
          it.left -= 120;
          it.el.style.left = it.left + "px";
        }
        while (items.length && items[0].left < -100) {
          const old = items.shift();
          old.el.remove();
          spawn(items[items.length - 1].left + 180);
        }
      }, 45);
    </script>
  </body></html>`;

  await withMirrorAndPlain(html, async ({ viewerPage, plainPage, evalReal, scrollErrors }) => {
    const run = async page => {
      await page.mouse.move(80, 310);
      await new Promise(r => setTimeout(r, 120));
      for (let i = 0; i < 8; i++) { await page.mouse.wheel(0, 120); await new Promise(r => setTimeout(r, 90)); }
      await new Promise(r => setTimeout(r, 600));
      return page.evaluate(() => Math.round((document.querySelector("#mount iframe")?.contentWindow ?? window).scrollY));
    };
    const plainY = await run(plainPage);
    const viewerY = await run(viewerPage);
    const realY = await evalReal("Math.round(window.scrollY)");
    assert.equal(plainY, 960, "plain Chrome baseline must reach 960px");
    assert.deepEqual(scrollErrors, [], `recycling strip must not drop wheel steps: ${scrollErrors.join("; ")}`);
    assert.equal(viewerY, plainY, `mirror viewer ${viewerY} must match plain Chrome ${plainY}`);
    assert.equal(realY, plainY, `kernel page ${realY} must match plain Chrome ${plainY}`);
  }, { inputDelayMs: 65 });
});
