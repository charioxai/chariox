// Row 2990: opt-in native Chromium test proving scroll settles before returning
// so an immediate find/snapshot agrees with screenshot and clicks the target button.
import test from "node:test";
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { mkdtemp, mkdir, rm } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { performance } from "node:perf_hooks";
import { KernelBrowserHost } from "./kernel-browser-host.mjs";
import { resizeBrowserPage } from "./kernel-browser-resize.mjs";
import { decodePng } from "./kernel-browser-pixels.mjs";

const DRILL_ROOT = process.env.CHARIOX_MDACCESS_DRILL_ROOT || os.tmpdir();

function findPoint(snapshot, pageSize, nodeRef) {
  const node = (snapshot.dom_nodes ?? []).find(candidate => candidate.node_ref === nodeRef);
  if (!node || !node.bounds || (node.document_index ?? 0) !== 0) return null;
  const scroll = snapshot.dom_documents?.[0]?.scroll ?? { x: 0, y: 0 };
  const x = Math.round(node.bounds.x - scroll.x + node.bounds.width / 2);
  const y = Math.round(node.bounds.y - scroll.y + node.bounds.height / 2);
  const visible = x >= 0 && y >= 0 && (!pageSize || (x < pageSize.css_width && y < pageSize.css_height));
  return { bounds: node.bounds, scroll, x, y, in_viewport: visible, click: visible ? { x, y } : null };
}

function findColorCenterY(dataBase64, scale, targetRgb) {
  const { width, height, pixels } = decodePng(Buffer.from(dataBase64, "base64"));
  let minY = Infinity, maxY = -1, count = 0;
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      const i = (y * width + x) * 4;
      if (Math.abs(pixels[i] - targetRgb[0]) <= 12
        && Math.abs(pixels[i + 1] - targetRgb[1]) <= 12
        && Math.abs(pixels[i + 2] - targetRgb[2]) <= 12) {
        if (y < minY) minY = y;
        if (y > maxY) maxY = y;
        count++;
      }
    }
  }
  return count ? Math.round(((minY + maxY) / 2) / scale) : null;
}

const PAGE_HTML = `<!doctype html><meta name="viewport" content="width=device-width,initial-scale=1">
<style>
  html,body{margin:0;padding:0;background:#fff}
  html.smooth{scroll-behavior:smooth}
  #fixed-btn{position:fixed;top:10px;right:10px;width:110px;height:30px;border:0;background:rgb(160,30,220);color:#fff}
  #sticky-btn{position:sticky;top:48px;display:block;width:110px;height:30px;margin-left:220px;border:0;background:rgb(20,160,180);color:#fff}
  #spacer{height:444px}
  #btn-a{display:block;width:200px;height:36px;margin:0 0 4px 20px;border:0;background:rgb(220,30,30);color:#fff}
  #btn-b{display:block;width:200px;height:36px;margin:0 0 4px 20px;border:0;background:rgb(30,180,30);color:#fff}
  #inner-box{width:260px;height:140px;margin:120px 0 0 20px;overflow-y:auto;border:1px solid #888;background:#f8f8f8}
  #inner-spacer{height:220px}
  #inner-a{display:block;width:200px;height:34px;margin:0 0 4px 10px;border:0;background:rgb(220,120,20);color:#fff}
  #inner-b{display:block;width:200px;height:34px;margin:0 0 240px 10px;border:0;background:rgb(40,140,220);color:#fff}
  #far-a{display:block;width:200px;height:36px;margin:700px 0 4px 20px;border:0;background:rgb(30,60,220);color:#fff}
  #far-b{display:block;width:200px;height:36px;margin:0 0 600px 20px;border:0;background:rgb(220,160,20);color:#fff}
</style>
<body>
  <button id="fixed-btn" onclick="window.__clicked.push('fixed-btn')">Fixed</button>
  <button id="sticky-btn" onclick="window.__clicked.push('sticky-btn')">Sticky</button>
  <div id="spacer"></div>
  <button id="btn-a" onclick="window.__clicked.push('btn-a')">Target Alpha</button>
  <button id="btn-b" onclick="window.__clicked.push('btn-b')">Neighbor Beta</button>
  <div id="inner-box">
    <div id="inner-spacer"></div>
    <button id="inner-a" onclick="window.__clicked.push('inner-a')">Inner Alpha</button>
    <button id="inner-b" onclick="window.__clicked.push('inner-b')">Inner Beta</button>
  </div>
  <button id="far-a" onclick="window.__clicked.push('far-a')">Far Alpha</button>
  <button id="far-b" onclick="window.__clicked.push('far-b')">Far Beta</button>
  <script>
    window.__clicked = [];
    window.__swallowWheel = false;
    window.addEventListener('wheel', e => { if (window.__swallowWheel) e.preventDefault(); }, { passive: false });
  </script>
</body>`;

