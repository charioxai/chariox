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


// A page on a real kernel browser and what its live copy is sent: `follow` collects the pictures and times each answer.
const live = async (t, answer, listening = () => {}) => {
  const root = await mkdtemp(path.join(tmpdir(), "slow-picture-")), apps = await mkdtemp(path.join(tmpdir(), "slow-picture-apps-"));
  const site = createServer(answer);
  await new Promise(resolve => site.listen(0, "127.0.0.1", resolve));
  const host = new KernelBrowserHost(root, { appStorageRoot: apps });
  t.after(async () => { await host.stop(); site.closeAllConnections(); site.close(); await rm(root, { recursive: true, force: true }); await rm(apps, { recursive: true, force: true }); });
  const opened = await host.request({ op: "open", url: `http://127.0.0.1:${site.address().port}/` });
  await listening(host);
  const { subscription_id } = await host.request({ op: "mirror_subscribe", tab_id: opened.tab_id, generation: opened.generation, device_scale_factor: 1, wire: 2 });
  let sequence = 0, stream = Buffer.alloc(0);
  const sent = [], took = [];
  const follow = async (ms, done = () => false) => {
    for (const end = Date.now() + ms; Date.now() < end && !done();) {
      const asked = Date.now();
      let packet = await host.request({ op: "mirror_next", subscription_id, generation: opened.generation, after_sequence: sequence, drift_nodes: [], wait_ms: 300 });
      took.push(Date.now() - asked);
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
    return sequence;
  };
  return { follow, sent, took };
};

test("a picture that arrives slowly is sent when it is whole", async t => {
  const rest = [];
  const { follow, sent } = await live(t, (request, response) => {
    const [bytes, first] = pictures[request.url] ?? [];
    if (!bytes) { response.setHeader("Content-Type", "text/html"); response.end('<!doctype html><img src="/head.png"><img src="/half.png"><p style="background:url(/back.png);width:200px;height:200px">text</p>'); return; }
    response.writeHead(200, { "Content-Type": "image/png", "Content-Length": bytes.length }); response.write(bytes.subarray(0, first)); rest.push(() => response.end(bytes.subarray(first)));
  });
  assert(await follow(2500) > 0);
  assert.equal(rest.length, 3);
  assert.deepEqual(sent.map(bytes => bytes.length), []);
  for (const finish of rest) finish();
  await follow(10_000, () => sent.length >= 3);
  assert.deepEqual(sent.map(bytes => bytes.toString("base64")).sort(), Object.values(pictures).map(([bytes]) => bytes.toString("base64")).sort());
});

// Chrome never lists such a picture with a size, but the page shows it. Its tab was there before the kernel listened to it.
test("a camera's endless picture is sent without a second connection or a pause", async t => {
  const shot = picture(7879); let connections = 0;
  const { follow, sent, took } = await live(t, (request, response) => {
    if (request.url !== "/camera") { response.setHeader("Content-Type", "text/html"); response.end(request.url === "/" ? '<!doctype html><img src="/camera"><p>text</p><script>setInterval(() => { document.querySelector("p").textContent = Date.now(); }, 100)</script>' : ""); return; }
    connections++; response.writeHead(200, { "Content-Type": "multipart/x-mixed-replace; boundary=shot" });
    const next = () => response.write(Buffer.concat([Buffer.from(`--shot\r\nContent-Type: image/png\r\nContent-Length: ${shot.length}\r\n\r\n`), shot, Buffer.from("\r\n")]));
    next(); const timer = setInterval(next, 200); response.on("close", () => clearInterval(timer));
  }, async host => { await new Promise(resolve => setTimeout(resolve, 1000)); host.browser.responseBodies.clear(); });
  await follow(8000, () => sent.length > 0);
  assert.equal(connections, 1);
  // Chrome keeps the last bytes of a shot back until the next one has begun.
  assert(sent[0]?.length > shot.length - 16 && shot.indexOf(sent[0]) === 0, `${sent[0]?.length} of ${shot.length} bytes`);
  assert(Math.max(...took) < 3000, `an answer took ${Math.max(...took)} ms`);
});
