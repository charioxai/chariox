// A library that adds its rules by script (styled-components, Emotion) leaves no source text. Of `font: var(--text);
// line-height: 2` Chrome then tells only the line height, and the live copy lost the font (wired.com). On real Chromium.
import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { constants, inflateRawSync } from "node:zlib";
import { KernelBrowserHost } from "./kernel-browser-host.mjs";

const page = `<!doctype html><html style="--text: italic 700 31px/1.5 serif; --edge: 3px solid rgb(1, 2, 3)"><style id="s"></style>
<p class="title">a</p><p class="title loud">b</p><p class="title">c</p><p class="note">d</p><script>
const rules = ['.title{font:var(--text);line-height:2}', '.title.loud{font-size:50px}', '.note::before{content:"x";border-left:var(--edge);border-left-style:dotted}',
  '@media (min-width: 1px){.note{padding:var(--gap, 7px 9px);padding-top:0}}', '@media (max-width: 1px){.title{font:var(--text);line-height:9}}', '.late{font:var(--text);line-height:3}'];
for (const rule of rules) document.getElementById('s').sheet.insertRule(rule, document.getElementById('s').sheet.cssRules.length);
setTimeout(() => { document.body.insertAdjacentHTML('beforeend', '<p class="late">e</p>'); }, 1500);
setTimeout(() => { document.documentElement.style.setProperty('--text', 'italic 700 33px/1.5 serif'); }, 3000);
</script>`;

test("rules added by script keep what Chrome does not tell of them", async t => {
  const root = await mkdtemp(path.join(tmpdir(), "by-script-")), apps = await mkdtemp(path.join(tmpdir(), "by-script-apps-"));
  const site = createServer((request, response) => { response.setHeader("Content-Type", "text/html"); response.end(request.url === "/" ? page : ""); });
  await new Promise(resolve => site.listen(0, "127.0.0.1", resolve));
  const host = new KernelBrowserHost(root, { appStorageRoot: apps });
  t.after(async () => { await host.stop(); site.closeAllConnections(); site.close(); await rm(root, { recursive: true, force: true }); await rm(apps, { recursive: true, force: true }); });
  const opened = await host.request({ op: "open", url: `http://127.0.0.1:${site.address().port}/` });
  const { subscription_id } = await host.request({ op: "mirror_subscribe", tab_id: opened.tab_id, generation: opened.generation, device_scale_factor: 1, wire: 2 });
  let sequence = 0, stream = Buffer.alloc(0);
  const texts = []; // the sheet's text each time it changed
  const collect = value => { if (!value || typeof value !== "object") return; for (const entry of Object.values(value)) if (typeof entry === "string") { if (entry.includes(".title") && entry.includes("line-height")) texts.push(entry); } else collect(entry); };
  const rule = (text, selector) => new RegExp(`${selector.replace(/[.]/g, "\\.")}\\s*\\{([^}]*)\\}`).exec(text)?.[1] ?? "";
  const until = async (what, done) => {
    for (const end = Date.now() + 10_000; Date.now() < end;) {
      if (texts.length && done(texts.at(-1))) return;
      let packet = await host.request({ op: "mirror_next", subscription_id, generation: opened.generation, after_sequence: sequence, drift_nodes: [], wait_ms: 500 });
      if (packet.sequence === sequence) continue;
      sequence = packet.sequence;
      if (packet.reset) stream = Buffer.alloc(0);
      if (packet.encoding === "deflate") {
        stream = Buffer.concat([stream, Buffer.from(packet.packet_base64, "base64")]);
        const bytes = inflateRawSync(stream, { finishFlush: constants.Z_SYNC_FLUSH });
        packet = JSON.parse(bytes.subarray(bytes.length - packet.packet_bytes));
      }
      collect(packet);
    }
    assert.fail(`${what}: ${texts.at(-1)}`);
  };
  await until("the text's font", text => /font-size:\s*31px/.test(rule(text, ".title")) && /font-weight:\s*700/.test(rule(text, ".title")) && /font-style:\s*italic/.test(rule(text, ".title")));
  assert.match(rule(texts.at(-1), ".title"), /line-height:\s*2/);
  assert.match(rule(texts.at(-1), ".note::before"), /border-left-color:\s*rgb\(1, ?2, ?3\)/);
  assert.match(rule(texts.at(-1), ".note::before"), /border-left-style:\s*dotted/);
  assert.match(texts.at(-1), /padding-left:\s*9px/);
  await until("an element that comes later", text => /font-size:\s*31px/.test(rule(text, ".late")));
  await until("another value of the variable", text => /font-size:\s*33px/.test(rule(text, ".title")) && /font-size:\s*33px/.test(rule(text, ".late")));
});