async function withFixture(fn) {
  const root = await mkdtemp(path.join(DRILL_ROOT, "row2990-scroll-"));
  const appStorageRoot = path.join(root, "apps");
  await mkdir(appStorageRoot, { recursive: true });
  const server = createServer((_req, res) => {
    res.setHeader("Content-Type", "text/html");
    res.end(PAGE_HTML);
  });
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  const origin = `http://127.0.0.1:${server.address().port}`;
  const host = new KernelBrowserHost(path.join(root, "browser"), { appStorageRoot });
  const agent = { focused_agent: true, observed_by: "agent:row2990" };
  try {
    const opened = await host.request({ op: "open", url: `${origin}/`, ...agent });
    const binding = { tab_id: opened.tab_id, generation: opened.generation };
    const tab = host.tabs.get(opened.tab_id);
    await resizeBrowserPage(host, tab, { generation: opened.generation, width: 414, height: 476 });
    const { connection, sessionId } = await host.browser.resolvePageTarget(tab.target_id);
    const evalJs = async expr => (await connection.send("Runtime.evaluate", { expression: expr, returnByValue: true }, sessionId)).result.value;
    await fn({ host, binding, agent, tab, evalJs });
  } finally {
    await host.stop();
    server.close();
    await rm(root, { recursive: true, force: true });
  }
}

