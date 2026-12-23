// A picture still on its way: Chrome gives out what has arrived so far as if it were the file. The live copy took that part for
// the whole picture and never asked again: it stayed broken or half drawn (gnu.org's logo). On real Chromium.
import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { constants, crc32, deflateSync, inflateRawSync } from "node:zlib";
import { KernelBrowserHost } from "./kernel-browser-host.mjs";

const chunk = (type, data) => {
  const body = Buffer.concat([Buffer.from(type), data]), out = Buffer.alloc(8 + body.length);
  out.writeUInt32BE(data.length); body.copy(out, 4); out.writeUInt32BE(crc32(body), 4 + body.length);
  return out;
};
const picture = seed => {
  const row = 1 + 200 * 3, pixels = Buffer.alloc(200 * row), size = Buffer.alloc(13);
  for (let i = 0; i < pixels.length; i++) pixels[i] = i % row ? (i * seed) % 251 : 0;
  size.writeUInt32BE(200); size.writeUInt32BE(200, 4); size[8] = 8; size[9] = 2;
  return Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), chunk("IHDR", size), chunk("IDAT", deflateSync(pixels)), chunk("IEND", Buffer.alloc(0))]);
};
// Each picture and how much of it comes at once: only its head, or half of it.
const pictures = { "/head.png": [picture(7919), 40], "/half.png": [picture(7907), 700], "/back.png": [picture(7901), 700] };

test("a picture that arrives slowly is sent when it is whole", async t => {
  const root = await mkdtemp(path.join(tmpdir(), "slow-picture-")), apps = await mkdtemp(path.join(tmpdir(), "slow-picture-apps-")), rest = [];
  const site = createServer((request, response) => {
    const [bytes, first] = pictures[request.url] ?? [];
    if (!bytes) { response.setHeader("Content-Type", "text/html"); response.end('<!doctype html><img src="/head.png"><img src="/half.png"><p style="background:url(/back.png);width:200px;height:200px">text</p>'); return; }
    response.writeHead(200, { "Content-Type": "image/png", "Content-Length": bytes.length }); response.write(bytes.subarray(0, first)); rest.push(() => response.end(bytes.subarray(first)));
  });
  await new Promise(resolve => site.listen(0, "127.0.0.1", resolve));
  const host = new KernelBrowserHost(root, { appStorageRoot: apps });
  t.after(async () => { await host.stop(); site.closeAllConnections(); site.close(); await rm(root, { recursive: true, force: true }); await rm(apps, { recursive: true, force: true }); });
  const opened = await host.request({ op: "open", url: `http://127.0.0.1:${site.address().port}/` });
  const { subscription_id } = await host.request({ op: "mirror_subscribe", tab_id: opened.tab_id, generation: opened.generation, device_scale_factor: 1, wire: 2 });
  let sequence = 0, stream = Buffer.alloc(0);
  const sent = [];
  const follow = async (ms, done = () => false) => {
    for (const end = Date.now() + ms; Date.now() < end && !done();) {
      let packet = await host.request({ op: "mirror_next", subscription_id, generation: opened.generation, after_sequence: sequence, drift_nodes: [], wait_ms: 300 });
      if (packet.sequence === sequence) continue;
      sequence = packet.sequence;
      if (packet.reset) stream = Buffer.alloc(0);
      if (packet.encoding === "deflate") {
        stream = Buffer.concat([stream, Buffer.from(packet.packet_base64, "base64")]);
        const bytes = inflateRawSync(stream, { finishFlush: constants.Z_SYNC_FLUSH });
        packet = JSON.parse(bytes.subarray(bytes.length - packet.packet_bytes));
      }
      for (const resource of packet.resources ?? []) sent.push(Buffer.from(resource.data_base64, "base64"));
    }
  };
  await follow(2500);
  assert.equal(rest.length, 3);
  assert(sequence > 0);
  assert.deepEqual(sent.map(bytes => bytes.length), []);
  for (const finish of rest) finish();
  await follow(10_000, () => sent.length >= 3);
  assert.deepEqual(sent.map(bytes => bytes.toString("base64")).sort(), Object.values(pictures).map(([bytes]) => bytes.toString("base64")).sort());
});
