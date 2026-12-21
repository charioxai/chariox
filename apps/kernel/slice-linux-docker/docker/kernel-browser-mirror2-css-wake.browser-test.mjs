// MP-08/MP-10/MP-11 Row 1449: adoptedStyleSheets add/remove and sheet.disabled toggles
// emit CDP CSS.styleSheetAdded / CSS.styleSheetRemoved without DOM mutations; MirrorCssEvents
// must wake the parked mirror_next credit immediately instead of stalling for a 500ms poll tick.
import test from "node:test";
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { inflateRawSync, constants as zlib } from "node:zlib";
import { mkdtemp, rm } from "node:fs/promises";
import path from "node:path";
import { KernelBrowserHost } from "./kernel-browser-host.mjs";
import { HostChromium } from "./kernel-browser-process.mjs";

assert(process.env.CHARIOX_MDACCESS_DRILL_ROOT, "MP-11: explicit disposable drill root required");

test("MP-10 Row 1449: adoptedStyleSheets and sheet.disabled toggles wake parked mirror_next promptly", async () => {
  const root = await mkdtemp(path.join(process.env.CHARIOX_MDACCESS_DRILL_ROOT, "mirror2-css-wake-"));
  const apps = await mkdtemp(path.join(process.env.CHARIOX_MDACCESS_DRILL_ROOT, "apps-"));
  const server = createServer((_req, res) => {
    res.setHeader("Content-Type", "text/html");
    res.end('<!doctype html><style id="theme">p{color:rgb(1,2,3)}</style><p id="t">hello</p>');
  });
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  const host = new KernelBrowserHost(root, { appStorageRoot: apps, chromium: new HostChromium(root, { appStorageRoot: apps }) });
  try {
    const opened = await host.request({ op: "open", url: `http://127.0.0.1:${server.address().port}/` });
    const evaluate = async expression => {
      const { connection, sessionId } = await host.browser.resolvePageTarget(host.tabs.get(opened.tab_id).target_id);
      const reply = await connection.send("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true }, sessionId);
      assert(!reply.exceptionDetails, `eval failed: ${reply.exceptionDetails?.exception?.description}`);
      return reply.result.value;
    };
    for (let i = 0; i < 400 && await evaluate("location.protocol === 'http:' && document.readyState === 'complete'").catch(() => false) !== true; i++) {
      await new Promise(resolve => setTimeout(resolve, 25));
    }
    await host.request({ op: "state" });
    const { subscription_id } = await host.request({
      op: "mirror_subscribe", tab_id: opened.tab_id, generation: opened.generation, device_scale_factor: 1, wire: 2,
    });
    let applied = 0, context = Buffer.alloc(0);
    const next = async (wait_ms = 0) => {
      let packet = await host.request({ op: "mirror_next", subscription_id, generation: opened.generation, after_sequence: applied, drift_nodes: [], wait_ms });
      applied = packet.sequence;
      if (packet.reset) context = Buffer.alloc(0);
      if (packet.encoding === "deflate") {
        context = Buffer.concat([context, Buffer.from(packet.packet_base64, "base64")]);
        const out = inflateRawSync(context, { finishFlush: zlib.Z_SYNC_FLUSH });
        packet = { ...JSON.parse(out.subarray(out.length - packet.packet_bytes)), resources: packet.resources ?? [], tiles: packet.tiles ?? [] };
      }
      return { ops: [], ...packet };
    };

    // Wait for initial snapshot + CSS.enable activation.
    await next(200);
    for (let i = 0; i < 40 && host.mirror.v2.css.sessions.size > 0 && [...host.mirror.v2.css.sessions.values()].some(s => !s.enabled); i++) {
      await new Promise(r => setTimeout(r, 25));
    }
    await next(100);

    const expectFastOp = async (label, expr, match) => {
      const parked = next(1800);
      await new Promise(r => setTimeout(r, 60));
      const triggeredAt = Date.now();
      await evaluate(expr);
      const packet = await parked;
      const wakeMs = Date.now() - triggeredAt;
      const found = (packet.ops ?? []).find(match);
      assert.ok(found, `${label}: expected matching op in ${JSON.stringify(packet.ops)}`);
      assert.ok(wakeMs < 250, `${label}: woke in ${wakeMs}ms (expected <250ms, not 500ms waitDrain poll)`);
    };

    await expectFastOp(
      "adopt pre-populated CSSStyleSheet",
      "window.__s = new CSSStyleSheet(); window.__s.replaceSync('p{color:rgb(255,0,0)}'); document.adoptedStyleSheets = [window.__s];",
      op => op.op === "adopted" && Array.isArray(op.sheets) && op.sheets.some(s => s.includes("255")),
    );

    await expectFastOp(
      "remove adoptedStyleSheets",
      "document.adoptedStyleSheets = [];",
      op => op.op === "adopted" && Array.isArray(op.sheets) && op.sheets.length === 0,
    );

    await expectFastOp(
      "disable <style> sheet via CSSOM",
      "document.getElementById('theme').sheet.disabled = true;",
      op => op.op === "attr" && op.name === "media" && op.value === "not all",
    );

    await expectFastOp(
      "re-enable <style> sheet via CSSOM",
      "document.getElementById('theme').sheet.disabled = false;",
      op => op.op === "attr" && op.name === "media" && op.value === null,
    );

    await evaluate("window.__h = document.createElement('div'); document.body.append(window.__h); window.__sr = window.__h.attachShadow({mode:'open'}); window.__sr.innerHTML = '<span>x</span>';");
    await next(200);

    await expectFastOp(
      "adopt shadowRoot CSSStyleSheet",
      "window.__s2 = new CSSStyleSheet(); window.__s2.replaceSync('span{color:rgb(0,255,0)}'); window.__sr.adoptedStyleSheets = [window.__s2];",
      op => op.op === "adopted" && Array.isArray(op.sheets) && op.sheets.some(s => s.includes("255")),
    );

    await expectFastOp(
      "remove shadowRoot adoptedStyleSheets",
      "window.__sr.adoptedStyleSheets = [];",
      op => op.op === "adopted" && Array.isArray(op.sheets) && op.sheets.length === 0,
    );

    await host.request({ op: "close_tab", tab_id: opened.tab_id, generation: opened.generation }).catch(() => {});
  } finally {
    await host.stop();
    if (host.chromium.browserUser) await rm(host.chromium.browserUser.root, { recursive: true, force: true });
    await new Promise(resolve => server.close(resolve));
    await rm(root, { recursive: true, force: true });
    await rm(apps, { recursive: true, force: true });
  }
});
