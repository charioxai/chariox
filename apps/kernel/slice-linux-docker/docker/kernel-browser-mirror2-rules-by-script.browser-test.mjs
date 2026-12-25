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

const page = `<!doctype html><html style="--text: italic 700 31px/1.5 serif; --edge: 3px solid rgb(1, 2, 3); --back: rgb(255, 0, 0); --tab: rgb(0, 0, 255); --ink: rgb(255, 0, 0); --line: 1px solid; --key: rgb(0, 0, 255); --wide: oklch(0.6 0.15 250); --field: rgb(255, 255, 255); --fresh: rgb(10, 20, 30); --mix: 1px solid color-mix(in srgb, currentColor 50%, transparent)"><style id="s"></style><style id="print" media="print"></style>
<p class="title">a</p><p class="title loud">b</p><p class="title">c</p><p class="note">d</p><p class="narrow twice printed">f</p><p class="fade">i</p><button class="wide">n</button><input class="field"><input class="field"><input class="field"><div class="around">j<p class="point">k</p></div><p class="tab active">l</p><p class="tab">m</p><p class="tab">n</p><div class="ink"><p class="line">o</p></div><p class="btn">p</p><button class="key">q</button><button class="key">r</button><button class="key">s</button><button class="lone">t</button><button class="act">u</button><button class="act">v</button><button class="fresh">z</button><p class="mix">w</p><div class="outer">g<p class="inner">h</p></div><script>
const add = (id, rules) => { for (const rule of rules) document.getElementById(id).sheet.insertRule(rule, document.getElementById(id).sheet.cssRules.length); };
add('s', ['.title{font:var(--text);line-height:2}', '.title.loud{font-size:50px}', '.note::before{content:"x";border-left:var(--edge);border-left-style:dotted}',
  '@media (min-width: 1px){.note{padding:var(--gap, 7px 9px);padding-top:0}}', '@media (max-width: 1px){.narrow{font:var(--text);line-height:9}}', '.late{font:var(--text);line-height:3}',
  '.fade{transition:background-color 60s;background:var(--back);background-size:cover}',
  '.around{background:var(--back);background-size:cover}', '.point{background:var(--back);background-size:cover}', '.point:hover{background-color:rgb(0, 128, 0)}',
  '.tab{background:var(--tab);background-size:cover}', '.tab.active{background-color:rgb(1, 1, 1)}', '.tab:hover{background-color:rgb(0, 128, 0)}',
  '.key{background:var(--key);background-size:cover}', '.key.on{background-color:rgb(1, 1, 1)}', '.key:focus{--pressed:1}', '.lone{background:var(--key);background-size:cover}', '.lone:focus{color:rgb(9, 9, 9)}',
  '.act{background:var(--key);background-size:cover}', '.act:disabled{background-color:rgb(1, 1, 1)}', '.act:focus{--ring:1}',
  '.wide{background:var(--wide);background-size:cover}', '.wide:focus{color:rgb(9, 9, 9)}',
  '.field{background:var(--field);background-size:cover}', '.field:focus{background-color:rgb(255, 255, 255)}',
  '.fresh{background:var(--fresh);background-size:cover}',
  '.mix{color:rgb(0, 0, 255);border:var(--mix);border-left-width:0}', '.mix:hover{color:rgb(0, 128, 0)}',
  '.ink{color:var(--ink);transition:color .3s}', '.line{border:var(--line);border-left-width:0}', '.btn{color:rgb(0, 0, 255);border:var(--line);border-left-width:0}', '.btn:hover{color:rgb(0, 128, 0)}', '@page{margin:var(--gap, 3px);margin-top:0}',
  '@supports (display: block){@media (max-width: 1px){.twice{font:var(--text);line-height:4}} .twice{font:var(--text);line-height:4}}',
  '.outer{font:var(--text);line-height:5; .inner{padding:var(--gap, 7px 9px);padding-top:1px} margin:var(--gap, 3px 4px);margin-top:2px}']);
add('print', ['.printed{font:var(--text);line-height:6}']);
</script>`;

