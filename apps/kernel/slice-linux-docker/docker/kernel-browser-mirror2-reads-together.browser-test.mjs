// A page that works without a break (scripts, ads) answers in the short pauses between its tasks. Its pictures must not take
// one pause each. On real Chromium.
import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { constants, inflateRawSync } from "node:zlib";
import { KernelBrowserHost } from "./kernel-browser-host.mjs";

const TASK_MS = 150, PICTURES = 12;
const picture = n => `<svg xmlns="http://www.w3.org/2000/svg" width="60" height="60"><rect width="60" height="60" fill="#0${n.toString(16)}f"/></svg>`;

test("the pictures of a page at work arrive together", async t => {
  const root = await mkdtemp(path.join(tmpdir(), "reads-")), apps = await mkdtemp(path.join(tmpdir(), "reads-apps-"));
  const server = createServer((request, response) => {
    const name = /^\/(\d+)\.svg$/.exec(request.url);
    if (name) { response.setHeader("Content-Type", "image/svg+xml"); response.end(picture(Number(name[1]))); return; }
    response.setHeader("Content-Type", "text/html");
    response.end(`<!doctype html><h1>page</h1><script>addEventListener('add', async () => {
      const images = Array.from({ length: ${PICTURES} }, (_, n) => { const image = new Image(60, 60); image.src = '/' + n + '.svg'; return image; });
      await Promise.all(images.map(image => image.decode()));
      document.body.append(...images);
      const work = () => { for (const end = performance.now() + ${TASK_MS}; performance.now() < end;); setTimeout(work); };
      work();
    })</script>`);
  });
  await new Promise(resolve => server.listen(0, resolve)); const port = server.address().port;
  const host = new KernelBrowserHost(root, { appStorageRoot: apps });
  t.after(async () => { await host.stop(); server.close(); await rm(root, { recursive: true, force: true }); await rm(apps, { recursive: true, force: true }); });

  const opened = await host.request({ op: "open", url: `http://127.0.0.1:${port}/` });
  await host.request({ op: "state" });
  const { subscription_id } = await host.request({ op: "mirror_subscribe", tab_id: opened.tab_id, generation: opened.generation, device_scale_factor: 1, wire: 2 });
  let sequence = 0, stream = Buffer.alloc(0);
  const next = async () => {
    let packet = await host.request({ op: "mirror_next", subscription_id, generation: opened.generation, after_sequence: sequence, drift_nodes: [], wait_ms: 1000 });
    if (packet.sequence === sequence) return null;
    sequence = packet.sequence;
    if (packet.reset) stream = Buffer.alloc(0);
    if (packet.encoding !== "deflate") return packet;
    stream = Buffer.concat([stream, Buffer.from(packet.packet_base64, "base64")]);
    const bytes = inflateRawSync(stream, { finishFlush: constants.Z_SYNC_FLUSH });
    return { ...JSON.parse(bytes.subarray(bytes.length - packet.packet_bytes)), resources: packet.resources ?? [] };
  };
  for (let i = 0; i < 6; i++) await next();
  const { connection, sessionId } = await host.browser.resolvePageTarget(host.tabs.get(opened.tab_id).target_id);
  await connection.send("Runtime.evaluate", { expression: "dispatchEvent(new Event('add'))" }, sessionId);
  const start = Date.now(), arrived = new Set();
  for (const end = start + 20_000; Date.now() < end && arrived.size < PICTURES;) {
    const packet = await next();
    for (const resource of packet?.resources ?? []) if (resource.mime_type === "image/svg+xml") arrived.add(resource.resource_id);
  }
  const took = Date.now() - start;
  console.log(`${arrived.size} pictures in ${took} ms, ${(took / TASK_MS).toFixed(1)} tasks of the page`);
  assert.equal(arrived.size, PICTURES);
  assert(took < PICTURES / 2 * TASK_MS, `${PICTURES} pictures took ${took} ms: one task of the page each`);
});
