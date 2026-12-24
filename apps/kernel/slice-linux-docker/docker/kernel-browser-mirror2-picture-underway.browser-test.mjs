// A picture that is still downloading holds back nothing else: what the page has meanwhile reaches the viewer, and the
// picture is downloaded once. On real Chromium.
import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { constants, inflateRawSync } from "node:zlib";
import { KernelBrowserHost } from "./kernel-browser-host.mjs";

const PICTURE_MS = 3000, NEWS_MS = 600;
const PNG = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==", "base64");

for (const [name, picture] of [["an <img>", '<img src="/late.png" width="9" height="9">'], ["a background", '<style>p{background:url("/late.png")}</style>']]) {
  test(`the page's news does not wait for ${name} that is still loading`, async t => {
    const root = await mkdtemp(path.join(tmpdir(), "underway-")), apps = await mkdtemp(path.join(tmpdir(), "underway-apps-"));
    let asked = 0, pictureAt = 0;
    const server = createServer((request, response) => {
      if (request.url === "/late.png") { asked++; setTimeout(() => { pictureAt ||= Date.now(); response.writeHead(200, { "Content-Type": "image/png" }); response.end(PNG); }, PICTURE_MS); return; }
      response.setHeader("Content-Type", "text/html");
      response.end(`<!doctype html>${picture}<p>page</p><script>setTimeout(() => { document.querySelector("p").textContent = "fresh news"; }, ${NEWS_MS})</script>`);
    });
    await new Promise(resolve => server.listen(0, resolve));
    const host = new KernelBrowserHost(root, { appStorageRoot: apps });
    t.after(async () => { await host.stop(); server.closeAllConnections(); server.close(); await rm(root, { recursive: true, force: true }); await rm(apps, { recursive: true, force: true }); });

    const opened = await host.request({ op: "open", url: `http://127.0.0.1:${server.address().port}/` });
    const { subscription_id } = await host.request({ op: "mirror_subscribe", tab_id: opened.tab_id, generation: opened.generation, device_scale_factor: 1, wire: 2, viewport_first: true });
    let sequence = 0, stream = Buffer.alloc(0), newsAt = 0, shownAt = 0;
    for (const end = Date.now() + 15_000; Date.now() < end && !(newsAt && shownAt);) {
      let packet = await host.request({ op: "mirror_next", subscription_id, generation: opened.generation, after_sequence: sequence, drift_nodes: [], wait_ms: 500 });
      if (packet.sequence === sequence) continue;
      sequence = packet.sequence;
      if (packet.reset) stream = Buffer.alloc(0);
      if (packet.encoding === "deflate") {
        stream = Buffer.concat([stream, Buffer.from(packet.packet_base64, "base64")]);
        const bytes = inflateRawSync(stream, { finishFlush: constants.Z_SYNC_FLUSH });
        packet = JSON.parse(bytes.subarray(bytes.length - packet.packet_bytes));
      }
      if (JSON.stringify(packet).includes("fresh news")) newsAt ||= Date.now();
      if (packet.resources?.some(resource => resource.mime_type === "image/png")) shownAt ||= Date.now();
    }
    assert(newsAt, "the news never came");
    assert(!pictureAt || newsAt < pictureAt, `the news came ${newsAt - pictureAt} ms after the picture`);
    assert(shownAt, "the picture never came");
    assert.equal(asked, 1, "the picture was downloaded once");
  });
}