test("rules added by script keep what Chrome does not tell of them", async t => {
  const root = await mkdtemp(path.join(tmpdir(), "by-script-")), apps = await mkdtemp(path.join(tmpdir(), "by-script-apps-"));
  const site = createServer((request, response) => { response.setHeader("Content-Type", "text/html"); response.end(request.url === "/" ? page : ""); });
  await new Promise(resolve => site.listen(0, "127.0.0.1", resolve));
  const host = new KernelBrowserHost(root, { appStorageRoot: apps });
  t.after(async () => { await host.stop(); site.closeAllConnections(); site.close(); await rm(root, { recursive: true, force: true }); await rm(apps, { recursive: true, force: true }); });
  const opened = await host.request({ op: "open", url: `http://127.0.0.1:${site.address().port}/` });
  const evaluate = async expression => {
    const { connection, sessionId } = await host.browser.resolvePageTarget(host.tabs.get(opened.tab_id).target_id);
    const reply = await connection.send("Runtime.evaluate", { expression }, sessionId);
    assert(!reply.exceptionDetails, reply.exceptionDetails?.exception?.description);
    return reply.result.value;
  };
  const { subscription_id } = await host.request({ op: "mirror_subscribe", tab_id: opened.tab_id, generation: opened.generation, device_scale_factor: 1, wire: 2 });
  let sequence = 0, stream = Buffer.alloc(0);
  const texts = [], printed = []; // each sheet's text each time it changed
  const collect = value => { if (!value || typeof value !== "object") return; for (const entry of Object.values(value)) if (typeof entry === "string") { if (entry.includes(".title") && entry.includes("line-height")) texts.push(entry); if (entry.includes(".printed") && entry.includes("line-height")) printed.push(entry); } else collect(entry); };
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
  // A block that does not apply now keeps its declarations as Chrome tells them, also beside one with the same text that does.
  assert.doesNotMatch(rule(texts.at(-1), ".narrow"), /31px/);
  assert.deepEqual([...texts.at(-1).matchAll(/\.twice\s*\{([^}]*)\}/g)].map(([, own]) => own.includes("font-size: 31px")), [false, true]);
  assert.doesNotMatch(printed.at(-1), /31px/);
  assert.match(texts.at(-1), /@page\s*\{/);
  // Nested rules, and the declarations before and after them.
  const outer = texts.at(-1).slice(texts.at(-1).indexOf(".outer"));
  assert.match(outer, /^\.outer\s*\{[^{}]*font-size:\s*31px/);
  assert.match(outer, /\.inner\s*\{[^{}]*padding-left:\s*9px/);
  assert.match(outer, /margin-left:\s*4px/);
  await evaluate(`document.body.insertAdjacentHTML('beforeend', '<p class="late">e</p>')`);
  await until("an element that comes later", text => /font-size:\s*31px/.test(rule(text, ".late")));
  const shows = size => text => [".title", ".late"].every(selector => new RegExp(`font-size:\\s*${size}px`).test(rule(text, selector)));
  await evaluate(`document.documentElement.style.setProperty('--text', 'italic 700 33px/1.5 serif')`);
  await until("another value of the variable", shows(33));
  await evaluate(`{ const theme = new CSSStyleSheet(); theme.replaceSync(':root{--text:italic 700 35px/1.5 serif !important}'); document.adoptedStyleSheets = [theme]; }`);
  await until("the variable from an adopted sheet", shows(35));
  await evaluate(`document.adoptedStyleSheets = []; document.head.insertAdjacentHTML('beforeend', '<style id="theme">p{}</style>')`);
  await evaluate(`document.getElementById('theme').textContent = ':root{--text:italic 700 37px/1.5 serif !important}'`);
  await until("the variable from an edited sheet", shows(37));
  const colored = (selector, property, color) => text => new RegExp(`${property}:\\s*rgb\\(${color.join(", ?")}\\)`).test(rule(text, selector));
  const back = (selector, color) => colored(selector, "background-color", color);
  await until("the colour before", back(".fade", [255, 0, 0]));
  await evaluate(`document.documentElement.style.setProperty('--back', 'rgb(0, 0, 255)')`);
  await until("the colour a transition ends at, while it runs", back(".fade", [0, 0, 255]));
  // Under the pointer an element shows what its rule for that state sets: that is not the value of the rule without it.
  const point = async (x, y) => {
    const { connection, sessionId } = await host.browser.resolvePageTarget(host.tabs.get(opened.tab_id).target_id);
    await connection.send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y }, sessionId);
  };
  const pointAt = async selector => {
    const { x, y } = JSON.parse(await evaluate(`{ const at = document.querySelector('${selector}'); at.scrollIntoView({ block: 'center' }); JSON.stringify(at.getBoundingClientRect()); }`));
    await point(x + 5, y + 5);
  };
  await pointAt(".point");
  assert.equal(await evaluate(`getComputedStyle(document.querySelector('.point')).backgroundColor`), "rgb(0, 128, 0)");
  await evaluate(`document.documentElement.style.setProperty('--back', 'rgb(9, 8, 7)')`);
  await until("a new colour around the pointer", back(".around", [9, 8, 7]));
  assert(back(".point", [0, 0, 255])(texts.at(-1)), rule(texts.at(-1), ".point"));
  await point(1, 1);
  await until("the new colour once the pointer left", back(".point", [9, 8, 7]));
  // The others of its rule may all follow a stronger one: they do not decide it either.
  await until("the tabs' own colour", back(".tab", [0, 0, 255]));
  await pointAt(".tab:not(.active)");
  await evaluate(`document.getElementById('theme').textContent = ':root{--text:italic 700 39px/1.5 serif !important}'`);
  await until("a read while a tab is pointed at", shows(39));
  assert(back(".tab", [0, 0, 255])(texts.at(-1)), rule(texts.at(-1), ".tab"));
  await evaluate(`document.documentElement.style.setProperty('--tab', 'rgb(0, 0, 254)')`);
  await point(1, 1);
  await until("the tabs' new colour once the pointer left", back(".tab", [0, 0, 254]));
  // A border without a colour of its own follows the text colour: of a parent in transition, or under the pointer.
  await until("the border in the text colour", colored(".line", "border-top-color", [255, 0, 0]));
  await evaluate(`document.documentElement.style.setProperty('--ink', 'rgb(0, 0, 255)')`);
  await until("the border once the text colour arrived", colored(".line", "border-top-color", [0, 0, 255]));
  await pointAt(".btn");
  await evaluate(`document.getElementById('theme').textContent = ':root{--text:italic 700 41px/1.5 serif !important}'`);
  await until("a read while the button is pointed at", shows(41));
  assert(colored(".btn", "border-top-color", [0, 0, 255])(texts.at(-1)), rule(texts.at(-1), ".btn"));
  // A clicked button keeps the focus: the others of its rule bring a new theme, also when a stronger rule takes one of them.
  await point(1, 1);
  await until("the keys' own colour", back(".key", [0, 0, 255]));
  await evaluate(`document.querySelector('.key').focus()`);
  await evaluate(`document.querySelectorAll('.key')[1].className = 'key on'; document.getElementById('theme').textContent = ':root{--text:italic 700 43px/1.5 serif !important}'`);
  await until("a read while a key has the focus", shows(43));
  assert(back(".key", [0, 0, 255])(texts.at(-1)), rule(texts.at(-1), ".key"));
  await evaluate(`document.documentElement.style.setProperty('--key', 'rgb(200, 0, 0)')`);
  await until("the new theme while a key has the focus", back(".key", [200, 0, 0]));
  // Its text colour for the focus says nothing of its background: that follows the theme although no other button shares the rule.
  await evaluate(`document.querySelector('.lone').focus(); document.documentElement.style.setProperty('--key', 'rgb(0, 200, 0)')`);
  await until("the new theme of a button that has the focus", back(".lone", [0, 200, 0]));
  assert.equal(await evaluate(`document.activeElement.className`), "lone");
  // All the others under a stronger rule are no new theme while the one with the focus still shows the old value.
  await until("the actions' own colour", back(".act", [0, 200, 0]));
  await evaluate(`document.querySelector('.act').focus()`);
  await evaluate(`document.querySelectorAll('.act')[1].disabled = true; document.getElementById('theme').textContent = ':root{--text:italic 700 45px/1.5 serif !important}'`);
  await until("a read while the other action is disabled", shows(45));
  assert(back(".act", [0, 200, 0])(texts.at(-1)), rule(texts.at(-1), ".act"));
  await evaluate(`document.activeElement.blur(); document.documentElement.style.setProperty('--key', 'rgb(200, 0, 0)')`);
  await until("the new theme once the focus is gone", back(".act", [200, 0, 0]));
  // A theme may state its colours in a form that Chrome also uses for mixed ones.
  const wide = colour => text => rule(text, ".wide").includes(`background-color: oklch(${colour})`);
  await until("the wide colour", wide("0.6 0.15 250"));
  await evaluate(`document.querySelector('.wide').focus(); document.documentElement.style.setProperty('--wide', 'oklch(60% 0.2 30)')`);
  await until("the new wide colour of a button that has the focus", wide("0.6 0.2 30"));
  assert.equal(await evaluate(`document.activeElement.className`), "wide");
  // What a field shows by its own rule for the focus is not the old theme.
  await until("the fields' own colour", back(".field", [255, 255, 255]));
  await evaluate(`document.querySelector('.field').focus()`);
  await evaluate(`document.documentElement.style.setProperty('--field', 'rgb(20, 20, 20)')`);
  await until("the new theme of the other fields", back(".field", [20, 20, 20]));
  assert.equal(await evaluate(`document.activeElement.className`), "field");
  // A colour mixed from the text colour does not hold it as it is.
  const mixed = text => /border-top-color:\s*(color\([^)]*\))/.exec(rule(text, ".mix"))?.[1];
  await until("the mixed colour", mixed);
  const before = mixed(texts.at(-1));
  await pointAt(".mix");
  assert.equal(await evaluate(`getComputedStyle(document.querySelector('.mix')).color`), "rgb(0, 128, 0)");
  await evaluate(`document.getElementById('theme').textContent = ':root{--text:italic 700 47px/1.5 serif !important}'`);
  await until("a read while the mixed colour is pointed at", shows(47));
  assert.equal(mixed(texts.at(-1)), before);
  // A :focus rule inserted via CSSOM immediately (<50 ms) after a read while the lone matching element enters :focus
  // must not be missed by a stale state-rule cache and bake the :focus colour into the base rule.
  await point(1, 1);
  await evaluate(`document.activeElement?.blur?.(); document.getElementById('theme').textContent = ':root{--text:italic 700 48px/1.5 serif !important}'`);
  await until("a read immediately before inserting .fresh:focus", shows(48));
  assert(back(".fresh", [10, 20, 30])(texts.at(-1)), rule(texts.at(-1), ".fresh"));
  await evaluate(`(() => {
    const s = document.getElementById('s').sheet;
    s.insertRule('.fresh:focus { background-color: rgb(250, 10, 10); }', s.cssRules.length);
    document.querySelector('.fresh').focus();
    s.insertRule('.probe-b { opacity: 0.8; }', s.cssRules.length);
    document.getElementById('theme').textContent = ':root{--text:italic 700 49px/1.5 serif !important}';
  })()`);
  await until("fresh :focus rule arrived during focus within <50 ms", text => text.includes(".probe-b") && shows(49)(text));
  assert.equal(await evaluate(`getComputedStyle(document.querySelector('.fresh')).backgroundColor`), "rgb(250, 10, 10)");
  assert(back(".fresh", [10, 20, 30])(texts.at(-1)), `base rule must keep base colour, not :focus colour: ${rule(texts.at(-1), ".fresh")}`);
});
