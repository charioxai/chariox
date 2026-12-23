// A stylesheet of another site that the page reads with CORS loads its own imports without it: the page cannot read their
// rules, and the live copy lost them (Dropbox's cookie notice stood in a substitute font). The same holds for an import in
// a page's own <style>. On real Chromium.
import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { constants, inflateRawSync } from "node:zlib";
import { KernelBrowserHost } from "./kernel-browser-host.mjs";

const listen = async handler => { const server = createServer(handler); await new Promise(resolve => server.listen(0, "127.0.0.1", resolve)); return server; };
const css = (response, text) => { response.writeHead(200, { "Content-Type": "text/css", "Access-Control-Allow-Origin": "*" }); response.end(text); };

async function mirrored(t, page, wanted, other = () => ({})) {
  const root = await mkdtemp(path.join(tmpdir(), "imports-")), apps = await mkdtemp(path.join(tmpdir(), "imports-apps-"));
  const styles = await listen((request, response) => {
    if (request.url === "/main.css") return css(response, '@import url("./text.css"); @import url("./wide.css") (min-width: 1px); .main{color:rgb(1,1,1)}');
    if (request.url === "/text.css") return css(response, ".text{color:rgb(2,2,2)}");
    if (request.url === "/wide.css") return css(response, ".wide{color:rgb(3,3,3)}");
    response.writeHead(404); response.end();
  });
  const origin = `http://127.0.0.1:${styles.address().port}`;
  const site = await listen((request, response) => { response.setHeader("Content-Type", "text/html"); response.end(page(origin, `http://localhost:${elsewhere.address().port}`)[request.url] ?? ""); });
  const elsewhere = await listen((request, response) => { response.setHeader("Content-Type", "text/html"); response.end(other(origin)[request.url] ?? ""); });
  const host = new KernelBrowserHost(root, { appStorageRoot: apps });
  t.after(async () => { await host.stop(); for (const server of [styles, site, elsewhere]) { server.closeAllConnections(); server.close(); } await rm(root, { recursive: true, force: true }); await rm(apps, { recursive: true, force: true }); });
  const opened = await host.request({ op: "open", url: `http://127.0.0.1:${site.address().port}/` });
  const { subscription_id } = await host.request({ op: "mirror_subscribe", tab_id: opened.tab_id, generation: opened.generation, device_scale_factor: 1, wire: 2 });
  let sequence = 0, stream = Buffer.alloc(0), text = "";
  for (const end = Date.now() + 10_000; Date.now() < end && !wanted.every(rule => rule.test(text));) {
    let packet = await host.request({ op: "mirror_next", subscription_id, generation: opened.generation, after_sequence: sequence, drift_nodes: [], wait_ms: 500 });
    if (packet.sequence === sequence) continue;
    sequence = packet.sequence;
    if (packet.reset) stream = Buffer.alloc(0);
    if (packet.encoding === "deflate") {
      stream = Buffer.concat([stream, Buffer.from(packet.packet_base64, "base64")]);
      const bytes = inflateRawSync(stream, { finishFlush: constants.Z_SYNC_FLUSH });
      packet = JSON.parse(bytes.subarray(bytes.length - packet.packet_bytes));
    }
    text += JSON.stringify(packet);
  }
  return text;
}
const colour = n => new RegExp(`rgb\\(${n}, ?${n}, ?${n}\\)`);
const body = '<p class="main">a</p><p class="text">b</p><p class="wide">c</p><p class="own">d</p>';
const linked = origin => `<!doctype html><link rel="stylesheet" crossorigin href="${origin}/main.css">${body}`;
const inline = origin => `<!doctype html><style>@import url("${origin}/text.css"); @import url("${origin}/missing.css"); @import url("${origin}/wide.css"); .own{color:rgb(4,4,4)}</style>${body}`;
const cases = [["linked", linked, [1, 2, 3]], ["inline", inline, [2, 3, 4]]];

const places = {
  "": page => [origin => ({ "/": page(origin) })],
  " in a frame": page => [origin => ({ "/": '<!doctype html><iframe src="/framed"></iframe>', "/framed": page(origin) })],
  " in a frame of another site": page => [(_, elsewhere) => ({ "/": `<!doctype html><iframe src="${elsewhere}/framed"></iframe>` }), origin => ({ "/framed": page(origin) })],
};
for (const [name, page, colours] of cases) for (const [place, sites] of Object.entries(places)) test(`the imports of ${name === "linked" ? "a linked" : "an inline"} stylesheet arrive${place}`, async t => {
  const wanted = colours.map(colour), [top, other] = sites(page);
  const text = await mirrored(t, top, wanted, other);
  for (const rule of wanted) assert.match(text, rule);
});

test("a stylesheet whose text goes away leaves nothing of its imports behind", async t => {
  const emptied = origin => `${inline(origin)}<script>setTimeout(() => { document.querySelector('style').textContent = ''; }, 2000)</script>`;
  const text = await mirrored(t, origin => ({ "/": emptied(origin) }), [colour(2), /"op":"css","id":"[^"]+","css":""/]);
  assert.match(text, /"op":"css","id":"[^"]+","css":""/);
});
