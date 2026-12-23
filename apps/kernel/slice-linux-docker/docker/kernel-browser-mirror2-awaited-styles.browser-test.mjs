// Chrome paints a new page once its stylesheets have arrived or failed. The live copy says the same of what it holds: its
// view of the page is not complete while a stylesheet is on its way, so nobody sees it unstyled. On real Chromium.
import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { constants, inflateRawSync } from "node:zlib";
import { KernelBrowserHost } from "./kernel-browser-host.mjs";

const SHEET_MS = 4000; // later than the wait for the first paint of a new Tab
async function viewed(t, sheetStatus, { tail = "", sheet = "/late.css" } = {}) {
  const root = await mkdtemp(path.join(tmpdir(), "styles-")), apps = await mkdtemp(path.join(tmpdir(), "styles-apps-"));
  let sheetAt = 0; const held = new Set();
  const server = createServer((request, response) => {
    if (request.url === "/late.css") { setTimeout(() => { sheetAt = Date.now(); response.writeHead(sheetStatus, { "Content-Type": "text/css" }); response.end("body{margin:0;color:rgb(1,2,3)}"); }, SHEET_MS); return; }
    if (request.url === "/imports.css") { response.setHeader("Content-Type", "text/css"); response.end('@import url("/late.css"); h1{color:red}'); return; }
    if (request.url === "/never.png") { held.add(response); return; }
    response.setHeader("Content-Type", "text/html");
    response.end(`<!doctype html><link rel="stylesheet" href="${sheet}"><link rel="stylesheet" media="print" href="/never.png"><h1>page</h1>${tail}`);
  });
  await new Promise(resolve => server.listen(0, resolve)); const port = server.address().port;
  const host = new KernelBrowserHost(root, { appStorageRoot: apps });
  t.after(async () => { for (const response of held) response.destroy(); await host.stop(); server.closeAllConnections(); server.close(); await rm(root, { recursive: true, force: true }); await rm(apps, { recursive: true, force: true }); });

  const opened = await host.request({ op: "open", url: `http://127.0.0.1:${port}/` });
  const { subscription_id } = await host.request({ op: "mirror_subscribe", tab_id: opened.tab_id, generation: opened.generation, device_scale_factor: 1, wire: 2, viewport_first: true });
  let sequence = 0, stream = Buffer.alloc(0), text = "", header = {};
  for (const end = Date.now() + 15_000; Date.now() < end;) {
    let packet = await host.request({ op: "mirror_next", subscription_id, generation: opened.generation, after_sequence: sequence, drift_nodes: [], wait_ms: 1000 });
    if (packet.sequence === sequence) continue;
    sequence = packet.sequence;
    if (packet.reset) stream = Buffer.alloc(0);
    if (packet.encoding === "deflate") {
      stream = Buffer.concat([stream, Buffer.from(packet.packet_base64, "base64")]);
      const bytes = inflateRawSync(stream, { finishFlush: constants.Z_SYNC_FLUSH });
      packet = JSON.parse(bytes.subarray(bytes.length - packet.packet_bytes));
    }
    text += JSON.stringify(packet);
    header = { ...header, ...packet }; // a packet names only what changed
    if (header.snapshot_viewport_complete) return { text, sheetAt, at: Date.now(), complete: header.snapshot_complete };
  }
  return null;
}

test("a page is not complete on screen before its stylesheet", async t => {
  const seen = await viewed(t, 200);
  assert(seen, "the page was never complete");
  assert(seen.sheetAt > 0, "complete before its stylesheet arrived");
  assert.match(seen.text, /1, ?2, ?3/);
});

test("a stylesheet that fails holds nothing, nor does one for print", async t => {
  const seen = await viewed(t, 404, { tail: `<img src="/never.png">` });
  assert(seen, "the page was never complete");
  assert.equal(seen.complete, false, "a picture still loads");
  assert(seen.at - seen.sheetAt < 1500, `complete ${seen.at - seen.sheetAt} ms after the stylesheet failed`);
});

