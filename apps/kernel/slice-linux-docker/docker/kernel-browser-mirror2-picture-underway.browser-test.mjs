// A picture or font that is still downloading holds back nothing else: what the page has meanwhile reaches the viewer, and
// the file follows as soon as its one download has ended. On real Chromium.
import assert from "node:assert/strict";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { constants, inflateRawSync } from "node:zlib";
import { KernelBrowserHost } from "./kernel-browser-host.mjs";

const FILE_MS = 3000, NEWS_MS = 600;
const PNG = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==", "base64");

const FONT = await readFile(new URL("./fixtures/fonts/LiberationSans-Regular.woff2", import.meta.url));

// The page's own load count does not move for a file that another site's stylesheet names, so its end alone has to bring it.
const elsewhere = port => `<link rel="stylesheet" href="http://localhost:${port}/site.css">`;
for (const [name, head, sheet] of [
  ["an <img>", () => '<img src="/late.png" width="9" height="9">'],
  ["a background", () => '<style>p{background:url("/late.png")}</style>'],
  ["a background of another site's stylesheet", elsewhere, 'p{background:url("/late.png")}'],
  ["a font of another site's stylesheet", elsewhere, '@font-face{font-family:Late;src:url("/late.woff2")}p{font-family:Late}'],
]) for (const listed of [true, false]) {
  test(`the page's news does not wait for ${name} that is still loading${listed ? "" : ", also when its download began unseen"}`, async t => {
    const root = await mkdtemp(path.join(tmpdir(), "underway-")), apps = await mkdtemp(path.join(tmpdir(), "underway-apps-"));
    let asked = 0, servedAt = 0;
    const server = createServer((request, response) => {
      const file = { "/late.png": ["image/png", PNG], "/late.woff2": ["font/woff2", FONT] }[request.url];
      if (file) { asked++; setTimeout(() => { servedAt ||= Date.now(); response.writeHead(200, { "Content-Type": file[0], ...(file[1] === FONT ? { "Access-Control-Allow-Origin": "*" } : {}) }); response.end(file[1]); }, FILE_MS); return; }
      if (request.url === "/site.css") { response.setHeader("Content-Type", "text/css"); response.end(sheet); return; }
      response.setHeader("Content-Type", "text/html");
      response.end(`<!doctype html><link rel="icon" href="data:,">${head(server.address().port)}<p>page</p><script>setTimeout(() => { document.querySelector("p").textContent = "fresh news"; }, ${NEWS_MS})</script>`);
    });
    await new Promise(resolve => server.listen(0, resolve));
    const host = new KernelBrowserHost(root, { appStorageRoot: apps });
    t.after(async () => { await host.stop(); server.closeAllConnections(); server.close(); await rm(root, { recursive: true, force: true }); await rm(apps, { recursive: true, force: true }); });

    const opened = await host.request({ op: "open", url: "about:blank" });
    if (!listed) host.browser.responseBodies.underway = () => null;
    const { subscription_id } = await host.request({ op: "mirror_subscribe", tab_id: opened.tab_id, generation: opened.generation, device_scale_factor: 1, wire: 2, viewport_first: true });
    const navigated = host.request({ op: "navigate", tab_id: opened.tab_id, generation: opened.generation, url: `http://127.0.0.1:${server.address().port}/` });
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
      if (packet.resources?.some(resource => ["image/png", "font/woff2"].includes(resource.mime_type))) shownAt ||= Date.now();
    }
    await navigated;
    assert(newsAt, "the news never came");
    assert(!servedAt || newsAt < servedAt, `the news came ${newsAt - servedAt} ms after the file`);
    assert(shownAt, "the file never came");
    assert(shownAt - servedAt < (listed ? 300 : 1000), `the file came ${shownAt - servedAt} ms after its download`);
    if (listed) assert.equal(asked, 1, "the file was downloaded once");
  });
}