test("row 2990: wheel scroll settles before returning across 20 consecutive scroll-find-click trials, fixed/sticky stay right, and inner/target/boundary scrolls work", async () => {
  await withFixture(async ({ host, binding, agent, evalJs }) => {
    const refOf = (snap, id) => (snap.dom_nodes ?? []).find(n => n.attributes?.id === id)?.node_ref;
    const rectOf = async id => evalJs(`(() => { const r = document.getElementById(${JSON.stringify(id)}).getBoundingClientRect(); return { y: Math.round(r.top + r.height / 2), scrollY: Math.round(window.scrollY) }; })()`);

    let snap = await host.request({ op: "snapshot", ...binding, ...agent });
    const scrollDurations = [];

    // 1. 20 consecutive scroll -> immediate find -> click btn-a trials (covers trials 1..8 and beyond).
    for (let trial = 1; trial <= 20; trial++) {
      if ((trial - 1) % 8 === 0) {
        await evalJs("window.scrollTo({ top: 0, behavior: 'instant' });");
        snap = await host.request({ op: "snapshot", ...binding, ...agent });
      }
      const t0 = performance.now();
      await host.request({
        op: "input", ...binding, ...agent, document_id: snap.snapshot.document_id,
        input: { kind: "scroll", x: 180, y: 200, delta_x: 0, delta_y: 40 },
      });
      scrollDurations.push(Math.round((performance.now() - t0) * 10) / 10);

      snap = await host.request({ op: "snapshot", ...binding, ...agent });
      const ref = refOf(snap.snapshot, "btn-a");
      const found = findPoint(snap.snapshot, snap.page_size, ref);
      const rect = await rectOf("btn-a");
      const shot = await host.request({ op: "screenshot", ...binding, ...agent });
      const shotY = findColorCenterY(shot.data_base64, shot.width / snap.page_size.css_width, [220, 30, 30]);

      assert.ok(found?.click, `trial ${trial}: btn-a must be in viewport immediately after wheel scroll (got ${JSON.stringify({ found, rect, shotY })})`);
      assert.ok(Math.abs(found.y - rect.y) <= 2, `trial ${trial}: find y=${found.y} must match rect y=${rect.y} (snapScrollY=${found.scroll.y}, winScrollY=${rect.scrollY})`);
      assert.ok(shotY !== null && Math.abs(found.y - shotY) <= 2, `trial ${trial}: find y=${found.y} must agree with screenshot y=${shotY}`);

      await evalJs("window.__clicked = []");
      await host.request({
        op: "input", ...binding, ...agent, document_id: snap.snapshot.document_id,
        input: { kind: "click", x: found.click.x, y: found.click.y },
      });
      const clicked = await evalJs("window.__clicked");
      assert.deepEqual(clicked, ["btn-a"], `trial ${trial}: click at find (${found.click.x},${found.click.y}) must hit btn-a, not ${JSON.stringify(clicked)}`);
    }

    const sorted = [...scrollDurations].sort((a, b) => a - b);
    const medianMs = sorted[Math.floor(sorted.length / 2)];
    const worstMs = sorted[sorted.length - 1];
    console.log(`ROW2990_SCROLL_TIMING count=${sorted.length} median_ms=${medianMs} worst_ms=${worstMs}`);

    // 2. Fixed and sticky buttons stay right while scrolled.
    for (const [id, rgb] of [["fixed-btn", [160, 30, 220]], ["sticky-btn", [20, 160, 180]]]) {
      const ref = refOf(snap.snapshot, id);
      const found = findPoint(snap.snapshot, snap.page_size, ref);
      const rect = await rectOf(id);
      const shot = await host.request({ op: "screenshot", ...binding, ...agent });
      const shotY = findColorCenterY(shot.data_base64, shot.width / snap.page_size.css_width, rgb);
      assert.ok(found?.click, `${id} must be clickable while scrolled`);
      assert.ok(Math.abs(found.y - rect.y) <= 2, `${id}: find y=${found.y} vs rect y=${rect.y}`);
      assert.ok(shotY !== null && Math.abs(found.y - shotY) <= 2, `${id}: find y=${found.y} vs shot y=${shotY}`);
      await evalJs("window.__clicked = []");
      await host.request({ op: "input", ...binding, ...agent, document_id: snap.snapshot.document_id, input: { kind: "click", x: found.click.x, y: found.click.y } });
      assert.deepEqual(await evalJs("window.__clicked"), [id], `clicking ${id} must hit ${id}`);
    }

    // 3. Inner scrolling box: wheel inside #inner-box settles before returning.
    await evalJs("window.scrollTo({ top: 480, behavior: 'instant' }); document.getElementById('inner-box').scrollTop = 0;");
    snap = await host.request({ op: "snapshot", ...binding, ...agent });
    const boxRect = await evalJs("(() => { const r = document.getElementById('inner-box').getBoundingClientRect(); return { x: Math.round(r.left + r.width / 2), y: Math.round(r.top + r.height / 2) }; })()");
    await host.request({
      op: "input", ...binding, ...agent, document_id: snap.snapshot.document_id,
      input: { kind: "scroll", x: boxRect.x, y: boxRect.y, delta_x: 0, delta_y: 180 },
    });
    snap = await host.request({ op: "snapshot", ...binding, ...agent });
    const innerFound = findPoint(snap.snapshot, snap.page_size, refOf(snap.snapshot, "inner-a"));
    const innerRect = await rectOf("inner-a");
    assert.ok(innerFound?.click, "inner-a must be clickable immediately after inner-box wheel scroll");
    assert.ok(Math.abs(innerFound.y - innerRect.y) <= 2, `inner-a: find y=${innerFound.y} vs rect y=${innerRect.y}`);
    await evalJs("window.__clicked = []");
    await host.request({ op: "input", ...binding, ...agent, document_id: snap.snapshot.document_id, input: { kind: "click", x: innerFound.click.x, y: innerFound.click.y } });
    assert.deepEqual(await evalJs("window.__clicked"), ["inner-a"]);

    // 4. Scroll-to-element on a scroll-behavior: smooth page settles before returning.
    await evalJs("document.documentElement.classList.add('smooth'); window.scrollTo({ top: 0, behavior: 'instant' });");
    snap = await host.request({ op: "snapshot", ...binding, ...agent });
    const farRef = refOf(snap.snapshot, "far-a");
    await host.request({
      op: "input", ...binding, ...agent, document_id: snap.snapshot.document_id,
      input: { kind: "scroll", target: farRef },
    });
    snap = await host.request({ op: "snapshot", ...binding, ...agent });
    const farFound = findPoint(snap.snapshot, snap.page_size, refOf(snap.snapshot, "far-a"));
    const farRect = await rectOf("far-a");
    assert.ok(farFound?.click, "far-a must be clickable after scroll target");
    assert.ok(Math.abs(farFound.y - farRect.y) <= 2, `far-a: find y=${farFound.y} vs rect y=${farRect.y}`);
    await evalJs("window.__clicked = []");
    await host.request({ op: "input", ...binding, ...agent, document_id: snap.snapshot.document_id, input: { kind: "click", x: farFound.click.x, y: farFound.click.y } });
    assert.deepEqual(await evalJs("window.__clicked"), ["far-a"]);

    // 5. Boundary (already at top scrolling up) & swallowed wheel must not wait for the full upper limit.
    await evalJs("document.documentElement.classList.remove('smooth'); window.scrollTo({ top: 0, behavior: 'instant' });");
    const tTop = performance.now();
    await host.request({
      op: "input", ...binding, ...agent, document_id: snap.snapshot.document_id,
      input: { kind: "scroll", x: 180, y: 200, delta_x: 0, delta_y: -200 },
    });
    const atTopMs = performance.now() - tTop;
    assert.ok(atTopMs < 250, `scroll already at top must finish fast, took ${Math.round(atTopMs)}ms`);

    await evalJs("window.__swallowWheel = true;");
    const tSwallow = performance.now();
    await host.request({
      op: "input", ...binding, ...agent, document_id: snap.snapshot.document_id,
      input: { kind: "scroll", x: 180, y: 200, delta_x: 0, delta_y: 200 },
    });
    const swallowMs = performance.now() - tSwallow;
    await evalJs("window.__swallowWheel = false;");
    assert.ok(swallowMs < 250, `swallowed wheel must finish fast, took ${Math.round(swallowMs)}ms`);
    console.log(`ROW2990_FAST_EXIT at_top_ms=${Math.round(atTopMs)} swallow_ms=${Math.round(swallowMs)}`);

    // 6. Continuous scrolling hits the short upper limit cleanly with no error.
    await evalJs(`window.__keepScrolling = true; (function tick(){ if (!window.__keepScrolling) return; window.scrollTo(0, (window.scrollY + 13) % 400); requestAnimationFrame(tick); })();`);
    const tCap = performance.now();
    await host.request({
      op: "input", ...binding, ...agent, document_id: snap.snapshot.document_id,
      input: { kind: "scroll", x: 180, y: 200, delta_x: 0, delta_y: 40 },
    });
    const capMs = performance.now() - tCap;
    await evalJs("window.__keepScrolling = false;");
    assert.ok(capMs < 1500, `continuous scroll must return cleanly at upper limit, took ${Math.round(capMs)}ms`);
    console.log(`ROW2990_CAP_EXIT cap_ms=${Math.round(capMs)}`);

    // 7. Background tab (tab 1 behind tab 2): wheel scroll and target scroll settle accurately without hitting the 500ms/750ms cap.
    await evalJs("window.scrollTo({ top: 0, behavior: 'instant' });");
    const tab2 = await host.request({ op: "open", url: "about:blank", ...agent });
    assert.notEqual(tab2.tab_id, binding.tab_id, "second tab must be distinct so tab 1 is behind it");
    const vis = await evalJs("({ hidden: document.hidden, state: document.visibilityState })");
    snap = await host.request({ op: "snapshot", ...binding, ...agent });

    const bgWheelTimes = [];
    for (let trial = 1; trial <= 5; trial++) {
      const t0 = performance.now();
      await host.request({
        op: "input", ...binding, ...agent, document_id: snap.snapshot.document_id,
        input: { kind: "scroll", x: 180, y: 200, delta_x: 0, delta_y: 40 },
      });
      const elapsed = Math.round((performance.now() - t0) * 10) / 10;
      bgWheelTimes.push(elapsed);
      assert.ok(elapsed < 400, `background tab wheel trial ${trial} must not wait for upper limit, took ${elapsed}ms (vis=${JSON.stringify(vis)})`);

      snap = await host.request({ op: "snapshot", ...binding, ...agent });
      const found = findPoint(snap.snapshot, snap.page_size, refOf(snap.snapshot, "btn-a"));
      const rect = await rectOf("btn-a");
      assert.ok(found?.click, `background wheel trial ${trial}: btn-a must be in viewport (${JSON.stringify({ found, rect, vis })})`);
      assert.ok(Math.abs(found.y - rect.y) <= 2, `background wheel trial ${trial}: find y=${found.y} vs rect y=${rect.y}`);
      await evalJs("window.__clicked = []");
      await host.request({ op: "input", ...binding, ...agent, document_id: snap.snapshot.document_id, input: { kind: "click", x: found.click.x, y: found.click.y } });
      assert.deepEqual(await evalJs("window.__clicked"), ["btn-a"], `background wheel trial ${trial}: must click btn-a`);
    }

    // Background tab scroll-to-element (`target`)
    const bgTargetStart = performance.now();
    await host.request({
      op: "input", ...binding, ...agent, document_id: snap.snapshot.document_id,
      input: { kind: "scroll", target: refOf(snap.snapshot, "far-a") },
    });
    const bgTargetMs = Math.round((performance.now() - bgTargetStart) * 10) / 10;
    assert.ok(bgTargetMs < 400, `background tab target scroll must not wait for upper limit, took ${bgTargetMs}ms`);
    snap = await host.request({ op: "snapshot", ...binding, ...agent });
    const bgFarFound = findPoint(snap.snapshot, snap.page_size, refOf(snap.snapshot, "far-a"));
    const bgFarRect = await rectOf("far-a");
    assert.ok(bgFarFound?.click, "background tab far-a must be clickable after target scroll");
    assert.ok(Math.abs(bgFarFound.y - bgFarRect.y) <= 2, `background far-a: find y=${bgFarFound.y} vs rect y=${bgFarRect.y}`);
    await evalJs("window.__clicked = []");
    await host.request({ op: "input", ...binding, ...agent, document_id: snap.snapshot.document_id, input: { kind: "click", x: bgFarFound.click.x, y: bgFarFound.click.y } });
    assert.deepEqual(await evalJs("window.__clicked"), ["far-a"]);
    console.log(`ROW2990_BG_TAB vis=${JSON.stringify(vis)} wheel_ms=${JSON.stringify(bgWheelTimes)} target_ms=${bgTargetMs}`);
  });
});
