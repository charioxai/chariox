// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Loaded <link rel="stylesheet"> and <style> elements with pending @import sub-sheets
// must wait briefly before the first Mirror2 snapshot so imported CSS arrives on frame 1
// instead of causing a post-paint layout shift (e.g. debian.org debhome.css -> @import debian.css).
import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { constants, inflateRawSync } from "node:zlib";
import { KernelBrowserHost } from "./kernel-browser-host.mjs";

const decodePacket = (packet, streamState) => {
  if (packet.reset) streamState.buf = Buffer.alloc(0);
  if (packet.encoding === "deflate") {
    streamState.buf = Buffer.concat([streamState.buf, Buffer.from(packet.packet_base64, "base64")]);
    const bytes = inflateRawSync(streamState.buf, { finishFlush: constants.Z_SYNC_FLUSH });
    return { ...JSON.parse(bytes.subarray(bytes.length - packet.packet_bytes)), resources: packet.resources ?? [] };
  }
  return packet;
};

const runNavigationCase = async (t, routes, assertFirst) => {
  const root = await mkdtemp(path.join(tmpdir(), "import-css-")), apps = await mkdtemp(path.join(tmpdir(), "import-css-apps-"));
  const hungResponses = [];
  const server = createServer((request, response) => {
    const handler = routes[request.url];
    if (handler) { handler(response, hungResponses); return; }
    response.writeHead(200, { "Content-Type": "text/html" });
    response.end('<!doctype html><html><head><title>Start</title></head><body><a id="go" href="/styled">go</a></body></html>');
  });
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  const port = server.address().port;
  const host = new KernelBrowserHost(root, { appStorageRoot: apps });
  t.after(async () => {
    for (const r of hungResponses) if (!r.destroyed) r.destroy();
    await host.stop();
    server.closeAllConnections();
    server.close();
    await rm(root, { recursive: true, force: true });
    await rm(apps, { recursive: true, force: true });
  });

  const opened = await host.request({ op: "open", url: `http://127.0.0.1:${port}/` });
  const { connection, sessionId } = await host.browser.resolvePageTarget(host.tabs.get(opened.tab_id).target_id);
  for (let i = 0; i < 200; i++) {
    const ready = await connection.send("Runtime.evaluate", { expression: "location.protocol === 'http:' && document.readyState === 'complete'", returnByValue: true }, sessionId).catch(() => null);
    if (ready?.result?.value === true) break;
    await new Promise(r => setTimeout(r, 20));
  }

  const { subscription_id } = await host.request({
    op: "mirror_subscribe",
    tab_id: opened.tab_id,
    generation: opened.generation,
    device_scale_factor: 1,
    wire: 2,
    viewport_first: true,
  });
  const streamState = { buf: Buffer.alloc(0) };
  let sequence = 0;
  const pull = async wait_ms => {
    const raw = await host.request({ op: "mirror_next", subscription_id, generation: opened.generation, after_sequence: sequence, drift_nodes: [], wait_ms });
    if (raw.sequence === sequence) return null;
    sequence = raw.sequence;
    return decodePacket(raw, streamState);
  };

  const startPkt = await pull(2000);
  assert.ok(startPkt?.reset, "initial start page snapshot must arrive");

  const navStarted = performance.now();
  await connection.send("Runtime.evaluate", { expression: "setTimeout(() => document.querySelector('#go').click(), 0)" }, sessionId);

  let first = null;
  while (performance.now() - navStarted < 10_000) {
    const pkt = await pull(2500);
    if (pkt?.reset && !pkt.fallback && pkt.document_id !== startPkt.document_id) {
      first = pkt;
      break;
    }
  }
  const elapsedMs = performance.now() - navStarted;
  assert.ok(first, "must receive non-fallback reset packet for /styled");
  assertFirst(first, elapsedMs);
};

test("first Mirror2 reset waits for pending @import sub-sheet on <link> and ignores print/404 imports", async t => {
  // Place <link rel="stylesheet"> in <body> after <h1> so Chrome paints FCP right away
  // while debhome.css parses immediately and its @import /debian.css is delayed 600 ms.
  await runNavigationCase(t, {
    "/styled": res => {
      res.writeHead(200, { "Content-Type": "text/html" });
      res.end(
        '<!doctype html><html><head><title>Styled</title></head><body><h1>Debian</h1>' +
        '<link rel="stylesheet" href="/debhome.css">' +
        '<p class="hidecss">Skip Quicknav</p><div id="hero" class="outer">Content</div></body></html>'
      );
    },
    "/debhome.css": res => {
      res.writeHead(200, { "Content-Type": "text/css" });
      res.end(
        '@import url("/debian.css");\n' +
        '@import url("/print-hang.css") print;\n' +
        '@import url("/missing.css");\n' +
        ".outer { color: rgb(1, 2, 3); }\n"
      );
    },
    "/debian.css": res => {
      setTimeout(() => {
        if (!res.destroyed) {
          res.writeHead(200, { "Content-Type": "text/css" });
          res.end(".hidecss { display: none; }\nbody { margin: 0px; }\n");
        }
      }, 600);
    },
    "/print-hang.css": (res, hung) => {
      res.writeHead(200, { "Content-Type": "text/css" });
      hung.push(res);
    },
    "/missing.css": res => {
      res.writeHead(404, { "Content-Type": "text/css" });
      res.end("not found");
    },
  }, (first, elapsedMs) => {
    const serialized = JSON.stringify(first.nodes) + JSON.stringify(first.ops ?? []) + JSON.stringify(first.sheets ?? {});
    assert.ok(serialized.includes(".hidecss") && /display:\s*none/.test(serialized), `first reset packet must include imported /debian.css rules (elapsed=${Math.round(elapsedMs)}ms)`);
    assert.ok(elapsedMs < 2000, `print-media and 404 @imports must not stall past hold budget (elapsed=${Math.round(elapsedMs)}ms)`);
  });
});

test("first Mirror2 reset waits for nested @import inside inline <style>", async t => {
  await runNavigationCase(t, {
    "/styled": res => {
      res.writeHead(200, { "Content-Type": "text/html" });
      res.end(
        '<!doctype html><html><head><title>Nested</title></head><body><h1>Nested</h1>' +
        '<style>@import url("/mid.css");</style>' +
        '<div class="leaf-hidden">Hidden</div><div class="mid">Main</div></body></html>'
      );
    },
    "/mid.css": res => {
      res.writeHead(200, { "Content-Type": "text/css" });
      res.end('@import url("/leaf.css");\n.mid { font-weight: 700; }\n');
    },
    "/leaf.css": res => {
      setTimeout(() => {
        if (!res.destroyed) {
          res.writeHead(200, { "Content-Type": "text/css" });
          res.end(".leaf-hidden { display: none; }\n");
        }
      }, 600);
    },
  }, (first, elapsedMs) => {
    const serialized = JSON.stringify(first.nodes) + JSON.stringify(first.ops ?? []) + JSON.stringify(first.sheets ?? {});
    assert.ok(serialized.includes(".leaf-hidden") && /display:\s*none/.test(serialized), `first reset packet must wait for nested /leaf.css @import (elapsed=${Math.round(elapsedMs)}ms)`);
    assert.equal(first.snapshot_viewport_complete, true, "first packet must arrive viewport-complete after nested @import loads");
  });
});