test("nor before a stylesheet that its stylesheet imports", async t => {
  const seen = await viewed(t, 200, { sheet: "/imports.css" });
  assert(seen, "the page was never complete");
  assert(seen.sheetAt > 0, "complete before the imported stylesheet arrived");
  assert.match(seen.text, /1, ?2, ?3/);
});

test("an imported stylesheet that fails holds nothing", async t => {
  const seen = await viewed(t, 404, { sheet: "/imports.css", tail: `<img src="/never.png">` });
  assert(seen, "the page was never complete");
  assert.equal(seen.complete, false, "a picture still loads");
  assert(seen.at - seen.sheetAt < 1500, `complete ${seen.at - seen.sheetAt} ms after the stylesheet failed`);
});

const NOTICE = '<!doctype html><link rel="stylesheet" href="/late.css"><p>notice</p>';
// `frame`: what the page's frame shows first; it ends in the document at /notice.
async function framed(t, frame) {
  const root = await mkdtemp(path.join(tmpdir(), "styles-")), apps = await mkdtemp(path.join(tmpdir(), "styles-apps-"));
  let port, sheetAt = 0;
  const server = createServer((request, response) => {
    if (request.url === "/late.css") { setTimeout(() => { sheetAt = Date.now(); response.setHeader("Content-Type", "text/css"); response.end("p{color:rgb(1,2,3)}"); }, SHEET_MS); return; }
    if (request.url === "/never.css") return;
    response.setHeader("Content-Type", "text/html");
    // Another host name: a frame the page's own copy cannot read, as a site's cookie notice.
    if (request.url === "/frame") return response.end(frame);
    response.end(request.url === "/notice" ? NOTICE : `<!doctype html><h1>page</h1><iframe src="http://localhost:${port}/frame" width="300" height="200"></iframe>`);
  });
  await new Promise(resolve => server.listen(0, resolve)); port = server.address().port;
  const host = new KernelBrowserHost(root, { appStorageRoot: apps });
  t.after(async () => { await host.stop(); server.closeAllConnections(); server.close(); await rm(root, { recursive: true, force: true }); await rm(apps, { recursive: true, force: true }); });

  const opened = await host.request({ op: "open", url: `http://127.0.0.1:${port}/` });
  const { subscription_id } = await host.request({ op: "mirror_subscribe", tab_id: opened.tab_id, generation: opened.generation, device_scale_factor: 1, wire: 2, viewport_first: true });
  let sequence = 0, stream = Buffer.alloc(0), header = {}, pageAt = 0, noticeAt = 0, text = "";
  for (const end = Date.now() + 15_000; Date.now() < end && !(pageAt && noticeAt);) {
    let packet = await host.request({ op: "mirror_next", subscription_id, generation: opened.generation, after_sequence: sequence, drift_nodes: [], wait_ms: 1000 });
    if (packet.sequence === sequence) continue;
    sequence = packet.sequence;
    if (packet.reset) stream = Buffer.alloc(0);
    if (packet.encoding === "deflate") {
      stream = Buffer.concat([stream, Buffer.from(packet.packet_base64, "base64")]);
      const bytes = inflateRawSync(stream, { finishFlush: constants.Z_SYNC_FLUSH });
      packet = JSON.parse(bytes.subarray(bytes.length - packet.packet_bytes));
    }
    header = { ...header, ...packet };
    if (header.snapshot_viewport_complete) pageAt ||= Date.now();
    if (JSON.stringify(packet).includes("notice")) { noticeAt = Date.now(); text = JSON.stringify(packet); }
  }
  assert(sheetAt > 0 && noticeAt >= sheetAt, "the frame joined before its stylesheet");
  assert.match(text, /1, ?2, ?3/, "the frame joined without its stylesheet");
  assert(pageAt && pageAt < sheetAt, `the page waited for the frame: complete ${pageAt - sheetAt} ms after its stylesheet`);
}

test("a frame joins the page with its stylesheet, and the page does not wait for it", t => framed(t, NOTICE));

test("so does a frame that goes to another document while it waits", t => framed(t, '<!doctype html><script>setTimeout(() => location.replace("/notice"), 600)</script><link rel="stylesheet" href="/never.css"><p>first</p>'));
