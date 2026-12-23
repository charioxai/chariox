// A page whose child frame blocks its own renderer (a video player or an ad that starts) still sends its own text and pictures,
// and the frame joins when it answers. On real Chromium, with the frame in a process of its own.
import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { constants, inflateRawSync } from "node:zlib";
import { KernelBrowserHost } from "./kernel-browser-host.mjs";

const BLOCK_MS = 3000;
const picture = '<svg xmlns="http://www.w3.org/2000/svg" width="300" height="200"><rect width="300" height="200" fill="#07f"/></svg>';

test("a child frame that blocks does not hold up the page's own text and pictures", async t => {
  const root = await mkdtemp(path.join(tmpdir(), "late-frames-")), apps = await mkdtemp(path.join(tmpdir(), "late-frames-apps-"));
  let port, frameStarted = null;
  const server = createServer((request, response) => {
    if (request.url === "/picture.svg") { response.setHeader("Content-Type", "image/svg+xml"); response.end(picture); return; }
    response.setHeader("Content-Type", "text/html");
    if (request.url === "/frame") { frameStarted ??= Date.now(); response.end(`<!doctype html><p>player</p><script>setTimeout(() => { for (const end = Date.now() + ${BLOCK_MS}; Date.now() < end;); document.body.append('ready'); }, 20)</script>`); return; }
    // The frame, then the picture: both come after the first copy, as a page's scripts add them.
    response.end(`<!doctype html><h1>page</h1><script>addEventListener('add', () => { const frame = document.createElement('iframe'); frame.src = 'http://localhost:${port}/frame'; frame.width = 300; frame.height = 200; document.body.append(frame);
      setTimeout(() => { const image = new Image(300, 200); image.src = '/picture.svg'; image.id = 'late'; document.body.append(image); }, 250); })</script>`);
  });
  await new Promise(resolve => server.listen(0, resolve)); port = server.address().port;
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
  let pictureAt = null, frameAt = null;
  for (const end = Date.now() + 15_000; Date.now() < end && (pictureAt === null || frameAt === null);) {
    const packet = await next();
    if (packet?.resources?.some(resource => resource.mime_type === "image/svg+xml")) pictureAt ??= Date.now();
    if (JSON.stringify(packet?.ops ?? "").includes("player")) frameAt ??= Date.now();
  }
  console.log(`after the frame began: picture ${pictureAt - frameStarted} ms, frame ${frameAt - frameStarted} ms`);
  assert(pictureAt && pictureAt - frameStarted < 1500, `the picture came ${pictureAt - frameStarted} ms after the frame began to block`);
  assert(frameAt, "the frame joins the page when it answers");
});
