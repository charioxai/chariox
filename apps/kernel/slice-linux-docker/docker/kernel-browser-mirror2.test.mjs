// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11: DOM mirror v2 sanitizer and resource typing (unit level).
import test from 'node:test';
import assert from 'node:assert/strict';
import { MirrorService } from './kernel-browser-mirror.mjs';
import { sanitizeMirrorCss } from './kernel-browser-mirror2-observer.mjs';
import { BrowserResponseBodies } from './browser-controller-response-bodies.mjs';
import { inflateRawSync, constants as zlib } from 'node:zlib';
import { createHash } from 'node:crypto';
import { Mirror2, ParsedSheets, sheetDigest, cssRules, prunedCss, BUSY_RENDERER_MS, KERNEL_CONTROLLER_DEADLINE_MS, mirrorResourceType, transcodableImageType, encodeMirrorRecords, dedupeMirrorSheets, regionArea, regionOverBudget, cssImports, svgTargetPinned } from './kernel-browser-mirror2.mjs';
const pageSize=()=>({width:1280,height:800});

const keys = () => { const seen = []; return { seen, resource: (url, base, kind) => { const href = new URL(url, base).href; if (!/^(https?|data):/.test(href)) return null; seen.push([href, kind]); return `r${seen.length}`; } }; };
const onlyKernelUrls = css => { const all = css.match(/url\s*\(/gi)?.length ?? 0, allowed = css.match(/url\("(?:mr:r[0-9]{1,6}|#[\w-]*)"\)/g)?.length ?? 0; return all === allowed; };

test('MP-08/MP-10/MP-11 document font operations require viewer negotiation',()=>{
 const mirror=new Mirror2({host:{}}),ops=[{op:'fonts',id:'n1',required:[]},{op:'text',id:'n2',text:'paint'}];
 assert.deepEqual(mirror.viewerOps({},ops),[ops[1]]);
 assert.deepEqual(mirror.viewerOps({fontRequirements:false},ops),[ops[1]]);
 assert.deepEqual(mirror.viewerOps({fontRequirements:true},ops),ops);
});
test('MP-08/MP-10/MP-11 the absent font list reaches only viewers that asked for it (567)',()=>{
 const mirror=new Mirror2({host:{}}),ops=[{op:'fonts',id:'n1',required:[],absent:['segoe ui']},{op:'text',id:'n2',text:'paint'}];
 assert.deepEqual(mirror.viewerOps({fontRequirements:true},ops),[{op:'fonts',id:'n1',required:[]},ops[1]]);
 assert.deepEqual(mirror.viewerOps({fontRequirements:true,fontAbsent:true},ops),ops);
 assert.deepEqual(mirror.viewerOps({fontAbsent:true},ops),[ops[1]]);
});

test('MP-08/MP-10/MP-11 native font negotiation is acknowledged only on an opted-in v2 stream',async()=>{
 const {MirrorService}=await import('./kernel-browser-mirror.mjs');
 const connection={send:async method=>{assert.equal(method,'Page.getFrameTree');return {frameTree:{frame:{id:'T',loaderId:'D'}}};}};
 const host={generation:1,pageSize,scales:new Map(),viewport:()=>({device_scale_factor:1}),displayTarget:async()=>({tab_id:'t',target_id:'T',document_id:'D'}),browser:{resolvePageTarget:async()=>({connection,sessionId:'s'}),inputCapture:{hold:async()=>async()=>{}}}};
 const service=new MirrorService(host);
 try {
  for(const requested of [undefined,true]){
   const reply=await service.subscribe({wire:2,device_scale_factor:1,...(requested?{font_requirements:true}:{})},'owner');
   assert.equal(reply.font_requirements,requested);
   assert.equal(service.streams.get(reply.subscription_id).fontRequirements,requested===true);
  }
  const absent=await service.subscribe({wire:2,font_requirements:true,font_absent:true,device_scale_factor:1},'owner');
  assert.equal(absent.font_absent,true);assert.equal(service.streams.get(absent.subscription_id).fontAbsent,true);
  for(const command of [{wire:2,font_absent:true},{wire:2,font_requirements:true,font_absent:false}])await assert.rejects(service.subscribe({...command,device_scale_factor:1},'owner'),/mirror font negotiation/);
  for(const command of [{wire:2,font_requirements:false},{wire:2,font_requirements:'true'},{wire:1,font_requirements:true}])await assert.rejects(service.subscribe({...command,device_scale_factor:1},'owner'),/mirror font negotiation/);
 } finally {service.clear();clearInterval(service.expiry);}
});

test('MP-11: every url() spelling becomes a kernel resource key (custom properties, var() shorthands)', () => {
  // Real shapes from MDN (custom property) and GitHub (var() shorthand) that
  // the first v2 sanitizer left unquoted; the client refused those packets.
  const { seen, resource } = keys();
  const css = [
    '.icon { --baseline-img: url(/static/client/obsolete.103e80a32b90e7f1.svg); }',
    '.box { background: var(--bgColor-default) url(data:image/svg+xml;base64,PHN2Zy8+) no-repeat; }',
    ".a { background-image: url('x.png'); }",
    '.b { background-image: url("y.png"); mask: url( "#clip" ); }',
    '.c { background-image: -webkit-image-set("lo.png" 1x, url(hi.png) 2x); }',
    '.d { background: url(\\68 ttp\\3a //evil.example/x.png); }',
    '@font-face { font-family: X; src: url(f.woff2) format("woff2"), local("X"); }',
    '.e { background: url(); }',
  ].join('\n');
  const out = sanitizeMirrorCss(css, 'https://site.example/css/main.css', resource);
  assert.ok(onlyKernelUrls(out), out);
  assert.ok(!/obsolete|evil|data:|x\.png|hi\.png|lo\.png/.test(out), out);
  assert.ok(out.includes('url("#clip")'));
  assert.deepEqual(seen.map(([, kind]) => kind), ['image', 'image', 'image', 'image', 'image', 'image', 'image', 'font']);
  assert.ok(seen.some(([href]) => href === 'http://evil.example/x.png'), 'escaped URL decoded before resolution');
  assert.ok(seen.some(([href, kind]) => href === 'https://site.example/css/f.woff2' && kind === 'font'));
});

// Chrome serializes a style attribute's `image-set(url(a) 1x)` as `image-set(url("a") 1x)`: that string was wrapped in a
// second url(), neutralized as `urlx(`, and the background vanished at every density.
test('MP-11: an image-set() string inside url() or type() is not a second URL', () => {
  const { seen, resource } = keys();
  const out = sanitizeMirrorCss('.f { background-image: image-set(url("q.png") 1x, url( \'r.png\' ) type("image/png") 2x, "s.png" 3x); }', 'https://site.example/', resource);
  assert.ok(onlyKernelUrls(out), out);
  assert.ok(!/urlx/.test(out), out);
  assert.match(out, /^\.f \{ background-image: image-set\(url\("mr:r\d+"\) 1x, url\("mr:r\d+"\) type\("image\/png"\) 2x, url\("mr:r\d+"\) 3x\); \}$/);
  assert.deepEqual(seen.map(([href]) => href), ['https://site.example/q.png', 'https://site.example/r.png', 'https://site.example/s.png']);
});

test('MP-11: image-set() scanner handles parenthesized/unbalanced quoted URLs and ignores image-set() in strings and comments', () => {
  const { seen, resource } = keys();
  const css = [
    '.wiki { --bg: image-set(url("Icon_(1x).png") 1x, "Icon_(2x).png" 2x); }',
    '.paren { --bg: image-set("a).png" 1x, "b_(2x).png" 2x); }',
    '.str { content: "image-set(\'literal\' 1x)"; }',
    '/* image-set("commented.png" 1x) */',
  ].join('\n');
  const out = sanitizeMirrorCss(css, 'https://site.example/', resource);
  assert.ok(onlyKernelUrls(out), out);
  assert.ok(!/Icon_\(2x\)\.png|b_\(2x\)\.png|urlx/.test(out), out);
  assert.ok(out.includes(`content: "image-set('literal' 1x)"`), out);
  assert.ok(out.includes('/* image-set("commented.png" 1x) */'), out);
  assert.deepEqual(seen.map(([href]) => href), [
    'https://site.example/Icon_(1x).png',
    'https://site.example/Icon_(2x).png',
    'https://site.example/a).png',
    'https://site.example/b_(2x).png',
  ]);
});

test('MP-11: CSS-escaped fetching function names are decoded before the url() rewrite', () => {
  const { seen, resource } = keys();
  // Custom properties keep raw tokens; `u\\72l(` is a url() token once substituted.
  const out = sanitizeMirrorCss('.a { --x: u\\72l(https://leak.example/p.png); } .b { --y: \\75\\72\\6c (//leak2.example/q.png); } .md\\:flex:not(.x) { display: flex; } .c { --z: im\\61 ge-set("r.png" 1x); }', 'https://site.example/', resource);
  assert.ok(onlyKernelUrls(out), out);
  assert.ok(!/leak|\\7|\\6/.test(out), out);
  assert.ok(out.includes('.md\\:flex:not(.x)'), 'escaped selectors are untouched');
  assert.equal(seen.length, 3);
});

test('MP-11: CSS-escape function decoding skips quoted strings before url() extraction (inline SVG data URLs)', () => {
  const { seen, resource } = keys();
  const clientEscapedFn = /(?:[a-zA-Z_-]|\\[0-9a-fA-F]{1,6}\s?|\\[^\n0-9a-fA-F])*\\(?:[0-9a-fA-F]{1,6}\s?|[^\n0-9a-fA-F])(?:[a-zA-Z_-]|\\[0-9a-fA-F]{1,6}\s?|\\[^\n0-9a-fA-F])*\(/;
  const css = [
    '.framer-logo { mask: url("data:image/svg+xml,<svg display=\\"block\\" viewBox=\\"0 0 16 16\\" xmlns=\\"http://www.w3.org/2000/svg\\"><path d=\\"M 0 0\\" fill=\\"var(--c, rgb(0,0,0))\\" transform=\\"translate(0.981 0)\\"/></svg>"), none; }',
    ".single-q { mask: url('data:image/svg+xml,<svg xmlns=\\'http://www.w3.org/2000/svg\\'><path fill=\\'rgb(1,2,3)\\' transform=\\'translate(2 3)\\'/></svg>'); }",
    '.img-set { background-image: image-set("data:image/svg+xml,<svg><path transform=\\"translate(1 2)\\"/></svg>" 1x); }',
    '.obf { --x: u\\72l("data:image/svg+xml,<svg><path transform=\\"translate(4 5)\\"/></svg>"); }',
    '.non-url::after { content: "say \\"foo(\\" u\\72l(https://evil.test/x.png) expr\\65 ssion(1)"; }',
    '/* u\\72l(https://ignored.test/c.png) */',
  ].join('\n');
  const out = sanitizeMirrorCss(css, 'https://www.framer.com/', resource);
  assert.ok(onlyKernelUrls(out), out);
  assert.equal(clientEscapedFn.test(out), false, `client validator would reject: ${out}`);
  assert.doesNotMatch(out, /expression\s*\(/i, out);
  assert.equal(seen.length, 4);
  assert.ok(seen[0][0].includes('fill="var(--c, rgb(0,0,0))"'), `corrupted fill attr: ${seen[0][0]}`);
  assert.ok(seen[0][0].includes('transform="translate(0.981 0)"'), `corrupted transform attr: ${seen[0][0]}`);
  assert.ok(seen[1][0].includes("fill='rgb(1,2,3)'") && seen[1][0].includes("transform='translate(2 3)'"), `corrupted single-quoted SVG: ${seen[1][0]}`);
  assert.ok(seen[2][0].includes('transform="translate(1 2)"'), `corrupted image-set SVG: ${seen[2][0]}`);
  assert.ok(seen[3][0].includes('transform="translate(4 5)"'), `corrupted obfuscated url SVG: ${seen[3][0]}`);
});

test('MP-11: unparseable url( and @import spellings inside strings are neutralized', () => {
  const { resource } = keys();
  const out = sanitizeMirrorCss('.a::after { content: "see url(" } .b { --x: "@import" } .c { background: url("x.png") }', 'https://site.example/', resource);
  assert.ok(onlyKernelUrls(out), out);
  assert.ok(!/@import/i.test(out), out);
  assert.ok(out.includes('url("mr:r1")'), out);
});

// Review #1475 (P2): a link's href value reads as inert `chariox-href` in the viewer. Only an href attribute selector
// changes: text in strings and comments, other attributes' values and declarations stay as the page wrote them.
test('MP-10: an href value selector reads chariox-href; strings, comments, other attributes and declarations stay', () => {
  const css = 'a[href*="cookie" i] { color: red; } a:not([href^="#"]) b, a[ HREF $= ".pdf" ] { color: blue; } a[href] { color: green; } '
    + 'main { & a[href|="en"] { color: gray; } } '
    + '.label::after { content: "[href=help]"; } .q::before { content: \'[href^="#"]\'; } [data-example="[href=help]"] { color: red; } '
    + '/* a[href$=".zip"] */ .c { --x: [href=help]; grid-template-areas: "[href=x]"; } a[data-href="x"] { color: red; } [x\\[href="y"] { color: red; }';
  assert.equal(sanitizeMirrorCss(css, 'https://site.example/', () => null),
    'a[chariox-href*="cookie" i] { color: red; } a:not([chariox-href^="#"]) b, a[ chariox-href $= ".pdf" ] { color: blue; } a[href] { color: green; } '
    + 'main { & a[chariox-href|="en"] { color: gray; } } '
    + '.label::after { content: "[href=help]"; } .q::before { content: \'[href^="#"]\'; } [data-example="[href=help]"] { color: red; } '
    + '/* a[href$=".zip"] */ .c { --x: [href=help]; grid-template-areas: "[href=x]"; } a[data-href="x"] { color: red; } [x\\[href="y"] { color: red; }');
  assert.equal(sanitizeMirrorCss('color: red; --x: [href=help]', 'https://site.example/', () => null), 'color: red; --x: [href=help]', 'a style attribute has no selector');
});

// w3.org (browserfidelity r12): an element's src travels as a resource key, so a selector on its value reads `chariox-src`.
test('MP-10: a src value selector reads chariox-src; a presence test, strings, comments and declarations stay', () => {
  const css = '.head img[src*="logos/W3C"] { width: 120px; } img[ SRC ^= "/c/" ], img[src$=".svg" i]:not([src*="red"]) { width: 9px; } img[src] { width: 3px; } iframe[srcdoc="x"] { color: red; } '
    + '.a::after { content: "[src=x]"; } /* img[src*="y"] */ .c { --x: [src=help]; } img[data-src="x"] { color: red; } a[href*="x"] img[src="/e.png"] { color: blue; }';
  assert.equal(sanitizeMirrorCss(css, 'https://site.example/', () => null),
    '.head img[chariox-src*="logos/W3C"] { width: 120px; } img[ chariox-src ^= "/c/" ], img[chariox-src$=".svg" i]:not([chariox-src*="red"]) { width: 9px; } img[src] { width: 3px; } iframe[srcdoc="x"] { color: red; } '
    + '.a::after { content: "[src=x]"; } /* img[src*="y"] */ .c { --x: [src=help]; } img[data-src="x"] { color: red; } a[chariox-href*="x"] img[chariox-src="/e.png"] { color: blue; }');
});

// Owner rule (2026-10-09): no value scanning in page CSS; only Vault-filled
// plain text fields are masked (by node identity, in the observer).
test('MP-11: executable CSS is invalidated; page CSS text is not value-scanned', () => {
  const { resource } = keys();
  const out = sanitizeMirrorCss('@import url(a.css);\n.c{background:url(javascript:alert(1))}.d::before{content:"javascript:x"}\n.a{width:expression(alert(1));behavior:url(x.htc);-moz-binding:url(b.xml);} .b::after{content:"page-text"}\n@namespace svg url(http://www.w3.org/2000/svg);\n@namespace x url(https://evil.example/);',
    'https://site.example/', resource);
  assert.ok(!/@import|expression\s*\(|javascript:|-moz-binding|(^|[;{\s])behavior\s*:|evil/i.test(out), out);
  assert.ok(out.includes('content:"page-text"'), out);
  assert.ok(out.includes('@namespace svg "http://www.w3.org/2000/svg";'));
  assert.ok(onlyKernelUrls(out), out);
});

test('MP-11: resource bytes are typed by content, not by URL or header', () => {
  assert.equal(mirrorResourceType(Buffer.from('<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg"/>'), 'image'), 'image/svg+xml');
  assert.equal(mirrorResourceType(Buffer.from('<html><script>alert(1)</script>'), 'image'), null);
  assert.equal(mirrorResourceType(Buffer.from('wOF2' + '\0'.repeat(60)), 'font'), 'font/woff2');
  assert.equal(mirrorResourceType(Buffer.from('wOF2' + '\0'.repeat(60)), 'image'), null);
  assert.equal(mirrorResourceType(Buffer.from([137, 80, 78, 71, 13, 10, 26, 10, ...Array(16).fill(0)]), 'font'), null);
});

test('MP-10/MP-11: mirrorResourceType sniffs SVG prologs with >512B comments, post-DOCTYPE comments/PIs, and DTD subsets while rejecting non-SVG XML/HTML', () => {
  assert.equal(mirrorResourceType(Buffer.from(`<!-- ${'x'.repeat(1200)} --><svg/>`), 'image'), 'image/svg+xml');
  assert.equal(mirrorResourceType(Buffer.from('<?xml version="1.0"?><!DOCTYPE svg PUBLIC "-//W3C//DTD SVG 1.1//EN" "http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd"><!-- note --><?xml-stylesheet href="a.css"?><svg></svg>'), 'image'), 'image/svg+xml');
  assert.equal(mirrorResourceType(Buffer.from('<!DOCTYPE svg [ <!ENTITY a "1"> <!-- ]> --> ]><svg/>'), 'image'), 'image/svg+xml');
  assert.equal(mirrorResourceType(Buffer.from('<!DOCTYPE html><svg></svg>'), 'image'), null);
  assert.equal(mirrorResourceType(Buffer.from('<!DOCTYPE svg><!DOCTYPE svg><svg/>'), 'image'), null);
  assert.equal(mirrorResourceType(Buffer.from('<!-- unclosed <svg/>'), 'image'), null);
  assert.equal(mirrorResourceType(Buffer.from('<!DOCTYPE svg [ <!ENTITY a "1"><svg/>'), 'image'), null);
  assert.equal(mirrorResourceType(Buffer.from('<svgscript></svgscript>'), 'image'), null);
});

test('MP-10: compact wire records keep ids, parents, kinds and fields (fixture shared with the client decoder)', () => {
  const records = [
    { id: 'n1', parent: null, kind: 'document' },
    { id: 'n2', parent: 'n1', kind: 'element', tag: 'html', attrs: { lang: 'en' } },
    { id: 'n3', parent: 'n2', kind: 'element', tag: 'body' },
    { id: 'n5', parent: 'n3', kind: 'text', text: 'Hello' },
    { id: 'n6', parent: 'n3', kind: 'mask', tag: 'span', size: [10, 20], display: 'inline-block' },
    { id: 'n7', parent: 'n3', kind: 'element', tag: 'svg', ns: 'svg', attrs: { viewBox: '0 0 1 1' } },
    { id: 'n1000000001', parent: 'n3', kind: 'frame', tag: 'iframe' },
    { id: 'n1000000002', parent: 'n1000000001', kind: 'document', fragment: 'section' }, // protocol 503
  ];
  assert.deepEqual(encodeMirrorRecords(records, null), [[1, 0, 1], [1, 1, 'html', { lang: 'en' }], [1, 1, 'body'], [2, 1, 0, 'Hello'], [1, 2, 4, 0, { size: [10, 20], display: 'inline-block', tag: 'span' }], [1, 3, 'svg', { viewBox: '0 0 1 1' }, { ns: 'svg' }], [999999994, 4, 3, 0, { tag: 'iframe' }], [1, 1, 1, 0, { fragment: 'section' }]]);
  assert.deepEqual(encodeMirrorRecords([{ id: 'n9', parent: 'n3', kind: 'text', text: 'a' }, { id: 'n10', parent: 'n3', kind: 'element', tag: 'b' }], 'n3'), [[9, 0, 0, 'a'], [1, 0, 'b']]);
  assert.throws(() => encodeMirrorRecords([{ id: 'n9', parent: 'n4', kind: 'text', text: 'a' }], 'n3'), /unordered/);
});

test('MP-10: a repeated large stylesheet travels once per snapshot epoch', () => {
  const big = '.a{color:red}'.repeat(400), sent = new Set();
  const packet = { nodes: [{ id: 'n1', kind: 'element', tag: 'style', css: big }, { id: 'n2', kind: 'element', tag: 'style', css: big }, { id: 'n3', kind: 'shadow', adopted: [big, '.b{}'] }, { id: 'n4', kind: 'element', tag: 'style', css: '.small{}' }] };
  dedupeMirrorSheets(packet, sent);
  const digest = packet.nodes[0].css_ref;
  assert.match(digest, /^[a-f0-9]{24}$/);
  assert.deepEqual(Object.keys(packet.sheets), [digest]);
  assert.equal(packet.nodes[1].css_ref, digest); assert.deepEqual(packet.nodes[2].adopted, [{ ref: digest }, '.b{}']); assert.equal(packet.nodes[3].css, '.small{}');
  const next = { ops: [{ op: 'css', id: 'n5', css: big }] }; dedupeMirrorSheets(next, sent);
  assert.equal(next.sheets, undefined); assert.deepEqual(next.ops[0], { op: 'css', id: 'n5', css_ref: digest });
});

test('MP-10: opaque region area is clipped to the viewport for the 25% handoff budget', () => {
  assert.equal(regionArea([{ box: [0, 0, 640, 400] }],pageSize()), 256000);
  assert.equal(regionArea([{ box: [-100, 700, 400, 400] }],pageSize()), 300 * 100);
  assert.ok(regionArea([{ box: [0, 0, 1280, 300] }],pageSize()) > 0.25 * 1280 * 800);
  assert.ok(regionArea([{ box: [10, 10, 300, 168] }],pageSize()) < 0.25 * 1280 * 800);
});

test('MP-08/MP-10: an article lead video stays a region of the mirrored page; only a media-dominated viewport hands off', () => {
  // Real BBC article (c32l4ekpvzl8o, 1280x800): the lead video is 721x406 CSS px (29% of the viewport).
  assert.equal(regionOverBudget([{ box: [272, 141, 721, 406] }],pageSize()), false);
  assert.equal(regionOverBudget([{ box: [272, 141, 721, 406] }, { box: [957, 124, 300, 250] }],pageSize()), false);
  assert.equal(regionOverBudget([{ box: [0, 0, 1280, 800] }],pageSize()), true);
  assert.equal(regionOverBudget([{ box: [0, 0, 1280, 480] }, { box: [0, 480, 1280, 40] }],pageSize()), true);
});

test('MP-08/MP-10: a credit replayed after a reconnect gets its original packet, not a new sequence', async () => {
  const mirror = new Mirror2({ host: {} }), stream = { chain: Promise.resolve(), issued: 0 };
  let runs = 0; mirror.packet = async () => ({ sequence: ++stream.issued, run: ++runs });
  const first = await mirror.next(stream, { command_id: 'c1', after_sequence: 3, wait_ms: 0 }, 'scope');
  const replay = await mirror.next(stream, { command_id: 'c1', after_sequence: 3, wait_ms: 0 }, 'scope');
  const other = await mirror.next(stream, { command_id: 'c2', after_sequence: 4, wait_ms: 0 }, 'scope');
  assert.deepEqual([first, replay, other.sequence, runs], [first, first, 2, 2]);
});

test('MP-08/MP-10: an idle viewer may park one credit for ten seconds, no longer', async () => {
  const mirror = new Mirror2({ host: {} }), stream = { chain: Promise.resolve(), issued: 0 }, waits = [];
  mirror.packet = async (s, command, scope, signal, deadline) => { waits.push(deadline - Date.now()); return { sequence: ++stream.issued }; };
  await mirror.next(stream, { command_id: 'idle', after_sequence: 1, wait_ms: 10_000 }, 'scope');
  assert.ok(waits[0] > 9_000 && waits[0] <= 10_000, `the credit waits for its whole period: ${waits}`);
  await assert.rejects(mirror.next(stream, { command_id: 'long', after_sequence: 2, wait_ms: 10_001 }, 'scope'), /invalid mirror wait/);
});

test('BROWSER-UX-05: the first packet is built at registration; the first credit takes it without a second build', async () => {
  const mirror = new Mirror2({ host: {} }), stream = { id: 's1', chain: Promise.resolve(), issued: 0 }, built = [];
  mirror.packet = async (s, command) => { built.push(command.after_sequence); await new Promise(resolve => setTimeout(resolve, 20)); return { sequence: ++stream.issued }; };
  mirror.begin(stream, 'scope', 7);
  await new Promise(resolve => setTimeout(resolve, 5));
  assert.deepEqual(built, [0], 'building started at registration, before any credit');
  const first = await mirror.next(stream, { command_id: 'c1', after_sequence: 0, wait_ms: 0 }, 'scope');
  assert.equal(first.sequence, 1);
  assert.deepEqual(built, [0], 'the credit reused the early packet');
  const second = await mirror.next(stream, { command_id: 'c2', after_sequence: 1, wait_ms: 0 }, 'scope');
  assert.deepEqual([second.sequence, built], [2, [0, 1]]);
});

test('BROWSER-UX-05: a failed early packet leaves the first credit to build its own; a resend is never answered by it', async () => {
  const mirror = new Mirror2({ host: {} }), stream = { id: 's1', chain: Promise.resolve(), issued: 0 };
  let runs = 0; mirror.packet = async () => { if (++runs === 1) throw new Error('early failed'); return { sequence: ++stream.issued, run: runs }; };
  mirror.begin(stream, 'scope', 7);
  await new Promise(resolve => setTimeout(resolve, 5));
  assert.equal((await mirror.next(stream, { command_id: 'c1', after_sequence: 0, wait_ms: 0 }, 'scope')).run, 2);
  const early = new Mirror2({ host: {} }), other = { id: 's2', chain: Promise.resolve(), issued: 0 };
  early.packet = async (s, command) => ({ sequence: ++other.issued, after: command.after_sequence, resend: command.resend });
  early.begin(other, 'scope', 7);
  const resent = await early.next(other, { command_id: 'r1', after_sequence: 2, resend: true, wait_ms: 0 }, 'scope');
  assert.equal(resent.resend, true)
});

test('MP-10: queued credits wait one period each after their predecessor (one heartbeat per wait, capped from arrival)', async t => {
  // Row 2022: the clock moves only when a credit waits, so a busy machine cannot change the numbers.
  t.mock.timers.enable({ apis: ['Date'], now: 1_000_000 });
  const mirror = new Mirror2({ host: {} }), stream = { chain: Promise.resolve(), issued: 0 }, waits = [];
  mirror.packet = async (s, command, scope, signal, deadline) => {
    waits.push(deadline - Date.now());
    await new Promise(setImmediate); // a credit that does not queue behind its predecessor would start here
    t.mock.timers.setTime(Math.max(Date.now(), deadline));
    return { sequence: ++stream.issued };
  };
  await Promise.all([1, 2, 3, 4].map(n => mirror.next(stream, { command_id: `c${n}`, after_sequence: 1, wait_ms: 100 }, 'scope')));
  assert.deepEqual(waits, [100, 100, 100, 0], 'each wait starts when its predecessor is answered; the fourth credit is bounded at 3 waits from its arrival');
  assert.equal(Date.now(), 1_000_300);
});

test('MP-10: resources travel in 4-aligned slices within the packet budget (24 KB during input, 256 KB when quiet) and reassemble exactly', async () => {
  const png = size => Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), Buffer.alloc(size - 8, 7)]);
  const bodies = { 'https://x/a.png': png(150_000), 'https://x/b.png': png(150_000), 'https://x/big.png': png(400_000) };
  const world = { connection: { send: async (method, params) => method === 'Page.getResourceTree' ? { frameTree: { frame: { id: 'f' }, resources: Object.keys(bodies).map(url => ({ url })) } } : { base64Encoded: true, content: bodies[params.url].toString('base64') } }, sessionId: 's', ref: 'm', frame: { id: 'f' } };
  const mirror = new Mirror2({ host: {} });
  mirror.evaluate = async (w, expression) => expression.includes('nearImages') ? { near: [], all: [] } : expression.includes('loadedCount') ? 3 : ['r1', 'r2', 'r3'];
  const stream = { resources: new Map(), frameSlots: new Map(), movedAt: 0, inputAt: Date.now() };
  mirror.register(stream, { resources: [{ key: 'r1', url: 'https://x/a.png', kind: 'image' }, { key: 'r2', url: 'https://x/b.png', kind: 'image' }, { key: 'r3', url: 'https://x/big.png', kind: 'image' }] });
  const packets = [], whole = new Map();
  for (let i = 0; i < 40 && [...stream.resources.values()].some(entry => !entry.sent); i++) {
    if (i === 3) stream.inputAt = Date.now() - 2000;
    const packet = await mirror.materialize(world, stream, null);
    packets.push({ input: i < 3, bytes: packet.reduce((n, r) => n + r.data_base64.length, 0) });
    for (const r of packet) {
      if (r.total === undefined) { whole.set(r.key, r.data_base64); continue; }
      assert.equal(r.offset % 4, 0); assert.equal(r.offset, (whole.get(r.key) ?? '').length, 'slices arrive in order');
      whole.set(r.key, (whole.get(r.key) ?? '') + r.data_base64);
    }
  }
  assert.ok(packets.filter(p => p.input).every(p => p.bytes <= 24 * 1024 && p.bytes > 0), JSON.stringify(packets));
  assert.ok(packets.filter(p => !p.input).some(p => p.bytes > 64 * 1024), 'quiet backfill uses full 256 KB packet budget');
  assert.ok(packets.every(p => p.bytes <= 256 * 1024), JSON.stringify(packets));
  for (const [key, url] of [['r1', 'https://x/a.png'], ['r2', 'https://x/b.png'], ['r3', 'https://x/big.png']]) assert.equal(whole.get(key), bodies[url].toString('base64'), key);
});

// browserfidelity r12 (angular.dev): a data: URL decodes as the browser decodes it (Fetch's percent-decode, without the fragment),
// so an SVG mask holding `width='100%'` reaches the viewer; the URLs are the observer's (`new URL(raw).href`).
test('MP-10: a data: resource travels as the bytes the browser decodes from it (a bare %, %XX bytes, no fragment, base64)', async () => {
  const raw = [
    "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='10' height='10'><rect width='100%' height='100%'/></svg>",
    "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg'><defs><pattern id='p'/></defs><rect width='100%' fill='url(%23p)'/></svg>",
    "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg'><rect fill='url(#p)'/></svg>",
    "data:image/svg+xml;charset=utf-8,<svg xmlns='http://www.w3.org/2000/svg'><text>%E2%9C%93 \u2713 50%25</text></svg>",
    'data:image/svg+xml;base64,PHN2ZyB4bWxucz0naHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmcnLz4=#frag',
  ].map(url => new URL(url).href);
  const mirror = new Mirror2({ host: {} }), world = { connection: { send: async () => { throw new Error('a data: URL is never fetched'); } }, sessionId: 's', ref: 'm', frame: { id: 'f' } };
  mirror.evaluate = async (w, expression) => expression.includes('nearImages') ? { near: [], all: [] } : expression.includes('loadedCount') ? 1 : [];
  const stream = { resources: new Map(), frameSlots: new Map(), movedAt: 0, inputAt: 0 };
  mirror.register(stream, { resources: raw.map((url, i) => ({ key: `r${i + 1}`, url, kind: 'image' })) });
  const delivered = new Map();
  for (let i = 0; i < 5 && delivered.size < raw.length; i++) for (const r of await mirror.materialize(world, stream, null)) delivered.set(r.key, r.data_base64);
  for (const [i, url] of raw.entries()) {
    const browser = Buffer.from(await (await fetch(url)).arrayBuffer()).toString('base64');
    assert.equal(delivered.get(`r${i + 1}`), browser, `${url.slice(0, 90)}: the browser's bytes`);
  }
});

test('MP-10: while the view moves a large near image travels as a preview, even mid-slices; its exact slices continue once settled', async () => {
  const png = Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), Buffer.alloc(400_000 - 8, 7)]);
  const world = { connection: { send: async method => method === 'Page.getResourceTree' ? { frameTree: { frame: { id: 'f' }, resources: [{ url: 'https://x/big.png' }] } } : { base64Encoded: true, content: png.toString('base64') } }, sessionId: 's', ref: 'm', frame: { id: 'f' } };
  const mirror = new Mirror2({ host: {} });
  mirror.evaluate = async (w, expression) => expression.includes('nearImages') ? { near: [['r1', 250, 300]], all: ['r1'] } : expression.includes('loadedCount') ? 1 : expression.includes('preview(') ? '<svg xmlns="http://www.w3.org/2000/svg"/>' : ['r1'];
  // Typing (recent input, view still): the first exact slice travels.
  const stream = { resources: new Map(), frameSlots: new Map(), movedAt: 0, inputAt: Date.now(), issued: 0 };
  mirror.register(stream, { resources: [{ key: 'r1', url: 'https://x/big.png', kind: 'image' }] });
  assert.deepEqual((await mirror.materialize(world, stream, null)).map(r => [r.key, r.mime_type, r.offset]), [['r1', 'image/png', 0]]);
  stream.movedAt = Date.now(); stream.issued++;
  assert.deepEqual((await mirror.materialize(world, stream, null)).map(r => [r.key, r.mime_type]), [['r1', 'image/svg+xml']], 'MP-10: preview while moving');
  stream.issued++;
  assert.deepEqual(await mirror.materialize(world, stream, null), [], 'MP-10: no exact bytes while moving');
  stream.movedAt = stream.inputAt = Date.now() - 2000; stream.issued++;
  assert.deepEqual((await mirror.materialize(world, stream, null)).map(r => [r.key, r.mime_type, r.offset > 0]), [['r1', 'image/png', true]], 'MP-10: exact slices continue once quiet');
});

test('MP-10: protocol 489 bodies from 512 bytes deflate in the subscription context; echoes stay plain; a reset starts a fresh context', async () => {
  const mirror = new Mirror2({ host: {} }), stream = {}, rows = Array.from({ length: 8 }, (_, i) => [1, 1, 'a', { class: 'suggestion-link', href: '#' }, { title: `Suggestion ${i}` }]);
  const echo = { wire: 2, sequence: 2, ops: [{ op: 'form', id: 'n9', form: { value: 'a', selection_start: 1, selection_end: 1 } }] };
  assert.deepEqual(await mirror.encode(stream, echo), echo, 'MP-10: an echo travels plain, outside the context');
  const big = sequence => ({ wire: 2, sequence, ops: [{ op: 'children', id: 'n9', children: ['n10'], nodes: rows }], resources: [{ key: 'r1', data_base64: 'AAAA' }] });
  const first = await mirror.encode(stream, big(3)), second = await mirror.encode(stream, big(4));
  assert.deepEqual(Object.keys(first), ['wire', 'sequence', 'encoding', 'packet_bytes', 'packet_base64', 'resources']);
  assert.deepEqual(first.resources, [{ key: 'r1', data_base64: 'AAAA' }]);
  assert.ok(second.packet_base64.length < first.packet_base64.length / 3, `${second.packet_base64.length} vs ${first.packet_base64.length}`);
  // The viewer's in-order inflation of the concatenated flushes reproduces each body.
  const inflated = inflateRawSync(Buffer.concat([Buffer.from(first.packet_base64, 'base64'), Buffer.from(second.packet_base64, 'base64')]), { finishFlush: zlib.Z_SYNC_FLUSH }).toString();
  const { resources: _r, ...body3 } = big(3), { resources: _s, ...body4 } = big(4);
  assert.equal(inflated, JSON.stringify(body3) + JSON.stringify(body4));
  const reset = await mirror.encode(stream, { ...big(5), reset: true, subscription_id: 's' });
  assert.equal(reset.reset, true);
  assert.equal(inflateRawSync(Buffer.from(reset.packet_base64, 'base64'), { finishFlush: zlib.Z_SYNC_FLUSH }).toString(), JSON.stringify({ wire: 2, sequence: 5, ops: big(5).ops, reset: true, subscription_id: 's' }), 'MP-10: a reset packet inflates on its own');
  mirror.dispose({ ...stream, frames: new Map() }); stream.deflate?.close();
});

test('MP-08/MP-10/MP-11 compression spans cover only compressed packets and retain exact Unicode bodies', async () => {
  const samples = [], mirror = new Mirror2({ host: { timing: (stage, started) => samples.push({ stage, started }) } }), stream = {};
  const small = { wire: 2, sequence: 1, ops: [] };
  const body = sequence => ({ wire: 2, sequence, ops: [{ op: 'text', id: 'n2', text: 'HTML λ🙂'.repeat(4096) }] });
  try {
    assert.deepEqual(await mirror.encode(stream, small), small);
    assert.equal(samples.length, 0, 'plain input echoes do not report compression work');
    const packets = [await mirror.encode(stream, body(2)), await mirror.encode(stream, body(3))];
    const decoded = inflateRawSync(Buffer.concat(packets.map(p => Buffer.from(p.packet_base64, 'base64'))), { finishFlush: zlib.Z_SYNC_FLUSH });
    assert.equal(decoded.toString(), JSON.stringify(body(2)) + JSON.stringify(body(3)));
    assert.equal(samples.length, 2);
    for (const sample of samples) { assert.equal(sample.stage, 'mirror2_deflate'); assert(Number.isFinite(sample.started) && sample.started > 0); }
  } finally { stream.deflate?.close(); }
});

test("MP-10: review #941-4 leading @import rules keep their layer/supports/media conditions; later or brace-bearing ones are skipped", () => {
  const text = '@charset "utf-8";/* c */@layer a, b;@import url("../a.css") screen;\n@import "b.css" layer(x) supports(not (display: grid)) print and (min-width: 10px);@import url(c.css) layer;@import url(d.css) screen{} x;.y{}@import url(e.css);';
  assert.deepEqual(cssImports(text), { layers: "@layer a, b;", imports: [
    { url: "../a.css", open: "@media screen{", close: "}" },
    { url: "b.css", open: "@layer x{@supports (not (display: grid)){@media print and (min-width: 10px){", close: "}}}" },
    { url: "c.css", open: "@layer {", close: "}" },
  ] });
  // Review #941-4: only leading layer statements precede imports; Chrome ignores an @import after a later one.
  assert.deepEqual(cssImports('/* @layer z; */@layer a;\n@layer b, c;@import "x.css" layer(c);@layer d;@import "y.css";'), { layers: "@layer a;@layer b, c;", imports: [{ url: "x.css", open: "@layer c{", close: "}" }] });
  // Row 1449: minified @charset/@import strings and tightly packed layer()/supports()/(media) conditions.
  assert.deepEqual(
    cssImports('@charset"utf-8";@layer base;@import"a.css"layer(base)supports(display:grid)(min-width:1px);@import\'b.css\'supports(content:")")screen;@import/*c*/url(c.css)layer(x)print;'),
    {
      layers: '@layer base;',
      imports: [
        { url: 'a.css', open: '@layer base{@supports (display:grid){@media (min-width:1px){', close: '}}}' },
        { url: 'b.css', open: '@supports (content:")"){@media screen{', close: '}}' },
        { url: 'c.css', open: '@layer x{@media print{', close: '}}' },
      ],
    },
  );
  assert.deepEqual(cssImports('@importurl("bad.css");'), { layers: '', imports: [] });
});

// Audit 2026-10-10 step 5: a child frame's delta is rebased by schema, field by field; an unnamed field is refused.
test('MP-11: every field of a child-frame delta is rebased into the frame slot; unnamed delta, op and record fields are refused', async () => {
  const frames = await import('./kernel-browser-mirror2-frames.mjs');
  const slot = 2, n = local => `n${2e9 + local}`, r = local => `r${2e6 + local}`;
  assert.equal(typeof frames.rebaseDelta, 'function', 'MP-11: a schema-driven delta rebase exists');
  const record = { id: 'n7', parent: 'n6', kind: 'element', tag: 'div', attrs: { class: 'x', style: 'background:url("mr:r3")' }, res: 'r4', form: { value: 'v' }, scroll: [0, 1], state: { modal: true } };
  const delta = { ops: [{ op: 'children', id: 'n6', children: ['n7'], nodes: [record] }, { op: 'attr', id: 'n7', name: 'style', value: 'color:red;background:url("mr:r5")' }, { op: 'text', id: 'n8', text: 't' },
    { op: 'css', id: 'n9', css: 'a{background:url("mr:r6")}' }, { op: 'adopted', id: 'n1', sheets: ['b{background:url("mr:r7")}'] }, { op: 'form', id: 'n7', form: { value: 'w' } }, { op: 'scroll', id: 'n7', scroll: [1, 2] },
    { op: 'size', id: 'n7', size: [3, 4] }, { op: 'res', id: 'n7', res: 'r8' }, { op: 'res', id: 'n7', res: null }, { op: 'state', id: 'n7', state: { popover_open: true } }],
    changed: ['n8'], resources: [{ key: 'r9', url: 'https://x/a.png', kind: 'image' }], sheets: [{ id: 'n9', url: 'https://x/a.css' }], scroll: [0, 5], focused: 'n7',
    selection: { anchor_id: 'n8', anchor_offset: 0, focus_id: 'n8', focus_offset: 1 }, fragment: 'top', revision: 3, snapshot_complete: true, font_failures:['a'.repeat(64)] };
  const out = frames.rebaseDelta(delta, slot);
  assert.equal(out.snapshot_complete, true, 'child completion is a scalar, never a parent completion override');
  assert.deepEqual(out.font_failures,['a'.repeat(64)],'font descriptors are hashes, never rebased as node or resource ids');
  assert.deepEqual(frames.rebaseOp({op:'fonts',id:'n1',required:['a'.repeat(64)]},slot),{op:'fonts',id:n(1),required:['a'.repeat(64)]});
  assert.deepEqual(frames.rebaseOp({op:'fonts',id:'n1',required:null},slot),{op:'fonts',id:n(1),required:null});
  assert.deepEqual(frames.rebaseOp({op:'fonts',id:'n1',required:[],absent:['x']},slot),{op:'fonts',id:n(1),required:[],absent:['x']});
  assert.deepEqual(out.ops[0], { op: 'children', id: n(6), children: [n(7)], nodes: [{ ...record, id: n(7), parent: n(6), attrs: { class: 'x', style: `background:url("mr:${r(3)}")` }, res: r(4) }] });
  assert.deepEqual(out.ops.slice(1).map(op => op.id), [n(7), n(8), n(9), n(1), n(7), n(7), n(7), n(7), n(7), n(7)]);
  assert.match(JSON.stringify(out.ops), new RegExp(`mr:${r(5)}.*mr:${r(6)}.*mr:${r(7)}.*"res":"${r(8)}".*"res":null`));
  assert.deepEqual([out.changed, out.resources[0].key, out.resources[0].slot, out.focused, out.selection.anchor_id, out.selection.focus_id, out.sheets, out.scroll], [[n(8)], r(9), slot, n(7), n(8), n(8), delta.sheets, [0, 5]]);
  assert.throws(() => frames.rebaseDelta({ ...delta, target_id: 'n3' }, slot), /unrebased mirror delta field/);
  assert.throws(() => frames.rebaseOp({ op: 'attr', id: 'n3', name: 'x', value: 'y', owner_id: 'n4' }, slot), /unrebased mirror op field/);
  assert.throws(() => frames.rebaseOp({ op: 'focus_ring', id: 'n3' }, slot), /unrebased mirror op/);
  assert.throws(() => frames.rebaseRecord({ ...record, label_for: 'n3' }, slot), /unrebased mirror record field/);
  // Protocol 981: a child frame document's HTML mode travels as the child named it.
  assert.deepEqual(frames.rebaseRecord({ id: 'n1', parent: 'n0', kind: 'document', document_mode: 'quirks' }, slot), { id: n(1), parent: n(0), kind: 'document', document_mode: 'quirks' });
});

test('MP-08: a page without opaque regions (and no attached frame) places no tiles without evaluating in the page', async () => {
  const mirror = new Mirror2({ host: { pageSize, scales: new Map() } }), calls = [];
  mirror.evaluate = async (world, expression) => { calls.push(expression); return []; };
  mirror.frames = { opaqueBoxes: async () => [] };
  const stream = { frames: new Map(), tileKeys: 'n9', tilesAt: 0 }, world = { ref: 'm' };
  assert.deepEqual(await mirror.tiles(world, { tab_id: 't' }, stream, false, false, true), []);
  assert.deepEqual([calls, stream.tileKeys], [[], ''], 'MP-08: a DOM echo does not wait for an evaluation in the page');
  await mirror.tiles(world, { tab_id: 't' }, stream, false, false, false);
  assert.deepEqual(calls, ['m.opaqueBoxes()'], 'MP-10: opaque regions are still measured for the 25% budget');
  stream.frames.set('n5', {}); calls.length = 0;
  await mirror.tiles(world, { tab_id: 't' }, stream, false, false, true);
  assert.deepEqual(calls, ['m.opaqueBoxes()'], 'MP-10: an attached child frame may hold opaque regions');
});

test('MP-08/MP-11: a DOM echo is fenced by the page session\'s navigation events; any other answer asks the renderer (and a moved document is refused)', async () => {
  const run = async cached => {
    const frameTrees = [], tab = { tab_id: 't', target_id: 'T', document_id: 'D1' }, stream = { tab_id: 't', issued: 1, document_id: 'D1', policy: 'p', fallback: null, header: {}, resources: new Map(), attrSequence: new Map(), ownScrolls: new Map(), frames: new Map(), frameSlots: new Map(), frameSlot: 0, tileKeys: '' };
    const connection = { send: async method => { if (method === 'Page.getFrameTree') { frameTrees.push(method); return { frameTree: { frame: { loaderId: 'D2' } } }; } return {}; } };
    const host = { protection: 'p', generation: 1, pageSize, scales: new Map(), displayTarget: async () => tab, browser: { documentIdsByTarget: new Map([['T', cached]]) } };
    const mirror = new Mirror2({ host, require: () => stream, assertWebTab: () => {}, streams: new Map([['s', stream]]) });
    mirror.world = async () => ({ connection, sessionId: 'S', ref: 'm' });
    mirror.evaluate = async () => ({ ops: [{ op: 'text', id: 'n5', text: 'menu' }], changed: [], resources: [], sheets: [], scroll: [0, 0], focused: null, selection: null, fragment: null, opaque: false, pressed: 0 });
    mirror.frames = { drain: async () => ({ ops: [], resources: [], changed: [] }), project: (_, source) => source };
    return { frameTrees, packet: await mirror.packet(stream, { subscription_id: 's', generation: 1, after_sequence: 1 }, 'scope').catch(error => error) };
  };
  const fresh = await run('D1');
  assert.deepEqual([fresh.frameTrees, fresh.packet.ops], [[], [{ op: 'text', id: 'n5', text: 'menu' }]], 'MP-08: no renderer round trip ahead of the echo');
  const moved = await run('D2');
  assert.deepEqual([moved.frameTrees.length, moved.packet.code], [0, 'stale_document_reference'], 'MP-11: the committed navigation event refuses before renderer discovery');
  const unknown = await run(undefined);
  assert.deepEqual([unknown.frameTrees.length, unknown.packet.code], [1, 'stale_document_reference']);
});

// UX-first (r72): a viewer scrolled ahead of the native page (smooth scrolling still animating) makes the point
// briefly fall outside the native viewport. The click waits a moment for it instead of being refused.
test('MP-10: a mirror click whose point is outside the native viewport is retried and revealed, not refused at once', async () => {
  const policy = {}, world = { contextId: 7, sessionId: 's', frame: { id: 'f', loaderId: 'doc' }, ref: 'm' };
  const connection = { isOpen: () => true, send: async () => ({ frameTree: { frame: { loaderId: 'doc' } } }) };
  world.connection = connection;
  const tab = { tab_id: 't', target_id: 'target', document_id: 'doc' };
  const stream = { id: 's', world, tab_id: 't', document_id: 'doc', policy, issued: 1, resetAt: 1, attrSequence: new Map(), frameSlots: new Map(), ownScrolls: new Map() };
  const mirror = new Mirror2({ host: { generation: 1, protection: policy, browser: { connection } }, assertWebTab() {}, require: () => stream });
  let attempts = 0, offscreen = 2;
  mirror.evaluate = async (_world, expr) => {
    if (!expr.includes('.point(')) return true;
    attempts++; if (offscreen-- > 0) throw Object.assign(new Error('MP-11: mirror observation unavailable'), { mirrorReason: 'offscreen_node' });
    return { x: 10, y: 20 };
  };
  const input = { subscription_id: 's', sequence: 1, action: { kind: 'click', node_id: 'n1', x: 1, y: 1 } };
  const resolved = await mirror.resolveInput(stream, tab, input, 'scope');
  assert.deepEqual(resolved.input, { kind: 'click', x: 10, y: 20 }); assert.equal(attempts, 3);
  offscreen = 99; attempts = 0;
  await assert.rejects(mirror.resolveInput(stream, tab, input, 'scope'), { mirrorReason: 'offscreen_node' });
  assert.equal(attempts, 5, 'a point that stays outside is retried, the native page scrolled to the node once, then refused');
});

// MP-08/MP-10/MP-11: the applied snapshot already owns an isolated world. A
// click reuses that document binding, but still queries the document and live
// hit target immediately before dispatch (including after focus emulation).
test('MP-08/MP-10/MP-11: mirror input reuses the snapshot world and keeps the final document/hit fence', async () => {
  const calls = [], policy = {}, world = { contextId: 7, sessionId: 's', frame: { id: 'f', loaderId: 'doc' }, ref: 'm' };
  let loader = 'doc', resolutions = 0;
  const connection = { isOpen: () => true, send: async method => { calls.push(method); return { frameTree: { frame: { loaderId: loader } } }; } };
  world.connection = connection;
  const tab = { tab_id: 't', target_id: 'target', document_id: 'doc' };
  const stream = { id: 's', world, tab_id: 't', document_id: 'doc', policy, issued: 1, resetAt: 1, attrSequence: new Map(), frameSlots: new Map() };
  const host = { generation: 1, protection: policy, browser: { connection } };
  const mirror = new Mirror2({ host, assertWebTab() {}, require: () => stream });
  mirror.world = async () => { resolutions++; return world; };
  mirror.evaluate = async (_world, expr) => { calls.push(expr); return expr.includes('.point(') ? { x: 10, y: 20 } : true; };
  const input = { subscription_id: 's', sequence: 1, action: { kind: 'click', node_id: 'n1', x: 1, y: 1 } };
  const resolved = await mirror.resolveInput(stream, tab, input, 'scope');
  assert.equal(resolutions, 0, 'a second target/world lookup is unnecessary before the final live fence');
  calls.length = 0;
  await resolved.guard();
  assert.equal(calls[0], 'Page.getFrameTree'); assert.match(calls[1], /hitCheck/);
  const stale = await mirror.resolveInput(stream, tab, input, 'scope');
  loader = 'new'; calls.length = 0;
  await assert.rejects(stale.guard(), { code: 'stale_document_reference' });
  assert.deepEqual(calls, ['Page.getFrameTree'], 'navigation is refused before the hit check or any physical input');
  loader = 'doc';
  for (const cache of [null, { ...world, frame: { loaderId: 'old' } }, { ...world, connection: {} }]) {
    stream.world = cache;
    const before = resolutions;
    await mirror.resolveInput(stream, tab, input, 'scope');
    assert.equal(resolutions, before + 1, 'a missing, navigated or foreign-connection cache resolves afresh');
  }
});

// MP-08/MP-10/MP-11: the next credit re-arms its long poll without renderer round trips while the page
// session's navigation events show the same document; any other answer resolves the target and world afresh.
test('MP-08/MP-10/MP-11: a packet on an unchanged document reuses its world; a navigated, re-attached or closed session resolves afresh', async () => {
  const run = async ({ document = 'D1', session = 'S', open = true, generation = 1 } = {}) => {
    const calls = [], tab = { tab_id: 't', target_id: 'T', document_id: 'D1' };
    const connection = { isOpen: () => open, send: async method => { calls.push(method); return { frameTree: { frame: { loaderId: 'D1' } } }; } };
    const world = { connection, sessionId: 'S', frame: { loaderId: 'D1' }, ref: 'm' };
    const stream = { tab_id: 't', world, issued: 1, document_id: 'D1', policy: 'p', fallback: null, header: {}, resources: new Map(), attrSequence: new Map(), ownScrolls: new Map(), frames: new Map(), frameSlots: new Map(), frameSlot: 0, tileKeys: '' };
    const host = { protection: 'p', generation: 1, pageSize, scales: new Map(), tabs: new Map([['t', tab]]), displayTarget: async () => { calls.push('displayTarget'); return tab; },
      browser: { connection, documentIdsByTarget: new Map([['T', document]]), sessionsByTarget: new Map([['T', session]]) } };
    const mirror = new Mirror2({ host, require: () => stream, assertWebTab: () => {}, streams: new Map([['s', stream]]) });
    mirror.world = async () => { calls.push('world'); return world; };
    mirror.evaluate = async (_world, expression) => { calls.push(expression); return { ops: [{ op: 'text', id: 'n5', text: 'menu' }], changed: [], resources: [], sheets: [], scroll: [0, 0], focused: null, selection: null, fragment: null, opaque: false, pressed: 0 }; };
    mirror.frames = { drain: async () => ({ ops: [], resources: [], changed: [] }), project: (_, source) => source };
    await mirror.packet(stream, { subscription_id: 's', generation, after_sequence: 1 }, 'scope').catch(() => {});
    const drain = calls.indexOf('m.drain()'); return drain < 0 ? calls : calls.slice(0, drain);
  };
  assert.deepEqual(await run(), [], 'MP-08: no target or frame round trip before the drain');
  for (const changed of [{ document: 'D2' }, { document: null }, { session: 'S2' }, { open: false }, { generation: 2 }])
    assert.deepEqual(await run(changed), ['displayTarget', 'world'], `MP-11: ${JSON.stringify(changed)} resolves afresh`);
});

// Row 448 + Row 2961: an over-budget opaque region still refreshes cleanly until a live region display
// has presented its first frame, and once refreshed (or presented) is not due again at every credit.
test('row 448: a headed page whose opaque regions are over the budget is not due again at every credit', async () => {
  for (const display of [':1', undefined]) {
    const mirror = new Mirror2({ host: { pageSize, scales: new Map(), chromium: { display } } }), calls = [];
    mirror.evaluate = async (_world, expression) => {
      calls.push(expression);
      if (expression.includes('opaqueBoxes')) return [{ id: 'n4', box: [0, 0, 1280, 800] }];
      if (expression.includes('elementPixels')) return { x: 0, y: 0, width: 1280, height: 800, data_base64: 'AAAA', opaque: true };
      return null;
    };
    mirror.frames = { opaqueBoxes: async () => [] };
    const stream = { frames: new Map(), tileKeys: '', tilesAt: 0, inputAt: 0 }, world = { ref: 'm' };
    const tiles = await mirror.tiles(world, { tab_id: 't' }, stream, false, true, false);
    assert.equal(tiles.length, 1, `${display ? 'headed' : 'headless'}: unbacked region gets a still before a live display presents`);
    assert.equal(stream.tileKeys, 'n4');
    assert.equal(mirror.tilesDue(stream), false, `${display ? 'headed' : 'headless'}: the refresh is done until TILE_REFRESH_MS`);
    if (display) {
      mirror.regions = { hasPresentedDisplay: (_s, id) => id === 'n4' };
      stream.tilesAt = Date.now() - 5000;
      assert.equal(mirror.tilesDue(stream), false, 'once a live region display has presented, stills are no longer due');
    }
  }
});

// MP-08/MP-10: an echo right after viewer input does not wait for the page to measure opaque regions; the next
// quiet packet measures them (and the 25% budget), even on a page that had none.
test('MP-08/MP-10: opaque regions are measured by the next quiet packet, not by an echo after input', async () => {
  const mirror = new Mirror2({ host: { pageSize, scales: new Map() } }), calls = [];
  mirror.evaluate = async (_world, expression) => { calls.push(expression); return []; };
  mirror.frames = { opaqueBoxes: async () => [] };
  const stream = { frames: new Map(), tileKeys: '', tilesAt: 0, inputAt: Date.now() }, world = { ref: 'm' };
  assert.deepEqual(await mirror.tiles(world, { tab_id: 't' }, stream, false, false, false), []);
  assert.deepEqual(calls, [], 'MP-08: the echo leaves without an evaluation in the page');
  stream.inputAt = Date.now() - 2000;
  assert.equal(mirror.tilesDue(stream), true, 'MP-10: the skipped measurement is due once input is quiet');
  await mirror.tiles(world, { tab_id: 't' }, stream, false, true, false);
  assert.deepEqual([calls, mirror.tilesDue(stream)], [['m.opaqueBoxes()'], false]);
  stream.inputAt = Date.now(); calls.length = 0;
  await mirror.tiles(world, { tab_id: 't' }, stream, true, true, false);
  assert.deepEqual(calls, ['m.opaqueBoxes()'], 'MP-10: a reset always measures');
});

// Row 1100: an unbacked opaque canvas (no active region video display) must refresh promptly after
// viewer input without waiting out QUIET_MS (1000 ms) or TILE_REFRESH_MS (1000 ms).
test('row 1100: an unbacked opaque canvas refreshes promptly after viewer input without waiting out QUIET_MS or TILE_REFRESH_MS', async () => {
  const mirror = new Mirror2({ host: { pageSize, scales: new Map() } }), calls = [];
  let activeDisplay = false;
  mirror.regions = { hasActiveDisplay: () => activeDisplay };
  const png1 = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=', 'base64').toString('base64');
  mirror.evaluate = async (_world, expression) => {
    calls.push(expression);
    if (expression.includes('opaqueBoxes')) return [{ id: 'n4', box: [0, 0, 640, 360] }];
    if (expression.includes('elementPixels')) return { x: 0, y: 0, width: 640, height: 360, data_base64: png1, opaque: true };
    return {};
  };
  mirror.frames = { opaqueBoxes: async () => [] };
  const now = Date.now();
  const header = { snapshot_complete: 'true', font_failures: '[]', scroll: '[0,0]', focused: 'null', focus_visible: 'false', selection: 'null', fragment: 'null', page_wheel: 'false', media_playing: 'false' };
  const emptySource = { ops: [], sheets: [], snapshot_complete: true, font_failures: [], scroll: [0, 0], focused: null, focus_visible: false, selection: null, fragment: null };
  const stream = { frames: new Map(), ownScrolls: new Map(), header, sentScroll: [0, 0], tileKeys: 'n4', tilesAt: now, inputAt: now - 40, tilesDirtyAt: now - 40, tilesInputAt: 0, world: { ref: 'm' } };
  const world = { ref: 'm' };
  assert.equal(mirror.inputTilesDue(stream), true, 'unbacked canvas with input > 24 ms ago is due immediately');
  assert.equal(mirror.empty(stream, emptySource), false, 'long poll exits promptly instead of sleeping 500 ms');
  const out = await mirror.tiles(world, { tab_id: 't' }, stream, false, true, false, true);
  assert.equal(out.length, 1, 'captures the unbacked canvas still despite recent input and recent tilesAt');
  assert.equal(out[0].node_id, 'n4');
  assert.equal(stream.tilesInputAt, stream.inputAt, 'marks this input as served so the next credit does not spin');
  assert.equal(mirror.inputTilesDue(stream), false, 'no duplicate capture until a new input arrives');
  // A parked waitDrain must be woken ~24 ms after a new input arrives on an unbacked canvas.
  const keepAlive = setTimeout(() => {}, 500);
  const wakePromise = new Promise(resolve => {
    const origEval = mirror.evaluate;
    mirror.evaluate = async (w, expr) => {
      if (expr === 'm.wake()') resolve(Date.now());
      return origEval(w, expr);
    };
  });
  const t0 = Date.now();
  stream.inputAt = t0;
  stream.tilesDirtyAt = t0;
  mirror.scheduleInputTileWake(stream);
  const wokenAt = await wakePromise;
  clearTimeout(keepAlive);
  assert.ok(wokenAt - t0 >= 20 && wokenAt - t0 < 250, `parked waitDrain woke promptly after ${wokenAt - t0} ms`);
  stream.inputAt = Date.now() - 40;
  stream.tilesDirtyAt = stream.inputAt;
  activeDisplay = true;
  assert.equal(mirror.inputTilesDue(stream), false, 'a canvas with an active region video display skips mirror still capture');
});

test('row 1100: navigation clears pending canvas tilesDirtyAt and wake timer so idle credits on the new document do not spin', async () => {
  const tab = { tab_id: 't', target_id: 'T', document_id: 'D2', url: 'https://example.test/next' };
  const connection = { isOpen: () => true, send: async () => ({}) };
  const world = { connection, sessionId: 'S', frame: { loaderId: 'D2', url: tab.url }, ref: 'm' };
  const header = { snapshot_complete: 'true', font_failures: '[]', scroll: '[0,0]', focused: 'null', focus_visible: 'false', selection: 'null', fragment: 'null', page_wheel: 'false', media_playing: 'false' };
  let wakeCalls = 0;
  const staleTimer = setTimeout(() => { wakeCalls++; }, 10);
  const stream = {
    id: 's-nav', tab_id: 't', world, issued: 5, document_id: 'D1', policy: 'p', fallback: null, header,
    sentScroll: [0, 0], resources: new Map(), attrSequence: new Map(), ownScrolls: new Map(),
    frames: new Map(), frameSlots: new Map(), frameSlot: 0, tileKeys: 'n4', tilesAt: Date.now(),
    inputAt: Date.now() - 50, tilesDirtyAt: Date.now() - 50, tilesInputAt: 0, inputTileWakeTimer: staleTimer, movedAt: 0,
  };
  const host = {
    protection: 'p', generation: 1, pageSize, scales: new Map(), tabs: new Map([['t', tab]]), displayTarget: async () => tab,
    browser: { connection, documentIdsByTarget: new Map([['T', 'D2']]), sessionsByTarget: new Map([['T', 'S']]) },
  };
  const mirror = new Mirror2({ host, require: () => stream, assertWebTab: () => {}, streams: new Map([['s-nav', stream]]) });
  mirror.regions = { hasActiveDisplay: () => false, record() {}, retireStream() {} };
  mirror.world = async () => world;
  mirror.protectTargets = async () => {};
  mirror.syncScriptFonts = async () => {};
  mirror.askWheel = async () => false;
  mirror.askWheelBackground = () => {};
  mirror.snapshotOnce = async () => ({
    title: 'Next', root: 'n1', nodes: [{ id: 'n1', kind: 'element', tag: 'html', parent: null }], ops: [],
    sheets: [], resources: [], snapshot_complete: true, font_failures: [], scroll: [0, 0], focused: null, focus_visible: false,
    selection: null, fragment: null, opaque: true, loaded: 0,
  });
  mirror.sheetOps = async () => [];
  mirror.markClosedHosts = async () => false;
  mirror.frames = { attach: async () => ({ records: [], ops: [], sheetOps: [], resources: [], opaque: [] }), project: (_, s) => s, opaqueBoxes: async () => [] };
  mirror.opaqueBoxes = async () => [{ id: 'n9', box: [0, 0, 640, 360] }];
  mirror.evaluate = async (_w, expr) => expr.includes('elementPixels') ? { x: 0, y: 0, width: 640, height: 360, data_base64: 'AAAA', opaque: true } : {};
  await mirror.packet(stream, { subscription_id: 's-nav', generation: 1, after_sequence: 5, wait_ms: 0 }, 'scope', undefined, Date.now() + 1000);
  assert.equal(stream.tilesDirtyAt, 0, 'navigation resets tilesDirtyAt from previous document');
  assert.equal(stream.inputTileWakeTimer, null, 'navigation clears pending old-document wake timer');
  assert.equal(mirror.inputTilesDue(stream), false, 'idle new document with unbacked canvas does not spin inputTilesDue');
  await new Promise(r => setTimeout(r, 30));
  assert.equal(wakeCalls, 0, 'cancelled old-document timer never fires');
});

// MP-08/MP-10: after an empty drain the long poll re-arms with one renderer round trip: the drain reports the main
// document's loaded count (a separate loadedCount() would wait for a busy page's next task first).
test('MP-08/MP-10: an empty drain re-arms the long poll without a separate loaded-count evaluation', async () => {
  const calls = [], tab = { tab_id: 't', target_id: 'T', document_id: 'D1' };
  const connection = { isOpen: () => true, send: async () => ({}) };
  const world = { connection, sessionId: 'S', frame: { loaderId: 'D1' }, ref: 'm' };
  const header = { snapshot_complete: 'false', font_failures:'[]', scroll: '[0,0]', focused: 'null', focus_visible: 'false', selection: 'null', fragment: 'null', page_wheel: 'false', media_playing: 'false' };
  const stream = { tab_id: 't', world, issued: 1, document_id: 'D1', policy: 'p', fallback: null, header, sentScroll: [0, 0], resources: new Map(), attrSequence: new Map(), ownScrolls: new Map(), frames: new Map(), frameSlots: new Map(), frameSlot: 0, tileKeys: '', movedAt: 0 };
  const host = { protection: 'p', generation: 1, pageSize, scales: new Map(), tabs: new Map([['t', tab]]), displayTarget: async () => tab,
    browser: { connection, documentIdsByTarget: new Map([['T', 'D1']]), sessionsByTarget: new Map([['T', 'S']]) } };
  const mirror = new Mirror2({ host, require: () => stream, assertWebTab: () => {}, streams: new Map([['s', stream]]) });
  const delta = ops => ({ ops, changed: [], resources: [], sheets: [], scroll: [0, 0], focused: null, selection: null, fragment: null, opaque: false, pressed: 0, loaded: 4 });
  mirror.evaluate = async (_world, expression) => { calls.push(expression.replace(/\(.*$/, '')); return expression.includes('loadedCount') ? 4 : delta(expression.includes('waitDrain') ? [{ op: 'text', id: 'n5', text: 'menu' }] : []); };
  mirror.frames = { drain: async () => ({ ops: [], resources: [], changed: [] }), project: (_, source) => source };
  const packet = await mirror.packet(stream, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 1000 }, 'scope', undefined, Date.now() + 1000);
  assert.deepEqual(packet.ops, [{ op: 'text', id: 'n5', text: 'menu' }]);
  assert.deepEqual(calls, ['m.drain', 'm.waitDrain'], 'MP-08: no loadedCount() between the drain and the long poll');
});

// Row 486: the viewer keeps a Tab that plays video or audio warm; the page says so in the header (playing, muted or not).
// A change of it alone is a packet (no long poll on it); the same value again is an empty credit.
test('Row 486: a page that starts or stops playing media sends media_playing at once', async () => {
  const run = async (sent, playing) => {
    const calls = [], tab = { tab_id: 't', target_id: 'T', document_id: 'D1' };
    const connection = { isOpen: () => true, send: async () => ({}) };
    const world = { connection, sessionId: 'S', frame: { loaderId: 'D1' }, ref: 'm' };
    const header = { snapshot_complete: 'false', font_failures:'[]', scroll: '[0,0]', focused: 'null', focus_visible: 'false', selection: 'null', fragment: 'null', page_wheel: 'false', media_playing: JSON.stringify(sent) };
    const stream = { tab_id: 't', world, issued: 1, document_id: 'D1', policy: 'p', fallback: null, header, sentScroll: [0, 0], resources: new Map(), attrSequence: new Map(), ownScrolls: new Map(), frames: new Map(), frameSlots: new Map(), frameSlot: 0, tileKeys: '', movedAt: 0 };
    const host = { protection: 'p', generation: 1, pageSize, scales: new Map(), tabs: new Map([['t', tab]]), displayTarget: async () => tab,
      browser: { connection, documentIdsByTarget: new Map([['T', 'D1']]), sessionsByTarget: new Map([['T', 'S']]) } };
    const mirror = new Mirror2({ host, require: () => stream, assertWebTab: () => {}, streams: new Map([['s', stream]]) });
    mirror.evaluate = async (_world, expression) => { calls.push(expression.replace(/\(.*$/, '')); return { ops: [], changed: [], resources: [], sheets: [], scroll: [0, 0], focused: null, selection: null, fragment: null, opaque: false, pressed: 0, loaded: 4, media_playing: playing }; };
    mirror.frames = { drain: async () => ({ ops: [], resources: [], changed: [] }), project: (_, source) => source };
    const packet = await mirror.packet(stream, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 50 }, 'scope', undefined, Date.now() + 50);
    return { packet, calls };
  };
  const started = await run(false, true);
  assert.equal(started.packet.media_playing, true, 'a page that starts playing says so');
  assert.deepEqual(started.calls, ['m.drain'], 'at once, without a long poll');
  assert.equal((await run(true, false)).packet.media_playing, false, 'and when it stops');
  const same = await run(true, true);
  assert.equal(same.packet.media_playing, undefined, 'an unchanged value is implied (compact delta)');
  assert.ok(same.calls.includes('m.waitDrain'), 'nothing new: the credit long-polls');
});

// MP-08/MP-10 (owner A/B 2026-10-14, finding 4/6): a navigated document's first snapshot waits for its first
// contentful paint (bounded); a packet on the same document never waits.
test('MP-08/MP-10: a new document is held until its first contentful paint before the reset snapshot', async () => {
  const run = async (document, after = 1, issued = 1, previous = 'D1', age = 0) => {
    const policy = { targets: [] }, calls = [], tab = { tab_id: 't', target_id: 'T', document_id: document };
    const connection = { isOpen: () => true, send: async () => ({ frameTree: { frame: { loaderId: document } } }) };
    const world = { connection, sessionId: 'S', frame: { loaderId: document }, ref: 'm', navigatedAt: performance.timeOrigin + performance.now() - age };
    const stream = { tab_id: 't', world, issued, document_id: previous, policy, fallback: null, header: {}, resources: new Map(), attrSequence: new Map(), ownScrolls: new Map(), frames: new Map(), frameSlots: new Map(), frameSlot: 0, tileKeys: '' };
    const host = { protection: policy, generation: 1, pageSize, scales: new Map(), tabs: new Map([['t', tab]]), displayTarget: async () => tab,
      browser: { connection, appTabs: { async flushDrafts() { calls.push('draft-flush'); } }, documentIdsByTarget: new Map([['T', document]]), sessionsByTarget: new Map([['T', 'S']]) } };
    const mirror = new Mirror2({ host, require: () => stream, assertWebTab: () => {}, streams: new Map([['s', stream]]) });
    mirror.world = async () => world;
    mirror.evaluate = async (_world, expression) => { calls.push(expression); return { ops: [], changed: [], resources: [], sheets: [], scroll: [0, 0], focused: null, selection: null, fragment: null, opaque: false, pressed: 0, nodes: [], root: 'n1' }; };
    mirror.frames = { attach: async () => ({ records: [], ops: [], opaque: [] }), drain: async () => ({ ops: [], resources: [], changed: [] }), project: (_, source) => source };
    await mirror.packet(stream, { subscription_id: 's', generation: 1, after_sequence: after }, 'scope').catch(() => {});
    return calls;
  };
  const held = calls => calls.some(call => call.includes('first-contentful-paint'));
  const navigated = await run('D2'), hold = navigated.findIndex(call => call.includes('first-contentful-paint')), snapshot = navigated.indexOf('m.snapshot()');
  assert.ok(hold >= 0 && snapshot > hold, 'the hold precedes the new document snapshot');
  assert.ok(navigated.indexOf('draft-flush') > snapshot, 'MP-08/MP-10: durable App draft fence follows the captured DOM');
  assert.equal(held(await run('D1')), false, 'same document: no hold');
  const expired = (await run('D2', 1, 1, 'D1', 3000)).find(call => call.includes('first-contentful-paint'));
  assert.ok(expired.includes('Date.now() + 0;'), 'world/CSS setup consumes the navigation hold budget instead of restarting it');
  // Review #1009 P2: a viewer resynchronizing while the navigation commits still gets the held first paint.
  assert.ok(held(await run('D2', 0)), 'client reset (after_sequence 0) on a new document: held');
  assert.ok(held(await run('D2', 2, 20)), 'credit far behind on a new document: held');
  assert.ok(held(await run('D2', 5)), 'credit ahead on a new document: held');
  assert.equal(held(await run('D2', 0, 0, null)), false, 'a new subscription has no previous page to keep');
});

// MP-08/MP-10: a long poll on a document the Tab has navigated away from ends at once (no 2 s wait on the old page).
test('MP-08/MP-10: a navigation ends a waiting long poll before its deadline', async () => {
  const policy = { targets: [] }, tab = { tab_id: 't', target_id: 'T', document_id: 'D1' };
  const documents = new Map([['T', 'D1']]);
  const connection = { isOpen: () => true, send: async () => ({ frameTree: { frame: { loaderId: documents.get('T') } } }) };
  const world = { connection, sessionId: 'S', frame: { loaderId: 'D1' }, ref: 'm' };
  const stream = { tab_id: 't', world, issued: 1, document_id: 'D1', policy, fallback: null, resources: new Map(), attrSequence: new Map(), ownScrolls: new Map(), frames: new Map(), frameSlots: new Map(), frameSlot: 0, tileKeys: '', hurry: 0, header: { scroll: '[0,0]', focused: 'null', focus_visible: 'false', selection: 'null', fragment: 'null', page_wheel: 'false', media_playing: 'false' } };
  const host = { protection: policy, generation: 1, pageSize, scales: new Map(), tabs: new Map([['t', tab]]), displayTarget: async () => tab,
    browser: { connection, documentIdsByTarget: documents, sessionsByTarget: new Map([['T', 'S']]) } };
  const mirror = new Mirror2({ host, require: () => stream, assertWebTab: () => {}, streams: new Map([['s', stream]]) });
  mirror.world = async () => world;
  let waits = 0;
  mirror.evaluate = async (_world, expression) => {
    if (expression.includes('waitDrain')) { waits++; await new Promise(resolve => setTimeout(resolve, 20)); if (waits === 2) documents.set('T', 'D2'); }
    return { ops: [], changed: [], resources: [], sheets: [], scroll: [0, 0], focused: null, selection: null, fragment: null, opaque: false, pressed: 0 };
  };
  mirror.frames = { drain: async () => ({ ops: [], resources: [], changed: [] }), project: (_, source) => source };
  mirror.materialize = async () => [];
  const started = Date.now();
  await mirror.packet(stream, { subscription_id: 's', generation: 1, after_sequence: 1 }, 'scope', undefined, Date.now() + 2000).catch(() => {}); // the moved document then refuses this credit (existing fence); the next one resets
  assert.ok(Date.now() - started < 1000, `the wait ended after the navigation (${Date.now() - started} ms)`);
});

// Row 342 F2: the page parses a part it has not seen, gives the url() occurrences their keys (sheetKeys) and prunes a
// first-paint sheet; the kernel sanitizes. This stub answers those three calls; `keyOf` plays the page's registry.
const pageSheets=(seen=[],keyOf=(value,n)=>`r${n+1}`,parse=text=>text,used=()=>true)=>async(world,expression)=>{
 if(expression.includes('compatMode'))return world.mode==='BackCompat';
 seen.push(expression);
 if(expression.includes('.sheetKeys('))return JSON.parse(expression.slice(expression.indexOf('.sheetKeys(')+11,-1)).map(part=>part.urls.map(([value,base,kind],n)=>keyOf(value,n,base,kind)));
 if(expression.includes('.usedCss('))return null;
 if(expression.includes('.usedSelectors(')){const at=expression.indexOf('.usedSelectors(')+15,args=JSON.parse(`[${expression.slice(at,-1)}]`);return args[1].map(selector=>used(selector)?'1':'0').join('')}
 return JSON.parse(expression.slice(expression.lastIndexOf('})(')+3,-1)).map(sheet=>parse(sheet.text));
};

test('MP-10 M2: completed stylesheet bodies do not wait for Page resource-content loading',async()=>{
 const body=Buffer.from('body{color:green}'),calls=[];
 const world={connection:{async send(method){calls.push(method);throw Error('unrelated document resources are still loading')}},sessionId:'S',frame:{id:'F',loaderId:'D'},ref:'observer'};
 const mirror=new Mirror2({host:{browser:{responseBodies:{async read(actual,address,limit){assert.equal(actual,world);assert.equal(address,'https://public.example/style.css');assert.equal(limit,16*1024*1024);return body}}}}});
 mirror.evaluate=pageSheets();
 assert.equal(await mirror.crossOriginSheet(world,'https://public.example/style.css'),body.toString());assert.deepEqual(calls,[]);
});

// mirrorfid (dashboard.stripe.com/login after another site): the 3.6 MB cross-origin sheet's body had left the network
// buffer and the document's resource tree did not list it, so the viewer kept an empty sheet. The document's own frame
// still has the content.
test('a cross-origin stylesheet missing from the network buffer and the resource tree is read from its document frame',async()=>{
 const body='body{color:green}',asked=[];
 const world={connection:{async send(method,params){asked.push([method,params?.frameId]);if(method==='Network.loadNetworkResource')return {resource:{success:false}};if(method==='Page.getResourceTree')return {frameTree:{frame:{id:'F'},resources:[{url:'https://public.example/other.css'}]}};if(method==='Page.getResourceContent'&&params.frameId==='F'&&params.url==='https://public.example/big.css')return {content:body,base64Encoded:false};throw Error(`unexpected ${method}`)}},sessionId:'S',frame:{id:'F',loaderId:'D'},ref:'observer'};
 const mirror=new Mirror2({host:{browser:{responseBodies:{async read(){return null}}}}});
 mirror.evaluate=pageSheets();
 assert.equal(await mirror.crossOriginSheet(world,'https://public.example/big.css'),body);
 assert.deepEqual(asked,[['Network.loadNetworkResource','F'],['Page.getResourceTree',undefined],['Page.getResourceContent','F']]);
});

// transport5 (github.com sheets with `content: "⇛"`): a response without a charset decodes as Latin-1 in the frame's own text and
// was read that way on most navigations (the network buffer had let go of it), so the same sheet had a different digest on
// the next page and the viewer's retained copy never matched. The HTTP cache holds the exact bytes.
test('a cross-origin stylesheet that left the network buffer is read as its exact bytes from the cache, not as the frame text',async()=>{
 const exact='a::after{content:"\u21db"}',latin1=Buffer.from(exact,'utf8').toString('latin1'),asked=[];
 const world={connection:{async send(method,params){asked.push(method);
  if(method==='Network.loadNetworkResource')return {resource:{success:true,stream:'H',httpStatusCode:200}};
  if(method==='IO.read')return {data:Buffer.from(exact,'utf8').toString('base64'),base64Encoded:true,eof:true};
  if(method==='IO.close')return {};
  if(method==='Page.getResourceTree')return {frameTree:{frame:{id:'F'},resources:[{url:'https://public.example/s.css'}]}};
  if(method==='Page.getResourceContent')return {content:latin1,base64Encoded:false};
  throw Error(`unexpected ${method}`)}},sessionId:'S',frame:{id:'F',loaderId:'D'},ref:'observer'};
 const mirror=new Mirror2({host:{browser:{responseBodies:{async read(){return null}}}}});
 mirror.evaluate=pageSheets();
 assert.equal(await mirror.crossOriginSheet(world,'https://public.example/s.css'),exact);
 assert(!asked.includes('Page.getResourceContent'),'the frame text is only the last resort');
});

// mirrorfix F2 (Amazon search mirrored unstyled): every Amazon sheet href ends in `#<revision>`, which CDP never reports.
test('a cross-origin stylesheet whose href has a fragment is read by its request URL',async()=>{
 const body=Buffer.from('body{color:green}'),asked=[];
 const world={connection:{async send(method){throw Error(`unexpected ${method}`)}},sessionId:'S',frame:{id:'F',loaderId:'D'},ref:'observer'};
 const mirror=new Mirror2({host:{browser:{responseBodies:{async read(_world,address){asked.push(address);return address==='https://public.example/s.css?AUIClients/X'?body:null}}}}});
 mirror.evaluate=pageSheets();
 assert.equal(await mirror.crossOriginSheet(world,'https://public.example/s.css?AUIClients/X#1353983-T1'),body.toString());
 assert.deepEqual(asked,['https://public.example/s.css?AUIClients/X']);
});

// browserperf r9: Wikipedia's skin sheet is lossy in the CSSOM, so every article re-parsed it chunk by chunk in the page.
test('MP-08/MP-10: a same-site navigation reuses the normalized text of a cross-origin sheet it already parsed',async()=>{
 const source='.a{border:var(--w) solid;border-color:red}',parsed='.a { border: var(--w) solid; border-color: red; }';
 const mirror=new Mirror2({host:{browser:{responseBodies:{async read(){return Buffer.from(source)}}}}});
 const expressions=[];
 mirror.evaluate=pageSheets(expressions,undefined,()=>parsed);
 const world=(url,mode='CSS1Compat')=>({connection:{async send(method){throw Error(`unexpected ${method}`)}},sessionId:'S',frame:{id:'F',url},mode,ref:'observer'});
 const parses=()=>expressions.filter(e=>!e.includes('.sheetKeys(')&&!e.includes('.usedCss('));
 const first=await mirror.crossOriginSheet(world('https://en.wikipedia.org/wiki/Linux'),'https://en.wikipedia.org/w/load.php?skin');
 const next=await mirror.crossOriginSheet(world('https://en.wikipedia.org/wiki/Web_browser'),'https://en.wikipedia.org/w/load.php?skin');
 assert.equal(parses().length,1,'only the first document parses the source');assert(parses()[0].includes(JSON.stringify(source)));
 assert(!expressions.some(e=>e.includes(JSON.stringify(parsed))),'the normalized text never travels into the page');
 assert.equal(first,parsed);assert.equal(next,parsed);
 await mirror.crossOriginSheet(world('https://other.example/'),'https://en.wikipedia.org/w/load.php?skin');
 await mirror.crossOriginSheet(world('https://en.wikipedia.org/quirks','BackCompat'),'https://en.wikipedia.org/w/load.php?skin');
 assert.equal(parses().length,3,'another origin or compatibility mode parses the source itself');
});

// Row 342 F2 (GitHub: 2 MB of sheets crossed CDP into and out of a page busy with its own load on every navigation).
test('Row 342 F2: a cross-origin sheet sanitized in the kernel equals the in-page sanitize, keys taken in the same order',async()=>{
 const css=[
  '@font-face { font-family: "F"; src: url("/f.woff2") format("woff2"), url(data:font/woff2;base64,AAAA) format("woff2"); }\n',
  '.a { background: url(a.png), url("a.png"), url(\'#frag x\'), url(javascript:alert(1)), url(); }\n',
  '.b { background-image: image-set("b1.png" 1x, url(b2.png) 2x type("image/webp")); }\n',
  '.c { background: -webkit-image-set(url(c.png) 1x); --v: u\\72l(esc.png); }\n',
  'a[href*="cookie" i]:target, :defined > img[src$=".svg"] { color: red; }\n',
  '@namespace svg url(http://www.w3.org/2000/svg);\n@namespace bad url(https://evil.example/ns);\n',
  '.d::after { content: "url(\\"inside.png\\")"; }\n'].join('');
 const base='https://cdn.example/assets/site.css';
 // The page's registry: a fixed key per URL and kind, refusing one, so 'none' and repeated keys both occur.
 const registry=new Map(),calls=[];
 const resource=(value,at,kind)=>{calls.push([value,at,kind]);let url;try{url=new URL(value,at).href}catch{return null}if(url.startsWith('javascript:'))return null;const slot=`${kind}:${url}`;if(!registry.has(slot))registry.set(slot,`r${registry.size+7}`);return registry.get(slot)};
 const inPage=sanitizeMirrorCss(css,base,resource),pageCalls=calls.splice(0);registry.clear();
 const mirror=new Mirror2({host:{browser:{responseBodies:{async read(){return Buffer.from(css)}}}}});
 const seen=[];
 mirror.evaluate=pageSheets(seen,(value,n,at,kind)=>resource(value,at,kind));
 const world={connection:{async send(method){throw Error(`unexpected ${method}`)}},sessionId:'S',frame:{id:'F',url:'https://site.example/'},ref:'observer'};
 assert.equal(await mirror.crossOriginSheet(world,base),inPage,'byte-identical output');
 assert.deepEqual(calls,pageCalls,'the page registry sees the same occurrences in the same order');
 const keysCall=seen.find(e=>e.includes('.sheetKeys('));
 assert(!keysCall.includes('font-family'),'the sheet text does not travel with the keys request');
 const [part]=JSON.parse(keysCall.slice(keysCall.indexOf('.sheetKeys(')+11,-1));
 assert.match(part.imageSets,/^image-set\(/);assert.match(part.imageSets,/url\("mr:r6"\) 1x/,'image-set options travel with their occurrence numbers');
 assert.deepEqual(part.values,['href','src']);
});

test('Row 342 F2: a first-paint sheet the viewer retains is not sent to the page for pruning; another one is',async()=>{
 const big=`.r{color:red}\n`.repeat(4000),other=`.o{color:blue}\n`.repeat(4000);
 const mirror=new Mirror2({host:{browser:{responseBodies:{async read(_world,url){return Buffer.from(url.endsWith('big.css')?big:other)}}}}});
 const seen=[];mirror.evaluate=pageSheets(seen);
 const world={connection:{async send(method){throw Error(`unexpected ${method}`)}},sessionId:'S',frame:{id:'F',url:'https://site.example/'},ref:'observer',retainedSheets:new Set([sheetDigest(big)])};
 assert.equal(await mirror.crossOriginSheet(world,'https://cdn.example/big.css','n1'),big);
 assert(!seen.some(e=>e.includes('.usedSelectors(')),'a retained sheet is not pruned');
 await mirror.crossOriginSheet(world,'https://cdn.example/other.css','n1');
 assert(seen.some(e=>e.includes('.usedSelectors(')),'a sheet the viewer lacks is still pruned, from its selectors');
 assert(!seen.some(e=>e.includes('.usedCss(')),'no whole-sheet prune call');
 assert(!seen.find(e=>e.includes('.usedSelectors(')).includes('color:blue'),'the prune call carries selectors, not declarations');
});

// A loading page answers between long pieces of work: two questions one after the other wait for two of them.
test('a first-paint sheet asks for its keys and its used selectors in one gap of the page',async()=>{
 const sheet=`.in{background:url(a.png)}\n.out{color:red}\n`.repeat(2000);
 const run=async retainedSheets=>{
  const mirror=new Mirror2({host:{browser:{responseBodies:{async read(){return Buffer.from(sheet)}}}}}),answer=pageSheets([],undefined,undefined,selector=>selector==='.in'),waiting=[];
  mirror.evaluate=(world,expression)=>/sheetKeys|usedSelectors/.test(expression)?new Promise(resolve=>waiting.push(()=>resolve(answer(world,expression)))):answer(world,expression);
  const world={connection:{async send(method){throw Error(`unexpected ${method}`)}},sessionId:'S',frame:{id:'F',url:'https://site.example/'},ref:'observer',retainedSheets};
  let result,gaps=0;mirror.crossOriginSheet(world,'https://cdn.example/a.css','n1').then(value=>{result=value});
  while(!result&&gaps<9){await new Promise(resolve=>setTimeout(resolve,5));if(waiting.length){gaps++;for(const reply of waiting.splice(0))reply();}}
  return {gaps,result};
 };
 const first=await run(new Set());
 assert.equal(first.gaps,1);assert.match(first.result[0],/url\("mr:r1"\)/);assert.match(first.result[1],/\.in\{background: ?url\("mr:r1"\)/);
 assert.doesNotMatch(first.result[1],/\.out/,'the shortened sheet has the resource keys and only the rules in use');
 assert.equal((await run(new Set(['a sheet of another site']))).gaps,1);
});

test('row 2285: crossOriginSheet caches sanitized drafts and parsed rules across calls and prunes without re-parsing', async () => {
  const sheet = `.in{background:url(a.png)}\n.out{color:red}\n`.repeat(2000);
  const mirror = new Mirror2({ host: { browser: { responseBodies: { async read() { return Buffer.from(sheet); } } } } });
  const seen = [];
  mirror.evaluate = pageSheets(seen, undefined, undefined, selector => selector === '.in');
  const world = { connection: { async send() { throw Error('unexpected'); } }, sessionId: 'S', frame: { id: 'F', url: 'https://site.example/' }, ref: 'observer' };
  const [full1, used1] = await mirror.crossOriginSheet(world, 'https://cdn.example/a.css', 'n1');
  assert.equal(mirror.sanitizedSheets.size, 1, 'sanitized draft is cached after first call');
  const cachedEntry = [...mirror.sanitizedSheets.values()][0];
  assert.ok(Array.isArray(cachedEntry.rules) && cachedEntry.rules.length > 0, 'parsed rules are cached on the sanitized entry');
  assert.deepEqual(cachedEntry.selectors, ['.in', '.out']);
  assert.match(used1, /\.in\{background: ?url\("mr:r1"\)/);
  assert.doesNotMatch(used1, /\.out/);
  // Second call reuses the exact cached entry and produces byte-identical output.
  const [full2, used2] = await mirror.crossOriginSheet(world, 'https://cdn.example/a.css', 'n1');
  assert.equal(full2, full1);
  assert.equal(used2, used1);
  assert.equal([...mirror.sanitizedSheets.values()][0], cachedEntry, 'second call reuses cached sanitized entry');
});

test('row 2285: sheetOps skips duplicate external sheet delivery when raw bytes are unchanged, and re-delivers when bytes change', async () => {
  let body = `.in{background:url(a.png)}\n.out{color:red}\n`.repeat(2000);
  const mirror = new Mirror2({ host: { browser: { responseBodies: { async read() { return Buffer.from(body); } } } } });
  const seen = [];
  mirror.evaluate = pageSheets(seen, undefined, undefined, selector => selector === '.in');
  const world = { connection: { async send() { throw Error('unexpected'); } }, sessionId: 'S', frame: { id: 'F', url: 'https://site.example/' }, ref: 'observer' };
  const delivered = new Map();
  const sheet = [{ id: 'n1', url: 'https://cdn.example/a.css', top: true }];

  const first = await mirror.sheetOps(world, sheet, true, false, delivered);
  assert.equal(first.length, 1, 'first delivery emits css op');
  const evalsAfterFirst = seen.length;

  // Repeat load event for the exact same sheet id and unchanged bytes: no CDP sheetKeys/usedSelectors, no op.
  const second = await mirror.sheetOps(world, sheet, true, false, delivered);
  assert.equal(second.length, 0, 'duplicate load with identical bytes emits no redundant css op');
  assert.equal(seen.length, evalsAfterFirst, 'duplicate load makes zero renderer evaluate calls');

  // Reload with changed response bytes: re-processes and emits updated op.
  body = `.in{background:url(b.png)}\n.out{color:blue}\n`.repeat(2000);
  const third = await mirror.sheetOps(world, sheet, true, false, delivered);
  assert.equal(third.length, 1, 'changed response bytes still deliver updated css op');
  assert.ok(seen.length > evalsAfterFirst);
});

test('row 2285: build() preserves snapshot deliveredSheets across reset so the first unchanged delta load is skipped', async () => {
  let body = '.a { color: red; }';
  const connection = { isOpen: () => true, send: async () => ({}) };
  const tab = { tab_id: 'tab-1', target_id: 'tgt-1', document_id: 'doc-1', url: 'https://site.example/' };
  const world = { connection, sessionId: 's1', ref: 'm', frame: { id: 'f1', loaderId: 'doc-1', url: 'https://site.example/' } };
  const stream = {
    id: 'sub-1', wire: 2, tab_id: 'tab-1', document_id: 'doc-1', policy: 'none',
    issued: 0, resetAt: 1, acked: 0, bulkSeq: 0, fallback: null, world, layoutKey: '1280x800@1',
    header: { snapshot_complete: 'false', scroll: '[0,0]', focused: 'null', focus_visible: 'false', selection: 'null', fragment: 'null', page_wheel: 'false', media_playing: 'false', font_failures: '[]' },
    sentScroll: [0, 0], attrSequence: new Map(), identity: new Map(), introduced: new Map(),
    ownScrolls: new Map(), frames: new Map(), frameSlots: new Map(), resources: new Map(),
    deferredSheets: [], deferredAt: 0, fullPending: 0,
    tileKeys: '', tilesAt: 0, inputAt: 0, wheelAt: Date.now(),
  };
  const service = { require: () => stream, streams: new Map([['sub-1', stream]]) };
  const host = {
    generation: 1, protection: 'none',
    tabs: new Map([['tab-1', tab]]),
    scales: new Map([['tab-1', 1]]),
    pageSize: () => ({ width: 1280, height: 800 }),
    browser: {
      connection,
      documentIdsByTarget: new Map([['tgt-1', 'doc-1']]),
      sessionsByTarget: new Map([['tgt-1', 's1']]),
      responseBodies: { stylesheets: () => [], async read() { return Buffer.from(body); } },
    },
  };
  const mirror = new Mirror2({ ...service, host });
  stream.layoutKey = mirror.layoutKey('tab-1');
  mirror.syncScriptFonts = async () => {};
  mirror.protectTargets = async () => {};
  mirror.askWheelBackground = () => {};
  mirror.markClosedHosts = async () => false;
  mirror.regions = { record() {}, endDirectLeases() {} };
  mirror.frames = {
    attach: async () => ({ records: [], ops: [], sheetOps: [], resources: [], opaque: [] }),
    drain: async () => ({ ops: [], sheetOps: [], resources: [], changed: [] }),
    project: (_s, d) => d,
    hasPendingSheets: () => false,
  };
  mirror.tiles = async () => [];
  mirror.viewerOps = (_s, ops) => ops;
  const sheetRef = { id: 's1', url: 'https://cdn.example/base.css', top: true };
  mirror.snapshotOnce = async () => ({
    copy: 1, snapshot_complete: true, title: 'T', scroll: [0, 0], focused: null, focus_visible: false,
    selection: null, fragment: null, font_failures: [], loaded: 0,
    nodes: [], ops: [], sheets: [sheetRef], resources: [],
  });
  const evals = [];
  const baseEval = pageSheets(evals);
  mirror.evaluate = async (w, expr) => {
    if (expr.includes('.drain(') || expr.includes('.waitDrain(')) {
      return {
        snapshot_complete: true, scroll: [0, 0], focused: null, focus_visible: false,
        selection: null, fragment: null, font_failures: [], loaded: 0,
        ops: [{ op: 'attr', id: 'n1', name: 'data-tick', value: '1' }],
        sheets: [sheetRef], resources: [], changed: [],
      };
    }
    if (expr.includes('compatMode')) return false;
    return baseEval(w, expr);
  };

  // 1. Reset packet delivers s1 and retains its delivered signature.
  const resetPacket = await mirror.build(stream, { subscription_id: 'sub-1', generation: 1, after_sequence: 0 }, 'owner', undefined, Date.now(), 0);
  assert.ok(resetPacket.ops.some(op => op.op === 'css' && op.id === 's1'), 'reset packet emits initial css op for s1');
  assert.ok(stream.deliveredSheets?.has('s1'), 'reset build() keeps deliveredSheets populated after read()');
  stream.issued = 1; stream.acked = 1;
  const evalsAfterReset = evals.length;

  // 2. First late load delta with identical bytes must NOT re-process or re-emit s1.
  const dupDelta = await mirror.build(stream, { subscription_id: 'sub-1', generation: 1, after_sequence: 1 }, 'owner', undefined, Date.now(), 0);
  assert.equal(dupDelta.ops.filter(op => op.op === 'css' && op.id === 's1').length, 0, 'first unchanged delta load after reset is skipped');
  assert.equal(evals.length, evalsAfterReset, 'unchanged delta load triggers no sheetKeys/parse evaluate calls');
  stream.issued = 2; stream.acked = 2;

  // 3. Delta load with changed bytes re-delivers s1.
  body = '.a { color: blue; }';
  const changedDelta = await mirror.build(stream, { subscription_id: 'sub-1', generation: 1, after_sequence: 2 }, 'owner', undefined, Date.now(), 0);
  assert.equal(changedDelta.ops.filter(op => op.op === 'css' && op.id === 's1').length, 1, 'changed delta bytes still emit updated css op');
});

test('row 2285: sheetOps tracks delivered signatures for every coalesced duplicate link ID across A -> B -> A reloads', async () => {
  const cssA = '.theme { color: red; }';
  const cssB = '.theme { color: blue; }';
  let body = cssA;
  const mirror = new Mirror2({ host: { browser: { responseBodies: { async read() { return Buffer.from(body); } } } } });
  const seen = [];
  mirror.evaluate = pageSheets(seen);
  const world = { connection: { async send() { throw Error('unexpected'); } }, sessionId: 'S', frame: { id: 'F', url: 'https://site.example/' }, ref: 'observer' };
  const delivered = new Map();
  const both = [
    { id: 'n1', url: 'https://cdn.example/shared.css', top: true },
    { id: 'n2', url: 'https://cdn.example/shared.css', top: true },
  ];

  // Initial delivery of both links to A: coalesced into one read, both IDs recorded.
  const first = await mirror.sheetOps(world, both, true, false, delivered);
  assert.deepEqual(first.map(op => op.id), ['n1', 'n2']);
  assert.ok(delivered.has('n1') && delivered.has('n2'), 'both coalesced link IDs record delivered signature');
  assert.equal(delivered.get('n1'), delivered.get('n2'));
  const evalsAfterA = seen.length;

  // Repeat load with unchanged A skips BOTH n1 and n2.
  const dupA = await mirror.sheetOps(world, both, true, false, delivered);
  assert.equal(dupA.length, 0, 'repeat load of unchanged A skips both n1 and n2');
  assert.equal(seen.length, evalsAfterA);

  // Both links reload together with B: both emit B and both update their signature to B.
  body = cssB;
  const toB = await mirror.sheetOps(world, both, true, false, delivered);
  assert.deepEqual(toB.map(op => [op.id, op.css]), [['n1', cssB], ['n2', cssB]]);
  assert.equal(delivered.get('n1'), delivered.get('n2'), 'both coalesced link IDs update signature to B');

  // n2 reloads back to A: must emit A (must NOT stay stuck on stale B).
  body = cssA;
  const backToA = await mirror.sheetOps(world, [both[1]], true, false, delivered);
  assert.deepEqual(backToA.map(op => [op.id, op.css]), [['n2', cssA]], 'n2 reloading A -> B -> A delivers A instead of sticking on stale B');
});

test('row 2285: observer skips redundant external sheet re-read on cosmetic link attr change, but re-reads on href mutation', async () => {
  const vm = await import('node:vm');
  const { mirror2ObserverExpression } = await import('./kernel-browser-mirror2-observer.mjs');
  const observers = [];
  const makeSheet = href => ({
    href, disabled: false, media: { mediaText: '' },
    get cssRules() { throw new Error('SecurityError'); },
  });
  const sheet1 = makeSheet('https://cdn.example/base.css');
  const makeEl = (tag, attrs = {}) => {
    const el = {
      nodeType: 1, localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml', isConnected: true,
      baseURI: 'https://site.example/', childNodes: [], parentNode: null, ownerDocument: null, shadowRoot: null,
      rel: attrs.rel ?? '',
      attributes: Object.entries(attrs).map(([name, value]) => ({ name, value })),
      getAttribute(name) { return el.attributes.find(a => a.name === name)?.value ?? null; },
      hasAttribute(name) { return el.attributes.some(a => a.name === name); },
      getBoundingClientRect() { return { x: 0, y: 0, width: 0, height: 0, left: 0, top: 0, right: 0, bottom: 0 }; },
      matches() { return false; },
    };
    return el;
  };
  const html = makeEl('html'), head = makeEl('head'), body = makeEl('body');
  const link = makeEl('link', { rel: 'stylesheet', href: 'https://cdn.example/base.css' });
  link.sheet = sheet1;
  const doc = {
    nodeType: 9, compatMode: 'CSS1Compat', readyState: 'complete', title: 't',
    documentElement: html, head, body, childNodes: [html], activeElement: body,
    styleSheets: [sheet1], adoptedStyleSheets: [], location: { href: 'https://site.example/', hash: '' },
    fonts: { addEventListener() {}, removeEventListener() {}, [Symbol.iterator]: function* () {} },
    getElementsByTagName() { return []; }, getSelection() { return null; },
    addEventListener() {}, removeEventListener() {},
  };
  html.ownerDocument = head.ownerDocument = body.ownerDocument = link.ownerDocument = doc;
  html.parentNode = doc; html.childNodes = [head, body];
  head.parentNode = body.parentNode = html; head.childNodes = [link]; link.parentNode = head;
  const win = {
    document: doc, location: doc.location, scrollX: 0, scrollY: 0, innerWidth: 432, innerHeight: 752,
    performance: { now: () => 1000, getEntriesByType: () => [] },
    getComputedStyle: () => ({ display: 'block', visibility: 'visible', content: 'none', fontFamily: 'sans-serif', fontWeight: '400', fontStyle: 'normal', fontStretch: '100%' }),
    addEventListener() {}, removeEventListener() {},
    MutationObserver: class { constructor(cb) { this.cb = cb; observers.push(this); } observe() {} disconnect() {} },
    PerformanceObserver: class { observe() {} disconnect() {} },
    AbortController, URL, TextEncoder, Map, Set, WeakMap, WeakSet, Promise, RegExp, Math, JSON, Object, Array, Number, String, Boolean, Error,
    setTimeout: () => 0, clearTimeout() {},
  };
  win.window = win; win.top = win; win.globalThis = win; doc.defaultView = win;
  vm.runInNewContext(mirror2ObserverExpression(), win);
  const obs = win.__charioxMirror2.get('s1');
  const snap = obs.snapshot([]);
  assert.equal(snap.sheets.length, 1, 'initial snapshot queues external stylesheet once');

  // Cosmetic attribute mutation (e.g. data-loaded / class) must NOT re-queue external stylesheet.
  for (const mo of observers) mo.cb([{ type: 'attributes', target: link, attributeName: 'data-loaded' }]);
  const afterCosmetic = obs.drain();
  assert.equal(afterCosmetic.sheets.length, 0, 'cosmetic attribute mutation on link does not re-queue external stylesheet');

  // Explicit href attribute mutation DOES re-queue external stylesheet.
  for (const mo of observers) mo.cb([{ type: 'attributes', target: link, attributeName: 'href' }]);
  const afterHref = obs.drain();
  assert.equal(afterHref.sheets.length, 1, 'href attribute mutation re-queues external stylesheet');
});

test('Row 342 (b): a sheet prunes from its selector list exactly as usedCss walks its rules',()=>{
 const css=['@charset "utf-8";','@layer base, theme;','.keep { content: "a { b; } c"; }','.drop { color: red; }',
  '@media (max-width: 600px) {\n  .keep { color: blue; }\n  .drop { color: green; }\n}',
  '@media print {\n  .drop { color: black; }\n}',
  '@supports (display: grid) {\n  @media screen {\n    .keep, .x { display: grid; }\n  }\n}',
  '@layer theme {\n  .drop { color: pink; }\n}',
  '@font-face { font-family: "F"; src: url("mr:r1"); }',
  '.esc\\{x { color: red; }','/* note { */ .keep::after { content: "\\"}" }',
  '@keyframes spin {\n  from { transform: none; }\n  to { transform: rotate(1turn); }\n}'].join('\n')+'\n';
 const rules=cssRules(css);
 const used=new Set(['.keep','.keep, .x','.keep::after']);
 assert.equal(prunedCss(rules,selector=>used.has(selector)),['@charset "utf-8";','@layer base, theme;','.keep { content: "a { b; } c"; }',
  '@media (max-width: 600px) {.keep { color: blue; }\n}','@supports (display: grid) {@media screen {.keep, .x { display: grid; }\n}\n}',
  '@layer theme {}','@font-face { font-family: "F"; src: url("mr:r1"); }','.keep::after { content: "\\"}" }',
  '@keyframes spin {\n  from { transform: none; }\n  to { transform: rotate(1turn); }\n}'].join('\n')+'\n');
});

test('Row 1449: cssRules and prunedCss preserve nested style rules with matching :is/:not/@media/@scope while pruning unused nested rules', () => {
  const css = [
    '.absent-is { color: red; :is(.present, &) { background: green; } }',
    '.absent-not { color: red; .other:not(&) { border-top: 7px solid; } }',
    '.absent-media { color: red; @media (min-width: 1px) { :is(.present, &) { padding: 4px; } } }',
    '.absent-scope { color: red; @scope (.present) { :scope { margin: 2px; } } }',
    '.absent-unused { color: red; &.child { opacity: 0.5; } @media (min-width: 1px) { color: blue; } }',
  ].join('\n') + '\n';
  const rules = cssRules(css);
  const used = new Set([
    ':is(.present, :is(.absent-is))',
    '.other:not(:is(.absent-not))',
    ':is(.present, :is(.absent-media))',
  ]);
  const out = prunedCss(rules, selector => used.has(selector));
  assert.match(out, /\.absent-is/);
  assert.match(out, /\.absent-not/);
  assert.match(out, /\.absent-media/);
  assert.match(out, /\.absent-scope/);
  assert.equal(out.includes('.absent-unused'), false);
});

// Row 342: GitHub's first-visit sheets waited ~1.1 s behind the page's own main thread to parse (~0.2 s of actual work).
test('Row 342 a first-visit sheet parses in the keepalive blank page; quirks pages and a lost reserve parse in the page',async()=>{
 const source='.a{color:red}',asideCalls=[];let asideReply='ok';
 const browser={responseBodies:{async read(){return Buffer.from(source)}},async resolvePageTarget(target){asideCalls.push(target);return {sessionId:'KS',connection:{async send(method,params){
  assert.equal(method,'Runtime.evaluate');assert.match(params.expression,/location\.href!=='about:blank'/);
  if(asideReply==='throw')throw Error('target gone');if(asideReply==='user tab')return {result:{value:null}};
  const sheets=JSON.parse(params.expression.slice(params.expression.lastIndexOf('})(')+3,-1));return {result:{value:sheets.map(()=>'.a { color: red; }')}}}}}}};
 const seen=[];
 const make=()=>{const mirror=new Mirror2({host:{browser,keepaliveTarget:'K'}});mirror.evaluate=pageSheets(seen);return mirror};
 const parsesInPage=()=>seen.filter(e=>!e.includes('.sheetKeys(')&&!e.includes('.usedSelectors(')).length;
 const world=(url,mode='CSS1Compat')=>({connection:{async send(method){throw Error(`unexpected ${method}`)}},sessionId:'S',frame:{id:'F',url},mode,ref:'observer'});
 assert.equal(await make().crossOriginSheet(world('https://site.example/a'),'https://cdn.example/a.css'),'.a { color: red; }');
 assert.deepEqual(asideCalls,['K']);assert.equal(parsesInPage(),0,'a standards-mode page never parses its sheet itself');
 await make().crossOriginSheet(world('https://site.example/q','BackCompat'),'https://cdn.example/a.css');
 assert.equal(asideCalls.length,1,'a quirks page does not use the standards-mode reserve');assert.equal(parsesInPage(),1);
 asideReply='user tab';await make().crossOriginSheet(world('https://site.example/b'),'https://cdn.example/a.css');
 assert.equal(parsesInPage(),2,'a reserve that became a user tab: the page parses as before');
 asideReply='throw';await make().crossOriginSheet(world('https://site.example/c'),'https://cdn.example/a.css');
 assert.equal(parsesInPage(),3,'no reserve: the page parses as before');
});

// Row 342 F3: the document's loaded stylesheets read alongside the snapshot, never across documents.
test('Row 342 F3: prefetched stylesheet reads serve only their own document, and a missed one reads as before',async()=>{
 const bodies=new BrowserResponseBodies(),ev=(method,params)=>bodies.observe({sessionId:'S',method,params});
 for(const [id,loader,url,type] of [['1','D1','https://cdn.example/a.css','Stylesheet'],['2','D1','https://cdn.example/a.png','Image'],['3','D2','https://cdn.example/b.css','Stylesheet']]){
  ev('Network.requestWillBeSent',{requestId:id,frameId:'F',loaderId:loader,type,request:{url}});ev('Network.responseReceived',{requestId:id,frameId:'F',loaderId:loader,type,response:{url}});ev('Network.loadingFinished',{requestId:id});
 }
 const worldOf=loader=>({sessionId:'S',frame:{id:'F',loaderId:loader,url:'https://site.example/'},ref:'observer',connection:{async send(method,params){if(method==='Network.getResponseBody')return {body:`/*${params.requestId}*/.x{color:red}`,base64Encoded:false};if(method==='Network.loadNetworkResource')return {resource:{success:false}};if(method==='Page.getResourceTree')return {frameTree:{frame:{id:'F'},resources:[]}};if(method==='Page.getResourceContent')throw Error('no such resource');throw Error(`unexpected ${method}`)}}});
 const d1=worldOf('D1'),d2=worldOf('D2');
 assert.deepEqual(bodies.stylesheets(d1),['https://cdn.example/a.css'],'only this document\'s loaded stylesheets');
 assert.deepEqual(bodies.stylesheets(d2),['https://cdn.example/b.css']);
 const reads=[];
 const mirror=new Mirror2({host:{browser:{responseBodies:{stylesheets:world=>bodies.stylesheets(world),async read(world,url,limit){reads.push([world.frame.loaderId,url]);return bodies.read(world,url,limit)}}}}});
 mirror.evaluate=pageSheets();
 mirror.prefetchSheets(d1);assert.deepEqual(reads,[['D1','https://cdn.example/a.css']],'the read starts before any sheet is asked for');
 assert.equal(await mirror.crossOriginSheet(d1,'https://cdn.example/a.css'),'/*1*/.x{color:red}');
 assert.equal(reads.length,1,'the prefetched read served it');
 // The navigation's new document has its own world: the old document's reads never serve it.
 mirror.prefetchSheets(d2);
 await assert.rejects(mirror.crossOriginSheet(d2,'https://cdn.example/a.css'),/no such resource/,'a sheet of the old document is not this document\'s (unreadable here, as before)');
 assert.equal(await mirror.crossOriginSheet(d2,'https://cdn.example/b.css'),'/*3*/.x{color:red}');
 assert(!reads.slice(1).some(([loader])=>loader==='D1'),'no read of the old document after the navigation');
 // A sheet that finished loading after the prefetch (null then) reads as before.
 const late=worldOf('D3');late.sheetReads=new Map([['https://cdn.example/c.css',Promise.resolve(null)]]);
 mirror.resourceBody=async()=>Buffer.from('.late{color:blue}');
 assert.equal(await mirror.crossOriginSheet(late,'https://cdn.example/c.css'),'.late{color:blue}');
});

test('Row 1449: BrowserResponseBodies ignores 4xx/5xx/204/206 and HEAD responses while keeping 200/304 entries',async()=>{
 const bodies=new BrowserResponseBodies(),ev=(method,params)=>bodies.observe({sessionId:'S',method,params});
 const url='https://cdn.example/hero.png';
 ev('Network.requestWillBeSent',{requestId:'ok1',frameId:'F',loaderId:'D1',type:'Image',request:{url,method:'GET'}});
 ev('Network.responseReceived',{requestId:'ok1',frameId:'F',loaderId:'D1',type:'Image',response:{url,status:200}});
 ev('Network.loadingFinished',{requestId:'ok1'});
 for(const [reqId,status,method] of [['err503',503,'GET'],['err404',404,'GET'],['empty204',204,'GET'],['partial206',206,'GET'],['head200',200,'HEAD'],['opt200',200,'OPTIONS']]){
  ev('Network.requestWillBeSent',{requestId:reqId,frameId:'F',loaderId:'D1',type:'Image',request:{url,method}});
  ev('Network.responseReceived',{requestId:reqId,frameId:'F',loaderId:'D1',type:'Image',response:{url,status}});
  ev('Network.loadingFinished',{requestId:reqId});
 }
 const cachedUrl='https://cdn.example/revalidated.png';
 ev('Network.requestWillBeSent',{requestId:'ok304',frameId:'F',loaderId:'D1',type:'Image',request:{url:cachedUrl,method:'GET'}});
 ev('Network.responseReceived',{requestId:'ok304',frameId:'F',loaderId:'D1',type:'Image',response:{url:cachedUrl,status:304}});
 ev('Network.loadingFinished',{requestId:'ok304'});
 const badCss='https://cdn.example/missing.css';
 ev('Network.requestWillBeSent',{requestId:'badcss',frameId:'F',loaderId:'D1',type:'Stylesheet',request:{url:badCss,method:'GET'}});
 ev('Network.responseReceived',{requestId:'badcss',frameId:'F',loaderId:'D1',type:'Stylesheet',response:{url:badCss,status:404}});
 ev('Network.loadingFinished',{requestId:'badcss'});
 const world={sessionId:'S',frame:{id:'F',loaderId:'D1'},connection:{async send(method,params){if(method==='Network.getResponseBody')return {body:`body:${params.requestId}`,base64Encoded:false};throw Error(method);}}};
 assert.equal((await bodies.read(world,url))?.toString('utf8'),'body:ok1');
 assert.equal((await bodies.read(world,cachedUrl))?.toString('utf8'),'body:ok304');
 assert.equal(await bodies.read(world,badCss),null);
 assert.deepEqual(bodies.stylesheets(world),[]);
});

// Row 487: a layout reset (the person resized the window) snapshots the same document again; its sheets' bytes are the
// same, so they are read once per document (github.com: 8 sheet reads of ~85 ms per resize), never from another document.
// Row 487 on #1678's sheet path (union14): the page answers its compatibility mode, parses the sheets the kernel's
// parsed-sheet cache misses (each source's text, recorded), and keys each part's url() occurrences (none here).
const sheetPage = parses => async (_world, expression) => {
 if (expression.includes('compatMode')) return false;
 if (expression.includes('return sheets.map(s=>{let body=parse')) { const sources = JSON.parse(expression.slice(expression.lastIndexOf('})(') + 3, -1)); parses.push(...sources.map(s => s.text)); return sources.map(s => s.text); }
 if (expression.includes('.sheetKeys(')) return JSON.parse(expression.slice(expression.indexOf('.sheetKeys(') + 11, -1)).map(part => part.urls.map(() => null));
 throw Error(`unexpected page call ${expression.slice(0, 80)}`);
};
test('Row 487: a reset of the same document reuses its raw sheet reads; a new document reads again',async()=>{
 const reads=[];
 const mirror=new Mirror2({host:{browser:{responseBodies:{async read(_world,address){reads.push(address);return Buffer.from('.a{color:red}')}}}}});
 const parses=[];mirror.evaluate=sheetPage(parses);
 const world=url=>({connection:{async send(method){throw Error(`unexpected ${method}`)}},sessionId:'S',frame:{id:'F',url},ref:'observer'});
 const page=world('https://github.com/a');
 assert.equal(await mirror.crossOriginSheet(page,'https://github.githubassets.com/x.css','n9'),'.a{color:red}');
 assert.equal(await mirror.crossOriginSheet(page,'https://github.githubassets.com/x.css','n9'),'.a{color:red}');
 assert.deepEqual(reads,['https://github.githubassets.com/x.css'],'the second snapshot of the document reads nothing again');
 assert.deepEqual(parses,['.a{color:red}'],'and parses nothing again (the parsed-sheet cache)');
 await mirror.crossOriginSheet(world('https://github.com/b'),'https://github.githubassets.com/x.css','n9');
 assert.equal(reads.length,2,'another document reads its own bytes');
 assert.equal(parses.length,1,'the same text from the same origin is not parsed again');
});

// Review P2 on #1719: the page can reload a sheet at the same URL with new CSS (re-linked, no-cache). The update reads the
// latest response, and the next reset snapshot carries the new bytes, not the first ones.
test('Row 487: a sheet update reads the new response, and the next reset snapshot carries it', async () => {
 let body = '.a{color:red}'; const reads = [];
 const mirror = new Mirror2({ host: { browser: { responseBodies: { async read(_world, address) { reads.push(address); return Buffer.from(body); } } } } });
 const parses = []; mirror.evaluate = sheetPage(parses);
 const page = { connection: { async send(method) { throw Error(`unexpected ${method}`); } }, sessionId: 'S', frame: { id: 'F', url: 'https://example.com/' }, ref: 'observer' };
 const url = 'https://cdn.example.com/live.css';
 assert.equal(await mirror.crossOriginSheet(page, url, 'n4'), '.a{color:red}');
 body = '.a{color:green}';
 assert.equal(await mirror.crossOriginSheet(page, url), '.a{color:green}', 'the update reads the latest response');
 assert.equal(await mirror.crossOriginSheet(page, url, 'n4'), '.a{color:green}', 'a later reset snapshot carries the new bytes');
 assert.equal(reads.length, 2, 'the reset still reads nothing again');
 assert.deepEqual(parses, ['.a{color:red}', '.a{color:green}'], 'each distinct text parses once');
});

test('MP-08/MP-10: the normalized sheet cache stays within its entry and size bounds',()=>{
 const cache=new ParsedSheets(2,10);
 cache.put('a','1234');cache.put('b','1234');cache.take('a');cache.put('c','1234');
 assert.deepEqual([...cache.bodies.keys()],['a','c'],'the least recently used body leaves first');
 cache.put('d','123456789');assert.deepEqual([...cache.bodies.keys()],['d']);assert.equal(cache.size,9);
 cache.put('e','12345678901');assert.equal(cache.bodies.has('e'),false,'a body larger than the bound is not kept');
});

test('MP-10 M2: first-packet font bytes use the completed response before the Page content gate',async()=>{
 const body=Buffer.alloc(48);body.write('wOF2');const calls=[];
 const world={connection:{async send(method){calls.push(method);throw Error('unrelated document resources are still loading')}},sessionId:'S',frame:{id:'F',loaderId:'D'},ref:'observer'};
 const mirror=new Mirror2({host:{browser:{responseBodies:{async read(actual,address){assert.equal(actual,world);assert.equal(address,'https://public.example/font.woff2');return body}}}}});
 mirror.evaluate=async(_world,expression)=>expression.includes('nearImages')?{near:[],all:[]}:['r1'];const entry={key:'r1',url:'https://public.example/font.woff2',kind:'font',state:'new'};
 const out=await mirror.materializeWorld(world,[entry],0,262144,{issued:0,movedAt:0,loadedCount:1,resources:new Map([['r1',entry]])});assert.equal(out[0].mime_type,'font/woff2');assert.deepEqual(calls,[]);
});

// transport5 (bbc.com/news: 531 KB of fonts on every page of the site): a font the viewer retains from an earlier document
// is named, not sent again. Only fonts: other resources keep their per-document delivery.
test('MIRROR-P2: a font the viewer retains is sent by reference; other bytes and unknown fonts travel whole',async()=>{
 const font=Buffer.alloc(48);font.write('wOF2');const image=Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==','base64');
 const id=bytes=>createHash('sha256').update(bytes).digest('hex');
 const world={connection:{async send(){throw Error('unrelated document resources are still loading')}},sessionId:'S',frame:{id:'F',loaderId:'D'},ref:'observer'};
 const mirror=new Mirror2({host:{browser:{responseBodies:{async read(_world,address){return address.endsWith('.woff2')?font:image}}}}});
 mirror.evaluate=async(_world,expression)=>expression.includes('nearImages')?{near:[],all:[]}:['r1','r2','r3'];
 const due=()=>[{key:'r1',url:'https://public.example/a.woff2',kind:'font',state:'new'},{key:'r2',url:'https://public.example/b.png',kind:'image',state:'new'}];
 const known={issued:0,movedAt:0,loadedCount:1,knownFonts:new Set([id(font).slice(0,24),id(image).slice(0,24)]),resources:new Map()};
 const out=await mirror.materializeWorld(world,due(),0,262144,known);
 assert.deepEqual(out.find(r=>r.key==='r1'),{key:'r1',resource_id:id(font),mime_type:'font/woff2',data_base64:'',retained:true});
 assert.equal(out.find(r=>r.key==='r2').data_base64.length>0,true,'an image is never retained across documents');
 const fresh=await mirror.materializeWorld(world,due(),0,262144,{issued:0,movedAt:0,loadedCount:1,knownFonts:new Set(),resources:new Map()});
 assert.equal(fresh.find(r=>r.key==='r1').data_base64,font.toString('base64'),'a font the viewer does not retain travels whole');
});

test('MIRROR-P2: a reset credit lists the fonts the viewer retains and a malformed list is refused',async()=>{
 const mirror=new Mirror2({host:{}}),stream={chain:Promise.resolve(),issued:0},a='a'.repeat(24);mirror.packet=async()=>({sequence:1});
 await mirror.next(stream,{after_sequence:0,known_fonts:[a]},'scope');assert.deepEqual([...stream.knownFonts],[a]);
 await mirror.next(stream,{after_sequence:1},'scope');assert.deepEqual([...stream.knownFonts],[a],'an unchanged list is not repeated');
 await mirror.next(stream,{after_sequence:0},'scope');assert.deepEqual([...stream.knownFonts],[],'a reset without a list means the viewer retains no font');
 for(const known_fonts of [false,['not-a-digest'],Array(129).fill(a)]) await assert.rejects(mirror.next(stream,{known_fonts},'scope'),/invalid mirror font dictionary/);
});

// Review #1016 @f0ccdb5c2 P2 (protocol 530): mirrored undo/redo arrive as named mirror keys and resolve to the
// editor's own chords under the mirror's guard (observed frames, live focus, epoch); other names stay plain keys.
test('MP-08/MP-11 mirrored Ctrl+Z / Ctrl+Shift+Z resolve to modifier chords under the mirror guard', async () => {
  const policy = {}, world = { contextId: 7, sessionId: 's', frame: { id: 'f', loaderId: 'doc' }, ref: 'm' };
  const connection = { isOpen: () => true, send: async () => ({ frameTree: { frame: { loaderId: 'doc' } } }) };
  world.connection = connection;
  const tab = { tab_id: 't', target_id: 'target', document_id: 'doc' };
  const stream = { id: 's', world, tab_id: 't', document_id: 'doc', policy, issued: 1, resetAt: 1, attrSequence: new Map(), frameSlots: new Map(), frames: new Map() };
  const mirror = new Mirror2({ host: { generation: 1, protection: policy, browser: { connection } }, assertWebTab() {}, require: () => stream });
  mirror.world = async () => world;
  for (const [key, expected] of [
    ['Ctrl+B', { kind: 'key', key: 'b', modifiers: 2 }],
    ['Ctrl+I', { kind: 'key', key: 'i', modifiers: 2 }],
    ['Ctrl+U', { kind: 'key', key: 'u', modifiers: 2 }],
    ['Ctrl+Shift+X', { kind: 'key', key: 'x', modifiers: 10 }],
    ['Ctrl+/', { kind: 'key', key: '/', modifiers: 2 }],
    ['Ctrl+Z', { kind: 'key', key: 'z', modifiers: 2 }],
    ['Ctrl+Shift+Z', { kind: 'key', key: 'z', modifiers: 10 }],
    ['Ctrl+K', { kind: 'key', key: 'k', modifiers: 2 }],
    ['Ctrl+Enter', { kind: 'key', key: 'Enter', modifiers: 2 }],
    ['Ctrl+W', { kind: 'key', key: 'Ctrl+W' }],
    ['Ctrl+L', { kind: 'key', key: 'Ctrl+L' }],
    ['Ctrl+R', { kind: 'key', key: 'Ctrl+R' }],
    ['Ctrl+F', { kind: 'key', key: 'Ctrl+F' }],
    ['Ctrl+P', { kind: 'key', key: 'Ctrl+P' }],
    ['Ctrl+Shift+S', { kind: 'key', key: 'Ctrl+Shift+S' }],
    ['Ctrl+Shift+I', { kind: 'key', key: 'Ctrl+Shift+I' }],
    ['Tab', { kind: 'key', key: 'Tab' }],
    ['constructor', { kind: 'key', key: 'constructor' }],
  ]) {
    const resolved = await mirror.resolveInput(stream, tab, { subscription_id: 's', sequence: 1, action: { kind: 'key', key } }, 'scope');
    assert.deepEqual(resolved.input, expected, key);
    assert.equal(typeof resolved.guard, 'function');
  }
});

// MP-08/MP-10/MP-11: fixed timing labels never expose document identity or content.
test('MP-10: mirror world attributes target, observer installation and CSS setup separately', async () => {
  const marks = [], connection = { send: async method => method === 'Page.getFrameTree' ? { frameTree: { frame: { id: 'frame', loaderId: 'doc' } } } : { result: { value: true } } };
  const mirror = new Mirror2({ host: { timing: (stage, at) => marks.push([stage, at]), browser: { resolvePageTarget: async () => ({ connection, sessionId: 'session' }), ensureFocusWorld: async () => ({ contextId: 1 }) } } });
  mirror.watchCss = async () => {};
  await mirror.world({ target_id: 'target', document_id: 'doc' }, { id: 'stream' });
  assert.deepEqual(marks.map(([stage]) => stage), ['mirror2_world_target', 'mirror2_world_install', 'mirror2_world_css']);
  assert.ok(marks.every(([, at]) => Number.isFinite(at)));
});

test('MP-10: an older credit base does not resend a 700 KB packet still in transit', () => {
  const stream = { issued: 2 }, service = { host: {}, streams: new Map([['s', stream]]), require() {} }, mirror = new Mirror2(service);
  mirror.remember(stream, 2, { wire: 2, sequence: 2, packet_base64: 'a'.repeat(700_000) }, false);
  stream.history.get(2).at = Date.now() - 2000;
  const command = { subscription_id: 's', generation: 1, after_sequence: 1 };
  assert.equal(mirror.lost(stream, command, 'scope'), null);
  assert.equal(mirror.lost(stream, { ...command, resend: true }, 'scope', true), stream.history.get(2).wire, 'explicit recovery still returns the original packet');
});

test('MP-10: CSS activation does not block the first mirror world', async () => {
  const mirror = new Mirror2({ host: {} });
  let finish;
  mirror.evaluate = async () => false;
  mirror.css.watch = () => new Promise(resolve => { finish = resolve; });
  const world = { sessionId: 's' };
  try {
    assert.equal(await Promise.race([mirror.watchCss(world, 'f', 'stream').then(() => true), new Promise(resolve => setTimeout(() => resolve(false), 50))]), true);
  } finally { finish(); }
});

test('MP-10: a current event-bound frame avoids duplicate cold target/frame queries', async () => {
 const frame={id:'f',loaderId:'doc'},connection={send:async(method)=>{assert.equal(method,'Runtime.evaluate');return{result:{value:true}}}};
 const browser={currentPageFrame:()=>({connection,sessionId:'s',frame,navigatedAt:1}),resolvePageTarget:async()=>{throw Error('duplicate target lookup')},ensureFocusWorld:async()=>({contextId:1})};
 const mirror=new Mirror2({host:{browser}});mirror.watchCss=async()=>{};
 assert.equal((await mirror.world({target_id:'t',document_id:'doc'},{id:'stream'})).frame,frame);
});

test('MP-11 retained sheet advertisements are bounded before issuing a credit', async () => {
 const mirror=new Mirror2({host:{}}),stream={chain:Promise.resolve(),issued:0};mirror.packet=async()=>({sequence:1});
 for(const known_sheets of [false,['not-a-digest'],Array(129).fill('a'.repeat(24))]) await assert.rejects(mirror.next(stream,{known_sheets},'scope'),/invalid mirror sheet dictionary/);
 assert.equal((await mirror.next(stream,{known_sheets:['a'.repeat(24)]},'scope')).sequence,1);
});

test('MP-08/MP-09/MP-10/MP-11 a reset credit lists the retained sheets and later credits keep that list until they change it', async () => {
 const mirror=new Mirror2({host:{}}),stream={chain:Promise.resolve(),issued:0},a='a'.repeat(24),b='b'.repeat(24);mirror.packet=async()=>({sequence:1});
 await mirror.next(stream,{after_sequence:0,known_sheets:[a]},'scope');assert.deepEqual(stream.knownSheets,[a]);
 await mirror.next(stream,{after_sequence:1},'scope');assert.deepEqual(stream.knownSheets,[a],'an unchanged list is not repeated on every credit');
 await mirror.next(stream,{after_sequence:1,known_sheets:[a,b]},'scope');assert.deepEqual(stream.knownSheets,[a,b]);
 await mirror.next(stream,{after_sequence:0},'scope');assert.deepEqual(stream.knownSheets,[],'a reset without a list means the viewer retains nothing');
});

test('MP-10 independent sheet bodies overlap in batches of at most four and retain cascade order', async () => {
 const mirror=new Mirror2({host:{}});let active=0,peak=0;
 mirror.crossOriginSheet=async(_world,url)=>{peak=Math.max(peak,++active);await new Promise(resolve=>setTimeout(resolve,2));active--;return url;};
 const sheets=Array.from({length:10},(_,n)=>({id:`n${n}`,url:`sheet${n}`}));
 const ops=await mirror.sheetOps({},sheets);
 assert.equal(peak,4);assert.deepEqual(ops.map(op=>op.id),sheets.map(sheet=>sheet.id));
});

// transport5 (github.com links one 330 KB sheet six times): a first paint prunes it against the same document each time, so one
// read answers every link of the top document; a sheet in another root is pruned against that root and is read for itself.
test('MIRROR-P2: a sheet the document links several times is read once for the first paint, per root otherwise',async()=>{
 const mirror=new Mirror2({host:{}});const reads=[];
 mirror.crossOriginSheet=async(_world,url,usedBy)=>{reads.push([url,usedBy]);return [`css:${url}`,`used:${usedBy}`];};
 const sheets=[{id:'n1',url:'s.css',top:true},{id:'n2',url:'s.css',top:true},{id:'n3',url:'s.css'},{id:'n4',url:'t.css',top:true}];
 const ops=await mirror.sheetOps({},sheets,true);
 assert.deepEqual(reads.map(([url])=>url).sort(),['s.css','s.css','t.css'],'two top-document links of s.css share one read; the shadow-root link reads again');
 assert.deepEqual(ops.map(op=>op.id),['n1','n2','n3','n4'],'every link keeps its own op');
 assert.deepEqual(ops.filter(op=>op.css==='used:n1').map(op=>op.id),['n1','n2']);
 reads.length=0;await mirror.sheetOps({},[{id:'n1',url:'s.css'},{id:'n2',url:'s.css'}]);
 assert.equal(reads.length,1,'a later change carries the full text, the same for every root');
});

test('MP-08/MP-10/MP-11 native navigation preview precedes observer work and retires old input epochs', async () => {
 const tab={tab_id:'t',target_id:'T',document_id:'new'},stream={tab_id:'t',scope:'scope',navigationPreview:true,issued:5,document_id:'old',resetAt:1};
 const host={generation:1,pageSize,scales:new Map(),protection:{},browser:{},mirrorTarget:async()=>tab};
 const mirror=new Mirror2({host,require:()=>stream,streams:new Map([['s',stream]])});
 let retired=0;mirror.regions.retireStream=()=>{retired++};mirror.world=async()=>{throw Error('observer must not delay preview')};
 const packet=await mirror.packet(stream,{subscription_id:'s',generation:1,after_sequence:5},'scope');
 assert.equal(packet.fallback,'navigation_preview');assert.equal(packet.document_id,'new');assert.equal(packet.snapshot_complete,false);
 assert.equal(stream.issued,6);assert.equal(stream.resetAt,7);assert.equal(retired,1);
 assert.equal(stream.document_id,'old','actual snapshot must still reset');
 await assert.rejects(mirror.packet(stream,{subscription_id:'s',generation:1,after_sequence:6},'scope'),/observer must not delay preview/);
});

test('MP-08/MP-10/MP-11 explicit handover flush ends older polls before a fresh drain', async()=>{
 const stream={chain:Promise.resolve(),issued:2},mirror=new Mirror2({host:{}});let hurried=0;
 mirror.hurry=s=>{s.hurry=(s.hurry??0)+1;hurried++};mirror.packet=async(_s,c,_scope,_signal,deadline)=>{assert.equal(c.flush,true);assert(deadline<=Date.now());return{sequence:3}};
 await mirror.next(stream,{subscription_id:'s',generation:1,after_sequence:2,wait_ms:0,flush:true},'scope');assert.equal(hurried,1);
});

test('MP-08/MP-10/MP-11 a navigation that commits during a credit moves that credit to the new document instead of failing it',async()=>{
 const stream={chain:Promise.resolve(),issued:2},mirror=new Mirror2({host:{}}),moved=()=>Object.assign(new Error('browser mirror document retired'),{code:'stale_document_reference'});
 const asked=[];mirror.packet=async()=>{asked.push(asked.length);if(asked.length<3)throw moved();return{sequence:3,reset:true,document_id:'D2'}};
 const packet=await mirror.next(stream,{subscription_id:'s',generation:1,after_sequence:2,wait_ms:0},'scope');
 assert.deepEqual([packet.document_id,asked.length],['D2',3],'the credit went on with the new document within its own answer');
 mirror.packet=async()=>{throw new Error('MP-11: stale mirror protection policy or subscription')};
 await assert.rejects(mirror.next(stream,{subscription_id:'s',generation:1,after_sequence:3,wait_ms:0},'scope'),/stale mirror protection policy/,'only a moved document is observed again');
 const abort=new AbortController();abort.abort();mirror.packet=async()=>{throw moved()};
 await assert.rejects(mirror.next(stream,{subscription_id:'s',generation:1,after_sequence:3,wait_ms:0},'scope',{signal:abort.signal}),{code:'stale_document_reference'},'a cancelled credit does not loop');
});

test('MP-08/MP-10/MP-11 native preview follows a document transition, not initial attachment',async()=>{
 const tab={tab_id:'t',target_id:'T',document_id:'initial'},stream={tab_id:'t',scope:'scope',navigationPreview:true,initialDocument:'initial',issued:0};
 const mirror=new Mirror2({host:{generation:1,pageSize,scales:new Map(),protection:{},browser:{},mirrorTarget:async()=>tab},require:()=>stream,streams:new Map([['s',stream]])});
 mirror.world=async()=>{throw Error('initial document uses the ordinary mirror path')};
 await assert.rejects(mirror.packet(stream,{subscription_id:'s',generation:1,after_sequence:0},'scope'),/initial document uses the ordinary mirror path/);
 tab.document_id='typed';mirror.regions.retireStream=()=>{};
 const packet=await mirror.packet(stream,{subscription_id:'s',generation:1,after_sequence:0},'scope');
 assert.equal(packet.fallback,'navigation_preview');assert.equal(packet.document_id,'typed');
});

test('MP-08/MP-10/MP-11 mirror preparation does not wait for an unavailable native preview',async()=>{
 const tab={tab_id:'t',target_id:'T',document_id:'new'},stream={tab_id:'t',scope:'scope',navigationPreview:true,previewDocument:'new',issued:6,document_id:'old',resetAt:7};
 const host={generation:1,pageSize,scales:new Map(),protection:{},browser:{},displays:new Map(),chromium:{desktop:{binding:()=>({})}},mirrorTarget:async()=>tab};
 const mirror=new Mirror2({host,require:()=>stream,streams:new Map([['s',stream]])});
 let reached=false;const abort=new AbortController();
 mirror.world=async()=>{reached=true;throw Error('ordinary mirror preparation')};
 const pending=mirror.packet(stream,{subscription_id:'s',generation:1,after_sequence:6},'scope',abort.signal).catch(error=>error);
 try {
  await new Promise(setImmediate);
  assert.equal(reached,true,'preparing a mirror must not depend on the optional native producer starting');
  assert.match((await pending).message,/ordinary mirror preparation/);
 } finally {abort.abort();await pending;}
});

for(const reply of ['evicted','delta','rejected'])test('MP-08/MP-10/MP-11 navigation during '+reply+' refuses before a snapshot or renderer query',async()=>{
 const policy={targets:[]},tab={tab_id:'t',target_id:'T',document_id:'D1'},documents=new Map([['T','D1']]),calls=[];
 const connection={isOpen:()=>true,send:async method=>{calls.push(method);return{frameTree:{frame:{loaderId:'D2'}}};}};
 const world={connection,sessionId:'S',frame:{loaderId:'D1'},ref:'m'};
 const stream={tab_id:'t',world,issued:1,document_id:'D1',policy,fallback:null,header:{},resources:new Map(),attrSequence:new Map(),ownScrolls:new Map(),frames:new Map(),frameSlots:new Map(),frameSlot:0,tileKeys:''};
 const host={protection:policy,generation:1,pageSize,scales:new Map(),tabs:new Map([['t',tab]]),displayTarget:async()=>tab,browser:{connection,documentIdsByTarget:documents,sessionsByTarget:new Map([['T','S']])}};
 const mirror=new Mirror2({host,require:()=>stream,streams:new Map([['s',stream]])});
 const delta={ops:[],changed:[],resources:[],sheets:[],scroll:[0,0],focused:null,selection:null,fragment:null,opaque:false,pressed:0,nodes:[],root:'n1'};
 mirror.evaluate=async(_,expression)=>{calls.push(expression);if(expression==='m.drain()'){documents.set('T','D2');if(reply==='rejected')throw Error('context destroyed');return reply==='evicted'?{resync:'evicted'}:delta;}return delta;};
 mirror.frames={attach:async()=>({records:[],ops:[],opaque:[]}),drain:async()=>({ops:[],resources:[],changed:[]}),project:(_,source)=>source};mirror.materialize=async()=>[];mirror.sheetOps=async()=>[];mirror.tiles=async()=>[];
 let refused;try{await mirror.packet(stream,{subscription_id:'s',generation:1,after_sequence:1},'scope');}catch(error){refused=error;}
 assert(!calls.includes('m.snapshot()'),'a reused execution-context id must not resnapshot the new page under the old credit');
 assert(!calls.includes('Page.getFrameTree'),'the ordered navigation event already proves retirement; no renderer query');
 assert.equal(refused?.code,'stale_document_reference');
});

test('MP-11 #1016 review 2: a completed early packet is retired when protection changes before the first credit', async () => {
 const policy={targets:[],values:[]},tab={tab_id:'t',target_id:'T',document_id:'D1'};
 const connection={isOpen:()=>true,send:async()=>({})};
 const world={connection,sessionId:'S',frame:{loaderId:'D1'},ref:'m'};
 const stream={id:'s',chain:Promise.resolve(),tab_id:'t',world,issued:0,document_id:null,policy:null,fallback:null,header:{},resources:new Map(),attrSequence:new Map(),ownScrolls:new Map(),frames:new Map(),frameSlots:new Map(),frameSlot:0,tileKeys:''};
 const host={protection:policy,generation:1,pageSize,scales:new Map(),tabs:new Map([['t',tab]]),displayTarget:async()=>tab,mirrorTarget:async()=>tab,browser:{connection,documentIdsByTarget:new Map([['T','D1']]),sessionsByTarget:new Map([['T','S']])}};
 const service={streams:new Map([['s',stream]]),require:()=>stream};
 const mirror=new Mirror2({host,...service});let field='old secret',snapshots=0;
 mirror.evaluate=async(_,expression)=>{if(expression==='m.snapshot()'){snapshots++;return{root:'n1',nodes:[{id:'n1',parent:null,kind:'element',tag:'input',attrs:{value:field}}],sheets:[],resources:[],scroll:[0,0],focused:null,selection:null,fragment:null,snapshot_complete:true};}return {ops:[],changed:[],resources:[],sheets:[],scroll:[0,0]};};
 mirror.frames={attach:async()=>({records:[],ops:[],opaque:[]}),drain:async()=>({ops:[],resources:[],changed:[]}),project:(_,source)=>source,opaqueBoxes:async()=>[]};mirror.materialize=async()=>[];mirror.sheetOps=async()=>[];mirror.tiles=async()=>[];mirror.markClosedHosts=async()=>{};
 mirror.begin(stream,'scope',1);
 await stream.early;assert.equal(snapshots,1,'the early packet was really built');
 host.protection={targets:[],values:['old secret']};stream.policy=null;stream.resources.clear();field='[protected]';
 const packet=await mirror.next(stream,{subscription_id:'s',generation:1,after_sequence:0,wait_ms:0},'scope');
 assert.equal(snapshots,2,'the first credit after a protection change builds under the new policy');
 assert(!JSON.stringify(packet).includes('old secret'),'no pre-update form data reaches the viewer');
});

test('MP-11 #1016 @95ed0bdc8 review 1: a protection change retires cached credit replies and resend history', async () => {
 const policy={targets:[],values:[]},tab={tab_id:'t',target_id:'T',document_id:'D1'};
 const connection={isOpen:()=>true,send:async()=>({})};
 const world={connection,sessionId:'S',frame:{loaderId:'D1'},ref:'m'};
 const stream={id:'s',wire:2,chain:Promise.resolve(),tab_id:'t',world,issued:0,document_id:null,policy:null,fallback:null,header:{},resources:new Map(),attrSequence:new Map(),ownScrolls:new Map(),frames:new Map(),frameSlots:new Map(),frameSlot:0,tileKeys:''};
 const host={protection:policy,generation:1,pageSize,scales:new Map(),tabs:new Map([['t',tab]]),displayTarget:async()=>tab,mirrorTarget:async()=>tab,browser:{connection,documentIdsByTarget:new Map([['T','D1']]),sessionsByTarget:new Map([['T','S']])}};
 const mirror=new Mirror2({host,streams:new Map([['s',stream]]),require:()=>stream});let field='old secret',snapshots=0;
 mirror.evaluate=async(_,expression)=>{if(expression==='m.snapshot()'){snapshots++;return{root:'n1',nodes:[{id:'n1',parent:null,kind:'element',tag:'input',attrs:{value:field}}],sheets:[],resources:[],scroll:[0,0],focused:null,selection:null,fragment:null,snapshot_complete:true};}return {ops:[],changed:[],resources:[],sheets:[],scroll:[0,0]};};
 mirror.frames={attach:async()=>({records:[],ops:[],opaque:[]}),drain:async()=>({ops:[],resources:[],changed:[]}),project:(_,source)=>source,opaqueBoxes:async()=>[]};mirror.materialize=async()=>[];mirror.sheetOps=async()=>[];mirror.tiles=async()=>[];mirror.markClosedHosts=async()=>{};
 const credit=(command_id,after,extra={})=>mirror.next(stream,{subscription_id:'s',generation:1,command_id,after_sequence:after,wait_ms:0,...extra},'scope');
 const first=await credit('c1',0);assert(JSON.stringify(first).includes('old secret'),'the field is plain under the first policy');
 const second=await credit('c2',first.sequence);
 assert.equal(await credit('c1',0),first,'before a change a lost reply is replayed');
 host.protection={targets:[],values:['old secret']};field='[protected]';mirror.invalidate(stream);
 const count=snapshots,resent=await credit('r1',first.sequence,{resend:true});
 assert.notEqual(resent,second,'resend history from the old policy is not returned');
 assert.equal(resent.reset,true);assert.equal(snapshots,count+1,'recovery is a fresh protected reset');
 assert(!JSON.stringify(resent).includes('old secret'));
 const replayed=await credit('c1',0);
 assert.notEqual(replayed,first,'a completed reply cached under the old policy is not replayed');
 assert(!JSON.stringify(replayed).includes('old secret'),'the replay carries no pre-protection value');
});

test('MIRROR-P3-FOLLOWUP the full text of every sheet a delta reports travels in steps of the packet budget, the rest on the quiet credits after', async () => {
 const policy={targets:[],values:[]},tab={tab_id:'t',target_id:'T',document_id:'D1'};
 const connection={isOpen:()=>true,send:async()=>({})};
 const world={connection,sessionId:'S',frame:{loaderId:'D1'},ref:'m'};
 const stream={id:'s',wire:2,chain:Promise.resolve(),tab_id:'t',world,issued:0,document_id:null,policy:null,fallback:null,header:{},resources:new Map(),attrSequence:new Map(),ownScrolls:new Map(),frames:new Map(),frameSlots:new Map(),frameSlot:0,tileKeys:''};
 const host={protection:policy,generation:1,pageSize,scales:new Map(),tabs:new Map([['t',tab]]),displayTarget:async()=>tab,mirrorTarget:async()=>tab,browser:{connection,documentIdsByTarget:new Map([['T','D1']]),sessionsByTarget:new Map([['T','S']])}};
 const mirror=new Mirror2({host,streams:new Map([['s',stream]]),require:()=>stream});let reported=false;
 const sheet=id=>({op:'css',id,css:'x'.repeat(100_000)});
 mirror.evaluate=async(_,expression)=>{if(expression.startsWith('m.snapshot'))return{root:'n1',nodes:[{id:'n1',parent:null,kind:'element',tag:'div',attrs:{}}],sheets:[],resources:[],scroll:[0,0],focused:null,selection:null,fragment:null,snapshot_complete:true};
  const sheets=reported||expression!=='m.drain()'?[]:['a','b','c','d'].map(id=>({id,url:id+'.css'}));reported||=expression==='m.drain()';return {ops:[],changed:[],resources:[],sheets,scroll:[0,0],focused:null,selection:null,fragment:null};};
 mirror.frames={attach:async()=>({records:[],ops:[],opaque:[]}),drain:async()=>({ops:[],resources:[],changed:[]}),project:(_,source)=>source,opaqueBoxes:async()=>[]};mirror.materialize=async()=>[];mirror.tiles=async()=>[];mirror.markClosedHosts=async()=>{};
 mirror.sheetOps=async(_world,reports=[])=>reports.map(report=>sheet(report.id));mirror.encode=async(_,packet)=>packet;
 const credit=(after,wait_ms=0)=>mirror.next(stream,{subscription_id:'s',generation:1,after_sequence:after,wait_ms},'scope');
 const css=packet=>(packet.ops??[]).filter(op=>op.op==='css').map(op=>op.id);
 const first=await credit(0);
 const delta=await credit(first.sequence);
 assert.deepEqual(css(delta),['a','b','c'],'the packet budget (256 KiB) ends after the sheet that crosses it');
 assert.deepEqual(stream.deferredSheets.map(op=>op.id),['d'],'the rest waits');
 stream.deferredAt=Date.now()-2000;
 const rest=await credit(delta.sequence);
 assert.deepEqual(css(rest),['d'],'and arrives on the next credit');
});

test('MIRROR-P2-SHEETS-COLD a first paint reads its sheets while the closed roots and child frames are inspected', async () => {
 const policy={targets:[],values:[]},tab={tab_id:'t',target_id:'T',document_id:'D1'};
 const connection={isOpen:()=>true,send:async()=>({})};
 const world={connection,sessionId:'S',frame:{loaderId:'D1'},ref:'m'};
 const stream={id:'s',wire:2,chain:Promise.resolve(),tab_id:'t',world,issued:0,document_id:null,policy:null,fallback:null,header:{},resources:new Map(),attrSequence:new Map(),ownScrolls:new Map(),frames:new Map(),frameSlots:new Map(),frameSlot:0,tileKeys:''};
 const host={protection:policy,generation:1,pageSize,scales:new Map(),tabs:new Map([['t',tab]]),displayTarget:async()=>tab,mirrorTarget:async()=>tab,browser:{connection,documentIdsByTarget:new Map([['T','D1']]),sessionsByTarget:new Map([['T','S']])}};
 const mirror=new Mirror2({host,streams:new Map([['s',stream]]),require:()=>stream});
 mirror.evaluate=async(_,expression)=>expression.startsWith('m.snapshot')?{root:'n1',nodes:[{id:'n1',parent:null,kind:'element',tag:'div',attrs:{}}],sheets:[{id:'s1',url:'a.css'}],resources:[],scroll:[0,0],focused:null,selection:null,fragment:null,snapshot_complete:true}:{ops:[],changed:[],resources:[],sheets:[],scroll:[0,0],focused:null,selection:null,fragment:null};
 const events=[];let releaseClosed;const closed=new Promise(resolve=>{releaseClosed=resolve});
 mirror.markClosedHosts=async()=>{events.push('closed start');await closed;events.push('closed end')};
 mirror.frames={attach:async()=>{events.push('frames');return{records:[],ops:[],opaque:[]}},drain:async()=>({ops:[],resources:[],changed:[]}),project:(_,source)=>source,opaqueBoxes:async()=>[]};mirror.materialize=async()=>[];mirror.tiles=async()=>[];
 mirror.sheetOps=async()=>{events.push('sheets start');await new Promise(resolve=>setTimeout(resolve,20));events.push('sheets end');return[]};mirror.encode=async(_,packet)=>packet;
 const packet=mirror.next(stream,{subscription_id:'s',generation:1,after_sequence:0,wait_ms:0},'scope');
 for(let waited=0;waited<500&&!events.includes('sheets end');waited+=10)await new Promise(resolve=>setTimeout(resolve,10));
 assert.deepEqual(events,['sheets start','closed start','sheets end'],'the sheets are read while the closed roots are inspected');
 releaseClosed();await packet;
 assert.deepEqual(events.slice(0,5),['sheets start','closed start','sheets end','closed end','frames'],'the child frames follow the closed roots');
});

test('F-5 a page resize during an observation re-snapshots the stream without refusing input as a stale protection policy', async () => {
 const policy={targets:[],values:[]},tab={tab_id:'t',target_id:'T',document_id:'D1'};
 const connection={isOpen:()=>true,send:async()=>({})};
 const world={connection,sessionId:'S',frame:{loaderId:'D1'},ref:'m'};
 const stream={id:'s',wire:2,chain:Promise.resolve(),tab_id:'t',world,issued:0,document_id:null,policy:null,fallback:null,header:{},resources:new Map(),attrSequence:new Map(),ownScrolls:new Map(),frames:new Map(),frameSlots:new Map(),frameSlot:0,tileKeys:''};
 let revision=0;
 const host={protection:policy,generation:1,pageSize,layoutRevision:()=>revision,scales:new Map(),tabs:new Map([['t',tab]]),displayTarget:async()=>tab,mirrorTarget:async()=>tab,browser:{connection,documentIdsByTarget:new Map([['T','D1']]),sessionsByTarget:new Map([['T','S']])}};
 const mirror=new Mirror2({host,streams:new Map([['s',stream]]),require:()=>stream});
 mirror.evaluate=async(_,expression)=>expression==='m.snapshot()'?{root:'n1',nodes:[{id:'n1',parent:null,kind:'element',tag:'input',attrs:{}}],sheets:[],resources:[],scroll:[0,0],focused:null,selection:null,fragment:null,snapshot_complete:true}:{ops:[],changed:[],resources:[],sheets:[],scroll:[0,0],focused:null,selection:null};
 mirror.frames={attach:async()=>({records:[],ops:[],opaque:[]}),drain:async()=>({ops:[],resources:[],changed:[]}),project:(_,source)=>source,opaqueBoxes:async()=>[]};mirror.materialize=async()=>[];mirror.sheetOps=async()=>[];mirror.tiles=async()=>[];mirror.markClosedHosts=async()=>{};
 const credit=(command_id,after)=>mirror.next(stream,{subscription_id:'s',generation:1,command_id,after_sequence:after,wait_ms:0},'scope');
 const first=await credit('c1',0);
 // The viewer's first resize of a cold kernel lands while a packet is being observed.
 const observed=mirror.layoutKey('t');revision++;
 assert.throws(()=>mirror.layoutMoved(stream,tab,observed),/layout changed during observation/);
 const refusal=await mirror.resolveInput(stream,tab,{subscription_id:'s',sequence:first.sequence,action:{kind:'text',text:'a'}},'scope').then(()=>null,error=>error);
 assert(!/stale mirror protection policy/.test(refusal?.message??''),'the click or key made at that moment is not refused: nothing protected changed');
 const next=await credit('c2',first.sequence);
 assert.equal(next.reset,true,'the stream still re-snapshots at the new size');
});

test('a first copy does not wait for the answer who takes the wheel; the answer wakes the next credit', async () => {
 const policy={targets:[],values:[]},tab={tab_id:'t',target_id:'T',document_id:'D1'};let answer;const listeners=new Promise(resolve=>{answer=()=>resolve({listeners:[{type:'wheel',passive:false}]});});
 const connection={isOpen:()=>true,send:async method=>method==='DOMDebugger.getEventListeners'?listeners:{result:{objectId:'o'}}};
 const world={connection,sessionId:'S',frame:{loaderId:'D1'},ref:'m'};
 const stream={id:'s',wire:2,chain:Promise.resolve(),tab_id:'t',world,issued:0,document_id:null,policy:null,fallback:null,header:{},resources:new Map(),attrSequence:new Map(),ownScrolls:new Map(),frames:new Map(),frameSlots:new Map(),frameSlot:0,tileKeys:''};
 const host={protection:policy,generation:1,pageSize,scales:new Map(),tabs:new Map([['t',tab]]),displayTarget:async()=>tab,mirrorTarget:async()=>tab,browser:{connection,documentIdsByTarget:new Map([['T','D1']]),sessionsByTarget:new Map([['T','S']])}};
 const mirror=new Mirror2({host,streams:new Map([['s',stream]]),require:()=>stream}),asked=[];
 mirror.evaluate=async(_,expression)=>{asked.push(expression);return expression==='m.snapshot()'?{root:'n1',nodes:[{id:'n1',parent:null,kind:'element',tag:'div',attrs:{}}],sheets:[],resources:[],scroll:[0,0],focused:null,selection:null,fragment:null,snapshot_complete:true}:{ops:[],changed:[],resources:[],sheets:[],scroll:[0,0],focused:null,selection:null};};
 mirror.frames={attach:async()=>({records:[],ops:[],opaque:[]}),drain:async()=>({ops:[],resources:[],changed:[]}),project:(_,source)=>source,opaqueBoxes:async()=>[]};mirror.materialize=async()=>[];mirror.sheetOps=async()=>[];mirror.tiles=async()=>[];
 const credit=(command_id,after)=>mirror.next(stream,{subscription_id:'s',generation:1,command_id,after_sequence:after,wait_ms:0},'scope');
 const first=await credit('c1',0);assert.equal(first.reset,true);assert.equal(first.page_wheel,false);
 asked.length=0;answer();await new Promise(resolve=>setTimeout(resolve,10));
 assert.deepEqual(asked,['m.wake()']);assert.equal((await credit('c2',first.sequence)).page_wheel,true);
});

test('Row 487 protocol 1015: a layout_delta stream follows a page resize by a delta that carries the new size, never a reset', async () => {
 const policy={targets:[],values:[]},tab={tab_id:'t',target_id:'T',document_id:'D1'};
 const connection={isOpen:()=>true,send:async()=>({})};
 const world={connection,sessionId:'S',frame:{loaderId:'D1'},ref:'m'};
 const make=(extra)=>({id:'s',wire:2,chain:Promise.resolve(),tab_id:'t',world,issued:0,document_id:null,policy:null,fallback:null,header:{},resources:new Map(),attrSequence:new Map(),ownScrolls:new Map(),frames:new Map(),frameSlots:new Map(),frameSlot:0,tileKeys:'',...extra});
 const run=async(extra,{complete=true}={})=>{
  let size={width:1032,height:527},revision=0,snapshots=0,stills=0,mutate=null;
  const stream=make(extra);
  const host={protection:policy,generation:1,pageSize:()=>({...size}),layoutRevision:()=>revision,scales:new Map(),tabs:new Map([['t',tab]]),displayTarget:async()=>tab,mirrorTarget:async()=>tab,browser:{connection,documentIdsByTarget:new Map([['T','D1']]),sessionsByTarget:new Map([['T','S']])}};
  const service={host,streams:new Map([['s',stream]]),require:()=>stream};
  const mirror=new Mirror2(service);
  const empty={ops:[],changed:[],resources:[],sheets:[],scroll:[0,0],focused:null,selection:null,snapshot_complete:complete};
  mirror.evaluate=async(_,expression)=>{
   if(expression==='m.snapshot()'){snapshots++;return {root:'n1',nodes:[{id:'n1',parent:null,kind:'element',tag:'div',attrs:{}}],sheets:[],resources:[],scroll:[0,0],focused:null,selection:null,fragment:null,snapshot_complete:complete};}
   // The page's own resize handler changes its DOM once the page is laid out at the new size.
   if(/waitDrain/.test(expression)){await new Promise(resolve=>setTimeout(resolve,20));if(mutate){const ops=mutate;mutate=null;return {...empty,ops};}return empty;}
   return empty;
  };
  mirror.frames={attach:async()=>({records:[],ops:[],opaque:[]}),drain:async()=>({ops:[],resources:[],changed:[]}),project:(_,source)=>source,opaqueBoxes:async()=>[]};mirror.materialize=async()=>[];mirror.sheetOps=async()=>[];mirror.markClosedHosts=async()=>{};
  mirror.tiles=async(_w,_t,_s,refresh)=>{if(refresh)stills++;return [];};
  const credit=(command_id,after,wait_ms=0)=>mirror.next(stream,{subscription_id:'s',generation:1,command_id,after_sequence:after,wait_ms},'scope');
  const first=await credit('c1',0);stills=0;
  // A credit waiting for the page when the viewer's resize lays the page out at another size.
  const waiting=credit('c2',first.sequence,1500),started=Date.now();
  // A second credit already queued behind it (the viewer keeps several in flight) still waits for the page.
  const queued=credit('c3',first.sequence+1,1500);let early=null;queued.then(()=>{early??=Date.now()-started;});
  await new Promise(resolve=>setTimeout(resolve,60));
  size={width:1672,height:847};revision++;mirror.layoutChanged?.('t');
  const second=await waiting,answered=Date.now()-started;
  await new Promise(resolve=>setTimeout(resolve,150));
  const quiet=early===null;
  mutate=[{op:'attr',id:'n1',name:'class',value:'wide'}];
  const third=await queued;
  return {first,second,third,answered,snapshots,stills,quiet};
 };
 const opted=await run({layoutDelta:true});
 assert.equal(opted.first.reset,true);assert.equal(opted.first.css_width,1032);
 assert.notEqual(opted.second.reset,true,'the resize is followed by a delta, not a reset');
 assert.deepEqual([opted.second.css_width,opted.second.css_height],[1672,847],'the delta names the new page size');
 assert(opted.answered<600,`a credit waiting for the page answers at the resize (${opted.answered} ms)`);
 assert.equal(opted.stills,1,'region stills are taken again at the new size');
 assert.equal(opted.snapshots,1,'no second snapshot');
 assert.notEqual(opted.third.reset,true);assert.deepEqual(opted.third.ops,[{op:'attr',id:'n1',name:'class',value:'wide'}],'the page\'s own reaction follows as ordinary ops');
 assert.equal(opted.third.css_width,undefined,'an unchanged size is implied by the base');
 assert.equal(opted.quiet,true,'a credit queued behind the resized one is not answered with an empty packet');
 // A viewer that did not ask, or a snapshot that still holds deferred boxes at the old geometry, re-snapshots as before.
 for(const [extra,options] of [[{},{}],[{layoutDelta:true},{complete:false}]]){
  const old=await run(extra,options);
  const resized=[old.second,old.third].find(packet=>packet.css_width===1672);
  assert.equal(resized?.reset,true,'the new size arrives with a reset');
  assert.equal(old.snapshots,2);
 }
});

test('a first copy follows a page that grows while it is read; only a page of another width is read again', async () => {
 const policy={targets:[],values:[]},tab={tab_id:'t',target_id:'T',document_id:'D1'};
 const connection={isOpen:()=>true,send:async()=>({})},world={connection,sessionId:'S',frame:{loaderId:'D1'},ref:'m'};
 const run=async(resized,{complete=false,again=null}={})=>{
  const stream={id:'s',wire:2,chain:Promise.resolve(),tab_id:'t',world,issued:0,document_id:null,policy:null,fallback:null,header:{},resources:new Map(),attrSequence:new Map(),ownScrolls:new Map(),frames:new Map(),frameSlots:new Map(),frameSlot:0,tileKeys:'',layoutDelta:true};
  let size={width:768,height:796},revision=0,reads=0;const stills=[];
  const host={protection:policy,generation:1,pageSize:()=>({...size}),layoutRevision:()=>revision,scales:new Map(),tabs:new Map([['t',tab]]),displayTarget:async()=>tab,mirrorTarget:async()=>tab,browser:{connection,documentIdsByTarget:new Map([['T','D1']]),sessionsByTarget:new Map([['T','S']])}};
  const mirror=new Mirror2({host,streams:new Map([['s',stream]]),require:()=>stream}),state={sheets:[],resources:[],scroll:[0,0],focused:null,selection:null,fragment:null,snapshot_complete:complete};
  mirror.evaluate=async(_,expression)=>{
   if(expression!=='m.snapshot()')return {...state,ops:[],changed:[]};
   if(!reads++){size=resized;revision++;}
   return {...state,root:'n1',nodes:[{id:'n1',parent:null,kind:'element',tag:'div',attrs:{}}]};
  };
  mirror.frames={attach:async()=>({records:[],ops:[],opaque:[]}),drain:async()=>({ops:[],resources:[],changed:[]}),project:(_,source)=>source,opaqueBoxes:async()=>[]};mirror.materialize=async()=>[];mirror.sheetOps=async()=>[];mirror.markClosedHosts=async()=>{};
  mirror.tiles=async(_w,_t,_s,refresh)=>{if(refresh)stills.push(size.height);if(again){size=again;again=null;revision++;}return [];};
  const credit=(command_id,after)=>mirror.next(stream,{subscription_id:'s',generation:1,command_id,after_sequence:after,wait_ms:0},'scope');
  const first=await credit('c1',0),second=await credit('c2',first.sequence);
  return {first,second,reads,stills};
 };
 const taller=await run({width:768,height:842});
 assert.deepEqual([taller.first.reset,taller.first.css_width,taller.first.css_height],[true,768,842],'the copy names the size its stills were taken at');
 assert.equal(taller.reads,1,'the page is read once');assert.notEqual(taller.second.reset,true);
 const twice=await run({width:768,height:842},{again:{width:768,height:900}});
 assert.deepEqual([twice.first.css_height,twice.second.css_height,twice.reads],[842,900,1],'a second resize follows in the next delta');assert.deepEqual(twice.stills,[842,900]);
 const wider=await run({width:1024,height:842});
 assert.deepEqual([wider.first.css_width,wider.reads],[1024,2],'deferred boxes of another width are not published');
 assert.equal((await run({width:1024,height:842},{complete:true})).reads,1,'a complete copy has no boxes to keep');
});

test('the first copy built at registration is handed out when the page grew before the viewer asked for it', async () => {
 const run=async(resized,when)=>{
  const policy={targets:[],values:[]},tab={tab_id:'t',target_id:'T',document_id:'D1'};
  const connection={isOpen:()=>true,send:async()=>({})},world={connection,sessionId:'S',frame:{loaderId:'D1'},ref:'m'};
  const stream={id:'s',wire:2,chain:Promise.resolve(),tab_id:'t',world,issued:0,document_id:null,policy:null,fallback:null,header:{},resources:new Map(),attrSequence:new Map(),ownScrolls:new Map(),frames:new Map(),frameSlots:new Map(),frameSlot:0,tileKeys:'',layoutDelta:true};
  let size={width:768,height:796},revision=0,reads=0;const resize=()=>{size=resized;revision++;};
  const host={protection:policy,generation:1,pageSize:()=>({...size}),layoutRevision:()=>revision,scales:new Map(),tabs:new Map([['t',tab]]),displayTarget:async()=>tab,mirrorTarget:async()=>tab,browser:{connection,documentIdsByTarget:new Map([['T','D1']]),sessionsByTarget:new Map([['T','S']])}};
  const mirror=new Mirror2({host,streams:new Map([['s',stream]]),require:()=>stream}),state={sheets:[],resources:[],scroll:[0,0],focused:null,selection:null,fragment:null,snapshot_complete:false};
  mirror.evaluate=async(_,expression)=>{
   if(expression!=='m.snapshot()')return {...state,ops:[],changed:[]};
   if(!reads++&&when==='read')resize();
   return {...state,root:'n1',nodes:[{id:'n1',parent:null,kind:'element',tag:'div',attrs:{}}]};
  };
  mirror.frames={clear(){},attach:async()=>({records:[],ops:[],opaque:[]}),drain:async()=>({ops:[],resources:[],changed:[]}),project:(_,source)=>source,opaqueBoxes:async()=>[]};mirror.materialize=async()=>[];mirror.sheetOps=async()=>[];mirror.markClosedHosts=async()=>{};mirror.tiles=async()=>[];
  mirror.begin(stream,'scope',1);await stream.early;
  if(when==='wait')resize();
  const credit=after=>mirror.next(stream,{subscription_id:'s',generation:1,command_id:`c${after}`,after_sequence:after,wait_ms:0},'scope');
  const first=await credit(0),second=await credit(first.sequence);
  return {reads,first,second};
 };
 for(const when of ['read','wait']){
  const taller=await run({width:768,height:842},when);
  assert.equal(taller.reads,1,`${when}: the page is read once`);assert.equal(taller.first.reset,true);
  assert.equal(when==='read'?taller.first.css_height:taller.second.css_height,842,`${when}: the viewer learns the new size`);assert.notEqual(taller.second.reset,true);
 }
 assert.equal((await run({width:1024,height:842},'wait')).reads,2,'a copy with open boxes of another width is read again');
});

test('Row 487 #1718 review P2: a resize during the region still capture stays due, so the next delta takes the stills again', async () => {
 const policy={targets:[],values:[]},tab={tab_id:'t',target_id:'T',document_id:'D1'};
 const connection={isOpen:()=>true,send:async()=>({})};
 const world={connection,sessionId:'S',frame:{loaderId:'D1'},ref:'m'};
 const stream={id:'s',wire:2,chain:Promise.resolve(),tab_id:'t',world,issued:0,document_id:null,policy:null,fallback:null,header:{},resources:new Map(),attrSequence:new Map(),ownScrolls:new Map(),frames:new Map(),frameSlots:new Map(),frameSlot:0,tileKeys:'',layoutDelta:true};
 let size={width:1032,height:527},revision=0;const captured=[];let during=null;
 const host={protection:policy,generation:1,pageSize:()=>({...size}),layoutRevision:()=>revision,scales:new Map(),tabs:new Map([['t',tab]]),displayTarget:async()=>tab,mirrorTarget:async()=>tab,browser:{connection,documentIdsByTarget:new Map([['T','D1']]),sessionsByTarget:new Map([['T','S']])}};
 const mirror=new Mirror2({host,streams:new Map([['s',stream]]),require:()=>stream});
 const empty={ops:[],changed:[],resources:[],sheets:[],scroll:[0,0],focused:null,selection:null,snapshot_complete:true};
 mirror.evaluate=async(_,expression)=>expression==='m.snapshot()'?{root:'n1',nodes:[{id:'n1',parent:null,kind:'element',tag:'div',attrs:{}}],sheets:[],resources:[],scroll:[0,0],focused:null,selection:null,fragment:null,snapshot_complete:true}:empty;
 mirror.frames={attach:async()=>({records:[],ops:[],opaque:[]}),drain:async()=>({ops:[],resources:[],changed:[]}),project:(_,source)=>source,opaqueBoxes:async()=>[]};mirror.materialize=async()=>[];mirror.sheetOps=async()=>[];mirror.markClosedHosts=async()=>{};
 // The stills are taken at the size the page had when the capture started; a second resize lands while they are taken.
 mirror.tiles=async(_w,_t,_s,refresh)=>{if(refresh)captured.push(size.width);if(during){const next=during;during=null;size=next;revision++;}return [];};
 const credit=(command_id,after)=>mirror.next(stream,{subscription_id:'s',generation:1,command_id,after_sequence:after,wait_ms:0},'scope');
 const first=await credit('c1',0);captured.length=0;
 size={width:1672,height:847};revision++;during={width:1920,height:1000};
 const second=await credit('c2',first.sequence);
 assert.deepEqual([second.css_width,second.css_height],[1672,847],'the delta names the size its stills were taken at');
 const third=await credit('c3',second.sequence);
 assert.deepEqual([third.css_width,third.css_height],[1920,1000],'the later resize is still due and follows in the next delta');
 assert.deepEqual(captured,[1672,1920],'the stills are taken again at the later size');
});

test('MP-11 #1016 @3a955d73c review 1: a packet still encoding when protection changes is retired, never returned or remembered', async () => {
 const policy={targets:[],values:[]},tab={tab_id:'t',target_id:'T',document_id:'D1'};
 const connection={isOpen:()=>true,send:async()=>({})};
 const world={connection,sessionId:'S',frame:{loaderId:'D1'},ref:'m'};
 const stream={id:'s',wire:2,chain:Promise.resolve(),tab_id:'t',world,issued:0,document_id:null,policy:null,fallback:null,header:{},resources:new Map(),attrSequence:new Map(),ownScrolls:new Map(),frames:new Map(),frameSlots:new Map(),frameSlot:0,tileKeys:''};
 const host={protection:policy,generation:1,pageSize,scales:new Map(),tabs:new Map([['t',tab]]),displayTarget:async()=>tab,mirrorTarget:async()=>tab,browser:{connection,documentIdsByTarget:new Map([['T','D1']]),sessionsByTarget:new Map([['T','S']])}};
 const mirror=new Mirror2({host,streams:new Map([['s',stream]]),require:()=>stream});let field='old secret',snapshots=0;
 mirror.evaluate=async(_,expression)=>{if(expression==='m.snapshot()'){snapshots++;return{root:'n1',nodes:[{id:'n1',parent:null,kind:'element',tag:'input',attrs:{value:field}}],sheets:[],resources:[],scroll:[0,0],focused:null,selection:null,fragment:null,snapshot_complete:true};}return {ops:[],changed:[],resources:[],sheets:[],scroll:[0,0]};};
 mirror.frames={attach:async()=>({records:[],ops:[],opaque:[]}),drain:async()=>({ops:[],resources:[],changed:[]}),project:(_,source)=>source,opaqueBoxes:async()=>[]};mirror.materialize=async()=>[];mirror.sheetOps=async()=>[];mirror.tiles=async()=>[];mirror.markClosedHosts=async()=>{};
 const credit=(command_id,after,extra={})=>mirror.next(stream,{subscription_id:'s',generation:1,command_id,after_sequence:after,wait_ms:0,...extra},'scope');
 const encode=mirror.encode.bind(mirror);let resume,paused;const encoding=new Promise(r=>paused=r);
 mirror.encode=async(...args)=>{paused();await new Promise(r=>resume=r);return encode(...args)};
 const pending=credit('c1',0);await encoding;
 host.protection={targets:[],values:['old secret']};field='[protected]';mirror.invalidate(stream);
 resume();const outcome=await pending.then(packet=>packet,error=>error);mirror.encode=encode;
 assert(outcome instanceof Error&&/stale mirror protection/.test(outcome.message),'the pre-protection packet is refused');
 assert(!JSON.stringify([...(stream.history?.values()??[])]).includes('old secret'),'it is not remembered for resends');
 const replayed=await credit('c1',0);assert(!JSON.stringify(replayed).includes('old secret'),'a replay of its credit carries no pre-protection value');
 const resent=await credit('r1',1,{resend:true}).catch(error=>error);assert(!JSON.stringify(resent).includes('old secret'),'nor does a resend');
});

test('MP-08/MP-10 r47 GitHub storm: credits based before a reset still in flight do not reset again', async () => {
 const policy={targets:[],values:[]},tab={tab_id:'t',target_id:'T',document_id:'D1'};
 const connection={isOpen:()=>true,send:async()=>({})};
 const world={connection,sessionId:'S',frame:{loaderId:'D1'},ref:'m'};
 const stream={id:'s',wire:2,chain:Promise.resolve(),tab_id:'t',world,issued:0,resetAt:0,document_id:null,policy:null,fallback:null,header:{},resources:new Map(),attrSequence:new Map(),ownScrolls:new Map(),frames:new Map(),frameSlots:new Map(),frameSlot:0,tileKeys:''};
 const host={protection:policy,generation:1,pageSize,scales:new Map(),tabs:new Map([['t',tab]]),displayTarget:async()=>tab,mirrorTarget:async()=>tab,browser:{connection,documentIdsByTarget:new Map([['T','D1']]),sessionsByTarget:new Map([['T','S']])}};
 const mirror=new Mirror2({host,streams:new Map([['s',stream]]),require:()=>stream});let snapshots=0;
 mirror.evaluate=async(_,expression)=>{if(expression==='m.snapshot()'){snapshots++;return{root:'n1',nodes:[{id:'n1',parent:null,kind:'element',tag:'main'}],sheets:[],resources:[],scroll:[0,0],focused:null,selection:null,fragment:null,snapshot_complete:true};}return {ops:[],changed:[],resources:[],sheets:[],scroll:[0,0]};};
 mirror.frames={attach:async()=>({records:[],ops:[],opaque:[]}),drain:async()=>({ops:[],resources:[],changed:[]}),project:(_,source)=>source,opaqueBoxes:async()=>[]};mirror.materialize=async()=>[];mirror.sheetOps=async()=>[];mirror.tiles=async()=>[];mirror.markClosedHosts=async()=>{};
 const credit=after=>mirror.next(stream,{subscription_id:'s',generation:1,after_sequence:after,wait_ms:0},'scope');
 const first=await credit(0);await credit(first.sequence);
 stream.resetAt=stream.issued+1;const reset=await credit(2);assert.equal(reset.reset,true);
 // The large reset is still crossing the link: the viewer's credits keep naming the base before it.
 for(let i=0;i<12;i++)assert.notEqual((await credit(reset.sequence-1)).reset,true,`credit ${i} rebuilt the page while its reset was in flight`);
 assert.equal(snapshots,2,'no reset storm');
 assert.equal((await credit(reset.sequence)).reset,true,'a viewer that applied the reset and is still far behind resets');
});

test('Row 527: a credit that arrives after newer ones (its older base) does not reset a viewer that is not behind', async () => {
 const policy={targets:[],values:[]},tab={tab_id:'t',target_id:'T',document_id:'D1'};
 const connection={isOpen:()=>true,send:async()=>({})};
 const world={connection,sessionId:'S',frame:{loaderId:'D1'},ref:'m'};
 const stream={id:'s',wire:2,chain:Promise.resolve(),tab_id:'t',world,issued:0,resetAt:0,document_id:null,policy:null,fallback:null,header:{},resources:new Map(),attrSequence:new Map(),ownScrolls:new Map(),frames:new Map(),frameSlots:new Map(),frameSlot:0,tileKeys:''};
 const host={protection:policy,generation:1,pageSize,scales:new Map(),tabs:new Map([['t',tab]]),displayTarget:async()=>tab,mirrorTarget:async()=>tab,browser:{connection,documentIdsByTarget:new Map([['T','D1']]),sessionsByTarget:new Map([['T','S']])}};
 const mirror=new Mirror2({host,streams:new Map([['s',stream]]),require:()=>stream});let snapshots=0;
 mirror.evaluate=async(_,expression)=>{if(expression==='m.snapshot()'){snapshots++;return{root:'n1',nodes:[{id:'n1',parent:null,kind:'element',tag:'main'}],sheets:[],resources:[],scroll:[0,0],focused:null,selection:null,fragment:null,snapshot_complete:true};}return {ops:[],changed:[],resources:[],sheets:[],scroll:[0,0]};};
 mirror.frames={attach:async()=>({records:[],ops:[],opaque:[]}),drain:async()=>({ops:[],resources:[],changed:[]}),project:(_,source)=>source,opaqueBoxes:async()=>[]};mirror.materialize=async()=>[];mirror.sheetOps=async()=>[];mirror.tiles=async()=>[];mirror.markClosedHosts=async()=>{};
 const credit=after=>mirror.next(stream,{subscription_id:'s',generation:1,after_sequence:after,wait_ms:0},'scope');
 let last=(await credit(0)).sequence;assert.equal(snapshots,1);
 // A pipelined viewer keeps up: each credit names a base a few packets back (the NYT trace: a3374/i3380).
 for(let i=0;i<20;i++){const packet=await credit(Math.max(1,stream.issued-5));assert.notEqual(packet.reset,true);last=packet.sequence;}
 // Then a credit sent earlier arrives late, naming an older base (the trace: a3365/i3381, after a3374).
 const late=await credit(stream.issued-15);
 assert.notEqual(late.reset,true,'a late credit does not rebuild the page of a viewer that acknowledged a newer base');
 assert.equal(snapshots,1,'no snapshot');
 // A viewer that really fell behind (its newest acknowledged base is far back) still resets.
 const stuck=stream.acked;let reset=false;
 for(let i=0;i<12&&!reset;i++)reset=(await credit(stuck)).reset===true;
 assert.ok(reset,'a viewer whose newest base stays far behind still resets');assert.equal(snapshots,2);
});

test('MP-08/MP-10 mirrorregion: full-viewport media stays a DOM copy without lossless stills', async () => {
 const policy={targets:[],values:[]},tab={tab_id:'t',target_id:'T',document_id:'D1'};
 const connection={isOpen:()=>true,send:async()=>({})};
 const world={connection,sessionId:'S',frame:{loaderId:'D1'},ref:'m'};
 const stream={id:'s',chain:Promise.resolve(),tab_id:'t',world,issued:0,document_id:null,policy:null,fallback:null,header:{},resources:new Map(),attrSequence:new Map(),ownScrolls:new Map(),frames:new Map(),frameSlots:new Map(),frameSlot:0,tileKeys:''};
 const host={protection:policy,generation:1,pageSize,scales:new Map(),tabs:new Map([['t',tab]]),displayTarget:async()=>tab,mirrorTarget:async()=>tab,browser:{connection,documentIdsByTarget:new Map([['T','D1']]),sessionsByTarget:new Map([['T','S']])}};
 const mirror=new Mirror2({host,streams:new Map([['s',stream]]),require:()=>stream});
 let boxes=[],drain={ops:[],changed:[],resources:[],sheets:[],scroll:[0,0],opaque:false};
 const page={snapshot_complete:true,font_failures:[],scroll:[0,0],focused:null,selection:null,fragment:null};
 mirror.evaluate=async(_,expression)=>{
  if(expression==='m.snapshot()')return{...page,root:'n1',nodes:[{id:'n1',parent:null,kind:'element',tag:'main'}],sheets:[],resources:[],opaque:false};
  if(expression==='m.opaqueBoxes()')return boxes;
  if(expression==='m.drain()'){const d={...page,...drain};drain={ops:[],changed:[],resources:[],sheets:[],scroll:[0,0],opaque:true};return d;}
  if(expression.startsWith('m.elementPixels('))return{x:0,y:0,width:1280,height:800,data_base64:'AAAA'};
  return {...page,ops:[],changed:[],resources:[],sheets:[]};
 };
 mirror.frames={attach:async()=>({records:[],ops:[],opaque:[]}),drain:async()=>({ops:[],resources:[],changed:[]}),project:(_,source)=>source,opaqueBoxes:async()=>[]};mirror.materialize=async()=>[];mirror.sheetOps=async()=>[];mirror.markClosedHosts=async()=>{};
 const credit=after=>mirror.next(stream,{subscription_id:'s',generation:1,after_sequence:after,wait_ms:0},'scope');
 const first=await credit(0);assert.equal(first.fallback,undefined,'an article without media mirrors');
 // A click on the theater button: the player grows to the whole view in the same DOM change.
 stream.inputAt=Date.now();boxes=[{id:'n9',box:[0,0,1280,800]}];
 drain={ops:[{op:'children',id:'n1',nodes:[{id:'n9',parent:'n1',kind:'tile'}]}],changed:[],resources:[],sheets:[],scroll:[0,0],opaque:true};
 const echo=await credit(first.sequence);assert.equal(echo.fallback,undefined,'the click echo is not held for a region measurement');
 stream.inputAt=Date.now()-2000;stream.tilesAt=0;
 // No non-media anchor budget can turn an opaque region into a page-level fallback.
 for(const box of [[0,0,1280,800],[0,0,1280,790]]){
  boxes=[{id:'n9',box}];stream.tilesAt=0;
  const packet=await credit(echo.sequence);assert.equal(packet.fallback,undefined,'full-viewport media keeps the page copy');
 }
 // A player that fills 75 % of the view stays a DOM copy; the region video serves it, no lossless still rides ahead.
 stream.fallback=null;boxes=[{id:'n9',box:[0,0,1280,600]}];
 for(let i=0;i<5;i++){stream.tilesAt=0;stream.tileHashes=new Map();const packet=await credit(0);assert.equal(packet.fallback,undefined,'75 % media stays a DOM copy');}
 // The document copy itself failing is the one page-level fallback that remains.
 connection.send=async method=>method==='Page.getFrameTree'?{frameTree:{frame:{loaderId:'D1'}}}:{};
 mirror.evaluate=async(_,expression)=>{if(expression==='m.snapshot()')throw new Error('snapshot failed');return{};};
 const failed=await credit(0);
 assert.equal(failed.fallback,'observer_unavailable');assert.equal(failed.reset,true);assert(!failed.nodes&&!failed.root);
});

test('MP-08/MP-10/MP-11 a renderer that stays busy keeps the native preview waiting instead of failing the subscription',async()=>{
 const tab={tab_id:'t',target_id:'T',document_id:'new'},stream={tab_id:'t',scope:'scope',navigationPreview:true,previewDocument:'new',issued:6,document_id:'old',resetAt:7};
 const host={generation:1,pageSize,scales:new Map(),protection:{},browser:{},mirrorTarget:async()=>tab};
 const mirror=new Mirror2({host,require:()=>stream,streams:new Map([['s',stream]])});let busy=true;
 mirror.world=async()=>{if(busy)throw Object.assign(Error('browser CDP method Page.getFrameTree timed out after 5000ms'),{code:'browser_cdp_timeout'});throw Error('observer reached')};
 const packet=await mirror.packet(stream,{subscription_id:'s',generation:1,after_sequence:6},'scope');
 assert.equal(packet.fallback,'navigation_preview');assert.equal(packet.document_id,'new');assert.equal(packet.reset,true);assert.equal(packet.sequence,7);
 const again=await mirror.packet(stream,{subscription_id:'s',generation:1,after_sequence:7},'scope');
 assert.equal(again.sequence,8,'each busy round is one more waiting reset on the same subscription');
 busy=false;
 await assert.rejects(mirror.packet(stream,{subscription_id:'s',generation:1,after_sequence:8},'scope'),/observer reached/);
});

test('MP-08/MP-10/MP-11 a busy renderer without a native preview still surfaces its timeout',async()=>{
 const tab={tab_id:'t',target_id:'T',document_id:'new'},stream={tab_id:'t',scope:'scope',issued:6,document_id:'old',resetAt:7};
 const mirror=new Mirror2({host:{generation:1,pageSize,scales:new Map(),protection:{},browser:{},mirrorTarget:async()=>tab},require:()=>stream,streams:new Map([['s',stream]])});
 mirror.world=async()=>{throw Object.assign(Error('timed out'),{code:'browser_cdp_timeout'})};
 await assert.rejects(mirror.packet(stream,{subscription_id:'s',generation:1,after_sequence:6},'scope'),error=>error.code==='browser_cdp_timeout');
});

function busyFixture(extra = {}) {
 const policy = { targets: [], values: [] }, tab = { tab_id: 't', target_id: 'T', document_id: 'D1' };
 const connection = { isOpen: () => true, send: async () => ({}) };
 const world = { connection, sessionId: 'S', frame: { loaderId: 'D1' }, ref: 'm' };
 const stream = { id: 's', wire: 2, chain: Promise.resolve(), tab_id: 't', world, issued: 0, document_id: null, policy: null, fallback: null, header: {}, resources: new Map(), attrSequence: new Map(), ownScrolls: new Map(), frames: new Map(), frameSlots: new Map(), frameSlot: 0, tileKeys: '', ...extra };
 const host = { protection: policy, generation: 1, pageSize, scales: new Map(), tabs: new Map([['t', tab]]), displayTarget: async () => tab, mirrorTarget: async () => tab, browser: { connection, documentIdsByTarget: new Map([['T', 'D1']]), sessionsByTarget: new Map([['T', 'S']]) } };
 const mirror = new Mirror2({ host, require: () => stream, streams: new Map([['s', stream]]) });
 mirror.frames = { attach: async () => ({ records: [], ops: [], opaque: [] }), drain: async () => ({ ops: [], resources: [], changed: [] }), project: (_, source) => source, opaqueBoxes: async () => [] };
 mirror.materialize = async () => []; mirror.sheetOps = async () => []; mirror.tiles = async () => []; mirror.markClosedHosts = async () => {};
 return { mirror, stream, world };
}
const SNAPSHOT = { root: 'n1', nodes: [{ id: 'n1', parent: null, kind: 'element', tag: 'main' }], sheets: [], resources: [], scroll: [0, 0], focused: null, selection: null, fragment: null, snapshot_complete: false };

test('MP-08/MP-10/MP-11 a snapshot the busy page has not answered is awaited by the next credit, never issued twice', async () => {
 const { mirror, stream } = busyFixture({ navigationPreview: true, previewDocument: 'D1', previewWaitedDocument: 'D1' });
 mirror.busyMs = 30;
 let snapshots = 0, answer;
 mirror.evaluate = async (_, expression) => {
  if (expression === 'm.snapshot()') { snapshots++; return new Promise(resolve => { answer = () => resolve(SNAPSHOT); }); }
  return { ops: [], changed: [], resources: [], sheets: [], scroll: [0, 0] };
 };
 const first = await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 0, wait_ms: 0 }, 'scope');
 assert.equal(first.fallback, 'navigation_preview', 'the busy round is a waiting heartbeat');
 const second = mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: first.sequence, wait_ms: 0 }, 'scope');
 await new Promise(resolve => setTimeout(resolve, 10)); answer();
 const real = await second;
 assert.equal(snapshots, 1, 'the abandoned snapshot is the one that answers');
 assert.equal(real.reset, true); assert(!real.fallback);
});

test('MP-08/MP-10/MP-11 a delta credit waits a little longer than the default for a busy renderer, inside the viewer\'s own request timeout', async () => {
 const { mirror, stream, world } = busyFixture({ issued: 1, document_id: 'D1', policy: {}, resetAt: 1 });
 stream.policy = mirror.host.protection;
 let patient;
 mirror.evaluate = async (w, expression) => { if (expression.includes('drain')) patient = w.patience?.(); return { ops: [], changed: [], resources: [], sheets: [], scroll: [0, 0], focused: null, selection: null, fragment: null, pressed: 0 }; };
 await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 0 }, 'scope');
 assert(patient > 5000 && patient <= 6500, `a delta credit waits past the 5 s default and answers inside the viewer's 8 s: ${patient}`);
});

test('MP-08/MP-10/MP-11 observer calls of a snapshot wait for a busy renderer, any other read keeps the short timeout',async()=>{
 const sent=[],world={contextId:1,sessionId:'S',connection:{send:async(method,params,session,options)=>{sent.push(options?.timeoutMs);return{result:{value:1}}}}};
 const mirror=new Mirror2({host:{generation:1,pageSize,scales:new Map(),protection:{},browser:{}},require:()=>({}),streams:new Map()});
 await mirror.evaluate(world,'1');
 world.patience=()=>17_000;
 await mirror.evaluate(world,'1');
 await mirror.evaluate(world,'1',false,3000);
 assert.deepEqual(sent,[undefined,17_000,3000]);
});

test('MP-08/MP-10 a busy page answers a reset credit before the kernel gives up on the controller request (RED 4: local_transport_error)',()=>{
 assert.ok(BUSY_RENDERER_MS+5000<=KERNEL_CONTROLLER_DEADLINE_MS,'patience plus the floors of later calls and queue wait stays inside the controller deadline');
});

// r55 (RED 4): a credit is bounded as a whole. Calls that make their own default 5 s waits (resources, frames, sheets)
// could stack inside one credit past the controller's 20 s and hold every later credit of the subscription behind them.
test('MP-08/MP-10/MP-11 one overall deadline per credit: a call that never answers ends the credit as a busy renderer, and the abandoned build issues nothing', async () => {
 const { mirror, stream } = busyFixture();
 mirror.busyMs = 30; mirror.creditSlackMs = 20;
 let release; const hang = new Promise(resolve => { release = resolve; });
 mirror.evaluate = async (_, expression) => expression === 'm.snapshot()' ? SNAPSHOT : { ops: [], changed: [], resources: [], sheets: [], scroll: [0, 0] };
 mirror.sheetOps = () => hang.then(() => []);
 const unhandled = []; const note = reason => unhandled.push(reason); process.on('unhandledRejection', note);
 try {
  const started = performance.now();
  await assert.rejects(mirror.packet(stream, { subscription_id: 's', generation: 1, after_sequence: 0 }, 'scope', undefined, Date.now(), stream.hurry), error => error.code === 'browser_cdp_timeout');
  assert.ok(performance.now() - started < 500, 'the credit ends at its deadline');
  assert.equal(stream.resetAt, stream.issued + 1, 'the next credit rebuilds');
  release(); await new Promise(resolve => setTimeout(resolve, 50));
  assert.equal(stream.issued, 0, 'the abandoned build never issues a packet');
  assert.deepEqual(unhandled, []);
 } finally { process.off('unhandledRejection', note); }
});

// #1016 @d46740fe4 P2: an expired credit's build may still hold a renderer call that, once answered, commits to the shared
// stream (a resource's sent offset, frame and sheet state). The next credit builds only after it has stopped.
test('MP-08/MP-10/MP-11 the credit after an expired one builds only once the abandoned build has settled', async () => {
 const { mirror, stream } = busyFixture();
 mirror.busyMs = 30; mirror.creditSlackMs = 20;
 let release; const hang = new Promise(resolve => { release = resolve; });
 const events = []; let first = true;
 mirror.evaluate = async (_, expression) => { if (expression === 'm.snapshot()') events.push('snapshot'); return expression === 'm.snapshot()' ? SNAPSHOT : { ops: [], changed: [], resources: [], sheets: [], scroll: [0, 0] }; };
 mirror.sheetOps = () => first ? (first = false, hang.then(() => (events.push('abandoned settled'), []))) : Promise.resolve([]);
 const credit = () => mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 0, wait_ms: 0 }, 'scope').catch(error => error);
 assert.equal((await credit()).code, 'browser_cdp_timeout'); events.length = 0;
 const next = credit();
 await new Promise(resolve => setTimeout(resolve, 15));
 assert.deepEqual(events, [], 'the next credit does not build while the abandoned build is live');
 release(); await next;
 assert.ok(events.indexOf('abandoned settled') >= 0 && events.indexOf('abandoned settled') < (events.indexOf('snapshot') < 0 ? Infinity : events.indexOf('snapshot')), 'abandoned build settled first');
});

test('MP-08/MP-10/MP-11 a credit that answers in time is not touched by the deadline', async () => {
 const { mirror, stream } = busyFixture();
 mirror.busyMs = 30; mirror.creditSlackMs = 20;
 mirror.evaluate = async (_, expression) => expression === 'm.snapshot()' ? SNAPSHOT : { ops: [], changed: [], resources: [], sheets: [], scroll: [0, 0] };
 const packet = await mirror.packet(stream, { subscription_id: 's', generation: 1, after_sequence: 0 }, 'scope', undefined, Date.now(), stream.hurry);
 assert.equal(packet.reset, true);
});

test('MP-08/MP-10/MP-11 a credit queued behind a stuck one spends its own deadline from its arrival, not from its turn', async () => {
 const { mirror, stream } = busyFixture();
 mirror.busyMs = 100; mirror.creditSlackMs = 50;
 mirror.evaluate = async (_, expression) => expression === 'm.snapshot()' ? SNAPSHOT : { ops: [], changed: [], resources: [], sheets: [], scroll: [0, 0] };
 mirror.sheetOps = () => new Promise(() => {});
 const credit = () => mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 0, wait_ms: 0 }, 'scope').catch(error => error);
 const started = performance.now();
 const [first, second] = await Promise.all([credit(), credit()]);
 assert.equal(first.code, 'browser_cdp_timeout'); assert.equal(second.code, 'browser_cdp_timeout');
 assert.ok(performance.now() - started < 250, `the queued credit ends with the first one's deadline, not a full deadline later: ${Math.round(performance.now() - started)} ms`);
});

// r67 (review #1016 @5947a7dad P2): a waiting image keeps its retry for the load count it was last attempted at. A font
// that fills the packet budget at the new count must not spend the image's retry without attempting it.
test('MP-10: a waiting image is retried after a font filled the packet budget at the new load count', async () => {
  const font = Buffer.concat([Buffer.from('wOF2'), Buffer.alloc(196_608 - 4, 1)]), png = Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), Buffer.alloc(100, 7)]);
  let count = 4, available = ['https://x/a.woff2'];
  const bodies = { 'https://x/a.woff2': font, 'https://x/i.png': png };
  const world = { connection: { send: async (method, params) => method === 'Page.getResourceTree'
    ? { frameTree: { frame: { id: 'f' }, resources: available.map(url => ({ url })) } }
    : { base64Encoded: true, content: bodies[params.url].toString('base64') } }, sessionId: 's', ref: 'm', frame: { id: 'f' } };
  const mirror = new Mirror2({ host: {} });
  mirror.evaluate = async (w, expression) => expression.includes('nearImages') ? { near: [], all: [] } : expression.includes('loadedCount') ? count : ['r1', 'r2'].filter(key => key === 'r1' ? available.includes('https://x/i.png') : false);
  const stream = { resources: new Map(), frameSlots: new Map(), movedAt: 0, inputAt: 0, issued: 0 };
  mirror.register(stream, { resources: [{ key: 'r1', url: 'https://x/i.png', kind: 'image' }] });
  assert.deepEqual(await mirror.materialize(world, stream, null), [], 'the image is not loaded yet at count 4');
  assert.equal(stream.resources.get('r1').state, 'waiting');
  count = 5; available = ['https://x/a.woff2', 'https://x/i.png'];
  mirror.register(stream, { resources: [{ key: 'r2', url: 'https://x/a.woff2', kind: 'font' }] });
  assert.deepEqual((await mirror.materialize(world, stream, null)).map(r => r.key), ['r2'], 'the font fills the whole budget; the image is skipped');
  assert.deepEqual((await mirror.materialize(world, stream, null)).map(r => r.key), ['r1'], 'the next credit at the same count still attempts the image');
});

test('MP-08/MP-10/MP-11: a reset preserves native-focus typing without relaxing addressed or document admission', async () => {
  const policy = {}, connection = { isOpen: () => true }, tab = { tab_id: 't', target_id: 'T', document_id: 'D' };
  const world = { connection, contextId: 7, sessionId: 's', frame: { loaderId: 'D' }, ref: 'm' };
  const stream = { id: 's', world, tab_id: 't', document_id: 'D', policy, issued: 3, resetAt: 3, attrSequence: new Map(), frameSlots: new Map() };
  const mirror = new Mirror2({ host: { generation: 1, protection: policy, browser: { connection } }, require: () => stream });
  const resolve = (sequence, action) => mirror.resolveInput(stream, tab, { subscription_id: 's', sequence, action }, 'owner');
  const key = await resolve(2, { kind: 'key', key: 'a' });
  assert.deepEqual(key.input, { kind: 'key', key: 'a' });
  await key.guard();
  assert.equal(typeof (await resolve(2, { kind: 'text', text: 'chosen' })).perform, 'function');
  for (const sequence of [0, 4, NaN]) await assert.rejects(resolve(sequence, { kind: 'key', key: 'a' }), /stale mirror input epoch/);
  for (const action of [{ kind: 'click', node_id: 'n1', x: 1, y: 1 }, { kind: 'text', node_id: 'n1', text: 'chosen' }, { kind: 'selection', anchor_id: 'n1', focus_id: 'n1', anchor_offset: 0, focus_offset: 0 }]) {
    await assert.rejects(resolve(2, action), /stale mirror input epoch/);
  }
  stream.fallback = true;
  await assert.rejects(resolve(2, { kind: 'key', key: 'a' }), /stale mirror input epoch/);
  stream.fallback = false; tab.document_id = 'next';
  await assert.rejects(resolve(2, { kind: 'key', key: 'a' }), /stale mirror input document/);
});

// browserperf r2: a live resize that lands while a packet is observed answers that credit with a reset at the new
// size; an error there retired the viewer's mirror and showed "Loading page…" for the whole drag.
test('MP-08/MP-10 a layout change during an observation answers the same credit with a reset', async () => {
  const mirror = new Mirror2({ host: { pageSize, scales: new Map() } });
  let builds = 0;
  mirror.packet = async () => { builds++; if (builds === 1) throw new Error('MP-11: mirror layout changed during observation'); return 'reset at the new size'; };
  const stream = { chain: Promise.resolve(), hurry: 0 };
  assert.equal(await mirror.next(stream, { subscription_id: 's', after_sequence: 4, wait_ms: 0 }, 'scope'), 'reset at the new size');
  assert.equal(builds, 2);
  // A resend answered from history is a plain packet, not a promise.
  let looked = 0; mirror.lost = () => looked++ === 0 ? null : 'issued packet from history';
  assert.equal(await mirror.next(stream, { subscription_id: 's', after_sequence: 3, wait_ms: 0, resend: true }, 'scope'), 'issued packet from history');
  mirror.lost = () => null;
  mirror.packet = async () => { throw new Error('MP-11: stale mirror protection policy or subscription'); };
  await assert.rejects(mirror.next(stream, { subscription_id: 's', after_sequence: 5, wait_ms: 0 }, 'scope'), /stale mirror protection/);
});

// #1073 P2: a live drag can retire the observation and then its replacement; the credit keeps retrying until its deadline.
test('MP-08/MP-10 repeated layout changes during one credit still answer it with a reset, within the credit deadline', async () => {
  const mirror = new Mirror2({ host: { pageSize, scales: new Map() } });
  mirror.lost = () => null;
  let builds = 0;
  mirror.packet = async () => { builds++; if (builds <= 3) throw new Error('MP-11: mirror layout changed during observation'); return 'reset at the final size'; };
  const stream = { chain: Promise.resolve(), hurry: 0 };
  assert.equal(await mirror.next(stream, { subscription_id: 's', after_sequence: 4, wait_ms: 0 }, 'scope'), 'reset at the final size');
  assert.equal(builds, 4, 'three consecutive layout changes, then the current reset');
  // The retries stay within the credit's own budget: past it the layout error reaches the viewer.
  mirror.busyMs = 0; mirror.creditSlackMs = 30; builds = 0;
  mirror.packet = async () => { builds++; await new Promise(resolve => setTimeout(resolve, 10)); throw new Error('MP-11: mirror layout changed during observation'); };
  await assert.rejects(mirror.next(stream, { subscription_id: 's', after_sequence: 5, wait_ms: 0 }, 'scope'), /layout changed during observation/);
  assert(builds >= 2 && builds <= 5, `bounded by the credit deadline (${builds} builds)`);
  // A cancelled credit stops retrying at once.
  const controller = new AbortController(); controller.abort(); builds = 0; mirror.creditSlackMs = 10000;
  await assert.rejects(mirror.next(stream, { subscription_id: 's', after_sequence: 6, wait_ms: 0 }, 'scope', { signal: controller.signal }), /layout changed during observation/);
  assert.equal(builds, 1);
});

// browserperf r10: a 16k-node snapshot took ~45 ms longer to cross CDP as a by-value object than as one JSON string.
test('MP-08/MP-10: snapshots and drains cross CDP as one JSON string', async () => {
 const sent = [], value = { root: 'n1', nodes: [{ id: 'n1', parent: null, kind: 'document' }], ops: [], sheets: [], resources: [], scroll: [0, 0] };
 const world = { connection: { async send(method, params) { sent.push(params.expression); return { result: { value: params.expression.startsWith('JSON.stringify(') ? JSON.stringify(value) : value } }; } }, sessionId: 'S', contextId: 1, ref: 'm', frame: { id: 'F', loaderId: 'D' } };
 const mirror = new Mirror2({ host: {} });
 assert.deepEqual(await mirror.snapshotOnce(world, 'p', () => 1000), value);
 assert.deepEqual(sent, ['JSON.stringify(m.snapshot())'], 'the snapshot is serialized in the page as JSON');
 assert.deepEqual(await mirror.evaluate(world, 'm.drain()', false, 1000, true), value);
 assert.equal(sent[1], 'JSON.stringify(m.drain())');
});

// browserperf r10: the escaped-function-name rewrite retried at every character of a name, so a long base64 data
// URL in a sheet with any backslash cost time quadratic in its length (20 KB: ~0.4 s, in the page and the kernel).
test('MP-08/MP-10: sanitizing a sheet with a long inline data URL and an escape stays linear', () => {
 const css = `.a{content:"\\2022"}.b{background:url(data:image/png;base64,${'QUFB'.repeat(5000)})}.c{background:u\\72l(x.png)}`;
 const started = performance.now(), out = sanitizeMirrorCss(css, 'https://x/', () => 'r1');
 assert(performance.now() - started < 100, `took ${Math.round(performance.now() - started)} ms`);
 assert.equal(out, '.a{content:"\\2022"}.b{background:url("mr:r1")}.c{background:url("mr:r1")}');
});

for (const distorted of [false, 'canvas']) test(`MP-08/MP-10: opaque area and stills use the live viewport beyond 1280 by 800 (${distorted})`, async () => {
  const size={width:1610,height:900}, boxes=[{id:'n3',box:[1400,820,80,40],distorted}];
  assert.equal(regionArea(boxes,size),3200);
  assert.equal(regionOverBudget([{box:[0,0,1280,800]}],size),true);
  assert.equal(regionOverBudget([{box:[0,0,1000,800]}],size),false);
  const {encodePng}=await import('./kernel-browser-pixels.mjs');
  const shots=[], host={pageSize:()=>size,scales:new Map(),async screenshot(tab,clip){
    shots.push(clip);return {data_base64:encodePng(clip.width,clip.height,Buffer.alloc(clip.width*clip.height*4,255))};
  }};
  const mirror=new Mirror2({host}); mirror.opaqueBoxes=async()=>boxes; mirror.evaluate=async()=>null;
  const tiles=await mirror.tiles({ref:'world'}, {tab_id:'tab'}, {frames:new Map()},true,true);
  assert.deepEqual(shots,[{x:1400,y:820,width:80,height:40,scale:1}]);
  assert.equal(tiles.length,1); assert.equal(tiles[0].width,80); assert.equal(tiles[0].height,40);
});

test('Row 532: tiles() skips cropping a DPR-mismatched screenshot instead of assigning wrong pixels to a region', async () => {
  const size={width:1280,height:800}, boxes=[{id:'n3',box:[40,20,100,60]},{id:'n4',box:[900,20,100,60]}];
  const {encodePng}=await import('./kernel-browser-pixels.mjs');
  const host={pageSize:()=>size,scales:new Map([['tab',2]]),async screenshot(_tab,clip){
    // Simulate a DPR1 PNG returned while the tab scale is 2 (half the expected physical pixels).
    return {data_base64:encodePng(clip.width,clip.height,Buffer.alloc(clip.width*clip.height*4,255))};
  }};
  const mirror=new Mirror2({host}); mirror.opaqueBoxes=async()=>boxes; mirror.evaluate=async()=>null;
  const stream={frames:new Map()};
  const tiles=await mirror.tiles({ref:'world'}, {tab_id:'tab'}, stream, false, true);
  assert.equal(tiles.length, 0, 'mismatched screenshot scale must not crop wrong region pixels');
  assert.equal(stream.tilesPending, true, 'mismatched screenshot schedules a clean retry on the next credit');
});

// browserfidelity r2: Excalidraw's full-viewport canvas was black in the viewer of a headless browser (always on macOS).
// Its region video lease needs the browser's native window, so without one the still is all that carries the canvas.
for (const display of [undefined, {}]) test(`MP-08/MP-10: an over-budget canvas has a still exactly when no native window can carry its video (${display ? 'headed' : 'headless'})`, async () => {
  const size={width:1192,height:666}, boxes=[{id:'n3',box:[0,0,1192,666],distorted:'canvas'}];
  const {encodePng}=await import('./kernel-browser-pixels.mjs');
  const shots=[], host={pageSize:()=>size,scales:new Map(),chromium:{display},async screenshot(tab,clip){
    shots.push(clip);return {data_base64:encodePng(clip.width,clip.height,Buffer.alloc(clip.width*clip.height*4,255))};
  }};
  const mirror=new Mirror2({host}); mirror.opaqueBoxes=async()=>boxes; mirror.evaluate=async()=>null;
  const tiles=await mirror.tiles({ref:'world'}, {tab_id:'tab'}, {frames:new Map()},true,true);
  assert.deepEqual(shots,display?[]:[{x:0,y:0,width:1192,height:666,scale:1}]);
  assert.equal(tiles.length,display?0:1);
});

// YM-C1 (riften.ai): a transformed, faded or stacked canvas the page never drew showed the viewer's black placeholder: its
// own pixels read clear, and a distorted region gets no screenshot still (a headless kernel has no video lease either).
for (const own of [{clear:true}, null]) test(`YM-C1: a distorted canvas whose pixels read ${own ? 'clear gets a transparent still' : 'unreadable keeps none'} (no screenshot)`, async () => {
  const size={width:1192,height:666}, boxes=[{id:'n3',box:[48,99,98,98],distorted:'transform'}];
  const {decodePng}=await import('./kernel-browser-pixels.mjs');
  const shots=[], host={pageSize:()=>size,scales:new Map(),async screenshot(tab,clip){shots.push(clip);throw new Error('no screenshot expected');}};
  const mirror=new Mirror2({host}); mirror.opaqueBoxes=async()=>boxes; mirror.evaluate=async()=>own;
  const tiles=await mirror.tiles({ref:'world'}, {tab_id:'tab'}, {frames:new Map()},true,true);
  assert.deepEqual(shots,[]);
  if (!own) { assert.equal(tiles.length,0); return; }
  assert.equal(tiles.length,1);
  assert.deepEqual([tiles[0].x,tiles[0].y,tiles[0].width,tiles[0].height],[0,0,98,98]);
  const png=decodePng(tiles[0].data_base64,1); assert.ok(png.pixels.length>0 && png.pixels.every((v,i)=>i%4!==3||v===0),'every pixel is transparent');
});

for (const kind of ['click', 'scroll']) test(`MP-08/MP-10 resized iframe region ${kind} uses the real mirror input resolver`, async () => {
  const policy = {}, tab = {tab_id:'t',target_id:'target',document_id:'doc'};
  let viewport = {width:1610,height:900};
  const connection = {isOpen:()=>true,send:async()=>({frameTree:{frame:{loaderId:'doc'}}})};
  const world = {connection,contextId:7,sessionId:'s',frame:{id:'f',loaderId:'doc'},ref:'m'};
  const child = {...world,contextId:8,sessionId:'child'};
  const region = 'n1000000003';
  const stream = {id:'s',wire:2,chain:Promise.resolve(),world,tab_id:'t',document_id:'doc',policy,issued:1,resetAt:1,
    attrSequence:new Map(),identity:new Map(),introduced:new Map([[region,1]]),frameSlots:new Map([[1,{owner:'n2',child}]])};
  const host = {generation:1,protection:policy,browser:{connection},tabs:new Map([['t',tab]]),scales:new Map([['t',1]]),pageSize:()=>viewport};
  const mirror = new Mirror2({host,assertWebTab(){},require:()=>stream});
  mirror.regionBoxes = async()=>[{id:region,box:[1400,820,100,60]}];
  mirror.evaluate = async (owner,expression) => {
    if(expression.includes('.point(')){assert.equal(owner,child);return {x:4,y:8};}
    if(expression.includes('.frameOrigin(')){assert.equal(owner,world);const local=/frameOrigin\([^,]*,(\[[^\]]*\])/.exec(expression);const [x,y]=local?JSON.parse(local[1]):[];return local?[1400,820,1,1,1400+x,820+y]:[1400,820,1,1];}
    return true;
  };
  mirror.regions.record(stream,{reset:true,nodes:[{id:region,parent:null,kind:'tile'}]});
  const lease = await mirror.regions.resolve({mirror_subscription_id:'s',generation:1,document_id:'doc',sequence:1,region_id:region},'scope');
  try {
    const command = {kind,x:4,y:8,sequence:1,...(kind==='scroll'?{delta_x:0,delta_y:120}:{})};
    const resolved = await lease.resolveInput(command,'scope');
    assert.deepEqual(resolved.input,{kind,x:1404,y:828,...(kind==='scroll'?{delta_x:0,delta_y:120}:{})});
    await resolved.guard();
    viewport = {width:1280,height:800};
    await assert.rejects(lease.resolveInput(command,'scope'),/region_retired/,'a resize still retires the old lease');
    await assert.rejects(mirror.resolveInput(stream,tab,{subscription_id:'s',sequence:1,action:{kind,node_id:region,x:4,y:8,delta_x:0,delta_y:120}},'scope'),/changed mirror input target/,'the committed smaller viewport remains the input bound');
  } finally {await lease.close();}
});
// P9: a settling document's remaining work used to cost one credit round trip per sheet and per resource batch.
test('P9: without recent input every due full sheet rides one packet within the packet budget', async () => {
  const mirror = new Mirror2({ host: {} });let fullCalls=0;
  mirror.evaluate = async (w, expression) => { assert.match(expression, /fullSheet/); fullCalls++; return { id: 'f', css: 'p{}' }; };
  const sheet = (id, size) => ({ op: 'css', id, css: 'x'.repeat(size) });
  const stream = { deferredSheets: [sheet('a', 10), sheet('b', 10), sheet('c', 10)], fullPending: 1, inputAt: 0, resources: new Map() };
  assert.deepEqual((await mirror.dueSheets({ ref: 'm' }, stream, new Set(['b']))).map(op => op.id), ['a', 'c', 'f']);
  assert.equal(fullCalls, 1);assert.equal(stream.fullPending, 0);
  const large = { deferredSheets: [sheet('a', 200_000), sheet('b', 200_000), sheet('c', 10)], fullPending: 0, inputAt: 0, resources: new Map() };
  assert.deepEqual((await mirror.dueSheets({ ref: 'm' }, large, new Set())).map(op => op.id), ['a', 'b'], 'the 256 KB budget bounds the packet');
  assert.equal(large.deferredSheets.length, 1);
});
test('MP-08/MP-10/MP-11: styling DOM delta deduplicates repeated deferred sheets and flushes pruned CSS even while bulk ack is pending', async () => {
  const mirror = new Mirror2({ host: {} });
  assert.equal(mirror.hasStylingDomOps([{ op: 'text', id: 'n1', text: 'hi' }]), false);
  assert.equal(mirror.hasStylingDomOps([{ op: 'attr', id: 'n1', name: 'title', value: 'x' }]), false);
  assert.equal(mirror.hasStylingDomOps([{ op: 'attr', id: 'n1', name: 'class', value: 'commit-msg' }]), true);
  assert.equal(mirror.hasStylingDomOps([{ op: 'children', id: 'n1', children: ['n2'], nodes: [] }]), true);

  const dupCss = '/* dup */' + 'a'.repeat(200_000);
  const tailCss = '/* tail */.commit-msg{height:20px}' + 'b'.repeat(40_000);
  const stream = {
    deferredSheets: [
      { op: 'css', id: 's1', css: dupCss },
      { op: 'css', id: 's2', css: dupCss },
      { op: 'css', id: 's3', css: dupCss },
      { op: 'css', id: 's4', css: tailCss },
    ],
    fullPending: 0,
    inputAt: 0,
    bulkSeq: 5,
    acked: 1,
    sheetRefs: new Set(),
    resources: new Map(),
  };
  const out = await mirror.dueSheets({ ref: 'm' }, stream, new Set(), 256 * 1024, true);
  assert.deepEqual(out.map(op => op.id), ['s1', 's2', 's3', 's4'], 'repeated sheets cost 0 wire budget after first digest and flush despite unacked bulkSeq');
  assert.equal(stream.deferredSheets.length, 0);
  const kept = mirror.sheetsWithinBudget(stream, out, 256 * 1024, true);
  assert.deepEqual(kept.map(op => op.id), ['s1', 's2', 's3', 's4']);
  assert.equal(stream.deferredSheets.length, 0);
});
test('P9: resource bytes ride DOM changes only without recent input', () => {
  const mirror = new Mirror2({ host: {} });
  const stream = { resources: new Map(), header: {}, ownScrolls: new Map(), inputAt: 0 }, source = { ops: [{ op: 'text' }] };
  assert.equal(mirror.resourcesRide(stream, source), true, 'a settling document carries its images with its DOM');
  stream.inputAt = Date.now();
  assert.equal(mirror.resourcesRide(stream, source), false, 'an echo never queues behind resource bytes');
});

// mirrorfid (dashboard.stripe.com/login): a child frame whose delta keeps failing is re-mounted under the same owner,
// which put it back in the map being drained; the credit re-mounted it forever and the page's next packet (with its
// deferred full stylesheet) never left. One credit drains each child attached when it began, once.
test('MP-10: a child frame whose delta keeps failing is re-mounted once per credit, not in an endless loop', async () => {
  const { MirrorFrames } = await import('./kernel-browser-mirror2-frames.mjs');
  const stream = { frames: new Map(), frameSlots: new Map() };
  const frames = new MirrorFrames({ parentWorld: () => ({ ref: 'top' }), evaluate: async () => ({ unexpected_field: true }) });
  const entry = { owner: 'n5', slot: 1, hostSlot: 0, depth: 1, child: { ref: 'child' }, loaderId: 'L' };
  stream.frames.set('n5', entry); stream.frameSlots.set(1, entry);
  let mounts = 0;
  frames.loaderId = async () => 'L';
  frames.owners = async () => new Map([['n5', { id: 'f' }]]);
  frames.mount = async (_host, hostSlot, s, owner) => {
    if (++mounts > 5) throw new Error('re-mounted in a loop');
    const next = { ...entry, slot: 1 + mounts }; s.frames.set(owner, next); s.frameSlots.set(next.slot, next);
    return { records: [{ id: `n${next.slot}-1` }], ops: [], resources: [] };
  };
  const out = await frames.drain(stream, null, null);
  assert.equal(mounts, 1);
  assert.deepEqual(out.ops.map(op => op.op), ['children']);
  await frames.drain(stream, null, null);
  assert.equal(mounts, 2, 'the next credit tries the re-mounted child again');
});

// Row 486 review P1 (#1717): every observer drain carries media_playing, a child frame's too. The strict child delta
// schema must never see it (a refused delta re-mounts the frame with fresh ids on every credit); the frame's playing joins the page.
test('Row 486: a child frame\'s media_playing is taken before the rebase: no re-mount, and its playing counts for the page', async () => {
  const { MirrorFrames } = await import('./kernel-browser-mirror2-frames.mjs');
  const stream = { frames: new Map(), frameSlots: new Map() };
  let playing = true;
  const drained = () => ({ ops: [], changed: [], resources: [], sheets: [], scroll: [0, 0], focused: null, selection: null, fragment: null, opaque: false, pressed: 0, loaded: 0, media_playing: playing });
  const frames = new MirrorFrames({ parentWorld: () => ({ ref: 'top' }), evaluate: async () => drained(), sheetOps: async () => [] });
  frames.sheetOps = async () => [];
  const entry = { owner: 'n5', slot: 1, hostSlot: 0, depth: 1, child: { ref: 'child' }, loaderId: 'L', scroll: '[0,0]', fragment: null };
  stream.frames.set('n5', entry); stream.frameSlots.set(1, entry);
  let mounts = 0;
  frames.loaderId = async () => 'L';
  frames.owners = async () => new Map([['n5', { id: 'f' }]]);
  frames.mount = async () => { mounts++; return { records: [], ops: [], resources: [] }; };
  await frames.drain(stream, null, null); await frames.drain(stream, null, null);
  assert.equal(mounts, 0, 'consecutive drains keep the child (its ids, focus and inputs)');
  assert.equal(stream.frames.get('n5'), entry);
  assert.equal(entry.playing, true);
  const mirror = new Mirror2({ host: {} });
  assert.equal(mirror.mediaPlaying(stream, { media_playing: false }), true, 'a playing child frame plays for its page');
  playing = false; await frames.drain(stream, null, null);
  assert.equal(mirror.mediaPlaying(stream, { media_playing: false }), false);
});

// A native region measures live geometry repeatedly during admission. Its known
// document owner must not wait behind a busy renderer's frame-tree response.
for(const change of [null,'navigation','detach','connection'])test(`region bounds retain the known document owner through ${change??'a busy renderer'}`,async()=>{
 let reads=0,frame;const tab={tab_id:'t',target_id:'T',document_id:'D'};
 const connection={isOpen:()=>true,send:async()=>{reads++;throw Object.assign(Error('loading renderer frame tree is busy'),{code:'browser_cdp_timeout'});}};
 frame={connection,sessionId:'s',frame:{loaderId:'D'}};
 const browser={connection,currentPageFrame:()=>frame},host={browser,protection:{unknown:false,values:[],targets:[]}};
 const mirror=new Mirror2({host}),stream={world:{connection,sessionId:'s',ref:'mirror'},frames:new Map()};
 mirror.protectTargets=async()=>{};mirror.frames.regionBoxes=async()=>[];
 const boxes=[{id:'n1',box:[0,0,1280,800]}];
 mirror.evaluate=async()=>{if(change==='navigation')frame={...frame,frame:{loaderId:'next'}};if(change==='detach')frame=null;if(change==='connection')browser.connection={};return boxes;};
 if(change)await assert.rejects(mirror.regionBoxes(stream,tab),{code:'stale_document_reference'});
 else assert.deepEqual(await mirror.regionBoxes(stream,tab),boxes);
 assert.equal(reads,0,'a known owner is fenced by committed document events, without a renderer frame-tree query');
});
test('region bounds without a committed owner still read the document before and after geometry',async()=>{
 let reads=0;const connection={isOpen:()=>true,send:async method=>{assert.equal(method,'Page.getFrameTree');reads++;return {frameTree:{frame:{id:'T',loaderId:'D'}}};}};
 const mirror=new Mirror2({host:{browser:{connection},protection:{unknown:false,values:[],targets:[]}}}),stream={world:{connection,sessionId:'s',ref:'mirror'},frames:new Map()};
 mirror.protectTargets=async()=>{};mirror.frames.regionBoxes=async()=>[];mirror.evaluate=async()=>[];
 await mirror.regionBoxes(stream,{target_id:'T',document_id:'D'});assert.equal(reads,2);
});

// W0-T1 (tldraw): an SVG stack resource named with a fragment shows that element in a viewer that has no fragment.
test('W0-T1: an SVG stack pins its :target rules to the fragment the resource was named with', () => {
  const stack = '<svg xmlns="http://www.w3.org/2000/svg"><style><![CDATA[svg>[id]{display:none}svg>[id]:target{display:inline}]]></style><circle id="color" r="9"/><path id="1x" d="M0 0"/></svg>';
  assert.equal(svgTargetPinned(stack, 'color'), stack.replace('svg>[id]:target', 'svg>[id][id="color"]'));
  assert.equal(svgTargetPinned(stack, '1x'), stack.replace('svg>[id]:target', 'svg>[id][id="1x"]'), 'an id starting with a digit');
  assert.equal(svgTargetPinned(stack, 'a"b'), stack, 'a fragment a selector cannot name plainly keeps the bytes');
  assert.equal(svgTargetPinned(stack, ''), stack);
  const plain = '<svg xmlns="http://www.w3.org/2000/svg"><circle r="9"/></svg>';
  assert.equal(svgTargetPinned(plain, 'color'), plain, 'an SVG without :target rules keeps its bytes');
  const outside = '<svg xmlns="http://www.w3.org/2000/svg"><text>:target</text></svg>';
  assert.equal(svgTargetPinned(outside, 'x'), outside, 'only style elements change');
  assert.equal(svgTargetPinned(stack, 'icon.home'), stack.replace('svg>[id]:target', 'svg>[id][id="icon.home"]'), 'dotted fragment id');
  assert.equal(svgTargetPinned(stack, 'ui:arrow'), stack.replace('svg>[id]:target', 'svg>[id][id="ui:arrow"]'), 'colon fragment id');
  const rich = '<svg><style>/* :target */ ::target-text{fill:red} g:target-within{opacity:.5} .a::after{content:":target";fill:url(#g:target);background:URL( #h:target )} .b\\:target{fill:blue} .c\\\\:target{fill:green} .icon\\::target{display:inline} .d\\\\::target{display:none} svg>[id]:TARGET{display:inline}</style></svg>';
  assert.equal(
    svgTargetPinned(rich, 'icon.1'),
    '<svg><style>/* :target */ ::target-text{fill:red} g:target-within{opacity:.5} .a::after{content:":target";fill:url(#g:target);background:URL( #h:target )} .b\\:target{fill:blue} .c\\\\[id="icon.1"]{fill:green} .icon\\:[id="icon.1"]{display:inline} .d\\\\::target{display:none} svg>[id][id="icon.1"]{display:inline}</style></svg>',
    'leaves comments, ::target-text, :target-within, quoted strings, url(), and escaped colons untouched while rewriting real :target pseudo-classes including after escaped colons',
  );
});

test('R1106-UNIT-SVG-STACK-IMG-FRAGMENT: materializeWorld reads fragmented SVG stack body via unhashed responseBodies key and pins fragment', async () => {
  const stack = '<svg xmlns="http://www.w3.org/2000/svg"><style>.sprite{display:none}.sprite:target{display:inline}</style><g class="sprite" id="user-blue"/></svg>';
  const seenUrls = [];
  const mirror = new Mirror2({
    host: {
      browser: {
        responseBodies: {
          read: async (_w, url) => {
            seenUrls.push(url);
            return url === 'https://public.example/icons.svg' ? Buffer.from(stack, 'utf8') : null;
          },
        },
      },
    },
  });
  const entry = { key: 'r2', kind: 'image', url: 'https://public.example/icons.svg#user-blue', state: 'new' };
  const world = { ref: 'm', connection: { send: async () => { throw new Error('must not fall back to CDP when unhashed responseBodies holds SVG'); } } };
  mirror.evaluate = async (_w, expr) => expr.includes('nearImages') ? { near: [['r2', 18, 18]], all: ['r2'] } : [];
  const out = await mirror.materializeWorld(world, [entry], 0, 256 * 1024, { issued: 1, movedAt: 0, loadedCount: 1, resources: new Map([['r2', entry]]) });
  assert.equal(out.length, 1);
  assert.equal(out[0].mime_type, 'image/svg+xml');
  const decoded = Buffer.from(out[0].data_base64, 'base64').toString('utf8');
  assert(decoded.includes('.sprite[id="user-blue"]{display:inline}'), `expected pinned #user-blue: ${decoded}`);
  assert.deepEqual(seenUrls, ['https://public.example/icons.svg#user-blue', 'https://public.example/icons.svg']);
});

test('R1106-UNIT-SVG-STACK-IMG-FRAGMENT: observer imageChoice preserves element and source fragments when Blink MemoryCache returns an earlier fragment in currentSrc', async () => {
  const vm = await import('node:vm');
  const { mirror2ObserverExpression } = await import('./kernel-browser-mirror2-observer.mjs');
  const HTML = 'http://www.w3.org/1999/xhtml';
  const makeEl = (tag, { attrs = {}, src = '', currentSrc = '' } = {}) => {
    const el = {
      nodeType: 1, namespaceURI: HTML, localName: tag, tagName: tag.toUpperCase(),
      baseURI: 'https://public.example/', isConnected: true, childNodes: [], children: [],
      attributes: Object.entries(attrs).map(([name, value]) => ({ name, value })),
      src, currentSrc, complete: true, naturalWidth: 18, naturalHeight: 18,
      getAttribute(name) { return Object.hasOwn(attrs, name) ? attrs[name] : null; },
      hasAttribute(name) { return Object.hasOwn(attrs, name); },
      getBoundingClientRect: () => ({ x: 0, y: 0, width: 18, height: 18, left: 0, top: 0, right: 18, bottom: 18 }),
      getRootNode() { return doc; },
      matches: () => false,
      querySelectorAll: () => [],
      getElementsByTagName: () => [],
      addEventListener() {}, removeEventListener() {},
      style: { cssText: '' },
      classList: [],
    };
    return el;
  };
  const imgA = makeEl('img', {
    attrs: { id: 'a', src: 'https://public.example/icons.svg#hamburger-blue' },
    src: 'https://public.example/icons.svg#hamburger-blue',
    currentSrc: 'https://public.example/icons.svg#hamburger-blue',
  });
  const imgB = makeEl('img', {
    attrs: { id: 'b', src: 'https://public.example/icons.svg#user-blue' },
    src: 'https://public.example/icons.svg#user-blue',
    currentSrc: 'https://public.example/icons.svg#hamburger-blue',
  });
  const imgBare = makeEl('img', {
    attrs: { id: 'bare', src: 'https://public.example/icons.svg' },
    src: 'https://public.example/icons.svg',
    currentSrc: 'https://public.example/icons.svg#hamburger-blue',
  });
  const sourceC = makeEl('source', { attrs: { srcset: 'https://public.example/icons.svg#search-blue 1x' } });
  const imgPic = makeEl('img', {
    attrs: { id: 'pic', src: 'https://public.example/fallback.png' },
    src: 'https://public.example/fallback.png',
    currentSrc: 'https://public.example/icons.svg#hamburger-blue',
  });
  const picture = makeEl('picture');
  picture.childNodes = picture.children = [sourceC, imgPic];
  sourceC.parentNode = sourceC.parentElement = imgPic.parentNode = imgPic.parentElement = picture;
  const imgRedirect = makeEl('img', {
    attrs: { id: 'redir', src: 'https://public.example/go' },
    src: 'https://public.example/go',
    currentSrc: 'https://cdn.example/final.png',
  });
  const body = makeEl('body');
  body.childNodes = body.children = [imgA, imgB, imgBare, picture, imgRedirect];
  for (const child of body.childNodes) child.parentNode = child.parentElement = body;
  const html = makeEl('html');
  html.childNodes = html.children = [body];
  body.parentNode = body.parentElement = html;
  const doc = {
    nodeType: 9, compatMode: 'CSS1Compat', readyState: 'complete', baseURI: 'https://public.example/',
    location: { href: 'https://public.example/', hash: '' }, documentElement: html, body,
    childNodes: [html], styleSheets: [], adoptedStyleSheets: [],
    fonts: { status: 'loaded', size: 0, [Symbol.iterator]: function* () {}, addEventListener() {} },
    activeElement: body,
    getSelection: () => null,
    addEventListener() {}, removeEventListener() {},
    querySelectorAll: () => [],
    getElementsByTagName: () => [],
  };
  html.parentNode = doc;
  for (const node of [html, body, imgA, imgB, imgBare, picture, sourceC, imgPic, imgRedirect]) node.ownerDocument = doc;
  const win = {
    document: doc, location: doc.location, scrollX: 0, scrollY: 0, innerWidth: 1280, innerHeight: 800, devicePixelRatio: 1,
    performance: { now: () => 1000, getEntriesByType: () => [] },
    getComputedStyle: () => ({ display: 'block', visibility: 'visible', content: 'none', fontFamily: 'sans-serif', fontWeight: '400', fontStyle: 'normal', fontStretch: '100%' }),
    matchMedia: () => ({ matches: true }),
    addEventListener() {}, removeEventListener() {},
    MutationObserver: class { observe() {} disconnect() {} },
    PerformanceObserver: class { observe() {} disconnect() {} },
    AbortController, URL, TextEncoder, Map, Set, WeakMap, WeakSet, Promise, RegExp, Math, JSON, Object, Array, Number, String, Boolean, Error,
    setTimeout: () => 0, clearTimeout() {},
  };
  win.window = win; win.top = win; win.globalThis = win; doc.defaultView = win;
  vm.runInNewContext(mirror2ObserverExpression(), win);
  const snap = win.__charioxMirror2.get('s-svg-stack').snapshot([]);
  const urlByKey = new Map(snap.resources.map(r => [r.key, r.url]));
  const urlById = id => urlByKey.get(snap.nodes.find(n => n.tag === 'img' && n.attrs?.id === id)?.res);
  assert.equal(urlById('a'), 'https://public.example/icons.svg#hamburger-blue');
  assert.equal(urlById('b'), 'https://public.example/icons.svg#user-blue', 'second <img> keeps its own #user-blue fragment');
  assert.equal(urlById('bare'), 'https://public.example/icons.svg', 'fragmentless <img> does not inherit #hamburger-blue');
  assert.equal(urlById('pic'), 'https://public.example/icons.svg#search-blue', '<picture> <source> keeps its own #search-blue fragment');
  assert.equal(urlById('redir'), 'https://cdn.example/final.png', 'redirected <img> still keeps final currentSrc');
});

// T3 review 4: a cover's opacity is the opacity of the still that went out, never of an earlier read of a moving cover. A video
// cover whose first still was proven opaque and whose next still is not (an opaque-to-transparent transition) must let the
// region under it travel again; the proof never reaches the viewer (tile shape unchanged).
test('T3: a cover skips the region under it only while its sent still is proven opaque', async () => {
  const {encodePng} = await import('./kernel-browser-pixels.mjs');
  const size = {width: 1192, height: 666}, boxes = [{id: 'n2', box: [100, 100, 200, 100]}, {id: 'n3', box: [100, 100, 200, 100]}];
  const host = {pageSize: () => size, scales: new Map(), chromium: {display: {}}, async screenshot(tab, clip) { return {data_base64: encodePng(clip.width, clip.height, Buffer.alloc(clip.width * clip.height * 4, 255))}; }};
  const mirror = new Mirror2({host}); mirror.opaqueBoxes = async () => boxes;
  let packet = 0;
  mirror.evaluate = async (world, expression) => {
    if (expression.includes('coveredBy')) return {n3: 'n2'};
    const id = /elementPixels\("(n\d+)"/.exec(expression)?.[1];
    if (id === 'n2' && packet === 3) return null; // the cover read clear: it proves nothing
    return {x: 0, y: 0, width: 200, height: 100, data_base64: `${id}-${packet}`, opaque: id === 'n2' ? packet !== 2 : false};
  };
  const stream = {frames: new Map()};
  packet = 1; const first = await mirror.tiles({ref: 'world'}, {tab_id: 'tab'}, stream, true, true);
  assert.deepEqual(first.map(t => t.node_id), ['n2'], 'an opaque cover alone travels');
  stream.tilesAt = 0; // the next refresh is due
  packet = 2; const second = await mirror.tiles({ref: 'world'}, {tab_id: 'tab'}, stream, false, true);
  assert.deepEqual(second.map(t => t.node_id).sort(), ['n2', 'n3'], 'a cover whose sent still is not opaque covers nothing');
  stream.tilesAt = 0; packet = 1; await mirror.tiles({ref: 'world'}, {tab_id: 'tab'}, stream, false, true);
  stream.tilesAt = 0; packet = 3; const third = await mirror.tiles({ref: 'world'}, {tab_id: 'tab'}, stream, false, true);
  assert(third.some(t => t.node_id === 'n3'), 'a cover with no still of its own this time covers nothing');
  assert(![...first, ...second, ...third].some(t => 'opaque' in t), 'the opacity proof stays in the kernel');
});

// YM-C1 review 4: the viewer recognises the kernel's clear still by its exact bytes and paints nothing for it (the author's
// background shows): the viewer's literal is the kernel's CLEAR_STILL.
test('YM-C1: the viewer knows the kernel clear still by its exact bytes', async () => {
  const {encodePng} = await import('./kernel-browser-pixels.mjs'), {readFileSync} = await import('node:fs');
  assert.match(readFileSync(new URL('./kernel-browser-mirror2.mjs', import.meta.url), 'utf8'), /^const CLEAR_STILL = encodePng\(1, 1, Buffer\.alloc\(4\)\);$/m);
  const viewer = readFileSync(new URL('../../../../packages/ui-shell/src/kernel/browser-mirror2.ts', import.meta.url), 'utf8');
  assert.equal(/^const CLEAR_STILL = '([^']+)'$/m.exec(viewer)?.[1], encodePng(1, 1, Buffer.alloc(4)));
});
// Row 426: a region operation (a lease check, once per region video frame) ends the mirror's long polls so it is not held
// behind them, but a credit with nothing to send must not answer with an empty packet: each one spends a sequence, and at
// 60 checks a second the viewer's eight credits came back empty ~400 times a second and outran the `behind` margin (false resets
// that also retired the regions). The credit waits again; the region operation still runs at once; the next real change answers.
test('Row 426: a region operation during a waiting credit runs at once and does not make the credit issue an empty packet', async () => {
  const policy = { targets: [] }, tab = { tab_id: 't', target_id: 'T', document_id: 'D1' };
  const documents = new Map([['T', 'D1']]);
  const connection = { isOpen: () => true, send: async () => ({ frameTree: { frame: { loaderId: 'D1' } } }) };
  const world = { connection, sessionId: 'S', frame: { loaderId: 'D1' }, ref: 'm' };
  const stream = { tab_id: 't', world, issued: 1, resetAt: 1, document_id: 'D1', policy, fallback: null, resources: new Map(), attrSequence: new Map(), ownScrolls: new Map(), frames: new Map(), frameSlots: new Map(), frameSlot: 0, tileKeys: '', hurry: 0, chain: Promise.resolve(), header: { snapshot_complete: 'false', font_failures: '[]', scroll: '[0,0]', focused: 'null', focus_visible: 'false', selection: 'null', fragment: 'null', page_wheel: 'false', media_playing: 'false' } };
  const host = { protection: policy, generation: 1, pageSize, scales: new Map(), tabs: new Map([['t', tab]]), displayTarget: async () => tab,
    browser: { connection, documentIdsByTarget: documents, sessionsByTarget: new Map([['T', 'S']]) } };
  const mirror = new Mirror2({ host, require: () => stream, assertWebTab: () => {}, streams: new Map([['s', stream]]) });
  mirror.world = async () => world;
  const started = Date.now(), quiet = { ops: [], changed: [], resources: [], sheets: [], scroll: [0, 0], focused: null, selection: null, fragment: null, opaque: false, pressed: 0 };
  let woken = null;
  mirror.evaluate = async (_world, expression) => {
    if (expression.endsWith('.wake()')) { woken?.(); return null; }
    if (expression.includes('waitDrain')) {
      // The page answers its long poll on a wake or at its bound; a real change arrives 300 ms in.
      const at = Date.now() - started, ms = Number(/waitDrain\((\d+)/.exec(expression)?.[1] ?? 500);
      await new Promise(resolve => { woken = resolve; setTimeout(resolve, Math.min(ms, Math.max(1, 300 - at))); });
      woken = null;
      return Date.now() - started >= 300 ? { ...quiet, ops: [{ op: 'text', id: 'n2', value: 'clicks 1' }] } : quiet;
    }
    return quiet;
  };
  mirror.frames = { drain: async () => ({ ops: [], resources: [], changed: [] }), project: (_, source) => source };
  mirror.materialize = async () => [];
  mirror.encode = async (_stream, packet) => packet;
  const credit = mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 2000 }, 'scope');
  await new Promise(resolve => setTimeout(resolve, 50));
  let ranAt = null;
  await mirror.regions.locked(stream, async () => { ranAt = Date.now() - started; });
  assert.ok(ranAt !== null && ranAt < 200, `the region operation ran at once (${ranAt} ms), not behind the 2 s long poll`);
  const packet = await credit;
  assert.deepEqual(packet.ops, [{ op: 'text', id: 'n2', value: 'clicks 1' }], 'the credit answered the real change, not an empty packet at the region operation');
  assert.equal(stream.issued, 2, 'one sequence for one change');
});

// Row 426: the viewer keeps several credits in flight; the ones queued behind the waiting one step aside too (before any page
// call), so the region operation never waits behind their long polls, and none of them answers empty.
test('Row 426: credits queued behind a waiting one neither delay a region operation nor answer it with empty packets', async () => {
  const policy = { targets: [] }, tab = { tab_id: 't', target_id: 'T', document_id: 'D1' };
  const documents = new Map([['T', 'D1']]);
  const connection = { isOpen: () => true, send: async () => ({ frameTree: { frame: { loaderId: 'D1' } } }) };
  const world = { connection, sessionId: 'S', frame: { loaderId: 'D1' }, ref: 'm' };
  const stream = { tab_id: 't', world, issued: 1, resetAt: 1, document_id: 'D1', policy, fallback: null, resources: new Map(), attrSequence: new Map(), ownScrolls: new Map(), frames: new Map(), frameSlots: new Map(), frameSlot: 0, tileKeys: '', hurry: 0, chain: Promise.resolve(), header: { snapshot_complete: 'false', font_failures: '[]', scroll: '[0,0]', focused: 'null', focus_visible: 'false', selection: 'null', fragment: 'null', page_wheel: 'false', media_playing: 'false' } };
  const host = { protection: policy, generation: 1, pageSize, scales: new Map(), tabs: new Map([['t', tab]]), displayTarget: async () => tab,
    browser: { connection, documentIdsByTarget: documents, sessionsByTarget: new Map([['T', 'S']]) } };
  const mirror = new Mirror2({ host, require: () => stream, assertWebTab: () => {}, streams: new Map([['s', stream]]) });
  mirror.world = async () => world;
  const started = Date.now(), quiet = { ops: [], changed: [], resources: [], sheets: [], scroll: [0, 0], focused: null, selection: null, fragment: null, opaque: false, pressed: 0 };
  let woken = null, changes = 0;
  mirror.evaluate = async (_world, expression) => {
    if (expression.endsWith('.wake()')) { woken?.(); return null; }
    if (expression.includes('waitDrain')) {
      const ms = Number(/waitDrain\((\d+)/.exec(expression)?.[1] ?? 500);
      await new Promise(resolve => { woken = resolve; setTimeout(resolve, Math.min(ms, Math.max(1, 300 - (Date.now() - started)))); });
      woken = null;
      return Date.now() - started >= 300 && changes++ === 0 ? { ...quiet, ops: [{ op: 'text', id: 'n2', value: 'clicks 1' }] } : quiet;
    }
    return quiet;
  };
  mirror.frames = { drain: async () => ({ ops: [], resources: [], changed: [] }), project: (_, source) => source };
  mirror.materialize = async () => [];
  mirror.encode = async (_stream, packet) => packet;
  const answered = [];
  const credits = [1, 2, 3].map(() => mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 600 }, 'scope').then(packet => { answered.push([Date.now() - started, packet.ops]); return packet; }));
  await new Promise(resolve => setTimeout(resolve, 50));
  const times = [];
  for (let i = 0; i < 3; i++) { await mirror.regions.locked(stream, async () => { times.push(Date.now() - started); }); await new Promise(resolve => setTimeout(resolve, 16)); }
  assert.ok(times.every(t => t < 250), `every region operation ran at once (${times} ms)`);
  assert.ok(answered.every(([at, ops]) => ops.length || at >= 290), `no credit answered empty at a region operation (${JSON.stringify(answered)})`);
  await Promise.all(credits);
  assert.deepEqual(answered[0][1], [{ op: 'text', id: 'n2', value: 'clicks 1' }], 'the first answer is the real change');
  assert.equal(stream.issued, 4, 'three credits, three sequences: the change, then two answers at their own wait');
});

// Row 426 F3: a credit names what the viewer had applied when it sent it; packets the kernel issued after the credit arrived
// (answering earlier credits while this one queued, up to 6 s on a quiet page with eight in flight) are not the viewer falling
// behind. Judged at build time they read as `behind` and reset the page (and retire its regions) for nothing.
test('Row 426: packets issued while a credit queued do not make it a `behind` reset', async () => {
  const policy = { targets: [] }, tab = { tab_id: 't', target_id: 'T', document_id: 'D1' };
  const documents = new Map([['T', 'D1']]);
  const connection = { isOpen: () => true, send: async () => ({ frameTree: { frame: { loaderId: 'D1' } } }) };
  const world = { connection, sessionId: 'S', frame: { loaderId: 'D1' }, ref: 'm' };
  let release;
  const stream = { tab_id: 't', world, issued: 12, resetAt: 1, document_id: 'D1', policy, fallback: null, resources: new Map(), attrSequence: new Map(), ownScrolls: new Map(), frames: new Map(), frameSlots: new Map(), frameSlot: 0, tileKeys: '', hurry: 0, chain: new Promise(resolve => { release = resolve; }), header: { snapshot_complete: 'false', font_failures: '[]', scroll: '[0,0]', focused: 'null', focus_visible: 'false', selection: 'null', fragment: 'null', page_wheel: 'false', media_playing: 'false' } };
  const host = { protection: policy, generation: 1, pageSize, scales: new Map(), tabs: new Map([['t', tab]]), displayTarget: async () => tab,
    browser: { connection, documentIdsByTarget: documents, sessionsByTarget: new Map([['T', 'S']]) } };
  const mirror = new Mirror2({ host, require: () => stream, assertWebTab: () => {}, streams: new Map([['s', stream]]) });
  mirror.world = async () => world;
  const quiet = { ops: [], changed: [], resources: [], sheets: [], scroll: [0, 0], focused: null, selection: null, fragment: null, opaque: false, pressed: 0 };
  mirror.evaluate = async (_world, expression) => expression.includes('waitDrain') ? { ...quiet, ops: [{ op: 'text', id: 'n2', value: 'clicks 2' }] } : quiet;
  mirror.frames = { drain: async () => ({ ops: [], resources: [], changed: [] }), project: (_, source) => source };
  mirror.materialize = async () => [];
  mirror.encode = async (_stream, packet) => packet;
  const resets = []; host.timing = name => { if (String(name).startsWith('mirror2_reset')) resets.push(name); };
  // The viewer had applied 10 of the 12 issued (two in flight) when it sent this credit; earlier credits then take issued to 20.
  const credit = mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 10, wait_ms: 500 }, 'scope');
  stream.issued = 20; release();
  const packet = await credit;
  assert.deepEqual(resets, [], 'no reset for packets issued after the credit arrived');
  assert.ok(!packet.reset, 'an ordinary delta, not a snapshot');
  // A viewer that really is behind (it names a base older than what had been issued when it asked, past the margin) still resets.
  const lost = await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 5, wait_ms: 500 }, 'scope');
  assert.deepEqual(resets, ['mirror2_reset behind'], 'a lost viewer still resets');
  assert.equal(lost.reset, true);
});


// Row 497 on #1690's design (union14): a playing region checks its lease for every frame. Five checks 60 ms apart during one
// quiet credit's long poll each run at once, never hurry it, and spend no sequence: the credit answers once, at its own wait.
test('Row 497 on Row 426: repeated region lease checks during one long poll run at once and spend no sequence', async () => {
  const policy = { targets: [] }, tab = { tab_id: 't', target_id: 'T', document_id: 'D1' };
  const documents = new Map([['T', 'D1']]);
  const connection = { isOpen: () => true, send: async () => ({ frameTree: { frame: { loaderId: 'D1' } } }) };
  const world = { connection, sessionId: 'S', frame: { loaderId: 'D1' }, ref: 'm' };
  const stream = { tab_id: 't', world, issued: 1, resetAt: 1, document_id: 'D1', policy, fallback: null, resources: new Map(), attrSequence: new Map(), ownScrolls: new Map(), frames: new Map(), frameSlots: new Map(), frameSlot: 0, tileKeys: '', hurry: 0, chain: Promise.resolve(), header: { snapshot_complete: 'false', font_failures: '[]', scroll: '[0,0]', focused: 'null', focus_visible: 'false', selection: 'null', fragment: 'null', page_wheel: 'false', media_playing: 'false' } };
  const host = { protection: policy, generation: 1, pageSize, scales: new Map(), tabs: new Map([['t', tab]]), displayTarget: async () => tab,
    browser: { connection, documentIdsByTarget: documents, sessionsByTarget: new Map([['T', 'S']]) } };
  const mirror = new Mirror2({ host, require: () => stream, assertWebTab: () => {}, streams: new Map([['s', stream]]) });
  mirror.world = async () => world;
  const quiet = { ops: [], changed: [], resources: [], sheets: [], scroll: [0, 0], focused: null, selection: null, fragment: null, opaque: false, pressed: 0 };
  let woken = null;
  mirror.evaluate = async (_world, expression) => {
    if (expression.endsWith('.wake()')) { woken?.(); return null; }
    if (expression.includes('waitDrain')) { const ms = Number(/waitDrain\((\d+)/.exec(expression)?.[1] ?? 500); await new Promise(resolve => { woken = resolve; setTimeout(resolve, ms); }); woken = null; }
    return quiet;
  };
  mirror.frames = { drain: async () => ({ ops: [], resources: [], changed: [] }), project: (_, source) => source };
  mirror.materialize = async () => [];
  mirror.encode = async (_stream, packet) => packet;
  const started = Date.now(); let answered = null;
  const credit = mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 900 }, 'scope').then(packet => { answered = Date.now() - started; return packet; });
  const checks = [];
  for (let i = 0; i < 5; i++) { await new Promise(resolve => setTimeout(resolve, 60)); const asked = Date.now(); await mirror.regions.locked(stream, async () => { checks.push(Date.now() - asked); return true; }); }
  assert.equal(answered, null, 'the credit is still waiting after five lease checks');
  assert.equal(stream.hurry, 0, 'no check hurried the long poll');
  assert.equal(stream.issued, 1, 'no sequence spent for the checks');
  assert.ok(Math.max(...checks) < 100, `each check ran at once (${checks} ms)`);
  const packet = await credit;
  assert.ok(answered >= 850, `the credit answered at its own wait (${answered} ms)`);
  assert.equal(stream.issued, 2, 'one answer, one sequence');
  assert.ok(!packet.reset && !packet.ops?.length, 'an ordinary empty answer at the wait, not a reset');
  assert.equal(stream.regionWaiting, 0, 'nothing left waiting');
});

// A Vault fill has the browser to itself: the controller answers the credits of every open window at once, the queued one too,
// and a credit that comes after the fill waits for the page again.
test('ending the viewer waits answers every waiting credit and no later one', async () => {
  const policy = { targets: [] }, tab = { tab_id: 't', target_id: 'T', document_id: 'D1' };
  const connection = { isOpen: () => true, send: async () => ({ frameTree: { frame: { loaderId: 'D1' } } }) };
  const world = { connection, sessionId: 'S', frame: { loaderId: 'D1' }, ref: 'm' };
  const stream = { wire: 2, tab_id: 't', world, issued: 2, resetAt: 1, document_id: 'D1', policy, fallback: null, resources: new Map(), attrSequence: new Map(), ownScrolls: new Map(), frames: new Map(), frameSlots: new Map(), frameSlot: 0, tileKeys: '', hurry: 0, chain: Promise.resolve(), header: { snapshot_complete: 'false', font_failures: '[]', scroll: '[0,0]', focused: 'null', focus_visible: 'false', selection: 'null', fragment: 'null', page_wheel: 'false', media_playing: 'false' } };
  const host = { protection: policy, generation: 1, pageSize, scales: new Map(), tabs: new Map([['t', tab]]), displayTarget: async () => tab,
    browser: { connection, documentIdsByTarget: new Map([['T', 'D1']]), sessionsByTarget: new Map([['T', 'S']]) } };
  const service = new MirrorService(host);
  service.streams.set('s', stream); service.require = () => stream;
  const mirror = service.v2;
  mirror.world = async () => world;
  const quiet = { ops: [], changed: [], resources: [], sheets: [], scroll: [0, 0], focused: null, selection: null, fragment: null, opaque: false, pressed: 0 };
  let woken = null;
  mirror.evaluate = async (_world, expression) => {
    if (expression.endsWith('.wake()')) { woken?.(); return null; }
    if (expression.includes('waitDrain')) { const ms = Number(/waitDrain\((\d+)/.exec(expression)?.[1] ?? 500); await new Promise(resolve => { woken = resolve; setTimeout(resolve, ms); }); woken = null; }
    return quiet;
  };
  mirror.frames = { drain: async () => ({ ops: [], resources: [], changed: [] }), project: (_, source) => source };
  mirror.materialize = async () => [];
  mirror.encode = async (_stream, packet) => packet;
  const credit = after => mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: after, wait_ms: 3000 }, 'scope');
  const waiting = [credit(1), credit(2)];
  await new Promise(resolve => setTimeout(resolve, 60));
  const at = Date.now();
  service.endWaits();
  const packets = await Promise.all(waiting);
  assert.ok(Date.now() - at < 400, `both credits answered at once (${Date.now() - at} ms)`);
  assert.deepEqual(packets.map(packet => packet.sequence), [3, 4], 'in order, no gap');
  let later = false;
  const next = credit(4).then(() => { later = true; });
  await new Promise(resolve => setTimeout(resolve, 300));
  assert.equal(later, false, 'the next credit waits for the page again');
  service.endWaits(); await next;
  clearInterval(service.expiry);
});

const rewrite=css=>sanitizeMirrorCss(css,'https://site.example/',()=>null);
test('OAuth: escaped Tailwind pseudo class text remains an identifier',()=>{
 const cls=String.raw`.group-has-\[\:where\(span\:active\)\:not\(\:defined\)\]\/btn\:layers-2-fill-button-layer`;
 const css=`.group:has(:where(span:active):not(:defined)) ${cls}{color:red}`;
 const expected=`.group:has(:where(span:active):not(:not([chariox-undefined]))) ${cls}{color:red}`;
 assert.equal(rewrite(css),expected);
});
test('real target and defined pseudos still follow native state, including nested rules',()=>{
 const css='@media(min-width:1px){a:target,:is(x:defined,x:target-within){color:red}}';
 assert.equal(rewrite(css),'@media(min-width:1px){a[chariox-target],:is(x:not([chariox-undefined]),x:target-within){color:red}}');
});
test('pseudo-looking quoted, commented and attribute text stays literal',()=>{
 const css=String.raw`/* :defined :target */[data-x=":defined"] .foo\:target::after{content:":target :defined"}`;
 assert.equal(rewrite(css),css);
});
test('style attribute tokens are not selectors',()=>{
 const css='--native-state:defined;--fragment:target;color:red';
 assert.equal(rewrite(css),css);
});

test('posterOnly video region skips cdp_crop screenshot on reset', async () => {
 let shots = 0;
 const host = { pageSize, scales: new Map(), screenshot: async () => { shots++; throw new Error('unexpected screenshot'); } };
 const mirror = new Mirror2({ host });
 mirror.opaqueBoxes = async () => [{ id: 'n5', box: [10, 10, 250, 159], view: [1280, 800], posterOnly: true }];
 mirror.evaluate = async () => null;
 const stream = { frames: new Map(), frameSlots: new Map(), tilesAt: 0 };
 const tiles = await mirror.tiles({ connection: {}, sessionId: 's', ref: 'm' }, { tab_id: 't' }, stream, true, true, false);
 assert.deepEqual(tiles, []);
 assert.equal(shots, 0);
});

test('navigation_preview and reset carry committed frame URL when a history or redirect commit lands before reconciliation', async () => {
 const { KernelBrowserHost } = await import('./kernel-browser-host.mjs');
 const host = Object.create(KernelBrowserHost.prototype);
 host.generation = 1;
 host.tabs = new Map([['t1', { tab_id: 't1', target_id: 'target-1', document_id: 'doc-a', url: 'https://a.example/', title: 'A' }]]);
 // Simulate Page.frameNavigated committing page B (redirect or Back/Forward) before reconcile() updates stored tab.
 const conn = {
  isOpen: () => true,
  send: async method => method === 'Target.getTargetInfo'
   ? { targetInfo: { url: 'https://b.example/redirected', title: 'B Redirected' } }
   : {},
 };
 const frameEntry = { connection: conn, sessionId: 's1', frame: { id: 'f1', loaderId: 'doc-b', url: 'https://b.example/redirected' } };
 host.browser = {
  connection: conn,
  documentIdsByTarget: new Map([['target-1', 'doc-b']]),
  sessionsByTarget: new Map([['target-1', 's1']]),
  resolvePageTarget: async () => ({ connection: conn, sessionId: 's1' }),
  currentPageFrame: targetId => targetId === 'target-1' ? frameEntry : null,
 };
 const resolved = await host.mirrorTarget({ tab_id: 't1', generation: 1 });
 assert.equal(resolved.document_id, 'doc-b');
 assert.equal(resolved.url, 'https://b.example/redirected');
 // Mirror reads must not mutate the shared tab record or preempt resolveDisplayTarget's title/save update path.
 assert.equal(host.tabs.get('t1').document_id, 'doc-a');
 assert.equal(host.tabs.get('t1').url, 'https://a.example/');

 // Verify resolveDisplayTarget still sees the loader change, refreshes title, and saves the tab.
 let saved = 0;
 host.save = async () => { saved++; };
 const { resolveDisplayTarget } = await import('./kernel-browser-display-document.mjs');
 const displayTab = await resolveDisplayTarget(host, { tab_id: 't1', generation: 1 });
 assert.equal(displayTab.document_id, 'doc-b');
 assert.equal(displayTab.title, 'B Redirected');
 assert.equal(saved, 1);

 // Reset shared tab back to pre-reconciliation state before checking Mirror2 packet generation.
 host.tabs.set('t1', { tab_id: 't1', target_id: 'target-1', document_id: 'doc-a', url: 'https://a.example/', title: 'A' });

 // Verify Mirror2 navigation_preview and reset both emit the committed URL paired with doc-b, never stale page A URL.
 const policy = {};
 const world = { connection: host.browser.connection, sessionId: 's1', contextId: 1, ref: 'm', frame: { id: 'f1', loaderId: 'doc-b', url: 'https://b.example/redirected' } };
 host.protection = policy;
 host.pageSize = pageSize;
 host.scales = new Map([['t1', 1]]);
 host.layoutRevisions = new Map();
 const streams = new Map();
 const mirror = new Mirror2({ host, streams, require: () => stream });
 mirror.world = async () => world;
 mirror.protectTargets = async () => {};
 mirror.prefetchSheets = () => {};
 mirror.snapshotOnce = async () => ({ root: 'n1', nodes: [{ id: 'n1', parent: null, kind: 'document' }], ops: [], sheets: [], resources: [], scroll: [0, 0], focused: null, selection: null, snapshot_complete: true });
 mirror.sheetOps = async () => [];
 mirror.markClosedHosts = async () => {};
 mirror.askWheel = async () => false;
 mirror.tiles = async () => [];
 mirror.encode = async (_s, packet) => packet;
 const stream = mirror.stream({ id: 'sub1', scope: 'scope', audience: 'owner', tab_id: 't1', expires: Date.now() + 60_000, policy, initialDocument: 'doc-a', navigationPreview: true });
 streams.set('sub1', stream);
 stream.document_id = 'doc-a';
 const preview = await mirror.packet(stream, { subscription_id: 'sub1', generation: 1, after_sequence: 0 }, 'scope', undefined, Date.now(), stream.hurry);
 assert.equal(preview.fallback, 'navigation_preview');
 assert.equal(preview.document_id, 'doc-b');
 assert.equal(preview.url, 'https://b.example/redirected');
 const reset = await mirror.packet(stream, { subscription_id: 'sub1', generation: 1, after_sequence: preview.sequence }, 'scope', undefined, Date.now(), stream.hurry);
 assert.equal(reset.reset, true);
 assert.equal(reset.document_id, 'doc-b');
 assert.equal(reset.url, 'https://b.example/redirected');
});

test('mirrorTarget preserves newer reconciled URL after same-document navigation without overwriting tab metadata', async () => {
 const { KernelBrowserHost } = await import('./kernel-browser-host.mjs');
 const host = Object.create(KernelBrowserHost.prototype);
 host.generation = 1;
 host.tabs = new Map([['t1', { tab_id: 't1', target_id: 'target-1', document_id: 'doc-a', url: 'https://a.example/after#section', title: 'A' }]]);
 // Cached page frame still holds pre-pushState URL for the same loaderId.
 host.browser = {
  currentPageFrame: targetId => targetId === 'target-1'
   ? { sessionId: 's1', frame: { id: 'f1', loaderId: 'doc-a', url: 'https://a.example/before' } }
   : null,
 };
 const resolved = await host.mirrorTarget({ tab_id: 't1', generation: 1 });
 assert.equal(resolved.document_id, 'doc-a');
 assert.equal(resolved.url, 'https://a.example/after#section');
 assert.equal(host.tabs.get('t1').url, 'https://a.example/after#section');
});

test('navigation_preview and reset omit oversized redirect URLs (>8192 chars) so client validation succeeds', async () => {
 const { KernelBrowserHost } = await import('./kernel-browser-host.mjs');
 const { validateMirror2Packet } = await import('../../../../packages/ui-shell/src/kernel/browser-mirror2-security.ts');
 const longUrl = `https://long.example/?q=${'a'.repeat(9000)}`;
 const host = Object.create(KernelBrowserHost.prototype);
 host.generation = 1;
 host.tabs = new Map([['t1', { tab_id: 't1', target_id: 'target-1', document_id: 'doc-a', url: 'https://a.example/', title: 'A' }]]);
 const conn = { isOpen: () => true };
 const frameEntry = { connection: conn, sessionId: 's1', frame: { id: 'f1', loaderId: 'doc-long', url: longUrl } };
 host.browser = {
  connection: conn,
  documentIdsByTarget: new Map([['target-1', 'doc-long']]),
  currentPageFrame: targetId => targetId === 'target-1' ? frameEntry : null,
 };
 const policy = {};
 const world = { connection: conn, sessionId: 's1', contextId: 1, ref: 'm', frame: frameEntry.frame };
 host.protection = policy;
 host.pageSize = pageSize;
 host.scales = new Map([['t1', 1]]);
 host.layoutRevisions = new Map();
 const streams = new Map();
 const mirror = new Mirror2({ host, streams, require: () => stream });
 mirror.world = async () => world;
 mirror.protectTargets = async () => {};
 mirror.prefetchSheets = () => {};
 mirror.snapshotOnce = async () => ({ root: 'n1', nodes: [{ id: 'n1', parent: null, kind: 'document' }], ops: [], sheets: [], resources: [], scroll: [0, 0], focused: null, selection: null, snapshot_complete: true });
 mirror.sheetOps = async () => [];
 mirror.markClosedHosts = async () => {};
 mirror.askWheel = async () => false;
 mirror.tiles = async () => [];
 mirror.encode = async (_s, packet) => packet;
 const stream = mirror.stream({ id: 'sub1', scope: 'scope', audience: 'owner', tab_id: 't1', expires: Date.now() + 60_000, policy, initialDocument: 'doc-a', navigationPreview: true });
 streams.set('sub1', stream);
 stream.document_id = 'doc-a';
 const preview = await mirror.packet(stream, { subscription_id: 'sub1', generation: 1, after_sequence: 0 }, 'scope', undefined, Date.now(), stream.hurry);
 assert.equal(preview.fallback, 'navigation_preview');
 assert.equal('url' in preview, false);
 validateMirror2Packet(preview, new Map());
 const reset = await mirror.packet(stream, { subscription_id: 'sub1', generation: 1, after_sequence: preview.sequence }, 'scope', undefined, Date.now(), stream.hurry);
 assert.equal(reset.reset, true);
 assert.equal('url' in reset, false);
 const decodedReset = { resources: [], tiles: [], ...reset, nodes: [{ id: 'n1', parent: null, kind: 'document' }] };
 validateMirror2Packet(decodedReset, new Map());
 assert.throws(() => validateMirror2Packet({ ...decodedReset, url: longUrl }, new Map()), /header/i);
});

// Chromium's deep serialization of the candidates: each host's backend node and its shadow root's mode.
const hostsReply = (objectId, roots) => ({ result: { objectId, deepSerializedValue: { type: 'array', value: roots.map((mode, i) => ({ type: 'node', value: { backendNodeId: 100 + i, shadowRoot: mode ? { type: 'node', value: { backendNodeId: 200 + i, mode } } : null } })) } } });

test('discoverClosedHosts asks a page without closed roots one question and waits for no other', async () => {
 const { discoverClosedHosts } = await import('./kernel-browser-mirror2-closed.mjs');
 const calls = [];
 const connection = {
  send(method, params) {
   calls.push(method);
   if (method === 'Runtime.evaluate') return Promise.resolve(hostsReply('arr-1', [null, 'open']));
   if (method === 'Runtime.callFunctionOn') assert.ok(params.objectId === 'arr-1' && params.functionDeclaration.includes('closedChecked'));
   return new Promise(() => {}); // the page is busy with its own scripts again
  },
 };
 const world = { connection, sessionId: 's', contextId: 1, ref: 'm' };
 assert.equal(await discoverClosedHosts({}, world, { nodes: [], closed_candidates: true }), 0);
 assert.deepEqual(calls, ['Runtime.evaluate', 'Runtime.callFunctionOn', 'Runtime.releaseObjectGroup']);
 assert.equal(await discoverClosedHosts({}, world, { nodes: [], closed_candidates: false }), 0);
 assert.equal(calls.length, 3, 'a page read that found no candidate asks nothing');
});

test('Row 1449: discoverClosedHosts releases objectGroup on evaluate failure and bounds batch loops', async () => {
 const { discoverClosedHosts } = await import('./kernel-browser-mirror2-closed.mjs');
 const released = [];
 const failConn = {
  async send(method, params) {
   if (method === 'Runtime.evaluate') return { result: { objectId: 'err-obj' }, exceptionDetails: { text: 'boom' } };
   if (method === 'Runtime.releaseObjectGroup') released.push(params.objectGroup);
   return {};
  },
 };
 await assert.rejects(
  discoverClosedHosts({}, { connection: failConn, sessionId: 's', contextId: 1, ref: 'm' }, { nodes: [], closed_candidates: true }),
  /closed-root candidates unavailable/,
 );
 assert.equal(released.length, 1);

 const badPropsReleased = [];
 const badPropsConn = {
  async send(method, params) {
   if (method === 'Runtime.evaluate') return { result: { objectId: 'arr-bad', deepSerializedValue: { type: 'array' } } };
   
   if (method === 'Runtime.releaseObjectGroup') badPropsReleased.push(params.objectGroup);
   return {};
  },
 };
 await assert.rejects(
  discoverClosedHosts({}, { connection: badPropsConn, sessionId: 's', contextId: 1, ref: 'm' }, { nodes: [], closed_candidates: true }),
  /closed-root candidates unavailable/,
 );
 assert.equal(badPropsReleased.length, 1);

 let evalBatches = 0;
 const endlessConn = {
  async send(method) {
   if (method === 'Runtime.evaluate') {
    evalBatches++;
    if (evalBatches > 70) throw new Error('unbounded closed-host loop');
    return hostsReply(`arr-${evalBatches}`, Array(256).fill(null));
   }
   if (method === 'Runtime.callFunctionOn') return { result: { value: true } };
   return {};
  },
 };
 await assert.rejects(
  discoverClosedHosts({}, { connection: endlessConn, sessionId: 's', contextId: 1, ref: 'm' }, { nodes: [], closed_candidates: true }),
  /closed-root candidate bounds/,
 );
 assert.equal(evalBatches, 64);
});

test('the question for closed roots waits as long for a busy page as the read before it', async () => {
 const { discoverClosedHosts } = await import('./kernel-browser-mirror2-closed.mjs');
 const waits = {};
 const connection = { async send(method, params, _session, options) {
  if (method === 'Runtime.releaseObjectGroup') return {};
  waits[method] = options?.timeoutMs;
  if (method === 'Runtime.evaluate') return hostsReply('arr', ['closed']);
  if (method === 'DOM.resolveNode') return { object: { objectId: 'o' } };
  return { result: { value: params.functionDeclaration.includes('idOfNode') ? ['n1'] : params.functionDeclaration.includes('markClosedHost') ? { removed: [] } : true } };
 } };
 await discoverClosedHosts({}, { connection, sessionId: 's', contextId: 1, ref: 'm', patience: () => 14_000 }, { nodes: [{ id: 'n1' }], closed_candidates: true });
 assert.deepEqual(waits, { 'Runtime.evaluate': 14_000, 'Runtime.callFunctionOn': 14_000, 'DOM.resolveNode': 14_000 });
});

test('discoverClosedHosts skips scanning and cloning source.nodes and source.ops when no closed shadow roots exist', async () => {
 const { discoverClosedHosts } = await import('./kernel-browser-mirror2-closed.mjs');
 const connection = {
  async send(method) {
   if (method === 'Runtime.evaluate') return hostsReply('arr-1', ['open']);
   if (method === 'Runtime.callFunctionOn') return { result: { value: true } };
   return {};
  },
 };
 const mirror = {};
 let nodeIterated = 0;
 const nodes = [{ id: 'n1', tag: 'div' }, { id: 'n2', tag: 'x-open' }];
 Object.defineProperty(nodes, Symbol.iterator, {
  value() { nodeIterated++; return Array.prototype[Symbol.iterator].call(this); },
 });
 const ops = [{ op: 'children', id: 'n1', nodes: [{ id: 'n3' }], children: ['n3'] }];
 const source = { nodes, ops, closed_candidates: true };
 const published = await discoverClosedHosts(mirror, { connection, sessionId: 's', contextId: 1, ref: 'm' }, source);
 assert.equal(published, 0);
 assert.equal(nodeIterated, 0, 'source.nodes must not be iterated when no closed shadow roots exist');
 assert.equal(source.nodes, nodes, 'source.nodes reference must be preserved when no closed shadow roots exist');
 assert.equal(source.ops, ops, 'source.ops reference must be preserved when no closed shadow roots exist');
 assert.equal(source.opaque, undefined);

 // Positive path: when a closed shadow root is discovered, freshIds() runs lazily and patches source.
 let freshArg = null;
 const closedConnection = {
  async send(method, params) {
   if (method === 'Runtime.evaluate') return hostsReply('arr-2', ['closed']);
   if (method === 'DOM.resolveNode') return { object: { objectId: params.backendNodeId === 200 ? 'root' : 'host' } };
   if (method === 'Runtime.callFunctionOn') {
    if (params.functionDeclaration.includes('idOfNode')) return { result: { value: ['n2'] } };
    if (params.functionDeclaration.includes('markClosedHost')) {
     assert.equal(params.objectId, 'host'); assert.equal(params.arguments[1].objectId, 'root');
     freshArg = params.arguments[0].value;
     return { result: { value: { record: { id: 'n2', tag: 'x-closed', opaque: true }, removed: ['n3'] } } };
    }
    return { result: { value: true } };
   }
   return {};
  },
 };
 const closedSource = {
  closed_candidates: true,
  nodes: [{ id: 'n1', tag: 'div' }, { id: 'n2', tag: 'x-closed' }, { id: 'n3', tag: 'span' }],
  ops: [{ op: 'children', id: 'n1', nodes: [{ id: 'n3', tag: 'span' }], children: ['n2', 'n3'] }],
 };
 const closedPublished = await discoverClosedHosts(mirror, { connection: closedConnection, sessionId: 's', contextId: 1, ref: 'm' }, closedSource);
 assert.equal(closedPublished, 0);
 assert.equal(freshArg, true);
 assert.deepEqual(closedSource.nodes.map(n => n.id), ['n1', 'n2']);
 assert.equal(closedSource.nodes[1].opaque, true);
 assert.deepEqual(closedSource.ops[0].children, ['n2']);
 assert.equal(closedSource.opaque, true);
});

test('large background resource batches are byte-bounded in flight and wake on viewer ack', async () => {
 const policy = { targets: [] }, tab = { tab_id: 't', target_id: 'T', document_id: 'D1' };
 const connection = { isOpen: () => true, send: async () => ({ frameTree: { frame: { loaderId: 'D1' } } }) };
 const world = { connection, sessionId: 'S', frame: { loaderId: 'D1' }, ref: 'm' };
 const stream = { tab_id: 't', world, issued: 1, acked: 1, resetAt: 1, document_id: 'D1', policy, fallback: null, resources: new Map(), attrSequence: new Map(), ownScrolls: new Map(), frames: new Map(), frameSlots: new Map(), frameSlot: 0, tileKeys: '', hurry: 0, chain: Promise.resolve(), header: { snapshot_complete: 'true', font_failures: '[]', scroll: '[0,0]', focused: 'null', focus_visible: 'false', selection: 'null', fragment: 'null', page_wheel: 'false', media_playing: 'false' } };
 const host = { protection: policy, generation: 1, pageSize, scales: new Map(), tabs: new Map([['t', tab]]), displayTarget: async () => tab, mirrorTarget: async () => tab,
  browser: { connection, documentIdsByTarget: new Map([['T', 'D1']]), sessionsByTarget: new Map([['T', 'S']]) } };
 const mirror = new Mirror2({ host, require: () => stream, assertWebTab: () => {}, streams: new Map([['s', stream]]) });
 mirror.world = async () => world;
 mirror.frames = { drain: async () => ({ ops: [], resources: [], changed: [] }), project: (_, source) => source };
 mirror.encode = async (_s, packet) => packet;
 const quiet = { snapshot_complete: true, ops: [], changed: [], resources: [], sheets: [], scroll: [0, 0], focused: null, selection: null, fragment: null, opaque: false, pressed: 0 };
 let woken = null;
 mirror.evaluate = async (_w, expression) => {
  if (expression.endsWith('.wake()')) { woken?.(); return null; }
  if (expression.includes('waitDrain')) {
   await new Promise(resolve => { woken = resolve; setTimeout(resolve, 400); });
   woken = null;
   return quiet;
  }
  return quiet;
 };
 let batch = 0;
 mirror.materialize = async () => {
  if (batch >= 3) return [];
  batch++;
  return [{ key: `r${batch}`, resource_id: 'a'.repeat(64), mime_type: 'image/png', data_base64: 'A'.repeat(200 * 1024) }];
 };
 // Credit 1 sends batch 1 immediately (seq 2, ~200 KB); credit 2 pipelines batch 2 (seq 3, ~400 KB total unacked >= 320 KB cap).
 const p1 = await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 500 }, 'scope');
 assert.equal(p1.sequence, 2);
 assert.equal(p1.resources.length, 1);
 assert.equal(stream.bulkSeq, 2);
 const p2 = await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 500 }, 'scope');
 assert.equal(p2.sequence, 3);
 assert.equal(p2.resources[0].key, 'r2');

 // Credit 3 arrives while ~400 KB is unacked: must wait instead of stacking unbounded batches into the pipe.
 let p3Done = false;
 const p3Promise = mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 500 }, 'scope').then(p => { p3Done = true; return p; });
 await new Promise(resolve => setTimeout(resolve, 40));
 assert.equal(p3Done, false, 'batch 3 must wait while unacked bytes exceed pipeline cap');

 // Credit 4 arrives acknowledging seq 2: drops unacked bytes below cap and wakes credit 3 immediately to deliver batch 3.
 const p4Promise = mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 2, wait_ms: 50 }, 'scope');
 const p3 = await p3Promise;
 assert.equal(p3.sequence, 4);
 assert.equal(p3.resources.length, 1);
 assert.equal(p3.resources[0].key, 'r3');
 await p4Promise;
});

test('deferred sheets ship ahead of continuation and large packets pace next bulk chunk until viewer ack', async () => {
 const policy = { targets: [] }, tab = { tab_id: 't', target_id: 'T', document_id: 'D1' };
 const connection = { isOpen: () => true, send: async () => ({ frameTree: { frame: { loaderId: 'D1' } } }) };
 const world = { connection, sessionId: 'S', frame: { loaderId: 'D1' }, ref: 'm' };
 const largeCss = `body{color:red}/*${'a'.repeat(40 * 1024)}*/`;
 const stream = { tab_id: 't', world, issued: 1, acked: 1, resetAt: 1, document_id: 'D1', policy, fallback: null, resources: new Map(), attrSequence: new Map(), ownScrolls: new Map(), frames: new Map(), frameSlots: new Map(), frameSlot: 0, tileKeys: '', hurry: 0, chain: Promise.resolve(), deferredSheets: [{ op: 'css', id: 9, css: largeCss }], deferredAt: Date.now(), header: { snapshot_complete: 'false', font_failures: '[]', scroll: '[0,0]', focused: 'null', focus_visible: 'false', selection: 'null', fragment: 'null', page_wheel: 'false', media_playing: 'false' } };
 const host = { protection: policy, generation: 1, pageSize, scales: new Map(), tabs: new Map([['t', tab]]), displayTarget: async () => tab, mirrorTarget: async () => tab,
  browser: { connection, documentIdsByTarget: new Map([['T', 'D1']]), sessionsByTarget: new Map([['T', 'S']]) } };
 const mirror = new Mirror2({ host, require: () => stream, assertWebTab: () => {}, streams: new Map([['s', stream]]) });
 mirror.world = async () => world;
 mirror.frames = { drain: async () => ({ ops: [], resources: [], changed: [] }), project: (_, source) => source };
 mirror.encode = async (_s, packet) => packet;
 const baseDelta = { snapshot_complete: false, ops: [], changed: [], resources: [], sheets: [], scroll: [0, 0], focused: null, selection: null, fragment: null, opaque: false, pressed: 0 };
 const calls = [];
 let woken = null;
 let nextChunk = 0;
 mirror.evaluate = async (_w, expression) => {
  calls.push(expression);
  if (expression.endsWith('.wake()')) { woken?.(); return null; }
  if (expression === 'm.drain()') {
   if (nextChunk === 0) {
    nextChunk = 1;
    return { ...baseDelta, ops: [{ op: 'text', id: 2, text: 'continuation-chunk-1' }] };
   }
   return baseDelta;
  }
  if (expression === 'm.drain(true)') return baseDelta;
  if (expression.includes('waitDrain') && expression.includes(',true)')) {
   await new Promise(resolve => { woken = resolve; setTimeout(resolve, 400); });
   woken = null;
   return baseDelta;
  }
  if (expression.includes('waitDrain') && !expression.includes(',true)')) {
   if (nextChunk === 0) {
    nextChunk = 1;
    return { ...baseDelta, ops: [{ op: 'text', id: 2, text: 'continuation-chunk-1' }] };
   }
   return baseDelta;
  }
  return baseDelta;
 };
 // Credit 1 prioritizes deferredSheets ahead of continuation (drain(true)) and sets bulkSeq = 2.
 const p1 = await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 500 }, 'scope');
 assert.equal(p1.sequence, 2);
 assert.ok(p1.ops.some(op => op.op === 'css' && op.id === 9), 'deferred sheet ships ahead of continuation');
 assert.equal(stream.bulkSeq, 2);

 // Credit 2 arrives with stale after_sequence=1: holds continuation while large deferred sheet is unacked.
 let p2Done = false;
 const p2Promise = mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 500 }, 'scope').then(p => { p2Done = true; return p; });
 await new Promise(resolve => setTimeout(resolve, 40));
 assert.equal(p2Done, false, 'continuation waits while seq 2 is unacked');
 assert.ok(calls.includes('m.drain(true)'), 'drain receives holdBulk=true while bulk packet is unacked');

 // Credit 3 acks seq 2 -> wakes credit 2 immediately to deliver the continuation chunk.
 const p3Promise = mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 2, wait_ms: 50 }, 'scope');
 const p2 = await p2Promise;
 assert.equal(p2.sequence, 3);
 assert.ok(p2.ops.some(op => op.op === 'text' && op.text === 'continuation-chunk-1'), 'continuation chunk is delivered right after ack');
 await p3Promise;
});

test('v2 mirror_subscribe adopts a newly committed document during subscribe instead of failing with stale_reference', async () => {
 const { MirrorService } = await import('./kernel-browser-mirror.mjs');
 const policy = { targets: [] }, tab = { tab_id: 't', target_id: 'T', document_id: 'D_blank', url: 'about:blank' };
 const connection = { isOpen: () => true, send: async () => ({}) };
 const documentIdsByTarget = new Map([['T', 'D_blank']]);
 const host = {
  protection: policy, generation: 1, pageSize, scales: new Map(), tabs: new Map([['t', tab]]),
  viewport: () => ({ width: 1280, height: 800, device_scale_factor: 1 }),
  mirrorTarget: async () => tab,
  browser: {
   connection,
   documentIdsByTarget,
   sessionsByTarget: new Map([['T', 'S']]),
   resolvePageTarget: async () => ({ connection, sessionId: 'S' }),
   inputCapture: { hold: async () => { documentIdsByTarget.set('T', 'D_home'); return async () => {}; } },
  },
 };
 const service = new MirrorService(host);
 service.v2.begin = () => {};
 const sub = await service.subscribe({ tab_id: 't', generation: 1, device_scale_factor: 1, wire: 2 }, 'scope');
 assert.equal('initial_packet' in sub, false, 'mirror_subscribe preserves its protocol shape');
 assert.equal(service.streams.get(sub.subscription_id)?.initialDocument, 'D_home', 'adopts the live committed document');
});

test('mirrorTarget supplies pendingNavigationByTarget url when displayTarget still reports previous url before frameNavigated', async () => {
 const { KernelBrowserHost } = await import('./kernel-browser-host.mjs');
 const host = Object.create(KernelBrowserHost.prototype);
 host.generation = 1;
 host.tabs = new Map([['t1', { tab_id: 't1', target_id: 'T1', document_id: 'doc-old', url: 'https://mdn.example/' }]]);
 host.browser = {
  currentPageFrame: () => null,
  pendingNavigationByTarget: new Map([['T1', { document_id: 'doc-new', url: 'https://wiki.example/' }]]),
 };
 host.displayTarget = async () => ({ tab_id: 't1', target_id: 'T1', document_id: 'doc-new', url: 'https://mdn.example/' });
 const resolved = await host.mirrorTarget({ tab_id: 't1', generation: 1 });
 assert.equal(resolved.document_id, 'doc-new');
 assert.equal(resolved.url, 'https://wiki.example/', 'pending destination url fills stale displayTarget url');
});

test('holdBulk bounds child frame drain and pending fonts while still delivering urgent DOM echoes immediately', async () => {
 const policy = { targets: [] };
 const tab = { tab_id: 't', target_id: 'T', document_id: 'D1', url: 'https://example.com/' };
 const connection = { isOpen: () => true, send: async () => ({}) };
 const world = { connection, sessionId: 'S', ref: 'm', frame: { id: 'f', loaderId: 'D1', url: tab.url }, cssFailed: false };
 const host = {
  protection: policy, generation: 1, pageSize, scales: new Map([['t', 1]]),
  tabs: new Map([['t', tab]]),
  layoutRevisions: new Map(),
  browser: { connection, documentIdsByTarget: new Map([['T', 'D1']]), sessionsByTarget: new Map([['T', 'S']]), whenDocumentMoves: () => ({ promise: new Promise(() => {}), cancel() {} }) },
 };
 const stream = {
  id: 's', scope: 'scope', tab_id: 't', issued: 2, acked: 1, bulkSeq: 2, domBulkSeq: 2, document_id: 'D1', policy, fallback: null,
  header: {}, resources: new Map([['r1', { key: 'r1', kind: 'font', state: 'new', url: 'https://example.com/a.woff2' }]]),
  attrSequence: new Map(), ownScrolls: new Map(), frames: new Map(), frameSlots: new Map(), frameSlot: 0,
  tileKeys: '', chain: Promise.resolve(), world, deferredSheets: [], deferredAt: 0, loadedCount: 1, inputAt: 0,
 };
 const mirror = new Mirror2({ host, require: () => stream, assertWebTab: () => {}, streams: new Map([['s', stream]]) });
 const childHoldArgs = [];
 let fontMaterialized = 0;
 mirror.frames = {
  drain: async (_s, _p, _t, holdBulk) => { childHoldArgs.push(holdBulk); return { ops: [], resources: [], changed: [] }; },
  project: (_s, src) => src,
 };
 mirror.materialize = async (_w, _s, kind) => { fontMaterialized++; return [{ key: 'r1', kind: kind ?? 'font', mime_type: 'font/woff2', data_base64: 'AAAA' }]; };
 mirror.syncScriptFonts = async () => {};
 mirror.refreshFonts = async () => {};
 mirror.askWheelBackground = () => {};
 mirror.tiles = async () => [];
 mirror.evaluate = async (_w, expr) => {
  if (expr.includes('.drain(true)')) return { ops: [{ op: 'attr', id: 'n1', name: 'class', value: 'night' }], changed: [], resources: [], sheets: [], scroll: [0, 0], focused: null, selection: null, fragment: null, opaque: false, pressed: 0, loaded: 1 };
  return { ops: [], changed: [], resources: [], sheets: [], scroll: [0, 0], focused: null, selection: null, fragment: null, opaque: false, pressed: 0, loaded: 1 };
 };
 const p = await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 50 }, 'scope');
 assert.equal(p.sequence, 3);
 assert.ok(p.ops.some(op => op.op === 'attr' && op.value === 'night'), 'urgent DOM echo ships even while bulkSeq is unacked');
 assert.deepEqual(childHoldArgs, [true], 'child frame drain receives holdBulk=true');
 assert.equal(fontMaterialized, 0, 'pending font slice waits until bulkSeq is acknowledged');
});

test('preview timeout keeps URL bound to previewDocument before Tab reconciliation and ignores unrelated loaders', async () => {
 const policy = { targets: [] };
 const storedTab = { tab_id: 't', target_id: 'T', document_id: 'D_old', url: 'https://old.example/' };
 const host = {
  protection: policy, generation: 1, pageSize, scales: new Map([['t', 1]]),
  tabs: new Map([['t', storedTab]]),
  layoutRevisions: new Map(),
  browser: { pageFramesByTarget: new Map() },
  mirrorTarget: async () => ({ tab_id: 't', target_id: 'T', document_id: 'D_new', url: 'https://new.example/' }),
 };
 const stream = {
  id: 's', scope: 'scope', tab_id: 't', issued: 1, acked: 1, document_id: 'D_old', policy, fallback: null,
  navigationPreview: true, header: {}, resources: new Map(), attrSequence: new Map(), ownScrolls: new Map(),
  frames: new Map(), frameSlots: new Map(), frameSlot: 0, tileKeys: '', chain: Promise.resolve(),
 };
 const mirror = new Mirror2({ host, require: () => stream, assertWebTab: () => {}, streams: new Map([['s', stream]]) });
 mirror.prewarmNavigation = () => {};
 // First credit emits navigation_preview binding D_new -> https://new.example/.
 const p1 = await mirror.packet(stream, { subscription_id: 's', generation: 1, after_sequence: 1 }, 'scope');
 assert.equal(p1.fallback, 'navigation_preview');
 assert.equal(p1.document_id, 'D_new');
 assert.equal(p1.url, 'https://new.example/');

 // Second credit times out before storedTab reconciles (storedTab still shows D_old / old.example).
 mirror.build = async () => { throw Object.assign(new Error('timeout'), { code: 'browser_cdp_timeout' }); };
 const p2 = await mirror.packet(stream, { subscription_id: 's', generation: 1, after_sequence: 2 }, 'scope');
 assert.equal(p2.document_id, 'D_new');
 assert.equal(p2.url, 'https://new.example/', 'timeout keeps URL bound to previewDocument instead of stale stored Tab URL');

 // An unrelated later loader in pageFramesByTarget must not overwrite D_new's URL.
 host.browser.pageFramesByTarget.set('T', { loaderId: 'D_other', url: 'https://unrelated.example/' });
 const p3 = await mirror.packet(stream, { subscription_id: 's', generation: 1, after_sequence: 3 }, 'scope');
 assert.equal(p3.url, 'https://new.example/');

 // A newer committed URL for the SAME loader D_new is preferred.
 host.browser.pageFramesByTarget.set('T', { loaderId: 'D_new', url: 'https://new.example/redirected' });
 const p4 = await mirror.packet(stream, { subscription_id: 's', generation: 1, after_sequence: 4 }, 'scope');
 assert.equal(p4.url, 'https://new.example/redirected');

 // When no URL pairing exists for previewDocument, omit url instead of leaking old stored Tab URL.
 stream.previewUrl = undefined;
 host.browser.pageFramesByTarget.delete('T');
 const p5 = await mirror.packet(stream, { subscription_id: 's', generation: 1, after_sequence: 5 }, 'scope');
 assert.equal('url' in p5, false, 'omits url when pairing cannot be established');
});

test('actual MirrorFrames.drain holds child stylesheets while bulkSeq is unacked and releases within budget after ack', async () => {
 const policy = { targets: [] };
 const tab = { tab_id: 't', target_id: 'T', document_id: 'D1', url: 'https://example.com/' };
 const connection = { isOpen: () => true, send: async () => ({}) };
 const world = { connection, sessionId: 'S', ref: 'parent', frame: { id: 'f0', loaderId: 'D1', url: tab.url }, cssFailed: false };
 const childWorld = { connection, sessionId: 'S_child', ref: 'child', frame: { id: 'f1', loaderId: 'C1', url: 'https://child.example/' }, cssFailed: false };
 const host = {
  protection: policy, generation: 1, pageSize, scales: new Map([['t', 1]]),
  tabs: new Map([['t', tab]]),
  layoutRevisions: new Map(),
  browser: { connection, documentIdsByTarget: new Map([['T', 'D1']]), sessionsByTarget: new Map([['T', 'S']]), whenDocumentMoves: () => ({ promise: new Promise(() => {}), cancel() {} }) },
 };
 const childEntry = { slot: 1, owner: 'n5', child: childWorld, loaderId: 'C1', hostSlot: 0, depth: 1, documentId: 'n1000000001', scroll: '[0,0]', fragment: null, focus: { focused: null, focus_visible: false, selection: null }, playing: false, pendingSheets: [] };
 const stream = {
  id: 's', scope: 'scope', tab_id: 't', issued: 2, acked: 1, bulkSeq: 2, domBulkSeq: 2, document_id: 'D1', policy, fallback: null,
  header: {}, resources: new Map(), attrSequence: new Map(), ownScrolls: new Map(),
  frames: new Map([['n5', childEntry]]), frameSlots: new Map([[1, childEntry]]), frameSlot: 1,
  tileKeys: '', chain: Promise.resolve(), world, deferredSheets: [], deferredAt: 0, loadedCount: 1, inputAt: 0,
 };
 const mirror = new Mirror2({ host, require: () => stream, assertWebTab: () => {}, streams: new Map([['s', stream]]) });
 mirror.frames.loaderId = async () => 'C1';
 let childSheetReads = 0;
 mirror.frames.sheetOps = async (_child, slot, pending) => {
  childSheetReads += pending.length;
  return pending.map(item => ({ op: 'css', id: `n${slot * 1e9 + Number(item.id.slice(1))}`, css: `/*${item.url}*/` + 'a'.repeat(40) }));
 };
 mirror.syncScriptFonts = async () => {};
 mirror.refreshFonts = async () => {};
 mirror.askWheelBackground = () => {};
 mirror.tiles = async () => [];
 let parentDrain = 0;
 let childDrain = 0;
 mirror.evaluate = async (w, expr) => {
  if (w === childWorld) {
   childDrain++;
   const sheets = childDrain === 1 ? [{ id: 'n2', url: 'https://child.example/a.css' }, { id: 'n3', url: 'https://child.example/b.css' }] : [];
   return { ops: [], changed: [], resources: [], sheets, scroll: [0, 0], focused: null, selection: null, fragment: null, opaque: false, pressed: 0, loaded: 1 };
  }
  parentDrain++;
  const ops = parentDrain === 1 ? [{ op: 'attr', id: 'n1', name: 'class', value: 'echo' }] : [];
  return { ops, changed: [], resources: [], sheets: [], scroll: [0, 0], focused: null, selection: null, fragment: null, opaque: false, pressed: 0, loaded: 1 };
 };
 const decode = pkt => pkt.packet_base64 ? JSON.parse(inflateRawSync(Buffer.from(pkt.packet_base64, 'base64'), { finishFlush: zlib.Z_SYNC_FLUSH }).toString()) : pkt;
 // Credit 1: bulkSeq (2) > acked (1) => holdBulk=true. Echo ships without resolving child sheets.
 const p1 = decode(await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 50 }, 'scope'));
 assert.ok(p1.ops.some(op => op.op === 'attr' && op.value === 'echo'));
 assert.equal(p1.ops.some(op => op.op === 'css'), false, 'child stylesheets must not bypass bulk hold ahead of echo');
 assert.equal(childSheetReads, 0);
 assert.equal(childEntry.pendingSheets.length, 2);

 // Credit 2: ack bulkSeq (after_sequence=3), narrow packet budget so first child sheet ships and second defers.
 mirror.packetBytes = () => 50;
 const p2 = decode(await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 3, wait_ms: 50 }, 'scope'));
 const cssOps2 = p2.ops.filter(op => op.op === 'css');
 assert.equal(cssOps2.length, 1, 'releases one child stylesheet within packet budget');
 assert.equal(stream.deferredSheets.length, 1, 'overflow child stylesheet defers to stream.deferredSheets');

 // Credit 3: ack p2 and receive the deferred second child stylesheet.
 const p3 = decode(await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: p2.sequence, wait_ms: 50 }, 'scope'));
 assert.equal(p3.ops.filter(op => op.op === 'css').length, 1);
 assert.equal(stream.deferredSheets.length, 0);
});

test('deferred child stylesheet css_incomplete converts to Mirror2 video fallback and preserves child queue', async () => {
 const policy = { targets: [] };
 const tab = { tab_id: 't', target_id: 'T', document_id: 'D1', url: 'https://example.com/' };
 const connection = { isOpen: () => true, send: async () => ({}) };
 const world = { connection, sessionId: 'S', ref: 'parent', frame: { id: 'f0', loaderId: 'D1', url: tab.url }, cssFailed: false };
 const childWorld = { connection, sessionId: 'S_child', ref: 'child', frame: { id: 'f1', loaderId: 'C1', url: 'https://child.example/' }, cssFailed: false };
 const host = {
  protection: policy, generation: 1, pageSize, scales: new Map([['t', 1]]),
  tabs: new Map([['t', tab]]),
  layoutRevisions: new Map(),
  browser: { connection, documentIdsByTarget: new Map([['T', 'D1']]), sessionsByTarget: new Map([['T', 'S']]), whenDocumentMoves: () => ({ promise: new Promise(() => {}), cancel() {} }) },
 };
 const childEntry = { slot: 1, owner: 'n5', child: childWorld, loaderId: 'C1', hostSlot: 0, depth: 1, documentId: 'n1000000001', scroll: '[0,0]', fragment: null, focus: { focused: null, focus_visible: false, selection: null }, playing: false, pendingSheets: [{ id: 'n2', url: 'https://child.example/broken.css' }] };
 const stream = {
  id: 's', scope: 'scope', tab_id: 't', issued: 2, acked: 2, bulkSeq: 2, document_id: 'D1', policy, fallback: null,
  header: {}, resources: new Map(), attrSequence: new Map(), ownScrolls: new Map(),
  frames: new Map([['n5', childEntry]]), frameSlots: new Map([[1, childEntry]]), frameSlot: 1,
  tileKeys: '', chain: Promise.resolve(), world, deferredSheets: [], deferredAt: 0, loadedCount: 1, inputAt: 0,
 };
 const mirror = new Mirror2({ host, require: () => stream, assertWebTab: () => {}, streams: new Map([['s', stream]]) });
 mirror.frames.loaderId = async () => 'C1';
 mirror.crossOriginSheet = async () => { throw Object.assign(new Error('css incomplete'), { mirrorReason: 'css_incomplete' }); };
 mirror.syncScriptFonts = async () => {};
 mirror.refreshFonts = async () => {};
 mirror.askWheelBackground = () => {};
 mirror.tiles = async () => [];
 mirror.evaluate = async () => ({ ops: [], changed: [], resources: [], sheets: [], scroll: [0, 0], focused: null, selection: null, fragment: null, opaque: false, pressed: 0, loaded: 1 });
 const pkt = await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 2, wait_ms: 50 }, 'scope');
 assert.equal(pkt.fallback, 'css_incomplete', 'deferred child css_incomplete falls back to video cleanly');
 assert.equal(childEntry.pendingSheets.length, 1, 'child pendingSheets is preserved when read fails');
});

test('child mount with holdBulk=true defers child stylesheets into entry.pendingSheets instead of out.ops', async () => {
 const policy = { targets: [] };
 const tab = { tab_id: 't', target_id: 'T', document_id: 'D1', url: 'https://example.com/' };
 const host = { protection: policy, generation: 1, pageSize, scales: new Map([['t', 1]]), tabs: new Map([['t', tab]]), layoutRevisions: new Map(), browser: {} };
 const stream = { id: 's', scope: 'scope', tab_id: 't', frames: new Map(), frameSlots: new Map(), frameSlot: 0 };
 const mirror = new Mirror2({ host, require: () => stream, assertWebTab: () => {}, streams: new Map([['s', stream]]) });
 const childWorld = { connection: {}, sessionId: 'S_c', ref: 'c', frame: { id: 'f1', url: 'https://child.example/' } };
 mirror.frames.world = async () => childWorld;
 mirror.frames.loaderId = async () => 'C1';
 mirror.protectTargets = async () => {};
 mirror.markClosedHosts = async () => false;
 let sheetReads = 0;
 mirror.frames.sheetOps = async () => { sheetReads++; return [{ op: 'css', id: 'n1000000002', css: 'body{}' }]; };
 mirror.evaluate = async () => ({ nodes: [{ id: 'n1', parent: null, kind: 'document' }], ops: [], resources: [], sheets: [{ id: 'n2', url: 'https://child.example/big.css' }], scroll: [0, 0], focused: null, selection: null, fragment: null, media_playing: false });
 const mounted = await mirror.frames.mount({}, 0, stream, 'n5', { id: 'f1', url: 'https://child.example/' }, policy, tab, 1, true);
 assert.equal(sheetReads, 0, 'holdBulk=true defers child mount stylesheet reads');
 assert.equal(mounted.ops.some(op => op.op === 'css'), false);
 assert.equal(mounted.sheetOps.length, 0);
 assert.equal(stream.frames.get('n5').pendingSheets.length, 1);
});

test('observer bounds tile deferral per tile so an active sibling tile cannot starve another tile geometry update', async () => {
 const vm = await import('node:vm');
 const { mirror2ObserverExpression } = await import('./kernel-browser-mirror2-observer.mjs');
 let now = 1000;
 const observers = [];
 const makeListeners = () => {
  const map = new Map();
  return {
   addEventListener(type, fn) { (map.get(type) ?? map.set(type, []).get(type)).push(fn); },
   removeEventListener() {},
   dispatch(type, event) { for (const fn of map.get(type) ?? []) fn(event); },
  };
 };
 const makeEl = (tag, { rect = { x: 0, y: 0, width: 100, height: 100, left: 0, top: 0, right: 100, bottom: 100 }, attrs = {} } = {}) => {
  const el = {
   nodeType: 1, localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml', isConnected: true,
   childNodes: [], parentNode: null, ownerDocument: null, shadowRoot: null, value: '', type: attrs.type ?? '',
   validity: { customError: false },
   attributes: Object.entries(attrs).map(([name, value]) => ({ name, value })),
   getAttribute(name) { return el.attributes.find(a => a.name === name)?.value ?? null; },
   hasAttribute(name) { return el.attributes.some(a => a.name === name); },
   getBoundingClientRect() { return { ...el._rect }; },
   matches() { return false; },
   _rect: { ...rect },
  };
  return el;
 };
 const html = makeEl('html'), body = makeEl('body');
 const input = makeEl('input', { attrs: { type: 'text' } });
 const tileA = makeEl('canvas', { rect: { x: 0, y: 0, width: 100, height: 100, left: 0, top: 0, right: 100, bottom: 100 } });
 const tileB = makeEl('canvas', { rect: { x: 0, y: 120, width: 100, height: 100, left: 0, top: 120, right: 100, bottom: 220 } });
 const docListeners = makeListeners();
 const doc = {
  nodeType: 9, compatMode: 'CSS1Compat', readyState: 'complete', title: 't',
  documentElement: html, body, childNodes: [html], activeElement: body,
  styleSheets: [], adoptedStyleSheets: [], location: { href: 'https://example.com/', hash: '' },
  fonts: { addEventListener() {}, removeEventListener() {}, [Symbol.iterator]: function* () {} },
  getElementsByTagName() { return []; },
  getSelection() { return null; },
  addEventListener: docListeners.addEventListener,
  removeEventListener: docListeners.removeEventListener,
  dispatch: docListeners.dispatch,
 };
 html.ownerDocument = body.ownerDocument = input.ownerDocument = tileA.ownerDocument = tileB.ownerDocument = doc;
 html.parentNode = doc; html.childNodes = [body];
 body.parentNode = html; body.childNodes = [input, tileA, tileB];
 input.parentNode = tileA.parentNode = tileB.parentNode = body;
 const win = {
  document: doc, location: doc.location, scrollX: 0, scrollY: 0, innerWidth: 1280, innerHeight: 800,
  performance: { now: () => now, getEntriesByType: () => [] },
  getComputedStyle: () => ({ display: 'block', visibility: 'visible', content: 'none', fontFamily: 'sans-serif', fontWeight: '400', fontStyle: 'normal', fontStretch: '100%' }),
  addEventListener() {}, removeEventListener() {},
  MutationObserver: class { constructor(cb) { this.cb = cb; observers.push(this); } observe() {} disconnect() {} },
  PerformanceObserver: class { observe() {} disconnect() {} },
  AbortController, URL, TextEncoder, Map, Set, WeakMap, WeakSet, Promise, RegExp, Math, JSON, Object, Array, Number, String, Boolean, Error,
  setTimeout: () => 0, clearTimeout() {},
 };
 win.window = win; win.top = win; win.globalThis = win; doc.defaultView = win;
 vm.runInNewContext(mirror2ObserverExpression(), win);
 const obs = win.__charioxMirror2.get('s1');
 const snap = obs.snapshot([]);
 const idA = snap.nodes.find(n => n.tag === 'canvas' && n.size[0] === 100 && n.size[1] === 100)?.id;
 const idB = snap.nodes.filter(n => n.tag === 'canvas')[1]?.id;
 assert.ok(idA && idB && idA !== idB);

 // Tile B changes size via CSS/layout (no direct attribute mutation on tile B).
 tileB._rect.width = 240; tileB._rect.right = 240;

 // Urgent keystroke + sibling tile A attribute mutation every 200ms across >500ms.
 // A shared lastTileMeasure would reset on tile A and starve tile B indefinitely; per-tile
 // tracking must measure tile B once >=500ms has elapsed since tile B was last measured.
 let sawTileBSize = false;
 for (let step = 1; step <= 3; step++) {
  now += 200;
  input.value = `v${step}`;
  doc.dispatch('input', { target: input, composedPath: () => [input] });
  observers[0].cb([{ type: 'attributes', target: tileA, attributeName: 'data-tick' }]);
  const delta = obs.drain(false);
  if (delta.ops.some(op => op.op === 'size' && op.id === idB && op.size[0] === 240)) sawTileBSize = true;
 }
 assert.equal(sawTileBSize, true, 'sibling tile A updates must not starve tile B geometry measurement past 500ms');
 obs.dispose();
});

test('observer skips synchronous scrollX/scrollY layout reads on urgent non-scroll attribute echoes', async () => {
 const vm = await import('node:vm');
 const { mirror2ObserverExpression } = await import('./kernel-browser-mirror2-observer.mjs');
 const observers = [];
 class FakeMutationObserver { constructor(cb) { this.cb = cb; observers.push(this); } observe() {} disconnect() {} }
 class FakePerformanceObserver { observe() {} disconnect() {} }
 const mkEl = (tag, attrs = {}) => {
  const map = new Map(Object.entries(attrs));
  const el = {
   nodeType: 1, localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml',
   parentNode: null, childNodes: [], isConnected: true, baseURI: 'https://example.test/',
   attributes: [],
   getAttribute: n => map.get(n) ?? null,
   hasAttribute: n => map.has(n),
   matches: () => false,
   addEventListener() {}, removeEventListener() {},
   getBoundingClientRect: () => ({ x: 0, y: 0, width: 100, height: 20, top: 0, left: 0, right: 100, bottom: 20 }),
  };
  el.attributes = [...map.entries()].map(([name, value]) => ({ name, value }));
  return el;
 };
 const html = mkEl('html', { class: 'day' }), body = mkEl('body');
 html.childNodes.push(body); body.parentNode = html;
 const listeners = new Map();
 const doc = {
  nodeType: 9, documentElement: html, body, childNodes: [html], title: 'T', readyState: 'complete',
  compatMode: 'CSS1Compat', baseURI: 'https://example.test/', location: { href: 'https://example.test/', hash: '' },
  fonts: { size: 0, [Symbol.iterator]: function* () {}, addEventListener() {} },
  styleSheets: [], adoptedStyleSheets: [], activeElement: body,
  getSelection: () => null, getElementsByTagName: () => [html, body],
  addEventListener: (t, fn) => { (listeners.get(t) ?? listeners.set(t, []).get(t)).push(fn); },
  dispatch: (t, ev) => { for (const fn of listeners.get(t) ?? []) fn(ev); },
 };
 html.parentNode = doc;
 for (const n of [html, body]) n.ownerDocument = doc;
 let scrollReads = 0, curY = 120;
 const win = {
  document: doc, MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
  AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
  devicePixelRatio: 1, innerWidth: 1280, innerHeight: 800,
  get scrollX() { scrollReads++; return 0; },
  get scrollY() { scrollReads++; return curY; },
  performance: { now: () => 1000 },
  getComputedStyle: () => ({ display: 'block', visibility: 'visible', opacity: '1', filter: 'none', transform: 'none', rotate: 'none', scale: 'none', mixBlendMode: 'normal', contentVisibility: 'visible', fontFamily: 'sans-serif' }),
  addEventListener() {}, removeEventListener() {}, URL,
  setTimeout: () => 0, clearTimeout() {},
 };
 win.window = win; win.top = win; win.globalThis = win; doc.defaultView = win;
 vm.runInNewContext(mirror2ObserverExpression(), win);
 const obs = win.__charioxMirror2.get('s1');
 const snap = obs.snapshot([]);
 assert.deepEqual(Array.from(snap.scroll), [0, 120]);
 const readsAfterSnap = scrollReads;
 // Urgent root class mutation (theme toggle) must reuse cachedScroll without reading scrollX/scrollY.
 observers[0].cb([{ type: 'attributes', target: html, attributeName: 'class' }]);
 const urgentDelta = obs.drain(false);
 assert.equal(scrollReads, readsAfterSnap, 'urgent non-scroll echo must not force scrollX/scrollY layout read');
 assert.deepEqual(Array.from(urgentDelta.scroll), [0, 120]);
 // Scroll event updates cachedScroll immediately.
 curY = 480;
 doc.dispatch('scroll', { target: doc });
 const scrollDelta = obs.drain(false);
 assert.deepEqual(Array.from(scrollDelta.scroll), [0, 480]);
 assert.ok(scrollReads > readsAfterSnap);
 obs.dispose();
});

test('MP-11: observer preserves class attributes with Tailwind arbitrary url() utility tokens while stripping external paint-server url()', async () => {
  const vm = await import('node:vm');
  const { mirror2ObserverExpression } = await import('./kernel-browser-mirror2-observer.mjs');
  class FakeMutationObserver { observe() {} disconnect() {} }
  class FakePerformanceObserver { observe() {} disconnect() {} }
  const mkEl = (tag, attrs = {}, ns = 'http://www.w3.org/1999/xhtml') => {
    const map = new Map(Object.entries(attrs));
    const el = {
      nodeType: 1, localName: tag, namespaceURI: ns,
      parentNode: null, childNodes: [], isConnected: true, baseURI: 'https://supabase.test/',
      attributes: [...map.entries()].map(([name, value]) => ({ name, value })),
      getAttribute: n => map.get(n) ?? null,
      hasAttribute: n => map.has(n),
      matches: () => false,
      addEventListener() {}, removeEventListener() {},
      getBoundingClientRect: () => ({ x: 0, y: 0, width: 477, height: 400, top: 0, left: 0, right: 477, bottom: 400 }),
    };
    return el;
  };
  const cardCls = "col-span-6 hover:cursor-[url('/images/cursor.svg'),_auto] bg-[url('/hero.png')]";
  const stickerCls = 'absolute inset-0 filter-[url(#lw16-sticker-edge)]';
  const html = mkEl('html'), body = mkEl('body');
  const card = mkEl('a', { class: cardCls });
  const sticker = mkEl('span', { class: stickerCls });
  const badClass = mkEl('div', { class: 'bg-[url(javascript:alert(1))]' });
  const svg = mkEl('svg', {}, 'http://www.w3.org/2000/svg');
  const badPath = mkEl('path', { fill: 'url(https://leak.test/#a)' }, 'http://www.w3.org/2000/svg');
  const goodPath = mkEl('path', { fill: 'url(#grad-1)' }, 'http://www.w3.org/2000/svg');
  for (const child of [card, sticker, badClass, svg]) { body.childNodes.push(child); child.parentNode = body; }
  for (const p of [badPath, goodPath]) { svg.childNodes.push(p); p.parentNode = svg; }
  html.childNodes.push(body); body.parentNode = html;
  const doc = {
    nodeType: 9, documentElement: html, body, childNodes: [html], title: 'T', readyState: 'complete',
    compatMode: 'CSS1Compat', baseURI: 'https://supabase.test/', location: { href: 'https://supabase.test/', hash: '' },
    fonts: { size: 0, [Symbol.iterator]: function* () {}, addEventListener() {} },
    styleSheets: [], adoptedStyleSheets: [], activeElement: body,
    getSelection: () => null, getElementsByTagName: () => [html, body, card, sticker, badClass, svg, badPath, goodPath],
    addEventListener() {}, removeEventListener() {},
  };
  html.parentNode = doc;
  for (const n of [html, body, card, sticker, badClass, svg, badPath, goodPath]) n.ownerDocument = doc;
  const win = {
    document: doc, MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
    AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
    devicePixelRatio: 1, innerWidth: 1066, innerHeight: 650, scrollX: 0, scrollY: 0,
    performance: { now: () => 1000 },
    getComputedStyle: () => ({ display: 'block', visibility: 'visible', opacity: '1', filter: 'none', transform: 'none', rotate: 'none', scale: 'none', mixBlendMode: 'normal', contentVisibility: 'visible', fontFamily: 'sans-serif' }),
    addEventListener() {}, removeEventListener() {}, URL,
    setTimeout: () => 0, clearTimeout() {},
  };
  win.window = win; win.top = win; win.globalThis = win; doc.defaultView = win;
  vm.runInNewContext(mirror2ObserverExpression(), win);
  const obs = win.__charioxMirror2.get('s-class-url');
  const snap = obs.snapshot([]);
  const byTag = tag => snap.nodes.filter(n => n.tag === tag);
  assert.equal(byTag('a')[0]?.attrs?.class, cardCls);
  assert.equal(byTag('span')[0]?.attrs?.class, stickerCls);
  assert.equal(byTag('div')[0]?.attrs?.class, undefined, 'javascript: in class must still be stripped');
  assert.equal(byTag('path')[0]?.attrs?.fill, undefined, 'external paint-server url() must still be stripped');
  assert.equal(byTag('path')[1]?.attrs?.fill, 'url(#grad-1)', 'fragment paint-server url() stays');
  obs.dispose();
});

test('MP-08/MP-10/MP-11 protocol 1024 inline_initial_packet returns early reset once and rejects invalid negotiation', async () => {
  const { MirrorService } = await import('./kernel-browser-mirror.mjs');
  const connection = { isOpen: () => true, send: async method => ({ frameTree: { frame: { id: 'T', loaderId: 'D' } } }) };
  const host = {
    generation: 1,
    protection: { unknown: false, targets: [], values: [] },
    pageSize,
    scales: new Map(),
    viewport: () => ({ device_scale_factor: 1, css_width: 1280, css_height: 800 }),
    mirrorTarget: async () => ({ tab_id: 't', target_id: 'T', document_id: 'D' }),
    browser: {
      documentIdsByTarget: new Map([['T', 'D']]),
      sessionsByTarget: new Map([['T', 's']]),
      resolvePageTarget: async () => ({ connection, sessionId: 's' }),
      inputCapture: { hold: async () => async () => {} },
    },
  };
  const service = new MirrorService(host);
  let builds = 0;
  let seenSheets = null, seenFonts = null;
  service.v2.packet = async (stream, command) => {
    builds++;
    seenSheets = [...(stream.knownSheets ?? [])];
    seenFonts = [...(stream.knownFonts ?? [])];
    return { wire: 2, subscription_id: stream.id, tab_id: stream.tab_id, generation: command.generation, document_id: 'D', sequence: ++stream.issued, base_sequence: null, reset: true };
  };
  try {
    const digest = 'a'.repeat(24);
    const sub = await service.subscribe({
      tab_id: 't', generation: 1, device_scale_factor: 1, wire: 2,
      inline_initial_packet: true, known_sheets: [digest], known_fonts: [digest],
    }, 'owner');
    assert.equal(sub.initial_packet?.sequence, 1, 'inline_initial_packet returns the early reset');
    assert.equal(sub.initial_packet?.reset, true);
    assert.deepEqual(seenSheets, [digest]);
    assert.deepEqual(seenFonts, [digest]);
    assert.equal(service.streams.get(sub.subscription_id).early, null, 'consumed early packet is cleared so next credit cannot duplicate seq 1');
    const next = await service.next({ subscription_id: sub.subscription_id, generation: 1, after_sequence: 1, wait_ms: 0 }, 'owner');
    assert.equal(next.sequence, 2);
    assert.equal(builds, 2);
    const plain = await service.subscribe({ tab_id: 't', generation: 1, device_scale_factor: 1, wire: 2 }, 'owner');
    assert.equal('initial_packet' in plain, false);
    await assert.rejects(service.subscribe({ tab_id: 't', generation: 1, device_scale_factor: 1, wire: 1, inline_initial_packet: true }, 'owner'), /inline-initial-packet/);
    await assert.rejects(service.subscribe({ tab_id: 't', generation: 1, device_scale_factor: 1, wire: 2, inline_initial_packet: false }, 'owner'), /inline-initial-packet/);
    await assert.rejects(service.subscribe({ tab_id: 't', generation: 1, device_scale_factor: 1, wire: 2, known_sheets: ['bad'] }, 'owner'), /invalid mirror sheet dictionary/);
  } finally {
    service.clear();
    clearInterval(service.expiry);
  }
});

test('MP-08/MP-11 mirror click retains live hitCheck fence even when inputCapture lease is held', async () => {
  const { BrowserInputCapture } = await import('./browser-controller-input.mjs');
  const { MirrorService } = await import('./kernel-browser-mirror.mjs');
  const evals = [];
  let nodeRemoved = false;
  const capture = new BrowserInputCapture();
  const connection = {
    isOpen: () => true,
    send: async (method, params) => {
      if (method === 'Runtime.evaluate') {
        evals.push(params.expression);
        if (params.expression === "document.visibilityState === 'visible'") return { result: { value: true } };
        if (params.expression.includes('.point(')) return { result: { value: { x: 40, y: 20, visible: true } } };
        if (params.expression.includes('.hitCheck(')) {
          if (nodeRemoved) return { exceptionDetails: { exception: { description: 'Error: mirror2 stale node' } } };
          return { result: { value: true } };
        }
      }
      if (method === 'Page.getFrameTree') return { frameTree: { frame: { id: 'T', loaderId: 'D' } } };
      return {};
    },
  };
  assert.equal(capture.isHeld('s1'), false);
  const release = await capture.hold(connection, 's1');
  assert.equal(capture.isHeld('s1'), true);
  const host = {
    generation: 1,
    protection: { unknown: false, targets: [], values: [] },
    pageSize,
    scales: new Map(),
    viewport: () => ({ device_scale_factor: 1, css_width: 1280, css_height: 800 }),
    browser: {
      connection,
      documentIdsByTarget: new Map([['T', 'D']]),
      sessionsByTarget: new Map([['T', 's1']]),
      inputCapture: capture,
    },
  };
  const service = new MirrorService(host);
  const stream = service.v2.stream({
    id: 'm1', scope: 'owner', audience: 'owner', tab_id: 't1',
    expires: Date.now() + 60000, policy: host.protection,
    releaseRender: async () => {}, initialDocument: 'D', density: 1,
  });
  stream.document_id = 'D';
  stream.issued = 1;
  stream.resetAt = 1;
  stream.world = { connection, sessionId: 's1', contextId: 1, ref: 'obs', frame: { id: 'T', loaderId: 'D' } };
  service.streams.set('m1', stream);
  try {
    evals.length = 0;
    const resolved = await service.v2.resolveInput(
      stream,
      { tab_id: 't1', target_id: 'T', document_id: 'D' },
      { kind: 'mirror', subscription_id: 'm1', sequence: 1, action: { kind: 'click', node_id: 'n1', x: 5, y: 5 } },
      'owner',
    );
    // Simulate DOM removing the clicked node between point() resolution and physical dispatch while lease is held.
    nodeRemoved = true;
    await assert.rejects(resolved.guard(), /mirror observation unavailable|changed mirror input target|stale/i, 'held lease must still run live hitCheck and refuse removed node');
    assert.equal(evals.filter(e => e.includes('.point(')).length, 1);
    assert.equal(evals.filter(e => e.includes('.hitCheck(')).length, 1, 'held lease still runs hitCheck evaluate');
    await release();
  } finally {
    service.clear();
    clearInterval(service.expiry);
  }
});

test('MP-08/MP-11 a plain left click under a held capture asks the page once, directly before the press', async () => {
  const { MirrorService } = await import('./kernel-browser-mirror.mjs');
  const asked = [];
  let gone = false;
  const connection = {
    isOpen: () => true,
    send: async (method, params) => {
      if (method === 'Page.getFrameTree') return { frameTree: { frame: { id: 'T', loaderId: 'D' } } };
      if (method !== 'Runtime.evaluate') return {};
      const question = ['.point(', '.hitCheck('].find(name => params.expression.includes(name));
      if (!question) return { result: { value: true } };
      asked.push(question);
      if (gone) return { exceptionDetails: { exception: { description: 'Error: mirror2 stale node' } } };
      return { result: { value: question === '.point(' ? { x: 40, y: 20, visible: true } : true } };
    },
  };
  const inputCapture = { displayLeases: new Map([['s1', {}]]), isHeld: () => true };
  const host = {
    generation: 1, protection: { unknown: false, targets: [], values: [] }, pageSize, scales: new Map(),
    viewport: () => ({ device_scale_factor: 1, css_width: 1280, css_height: 800 }),
    browser: { connection, documentIdsByTarget: new Map([['T', 'D']]), sessionsByTarget: new Map([['T', 's1']]), inputCapture },
  };
  const service = new MirrorService(host);
  const stream = service.v2.stream({
    id: 'm1', scope: 'owner', audience: 'owner', tab_id: 't1', expires: Date.now() + 60000, policy: host.protection,
    releaseRender: async () => {}, initialDocument: 'D', density: 1,
  });
  Object.assign(stream, { wire: 2, document_id: 'D', issued: 1, resetAt: 1, world: { connection, sessionId: 's1', contextId: 1, ref: 'obs', frame: { id: 'T', loaderId: 'D' } } });
  service.streams.set('m1', stream);
  const resolve = (action = {}, signal) => service.resolveInput({ tab_id: 't1', target_id: 'T', document_id: 'D' },
    { kind: 'mirror', subscription_id: 'm1', sequence: 1, action: { kind: 'click', node_id: 'n1', x: 5, y: 5, ...action } }, 'owner', signal);
  try {
    const click = await resolve();
    assert.deepEqual(asked, [], 'nothing is asked before the press is due');
    assert.deepEqual(await click.aim(false), { x: 40, y: 20 });
    await click.guard();
    assert.deepEqual(asked, ['.point('], 'one question answers where and whether');

    asked.length = 0;
    const held = await resolve();
    await held.aim(true);
    await held.guard();
    assert.deepEqual(asked, ['.point(', '.hitCheck('], 'a further guard in between brings the second check back');

    const removed = await resolve();
    gone = true;
    await assert.rejects(removed.aim(false), /mirror observation unavailable|changed mirror input target|stale/i, 'a removed node is refused');
    gone = false;
    const late = await resolve();
    await late.aim(true);
    gone = true;
    await assert.rejects(late.guard(), /mirror observation unavailable|changed mirror input target|stale/i, 'a node removed behind a further guard is refused');
    gone = false;

    const cancelled = new AbortController(), stopped = await resolve({}, cancelled.signal);
    asked.length = 0; cancelled.abort();
    await assert.rejects(stopped.aim(false), { code: 'browser_action_cancelled' });
    assert.deepEqual(asked, []);

    for (const [name, action, prepare] of [['right button', { button: 'right' }], ['no held capture', {}, () => inputCapture.displayLeases.clear()]]) {
      prepare?.(); asked.length = 0;
      assert.equal((await resolve(action)).aim, undefined, `${name} keeps the early question`);
      assert.equal(asked[0], '.point(', name);
    }
  } finally {
    service.clear();
    clearInterval(service.expiry);
  }
});

test('observer defers getSelection and :focus-visible style flush on urgent DOM echoes and reconciles via timer', async () => {
  const vm = await import('node:vm');
  const { mirror2ObserverExpression } = await import('./kernel-browser-mirror2-observer.mjs');
  const observers = [], timers = [];
  class FakeMutationObserver { constructor(cb) { this.cb = cb; observers.push(this); } observe() {} disconnect() {} }
  class FakePerformanceObserver { observe() {} disconnect() {} }
  let focusVisibleCalls = 0, focusVisibleValue = false, selectionCalls = 0;
  const mkEl = (tag, attrs = {}) => {
    const map = new Map(Object.entries(attrs));
    const el = {
      nodeType: 1, localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml',
      parentNode: null, childNodes: [], isConnected: true, baseURI: 'https://example.test/',
      attributes: [],
      getAttribute: n => map.get(n) ?? null,
      hasAttribute: n => map.has(n),
      matches: sel => { if (sel === ':focus-visible') { focusVisibleCalls++; return focusVisibleValue; } return false; },
      addEventListener() {}, removeEventListener() {},
      getBoundingClientRect: () => ({ x: 0, y: 0, width: 100, height: 20, top: 0, left: 0, right: 100, bottom: 20 }),
    };
    el.attributes = [...map.entries()].map(([name, value]) => ({ name, value }));
    return el;
  };
  const html = mkEl('html', { class: 'day' }), body = mkEl('body'), radio = mkEl('input', { type: 'radio', name: 'theme' });
  radio.type = 'radio'; radio.name = 'theme'; radio.checked = false; radio.validity = { customError: false };
  html.childNodes.push(body); body.parentNode = html;
  body.childNodes.push(radio); radio.parentNode = body;
  const doc = {
    nodeType: 9, documentElement: html, body, childNodes: [html], title: 'T', readyState: 'complete',
    compatMode: 'CSS1Compat', baseURI: 'https://example.test/', location: { href: 'https://example.test/', hash: '' },
    fonts: { size: 0, [Symbol.iterator]: function* () {}, addEventListener() {} },
    styleSheets: [], adoptedStyleSheets: [], activeElement: body,
    getSelection: () => { selectionCalls++; return null; }, getElementsByTagName: () => [html, body, radio],
    addEventListener() {}, removeEventListener() {},
  };
  html.parentNode = doc;
  for (const n of [html, body, radio]) n.ownerDocument = doc;
  const win = {
    document: doc, MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
    AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
    devicePixelRatio: 1, innerWidth: 1280, innerHeight: 800, scrollX: 0, scrollY: 0,
    performance: { now: () => 1000 },
    getComputedStyle: () => ({ display: 'block', visibility: 'visible', opacity: '1', filter: 'none', transform: 'none', rotate: 'none', scale: 'none', mixBlendMode: 'normal', contentVisibility: 'visible', fontFamily: 'sans-serif' }),
    addEventListener() {}, removeEventListener() {}, URL,
    setTimeout: (fn, ms) => { const id = timers.length + 1; timers.push({ id, fn, ms, cleared: false }); return id; },
    clearTimeout: id => { const t = timers.find(x => x.id === id); if (t) t.cleared = true; },
  };
  win.window = win; win.top = win; win.globalThis = win; doc.defaultView = win;
  vm.runInNewContext(mirror2ObserverExpression(), win);
  const obs = win.__charioxMirror2.get('s1');
  obs.snapshot([]);
  // Click focuses radio and mutates root class in the same turn.
  doc.activeElement = radio;
  focusVisibleValue = true;
  focusVisibleCalls = 0;
  selectionCalls = 0;
  observers[0].cb([{ type: 'attributes', target: html, attributeName: 'class' }]);
  const urgentDelta = obs.drain(false);
  assert.equal(selectionCalls, 0, 'urgent DOM echo must not call getSelection() synchronously');
  assert.equal(focusVisibleCalls, 0, 'urgent DOM echo must not call matches(":focus-visible") synchronously');
  assert.equal(urgentDelta.focus_visible, false);
  // Scheduled zero-delay timer reconciles selection and :focus-visible once Blink finishes its task.
  const pending = timers.filter(t => !t.cleared && t.ms === 0);
  assert.ok(pending.length >= 1, 'deferred selection/focus-visible check is scheduled');
  for (const t of pending) t.fn();
  assert.ok(selectionCalls >= 1, 'deferred check reads real getSelection()');
  assert.ok(focusVisibleCalls >= 1, 'deferred check reads real :focus-visible');
  const reconciled = obs.drain(false);
  assert.equal(reconciled.focus_visible, true, 'reconciled drain reports true :focus-visible');
  obs.dispose();
});

test('Row 924: scroll, scroll_to, move, and leave do not set stream.inputAt or starve sheets/images/tiles while click/key still do', async () => {
  const connection = { isOpen: () => true, send: async () => ({}) };
  const tab = { tab_id: 'tab-1', target_id: 'tgt-1', document_id: 'doc-1' };
  const world = { connection, sessionId: 's1', ref: 'm', frame: { id: 'f1', loaderId: 'doc-1' } };
  const stream = {
    id: 'sub-1', tab_id: 'tab-1', document_id: 'doc-1', policy: 'none',
    issued: 5, resetAt: 1, fallback: null, world,
    attrSequence: new Map(), identity: new Map(), ownScrolls: new Map(),
    frameSlots: new Map(), deferredSheets: [{ op: 'css', id: 's1', css: 'body{}' }],
    tileKeys: 'n1', tilesAt: 0, inputAt: 0, resources: new Map(),
  };
  const service = { require: () => stream };
  const host = {
    generation: 1, protection: 'none',
    pageSize: () => ({ width: 1280, height: 800 }),
    browser: { connection, documentIdsByTarget: new Map([['tgt-1', 'doc-1']]) },
  };
  const mirror = new Mirror2({ ...service, host });
  mirror.evaluate = async (_w, expr) => expr.includes('.point(') ? { x: 100, y: 100, visible: true } : [0, 240];

  for (const action of [
    { kind: 'scroll_to', x: 0, y: 240 },
    { kind: 'scroll', node_id: 'n1', x: 10, y: 10, delta_x: 0, delta_y: 120 },
    { kind: 'move', node_id: 'n1', x: 10, y: 10 },
    { kind: 'leave' },
  ]) {
    await mirror.resolveInput(stream, tab, { subscription_id: 'sub-1', sequence: 5, action }, 'owner');
    assert.equal(stream.inputAt, 0, `${action.kind} must not set stream.inputAt`);
    assert.equal(mirror.recentInput(stream), false, `${action.kind} must not trigger recentInput`);
    assert.equal(mirror.inputBurst(stream), false, `${action.kind} must not trigger inputBurst`);
    assert.equal(mirror.sheetsDue(stream), true, `${action.kind} must not block sheetsDue`);
    assert.equal(mirror.tilesDue(stream), true, `${action.kind} must not block tilesDue`);
    assert.equal(mirror.packetBytes(stream), 256 * 1024, `${action.kind} must keep full 256 KiB packet budget`);
  }

  await mirror.resolveInput(stream, tab, { subscription_id: 'sub-1', sequence: 5, action: { kind: 'key', key: 'a' } }, 'owner');
  assert.ok(stream.inputAt > 0, 'key input sets stream.inputAt for echo priority');
  assert.equal(mirror.recentInput(stream), true);
  assert.equal(mirror.inputBurst(stream), true);
});

test('Row 924: deferred stylesheets ship immediately during scroll-induced DOM mutations instead of stalling 1000 ms behind holdContinuation', async () => {
  const connection = { isOpen: () => true, send: async () => ({}) };
  const tab = { tab_id: 'tab-1', target_id: 'tgt-1', document_id: 'doc-1', url: 'https://example.test/' };
  const world = { connection, sessionId: 's1', ref: 'm', frame: { id: 'f1', loaderId: 'doc-1', url: 'https://example.test/' } };
  const stream = {
    id: 'sub-1', wire: 2, tab_id: 'tab-1', document_id: 'doc-1', policy: 'none',
    issued: 2, resetAt: 1, acked: 2, bulkSeq: 0, fallback: null, world, layoutKey: '1280x800@1',
    header: { snapshot_complete: 'false', scroll: '[0,0]', focused: 'null', focus_visible: 'false', selection: 'null', fragment: 'null', page_wheel: 'false', media_playing: 'false', font_failures: '[]' },
    sentScroll: [0, 0], attrSequence: new Map(), identity: new Map(), introduced: new Map(),
    ownScrolls: new Map(), frames: new Map(), frameSlots: new Map(), resources: new Map(),
    deferredSheets: [{ op: 'css', id: 's1', css: 'body{color:#111}' }], deferredAt: Date.now(), fullPending: 0,
    tileKeys: '', tilesAt: 0, inputAt: 0, wheelAt: Date.now(),
  };
  const service = { require: () => stream, streams: new Map([['sub-1', stream]]) };
  const host = {
    generation: 1, protection: 'none',
    tabs: new Map([['tab-1', tab]]),
    scales: new Map([['tab-1', 1]]),
    pageSize: () => ({ width: 1280, height: 800 }),
    browser: { connection, documentIdsByTarget: new Map([['tgt-1', 'doc-1']]), sessionsByTarget: new Map([['tgt-1', 's1']]) },
  };
  const mirror = new Mirror2({ ...service, host });
  stream.layoutKey = mirror.layoutKey('tab-1');
  mirror.syncScriptFonts = async () => {};
  mirror.regions = { record() {}, endDirectLeases() {} };
  mirror.frames = { drain: async () => ({ ops: [], sheetOps: [], resources: [], changed: [] }), project: (_s, d) => d, hasPendingSheets: () => false };
  mirror.tiles = async () => [];
  mirror.viewerOps = (_s, ops) => ops;
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('.drain(')) {
      return {
        snapshot_complete: false, scroll: [0, 120], focused: null, focus_visible: false,
        selection: null, fragment: null, font_failures: [], loaded: 0,
        ops: [{ op: 'attr', id: 'n5', name: 'data-scrolled', value: 'true' }], sheets: [], resources: [], changed: [],
      };
    }
    return [];
  };
  const packet = await mirror.build(stream, { subscription_id: 'sub-1', generation: 1, after_sequence: 2 }, 'owner', undefined, Date.now(), 0);
  assert.ok(packet.ops.some(op => op.op === 'css' && op.id === 's1'), 'deferred stylesheet ships on the very same delta even while scroll-induced DOM ops are non-empty');
  assert.equal(stream.deferredSheets.length, 0, 'deferredSheets drains immediately so the next delta can finish DOM continuation');
});

test('Row 924: single-packet DPR2 near images (<= 256 KiB base64) stream crisp bytes immediately while scrolling instead of blurry SVG preview', async () => {
  const png = Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), Buffer.alloc(150_000 - 8, 5)]); // ~200 KiB base64 (typical DPR2 news card)
  const world = { connection: { send: async method => method === 'Page.getResourceTree' ? { frameTree: { frame: { id: 'f' }, resources: [{ url: 'https://x/card.png' }] } } : { base64Encoded: true, content: png.toString('base64') } }, sessionId: 's', ref: 'm', frame: { id: 'f' } };
  const mirror = new Mirror2({ host: {} });
  mirror.evaluate = async (_w, expression) => expression.includes('nearImages') ? { near: [['r1', 400, 250]], all: ['r1'] } : expression.includes('loadedCount') ? 1 : expression.includes('preview(') ? '<svg xmlns="http://www.w3.org/2000/svg"/>' : ['r1'];
  const stream = { resources: new Map(), frameSlots: new Map(), movedAt: Date.now(), inputAt: 0, issued: 1 };
  mirror.register(stream, { resources: [{ key: 'r1', url: 'https://x/card.png', kind: 'image' }] });
  const got = await mirror.materialize(world, stream, null);
  assert.deepEqual(got.map(r => [r.key, r.mime_type, r.offset]), [['r1', 'image/png', undefined]], 'single-packet DPR2 news/feed photo delivers crisp real bytes immediately during scroll');
});

// Row 1100: elementPixels encodes via synchronous unattached HTML canvas toDataURL instead of
// OffscreenCanvas.convertToBlob() so Blink's 500 ms post-input idle-task suppression never stalls canvas stills.
test('row 1100: elementPixels uses synchronous toDataURL instead of idle-queued OffscreenCanvas.convertToBlob', async () => {
  const vm = await import('node:vm');
  const { mirror2ObserverExpression } = await import('./kernel-browser-mirror2-observer.mjs');
  class FakeMutationObserver { observe() {} disconnect() {} takeRecords() { return []; } }
  class FakePerformanceObserver { observe() {} disconnect() {} }
  let toDataUrlCalls = 0, convertToBlobCalls = 0;
  const solid = new Uint8ClampedArray([238, 238, 238, 255, 238, 238, 238, 255, 238, 238, 238, 255, 238, 238, 238, 255]);
  const makeFakeCtx = () => ({ drawImage() {}, getImageData: () => ({ data: solid }) });
  class FakeOffscreenCanvas {
    constructor(w, h) { this.width = w; this.height = h; }
    getContext() { return makeFakeCtx(); }
    async convertToBlob() { convertToBlobCalls++; return { arrayBuffer: async () => new Uint8Array([1, 2, 3]).buffer }; }
  }
  const mkEl = (tag) => ({
    nodeType: 1, localName: tag, tagName: tag.toUpperCase(), namespaceURI: 'http://www.w3.org/1999/xhtml',
    isConnected: true, childNodes: [], parentNode: null, shadowRoot: null, attributes: [],
    hasAttribute: () => false, getAttribute: () => null, matches: () => false,
    getBoundingClientRect: () => ({ x: 0, y: 0, width: 2, height: 2, top: 0, left: 0, right: 2, bottom: 2 }),
  });
  const html = mkEl('html'), body = mkEl('body'), cvs = mkEl('canvas');
  cvs.width = 2; cvs.height = 2; cvs.clientLeft = 0; cvs.clientTop = 0; cvs.clientWidth = 2; cvs.clientHeight = 2;
  html.childNodes.push(body); body.parentNode = html;
  body.childNodes.push(cvs); cvs.parentNode = body;
  const doc = {
    nodeType: 9, documentElement: html, body, childNodes: [html], title: 'T', readyState: 'complete',
    compatMode: 'CSS1Compat', baseURI: 'https://example.test/', location: { href: 'https://example.test/', hash: '' },
    fonts: { size: 0, [Symbol.iterator]: function* () {}, addEventListener() {} },
    styleSheets: [], adoptedStyleSheets: [], activeElement: body,
    getSelection: () => null, getElementsByTagName: () => [html, body, cvs],
    addEventListener() {}, removeEventListener() {},
    createElement: (tag) => {
      assert.equal(tag, 'canvas');
      return {
        width: 0, height: 0,
        getContext: () => makeFakeCtx(),
        toDataURL: (mime) => { assert.equal(mime, 'image/png'); toDataUrlCalls++; return 'data:image/png;base64,iVBORw0KGgo='; },
      };
    },
  };
  html.parentNode = doc;
  for (const n of [html, body, cvs]) n.ownerDocument = doc;
  const win = {
    document: doc, MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
    OffscreenCanvas: FakeOffscreenCanvas, AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
    devicePixelRatio: 1, innerWidth: 1280, innerHeight: 800, scrollX: 0, scrollY: 0,
    performance: { now: () => 1000 },
    getComputedStyle: () => ({ display: 'block', visibility: 'visible', opacity: '1', filter: 'none', transform: 'none', rotate: 'none', scale: 'none', mixBlendMode: 'normal', contentVisibility: 'visible', fontFamily: 'sans-serif', paddingLeft: '0px', paddingTop: '0px', paddingRight: '0px', paddingBottom: '0px', objectFit: 'fill' }),
    addEventListener() {}, removeEventListener() {}, URL, setTimeout, clearTimeout, btoa,
  };
  win.window = win; win.top = win; win.globalThis = win; doc.defaultView = win;
  vm.runInNewContext(mirror2ObserverExpression(), win);
  const obs = win.__charioxMirror2.get('s-r1100');
  const snap = obs.snapshot([]);
  const tileNode = snap.nodes.find(n => n.kind === 'tile');
  assert.ok(tileNode, 'canvas is tracked as a tile');
  const res = await obs.elementPixels(tileNode.id, 1, 65536);
  assert.equal(res?.data_base64, 'iVBORw0KGgo=');
  assert.equal(res?.opaque, true);
  assert.equal(toDataUrlCalls, 1, 'uses synchronous HTMLCanvasElement.toDataURL');
  assert.equal(convertToBlobCalls, 0, 'never queues PNG encoding on Blink idle task queue via convertToBlob');
  obs.dispose();
});

test('MP-08/MP-10 hidden preload <img> sharing a URL with CSS background-image must not block CSS sprite materialization', async () => {
  const vm = await import('node:vm');
  const { mirror2ObserverExpression } = await import('./kernel-browser-mirror2-observer.mjs');
  class FakeMutationObserver { observe() {} disconnect() {} }
  class FakePerformanceObserver { observe() {} disconnect() {} }
  const mkEl = (tag, attrs = {}, rect = { x: 0, y: 0, width: 0, height: 0, top: 0, left: 0, right: 0, bottom: 0 }) => {
    const map = new Map(Object.entries(attrs));
    const el = {
      nodeType: 1, localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml',
      parentNode: null, childNodes: [], isConnected: true, baseURI: 'https://example.test/',
      attributes: [...map.entries()].map(([name, value]) => ({ name, value })),
      style: { cssText: attrs.style ?? '' },
      getAttribute: n => map.get(n) ?? null,
      hasAttribute: n => map.has(n),
      matches: () => false,
      addEventListener() {}, removeEventListener() {},
      getBoundingClientRect: () => rect,
    };
    return el;
  };
  const spriteUrl = 'https://cdn.example.test/nav-sprite.png';
  const crossSpriteUrl = 'https://cdn.example.test/cross-sprite.png';
  const inlineSpriteUrl = 'https://cdn.example.test/inline-sprite.png';
  const offscreenOnlyUrl = 'https://cdn.example.test/below-fold-photo.png';

  const html = mkEl('html'), head = mkEl('head'), body = mkEl('body');
  const styleEl = mkEl('style');
  styleEl.sheet = { href: null, media: { mediaText: '' }, cssRules: [{ type: 1, cssText: `.nav-sprite { background-image: url("${spriteUrl}"); }` }] };
  const hiddenPreload = mkEl('img', { src: spriteUrl, style: 'display:none' });
  hiddenPreload.currentSrc = spriteUrl; hiddenPreload.complete = true; hiddenPreload.naturalWidth = 400;
  const hiddenCrossPreload = mkEl('img', { src: crossSpriteUrl, style: 'display:none' });
  hiddenCrossPreload.currentSrc = crossSpriteUrl; hiddenCrossPreload.complete = true; hiddenCrossPreload.naturalWidth = 400;
  const hiddenInlinePreload = mkEl('img', { src: inlineSpriteUrl, style: 'display:none' });
  hiddenInlinePreload.currentSrc = inlineSpriteUrl; hiddenInlinePreload.complete = true; hiddenInlinePreload.naturalWidth = 400;
  const inlineLogo = mkEl('div', { style: `background-image: url("${inlineSpriteUrl}")` }, { x: 8, y: 16, width: 96, height: 32, top: 16, left: 8, right: 104, bottom: 48 });
  const offscreenImg = mkEl('img', { src: offscreenOnlyUrl }, { x: 0, y: 5000, width: 300, height: 200, top: 5000, left: 0, right: 300, bottom: 5200 });
  offscreenImg.currentSrc = offscreenOnlyUrl; offscreenImg.complete = true; offscreenImg.naturalWidth = 300;

  head.childNodes.push(styleEl); styleEl.parentNode = head;
  body.childNodes.push(hiddenPreload, hiddenCrossPreload, hiddenInlinePreload, inlineLogo, offscreenImg);
  for (const n of body.childNodes) n.parentNode = body;
  html.childNodes.push(head, body); head.parentNode = html; body.parentNode = html;

  const doc = {
    nodeType: 9, documentElement: html, head, body, childNodes: [html], title: 'Amazon Sprite Test', readyState: 'complete',
    compatMode: 'CSS1Compat', baseURI: 'https://example.test/', location: { href: 'https://example.test/', hash: '' },
    fonts: { size: 0, [Symbol.iterator]: function* () {}, addEventListener() {} },
    styleSheets: [styleEl.sheet], adoptedStyleSheets: [], activeElement: body,
    getSelection: () => null, getElementsByTagName: () => [html, head, styleEl, body, hiddenPreload, hiddenCrossPreload, hiddenInlinePreload, inlineLogo, offscreenImg],
    addEventListener() {}, removeEventListener() {},
  };
  html.parentNode = doc;
  for (const n of [html, head, styleEl, body, hiddenPreload, hiddenCrossPreload, hiddenInlinePreload, inlineLogo, offscreenImg]) n.ownerDocument = doc;
  const win = {
    document: doc, MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
    AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
    devicePixelRatio: 1, innerWidth: 1280, innerHeight: 800, scrollX: 0, scrollY: 0,
    performance: { now: () => 1000, getEntriesByType: () => [] },
    getComputedStyle: () => ({ display: 'block', visibility: 'visible', opacity: '1', filter: 'none', transform: 'none', rotate: 'none', scale: 'none', mixBlendMode: 'normal', contentVisibility: 'visible', fontFamily: 'sans-serif' }),
    addEventListener() {}, removeEventListener() {}, URL, setTimeout: () => 0, clearTimeout() {},
  };
  win.window = win; win.top = win; win.globalThis = win; doc.defaultView = win;
  vm.runInNewContext(mirror2ObserverExpression(), win);
  const obs = win.__charioxMirror2.get('s1');
  const snap = obs.snapshot([]);
  // Simulate cross-origin sheet registration (sheetKeys) referencing crossSpriteUrl.
  const [crossKeys] = obs.sheetKeys([{ urls: [[crossSpriteUrl, 'https://cdn.example.test/nav.css', 'image']], imageSets: '', values: [] }]);
  const keyOf = url => snap.resources.find(r => r.url === url)?.key;
  const spriteKey = keyOf(spriteUrl), crossKey = crossKeys[0], inlineKey = keyOf(inlineSpriteUrl), offscreenKey = keyOf(offscreenOnlyUrl);
  assert.ok(spriteKey && crossKey && inlineKey && offscreenKey);

  const view = obs.nearImages(800);
  assert.equal(view.all.includes(spriteKey), false, 'inline <style> sprite shared with hidden preload <img> must not be deferred');
  assert.equal(view.all.includes(crossKey), false, 'cross-origin sheet sprite shared with hidden preload <img> must not be deferred');
  assert.equal(view.all.includes(inlineKey), false, 'inline style attribute image shared with hidden preload <img> must not be deferred');
  assert.equal(view.all.includes(offscreenKey), true, 'off-screen <img> not referenced by CSS remains deferred until near viewport');

  // Verify Mirror2.materializeWorld delivers all 3 CSS sprites while still deferring the off-screen-only <img>.
  const png = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10, ...Array(20).fill(0)]);
  const mirror = new Mirror2({ host: { browser: { responseBodies: { read: async () => png } } } });
  mirror.evaluate = async (_world, expression) => expression.includes('nearImages') ? obs.nearImages(800) : [];
  const entries = [spriteUrl, crossSpriteUrl, inlineSpriteUrl, offscreenOnlyUrl].map(url => ({ key: url === crossSpriteUrl ? crossKey : keyOf(url), kind: 'image', url, state: 'new', tries: 0 }));
  const stream = { issued: 1, movedAt: 0, loadedCount: 1, resources: new Map(entries.map(e => [e.key, e])) };
  const materialized = await mirror.materializeWorld({ ref: 'm' }, entries, 0, 256 * 1024, stream);
  assert.deepEqual(new Set(materialized.map(r => r.key)), new Set([spriteKey, crossKey, inlineKey]), 'materializeWorld emits all CSS-used sprites despite hidden preload <img>');
  obs.dispose();
});

test('observer allows HTML and SVG style nodes up to the 16 MiB CSS budget while keeping 1 MiB cap for non-style nodes', async () => {
  const vm = await import('node:vm');
  const { mirror2ObserverExpression } = await import('./kernel-browser-mirror2-observer.mjs');
  class FakeMutationObserver { observe() {} disconnect() {} }
  class FakePerformanceObserver { observe() {} disconnect() {} }
  const runSnapshot = ({ cssBytes = 0, svgStyle = false, textBytes = 0 }) => {
    const mkEl = (tag, ns = 'http://www.w3.org/1999/xhtml') => ({
      nodeType: 1, localName: tag, namespaceURI: ns, parentNode: null, childNodes: [], isConnected: true,
      baseURI: 'https://example.test/', attributes: [],
      getAttribute: () => null, hasAttribute: () => false, matches: () => false,
      addEventListener() {}, removeEventListener() {},
      getBoundingClientRect: () => ({ x: 0, y: 0, width: 100, height: 20, top: 0, left: 0, right: 100, bottom: 20 }),
    });
    const html = mkEl('html'), head = mkEl('head'), body = mkEl('body');
    html.childNodes.push(head, body); head.parentNode = html; body.parentNode = html;
    const all = [html, head, body];
    if (cssBytes > 0) {
      const rule = '.c{color:red}\n';
      const cssText = rule.repeat(Math.ceil(cssBytes / rule.length));
      const sheet = { href: null, disabled: false, media: { mediaText: '' }, cssRules: [{ type: 1, cssText }] };
      if (svgStyle) {
        const svg = mkEl('svg', 'http://www.w3.org/2000/svg');
        const style = mkEl('style', 'http://www.w3.org/2000/svg');
        style.sheet = sheet;
        svg.childNodes.push(style); style.parentNode = svg;
        body.childNodes.push(svg); svg.parentNode = body;
        all.push(svg, style);
      } else {
        const style = mkEl('style');
        style.sheet = sheet;
        head.childNodes.push(style); style.parentNode = head;
        all.push(style);
      }
    }
    if (textBytes > 0) {
      const text = { nodeType: 3, data: 'x'.repeat(textBytes), parentNode: body };
      body.childNodes.push(text);
      all.push(text);
    }
    const doc = {
      nodeType: 9, documentElement: html, body, childNodes: [html], title: 'T', readyState: 'complete',
      compatMode: 'CSS1Compat', baseURI: 'https://example.test/', location: { href: 'https://example.test/', hash: '' },
      fonts: { size: 0, [Symbol.iterator]: function* () {}, addEventListener() {} },
      styleSheets: [], adoptedStyleSheets: [], activeElement: body,
      getSelection: () => null, getElementsByTagName: () => all,
      addEventListener() {}, removeEventListener() {},
    };
    html.parentNode = doc;
    for (const n of all) n.ownerDocument = doc;
    const win = {
      document: doc, MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
      AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
      CSSStyleSheet: class { constructor() { this.cssRules = []; } replaceSync(t) { this.cssRules = [{ cssText: t }]; } },
      CSSLayerStatementRule: class {},
      devicePixelRatio: 1, innerWidth: 1280, innerHeight: 800, scrollX: 0, scrollY: 0,
      performance: { now: () => 1000 },
      getComputedStyle: () => ({ display: 'block', visibility: 'visible', opacity: '1', filter: 'none', transform: 'none', rotate: 'none', scale: 'none', mixBlendMode: 'normal', contentVisibility: 'visible', fontFamily: 'sans-serif' }),
      addEventListener() {}, removeEventListener() {}, URL,
      setTimeout: () => 1, clearTimeout() {},
    };
    win.window = win; win.top = win; win.globalThis = win; doc.defaultView = win;
    vm.runInNewContext(mirror2ObserverExpression(), win);
    const obs = win.__charioxMirror2.get('s1');
    try { return obs.snapshot([]); } finally { obs.dispose(); }
  };

  // Real sites like cnn.com embed >3 MiB inline <style> tags (within the 16 MiB CSS budget).
  const htmlSnap = runSnapshot({ cssBytes: 3.4 * 1024 * 1024 });
  const htmlStyleNode = htmlSnap.nodes.find(n => n.tag === 'style');
  assert.ok(htmlStyleNode && htmlStyleNode.css.length > 3 * 1024 * 1024, '3.4 MiB HTML <style> must snapshot cleanly without byte_budget fallback');

  const svgSnap = runSnapshot({ cssBytes: 2 * 1024 * 1024, svgStyle: true });
  const svgStyleNode = svgSnap.nodes.find(n => n.tag === 'style' && n.ns === 'svg');
  assert.ok(svgStyleNode && svgStyleNode.css.length > 1.5 * 1024 * 1024, '2 MiB SVG <style> must snapshot cleanly');

  assert.throws(() => runSnapshot({ cssBytes: 16 * 1024 * 1024 + 1024 }), /mirror2:byte_budget/, 'style > 16 MiB CSS budget must still throw mirror2:byte_budget');
  assert.throws(() => runSnapshot({ textBytes: 1024 * 1024 + 64 }), /mirror2:byte_budget/, 'non-style text node > 1 MiB must still throw mirror2:byte_budget');
});

test('observer preloads @media resolution/DPR CSS background images for DPR 2 viewers (inline and cross-origin sheets)', async () => {
  const vm = await import('node:vm');
  const { mirror2ObserverExpression } = await import('./kernel-browser-mirror2-observer.mjs');
  class FakeMutationObserver { observe() {} disconnect() {} }
  class FakePerformanceObserver { observe() {} disconnect() {} }
  const createdImgs = [];
  const mkEl = (tag, attrs = {}) => {
    const map = new Map(Object.entries(attrs));
    const cls = (attrs.class || '').split(/\s+/).filter(Boolean);
    const el = {
      nodeType: 1, localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml',
      parentNode: null, childNodes: [], isConnected: true, baseURI: 'https://example.test/',
      id: attrs.id || '', classList: cls,
      attributes: [...map.entries()].map(([name, value]) => ({ name, value })),
      getAttribute: n => map.get(n) ?? null,
      hasAttribute: n => map.has(n),
      matches: sel => cls.some(c => sel === `.${c}`),
      addEventListener() {}, removeEventListener() {},
      getBoundingClientRect: () => ({ x: 0, y: 0, width: 20, height: 20, top: 0, left: 0, right: 20, bottom: 20 }),
    };
    return el;
  };
  const cssText = [
    '.flag { background-image: url("https://cdn.example/flag-1x.png"); }',
    '@media (-webkit-min-device-pixel-ratio: 2) {',
    '  @font-face { font-family: "F"; src: url("https://cdn.example/font-2x.woff2"); }',
    '  .flag { background-image: url("https://cdn.example/flag-2x.png"); }',
    '  .unused { background-image: url("https://cdn.example/unused-2x.png"); }',
    '}',
    '@media only screen and (min-resolution: 192dpi) { .logo { background-image: url("https://cdn.example/logo-2x.png"); } }',
    '@media (resolution >= 2dppx) { .badge { background-image: url("https://cdn.example/badge-2x.png"); } }',
    '@media (min-resolution: 3dppx) { .flag { background-image: url("https://cdn.example/flag-3x.png"); } }',
    '@media print and (min-resolution: 2dppx) { .flag { background-image: url("https://cdn.example/print-2x.png"); } }',
    '@media print { @media (min-resolution: 2dppx) { .flag { background-image: url("https://cdn.example/nested-print-2x.png"); } } }',
    '@media (min-resolution: 2dppx) { @media (min-resolution: 2dppx) { .flag { background-image: url("https://cdn.example/nested-2x.png"); } } }',
    '@media (min-resolution: 1dppx) { @media (-webkit-min-device-pixel-ratio: 2) { .logo { background-image: url("https://cdn.example/outer1-inner2.png"); } } }',
    '@media (min-resolution: 2dppx) { @media (min-resolution: 3dppx) { .flag { background-image: url("https://cdn.example/nested-3x.png"); } } }',
  ].join('\n');
  const runForDensity = (density) => {
    createdImgs.length = 0;
    const html = mkEl('html'), head = mkEl('head'), body = mkEl('body');
    const flag = mkEl('span', { class: 'flag' }), logo = mkEl('span', { class: 'logo' }), badge = mkEl('span', { class: 'badge' });
    const style = mkEl('style');
    style.sheet = { href: null, disabled: false, media: { mediaText: '' }, cssRules: [{ type: 1, cssText }] };
    head.childNodes.push(style); style.parentNode = head;
    body.childNodes.push(flag, logo, badge); flag.parentNode = body; logo.parentNode = body; badge.parentNode = body;
    html.childNodes.push(head, body); head.parentNode = html; body.parentNode = html;
    const all = [html, head, style, body, flag, logo, badge];
    const doc = {
      nodeType: 9, documentElement: html, body, childNodes: [html], title: 'T', readyState: 'complete',
      compatMode: 'CSS1Compat', baseURI: 'https://example.test/', location: { href: 'https://example.test/', hash: '' },
      fonts: { size: 0, [Symbol.iterator]: function* () {}, addEventListener() {} },
      styleSheets: [], adoptedStyleSheets: [], activeElement: body,
      getSelection: () => null,
      getElementsByTagName: () => all,
      querySelectorAll: () => all,
      querySelector: sel => all.find(n => n.matches?.(sel)) ?? null,
      createElement: tag => { const el = { tag, src: '', onload: null }; if (tag === 'img') createdImgs.push(el); return el; },
      addEventListener() {}, removeEventListener() {},
    };
    html.parentNode = doc;
    for (const n of all) n.ownerDocument = doc;
    const win = {
      document: doc, MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
      AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
      CSSStyleSheet: class { constructor() { this.cssRules = []; } replaceSync(t) { this.cssRules = [{ cssText: t }]; } },
      CSSLayerStatementRule: class {},
      matchMedia: q => ({ matches: !/\bprint\b/i.test(q) && !/(?:device-pixel-ratio|resolution)\s*(?::|>=|>)\s*(?:[2-9]|192)/i.test(q) }),
      devicePixelRatio: 1, innerWidth: 1280, innerHeight: 800, scrollX: 0, scrollY: 0,
      performance: { now: () => 1000 },
      getComputedStyle: () => ({ display: 'block', visibility: 'visible', opacity: '1', filter: 'none', transform: 'none', rotate: 'none', scale: 'none', mixBlendMode: 'normal', contentVisibility: 'visible', fontFamily: 'sans-serif' }),
      addEventListener() {}, removeEventListener() {}, URL,
      setTimeout: () => 1, clearTimeout() {},
    };
    win.window = win; win.top = win; win.globalThis = win; doc.defaultView = win;
    vm.runInNewContext(mirror2ObserverExpression(), win);
    const obs = win.__charioxMirror2.get('s1');
    obs.snapshot([], { density });
    return { obs, srcs: createdImgs.map(i => i.src), imgs: [...createdImgs] };
  };

  // DPR 2 viewer on DPR 1 host: preloads only matching 2x image URLs for matched elements, including nested density queries.
  const dpr2 = runForDensity(2);
  assert.deepEqual(dpr2.srcs.sort(), [
    'https://cdn.example/badge-2x.png',
    'https://cdn.example/flag-2x.png',
    'https://cdn.example/logo-2x.png',
    'https://cdn.example/nested-2x.png',
    'https://cdn.example/outer1-inner2.png',
  ], 'DPR 2 viewer must preload matching @media 2x CSS images (including nested density queries) and skip unused/3x/print/font-face URLs');
  assert.equal(typeof dpr2.imgs[0].onload, 'function', 'preloaded viewer option img must wire onload to wake mirror stream');

  // Cross-origin stylesheet via crossOriginSheet -> sheetKeys also forwards nested densityMedia and preloads 2x images.
  const crossCss = [
    '@media (-webkit-min-device-pixel-ratio: 2) {',
    '  .flag { background-image: url("https://cdn.example/x-flag-2x.png"); }',
    '  @media (min-resolution: 2dppx) { .flag { background-image: url("https://cdn.example/x-nested-2x.png"); } }',
    '  @media (min-resolution: 3dppx) { .flag { background-image: url("https://cdn.example/x-nested-3x.png"); } }',
    '  .plain { color: red; }',
    '}',
  ].join('\n');
  const mirror = new Mirror2({ host: { browser: { responseBodies: { async read() { return Buffer.from(crossCss); } } } } });
  const seen = [];
  mirror.evaluate = pageSheets(seen);
  const world = { connection: { async send(m) { throw Error(`unexpected ${m}`); } }, sessionId: 'S', frame: { id: 'F', url: 'https://example.test/' }, ref: 'observer' };
  await mirror.crossOriginSheet(world, 'https://cdn.example/site.css');
  const keysCall = seen.find(e => e.includes('.sheetKeys('));
  const [part] = JSON.parse(keysCall.slice(keysCall.indexOf('.sheetKeys(') + 11, -1));
  assert.match(part.densityMedia || '', /@media\s*\(-webkit-min-device-pixel-ratio:\s*2\)/, 'crossOriginSheet must forward resolution @media blocks with url()');
  assert.match(part.densityMedia || '', /url\("mr:r1"\)/);
  assert.ok(!(part.densityMedia || '').includes('color: red'), 'non-url rules are stripped from densityMedia');
  createdImgs.length = 0;
  dpr2.obs.sheetKeys([part]);
  assert.deepEqual(createdImgs.map(i => i.src).sort(), [
    'https://cdn.example/x-flag-2x.png',
    'https://cdn.example/x-nested-2x.png',
  ], 'forwarded cross-origin densityMedia must evaluate nested density queries at viewer density');
  dpr2.obs.dispose();

  // DPR 1 viewer on DPR 1 host: no preloads needed.
  const dpr1 = runForDensity(1);
  assert.deepEqual(dpr1.srcs, [], 'DPR 1 viewer on DPR 1 host must not preload @media 2x images');
  dpr1.obs.dispose();
});

test('densityMediaBlocks and densityMediaCss extract @media density queries nested in CSS Nesting and @scope rules', async () => {
  const { densityMediaBlocks, densityMediaCss } = await import('./kernel-browser-mirror2-observer.mjs');
  const css = [
    '.hero {',
    '  background-image: url("mr:r1");',
    '  @media (min-resolution: 2dppx) {',
    '    background-image: url("mr:r2");',
    '    &.featured { background-image: url("mr:r3"); }',
    '    .badge { background-image: url("mr:r4"); }',
    '    @media (min-resolution: 3dppx) { background-image: url("mr:r5"); }',
    '  }',
    '}',
    '@scope (.card) to (.footer) {',
    '  @media (min-resolution: 2dppx) {',
    '    :scope { background-image: url("mr:r6"); }',
    '    .active:scope { background-image: url("mr:r7"); }',
    '    > .icon { background-image: url("mr:r8"); }',
    '    .badge { background-image: url("mr:r12"); }',
    '  }',
    '}',
    '@scope {',
    '  @media (min-resolution: 2dppx) {',
    '    div:scope { background-image: url("mr:r9"); }',
    '  }',
    '}',
    '@media (min-resolution: 2dppx) {',
    '  .outer {',
    '    @media print { background-image: url("mr:r10"); }',
    '    & .inner { background-image: url("mr:r11"); }',
    '  }',
    '}',
  ].join('\n');

  const blocks = densityMediaBlocks(css);
  const flat = blocks.flatMap(b => b.rules.map(r => ({ prelude: b.prelude, selector: r.selector, decls: r.decls, media: r.media })));
  assert.deepEqual(flat, [
    { prelude: '(min-resolution: 2dppx)', selector: '.hero', decls: 'background-image: url("mr:r2")', media: [] },
    { prelude: '(min-resolution: 2dppx)', selector: ':is(.hero).featured', decls: 'background-image: url("mr:r3")', media: [] },
    { prelude: '(min-resolution: 2dppx)', selector: ':is(.hero) .badge', decls: 'background-image: url("mr:r4")', media: [] },
    { prelude: '(min-resolution: 2dppx)', selector: '.hero', decls: 'background-image: url("mr:r5")', media: ['(min-resolution: 3dppx)'] },
    { prelude: '(min-resolution: 2dppx)', selector: ':is(.card)', decls: 'background-image: url("mr:r6")', media: [] },
    { prelude: '(min-resolution: 2dppx)', selector: '.active:is(.card)', decls: 'background-image: url("mr:r7")', media: [] },
    { prelude: '(min-resolution: 2dppx)', selector: ':is(.card) > .icon', decls: 'background-image: url("mr:r8")', media: [] },
    { prelude: '(min-resolution: 2dppx)', selector: ':is(.card):is(.badge), :is(.card) :is(.badge)', decls: 'background-image: url("mr:r12")', media: [] },
    { prelude: '(min-resolution: 2dppx)', selector: 'div:is(*)', decls: 'background-image: url("mr:r9")', media: [] },
    { prelude: '(min-resolution: 2dppx)', selector: '.outer', decls: 'background-image: url("mr:r10")', media: ['print'] },
    { prelude: '(min-resolution: 2dppx)', selector: ':is(.outer) .inner', decls: 'background-image: url("mr:r11")', media: [] },
  ]);

  // densityMediaCss must round-trip cleanly through densityMediaBlocks for cross-origin sheet forwarding.
  const roundTrip = densityMediaBlocks(densityMediaCss(css)).flatMap(b => b.rules.map(r => ({ prelude: b.prelude, selector: r.selector, decls: r.decls, media: r.media })));
  assert.deepEqual(roundTrip, flat);
});


test('hover/cosmetic attribute churn does not refuse click or scroll while semantic attr changes and morphs still refuse', async () => {
  const policy = { targets: [] };
  const tab = { tab_id: 't', target_id: 'T', document_id: 'D1', url: 'https://example.com/' };
  const connection = { isOpen: () => true, send: async () => ({}) };
  const world = { connection, sessionId: 'S', ref: 'm', frame: { id: 'f0', loaderId: 'D1', url: tab.url }, cssFailed: false };
  const host = {
    protection: policy, generation: 1, pageSize, scales: new Map([['t', 1]]),
    tabs: new Map([['t', tab]]),
    layoutRevisions: new Map(),
    browser: { connection, documentIdsByTarget: new Map([['T', 'D1']]), sessionsByTarget: new Map([['T', 'S']]), whenDocumentMoves: () => ({ promise: new Promise(() => {}), cancel() {} }) },
  };
  let nextDelta = null;
  const evals = [];
  const stream = { id: 's', scope: 'scope', tab_id: 't', world };
  const mirror = new Mirror2({ host, require: () => stream, assertWebTab: () => {}, streams: new Map([['s', stream]]) });
  mirror.stream(stream);
  mirror.world = async () => world;
  mirror.syncScriptFonts = async () => {};
  mirror.refreshFonts = async () => {};
  mirror.askWheelBackground = () => {};
  mirror.tiles = async () => [];
  mirror.frames = { attach: async () => ({ records: [], ops: [], opaque: [] }), drain: async () => ({ ops: [], resources: [], changed: [] }), project: (_s, src) => src };
  mirror.evaluate = async (_w, expr) => {
    evals.push(expr);
    if (expr.includes('.point(')) return { x: 10, y: 20, visible: true };
    if (expr.includes('.hitCheck(')) return true;
    if (expr.includes('.snapshot(')) {
      return {
        root: 'n1',
        nodes: [
          { id: 'n1', parent: null, kind: 'document' },
          { id: 'n2', parent: 'n1', kind: 'element', tag: 'a', attrs: { href: '/wiki/URI', title: 'URI' } },
          { id: 'n3', parent: 'n1', kind: 'element', tag: 'a', attrs: { href: '/wiki/A', title: 'A' } },
          { id: 'n4', parent: 'n1', kind: 'element', tag: 'button', attrs: { 'aria-label': 'Like' } },
          { id: 'n5', parent: 'n1', kind: 'element', tag: 'a', attrs: { href: '/wiki/Morph' } },
          { id: 'n6', parent: 'n1', kind: 'element', tag: 'video', attrs: { id: 'vid1', class: 'idle' } },
        ],
        ops: [], changed: [], resources: [], sheets: [], scroll: [0, 0], focused: null, selection: null, fragment: null, opaque: false, pressed: 0, snapshot_complete: true, loaded: 1,
      };
    }
    if (expr.includes('.drain(')) return nextDelta;
    return false;
  };

  // Packet 1: initial snapshot.
  const p1 = await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 0, wait_ms: 50 }, 'scope');
  assert.equal(p1.sequence, 1);

  // Packet 2: cosmetic hover/tooltip/density churn on n2 + non-morph attr churn (id/class/style) on n6.
  nextDelta = {
    ops: [
      { op: 'attr', id: 'n2', name: 'title', value: '' },
      { op: 'attr', id: 'n2', name: 'class', value: 'hovered' },
      { op: 'attr', id: 'n2', name: 'style', value: 'color: blue' },
      { op: 'attr', id: 'n2', name: 'aria-expanded', value: 'true' },
      { op: 'attr', id: 'n2', name: 'aria-describedby', value: 'tip1' },
      { op: 'attr', id: 'n2', name: 'data-state', value: 'open' },
      { op: 'attr', id: 'n2', name: 'chariox-density', value: '2' },
      { op: 'attr', id: 'n2', name: 'chariox-intrinsic', value: '768x768' },
      { op: 'attr', id: 'n6', name: 'id', value: 'vid2' },
      { op: 'attr', id: 'n6', name: 'class', value: 'playing' },
    ],
    changed: [], resources: [], sheets: [], scroll: [0, 0], focused: null, selection: null, fragment: null, opaque: false, pressed: 0, loaded: 1,
  };
  const p2 = await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 50 }, 'scope');
  assert.equal(p2.sequence, 2);
  // Regions still observe every attr op via stream.attrSequence.
  assert.equal(stream.attrSequence.get('n2'), 2, 'stream.attrSequence retains all attr ops for region steadiness');
  assert.equal(stream.attrSequence.get('n6'), 2, 'stream.attrSequence retains all attr ops for region steadiness');

  // Click on n2 from sequence 1 must succeed despite hover/cosmetic attr churn in sequence 2 (and still fence with hitCheck).
  evals.length = 0;
  const clickRes = await mirror.resolveInput(stream, tab, { subscription_id: 's', sequence: 1, action: { kind: 'click', node_id: 'n2', x: 5, y: 5 } }, 'scope');
  assert.equal(clickRes.input.kind, 'click');
  await clickRes.guard();
  assert.ok(evals.some(e => e.includes('.hitCheck(')), 'admitted click still runs live hitCheck fence');

  // Scroll over n6 from sequence 1 must succeed despite non-morph id/class attr churn in sequence 2.
  const scrollRes = await mirror.resolveInput(stream, tab, { subscription_id: 's', sequence: 1, action: { kind: 'scroll', node_id: 'n6', x: 5, y: 5, delta_x: 0, delta_y: 120 } }, 'scope');
  assert.equal(scrollRes.input.kind, 'scroll');

  // Packet 3: semantic target attr changes (href on n3, aria-label on n4) and morph (n5, n6).
  nextDelta = {
    ops: [
      { op: 'attr', id: 'n3', name: 'href', value: '/wiki/Evil' },
      { op: 'attr', id: 'n4', name: 'aria-label', value: 'Delete' },
    ],
    changed: ['n5', 'n6'],
    resources: [], sheets: [], scroll: [0, 0], focused: null, selection: null, fragment: null, opaque: false, pressed: 0, loaded: 1,
  };
  const p3 = await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 2, wait_ms: 50 }, 'scope');
  assert.equal(p3.sequence, 3);

  await assert.rejects(
    mirror.resolveInput(stream, tab, { subscription_id: 's', sequence: 1, action: { kind: 'click', node_id: 'n3', x: 5, y: 5 } }, 'scope'),
    /changed mirror input target/,
    'changing href must still refuse stale click',
  );
  await assert.rejects(
    mirror.resolveInput(stream, tab, { subscription_id: 's', sequence: 1, action: { kind: 'click', node_id: 'n4', x: 5, y: 5 } }, 'scope'),
    /changed mirror input target/,
    'changing aria-label must still refuse stale click',
  );
  await assert.rejects(
    mirror.resolveInput(stream, tab, { subscription_id: 's', sequence: 1, action: { kind: 'click', node_id: 'n5', x: 5, y: 5 } }, 'scope'),
    /changed mirror input target/,
    'morphed node must still refuse stale click',
  );
  await assert.rejects(
    mirror.resolveInput(stream, tab, { subscription_id: 's', sequence: 1, action: { kind: 'scroll', node_id: 'n6', x: 5, y: 5, delta_x: 0, delta_y: 120 } }, 'scope'),
    /changed mirror input target/,
    'morphed node must still refuse stale scroll',
  );
});

test('observer mirrors in-effect WAAPI Animation computed styles on snapshot, update, finish, and cancel', async () => {
  const vm = await import('node:vm');
  const { mirror2ObserverExpression } = await import('./kernel-browser-mirror2-observer.mjs');
  const observers = [], timers = [];
  class FakeMutationObserver { constructor(cb) { this.cb = cb; observers.push(this); } observe() {} disconnect() {} }
  class FakePerformanceObserver { observe() {} disconnect() {} }
  class CSSAnimation { constructor(effect) { this.effect = effect; this.animationName = 'fade'; this.playState = 'running'; } }
  class CSSTransition { constructor(effect) { this.effect = effect; this.transitionProperty = 'opacity'; this.playState = 'running'; } }
  class Animation {
    constructor(effect, playState = 'finished') {
      this.effect = effect;
      this.playState = playState;
      this.finished = new Promise((resolve, reject) => { this._resolve = resolve; this._reject = reject; });
      this.finished.catch(() => {});
    }
  }
  const mkEl = (tag, attrs = {}) => {
    const map = new Map(Object.entries(attrs));
    const el = {
      nodeType: 1, localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml',
      parentNode: null, childNodes: [], isConnected: true, baseURI: 'https://example.test/',
      attributes: [],
      style: { cssText: attrs.style ?? '' },
      getAttribute: n => map.get(n) ?? null,
      hasAttribute: n => map.has(n),
      matches: () => false,
      addEventListener() {}, removeEventListener() {},
      getBoundingClientRect: () => ({ x: 0, y: 0, width: 100, height: 100, top: 0, left: 0, right: 100, bottom: 100 }),
    };
    el.attributes = [...map.entries()].map(([name, value]) => ({ name, value }));
    return el;
  };
  const html = mkEl('html'), body = mkEl('body');
  const scrim = mkEl('div', { class: 'scrim', style: 'pointer-events: none;' });
  const card = mkEl('div', { class: 'card' });
  const cssEl = mkEl('div', { class: 'css-anim' });
  const pseudoEl = mkEl('div', { class: 'pseudo-anim' });
  const unsafeEl = mkEl('div', { class: 'unsafe-anim' });
  html.childNodes.push(body); body.parentNode = html;
  for (const child of [scrim, card, cssEl, pseudoEl, unsafeEl]) { body.childNodes.push(child); child.parentNode = body; }

  const styles = new Map([
    [scrim, { opacity: '0', transform: 'none' }],
    [card, { opacity: '0.5', transform: 'matrix(1, 0, 0, 1, 0, 20)' }],
    [cssEl, { opacity: '0.2' }],
    [pseudoEl, { opacity: '0' }],
    [unsafeEl, { backgroundImage: 'url("https://evil.example/a.png")', opacity: '0; background: red' }],
  ]);
  const scrimAnim = new Animation({
    target: scrim, pseudoElement: null,
    getComputedTiming: () => ({ progress: 1 }),
    getKeyframes: () => [{ opacity: '1', computedOffset: 0 }, { opacity: '0', computedOffset: 1 }],
  }, 'finished');
  const cssAnim = new CSSAnimation({
    target: cssEl, pseudoElement: null,
    getComputedTiming: () => ({ progress: 0.5 }),
    getKeyframes: () => [{ opacity: '1' }, { opacity: '0' }],
  });
  const pseudoAnim = new Animation({
    target: pseudoEl, pseudoElement: '::before',
    getComputedTiming: () => ({ progress: 1 }),
    getKeyframes: () => [{ opacity: '0' }],
  }, 'finished');
  const unsafeAnim = new Animation({
    target: unsafeEl, pseudoElement: null,
    getComputedTiming: () => ({ progress: 1 }),
    getKeyframes: () => [{ backgroundImage: 'url(a)', opacity: '0' }],
  }, 'finished');
  const activeAnims = [scrimAnim, cssAnim, pseudoAnim, unsafeAnim];

  const doc = {
    nodeType: 9, documentElement: html, body, childNodes: [html], title: 'Duolingo Test', readyState: 'complete',
    compatMode: 'CSS1Compat', baseURI: 'https://example.test/', location: { href: 'https://example.test/', hash: '' },
    fonts: { size: 0, [Symbol.iterator]: function* () {}, addEventListener() {} },
    styleSheets: [], adoptedStyleSheets: [], activeElement: body,
    getAnimations: () => [...activeAnims],
    getSelection: () => null, getElementsByTagName: () => [html, body, scrim, card, cssEl, pseudoEl, unsafeEl],
    addEventListener() {}, removeEventListener() {},
  };
  html.parentNode = doc;
  for (const n of [html, body, scrim, card, cssEl, pseudoEl, unsafeEl]) n.ownerDocument = doc;
  const win = {
    document: doc, MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
    CSSAnimation, CSSTransition, Animation,
    AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
    devicePixelRatio: 1, innerWidth: 1280, innerHeight: 800, scrollX: 0, scrollY: 0,
    performance: { now: () => 1000 },
    getComputedStyle: el => {
      const m = styles.get(el) ?? {};
      return {
        display: 'block', visibility: 'visible', opacity: m.opacity ?? '1', filter: 'none', transform: m.transform ?? 'none',
        rotate: 'none', scale: 'none', mixBlendMode: 'normal', contentVisibility: 'visible', fontFamily: 'sans-serif',
        getPropertyValue: prop => {
          const camel = prop.replace(/-([a-z])/g, (_, c) => c.toUpperCase());
          return m[prop] ?? m[camel] ?? '';
        },
      };
    },
    addEventListener() {}, removeEventListener() {}, URL, TextEncoder,
    setTimeout: (fn, ms) => { const id = timers.length + 1; timers.push({ id, fn, ms, cleared: false }); return id; },
    clearTimeout: id => { const t = timers.find(x => x.id === id); if (t) t.cleared = true; },
  };
  win.window = win; win.top = win; win.globalThis = win; doc.defaultView = win;
  vm.runInNewContext(mirror2ObserverExpression(), win);
  const obs = win.__charioxMirror2.get('s1');

  // 1. Initial snapshot mirrors fill-forwards JS Animation (scrim opacity:0) while ignoring CSSAnimation, pseudo-element, and unsafe values.
  const snap = obs.snapshot([]);
  const byClass = cls => snap.nodes.find(n => n.attrs?.class === cls);
  const scrimNode = byClass('scrim');
  assert.ok(scrimNode?.attrs?.style?.includes('pointer-events'), 'preserves existing inline style');
  assert.ok(scrimNode?.attrs?.style?.includes('opacity:0'), `expected WAAPI opacity:0 in snapshot style, got ${JSON.stringify(scrimNode?.attrs?.style)}`);
  assert.equal(byClass('css-anim')?.attrs?.style, undefined, 'CSSAnimation must not be duplicated into inline style');
  assert.equal(byClass('pseudo-anim')?.attrs?.style, undefined, 'pseudo-element Animation must be skipped');
  assert.equal(byClass('unsafe-anim')?.attrs?.style, undefined, 'unsafe WAAPI values (url/semicolon) must be rejected');

  // 2. Starting a running WAAPI Animation on card emits style op on drain, wakes on anim.finished, and settles final value.
  let cardProgress = 0.5;
  const cardAnim = new Animation({
    target: card, pseudoElement: null,
    getComputedTiming: () => ({ progress: cardProgress }),
    getKeyframes: () => [{ opacity: '0', transform: 'translateY(40px)' }, { opacity: '1', transform: 'none' }],
  }, 'running');
  activeAnims.push(cardAnim);
  const d1 = obs.drain(false);
  const cardId = byClass('card').id;
  const cardStyle1 = d1.ops.find(op => op.op === 'attr' && op.id === cardId && op.name === 'style');
  assert.ok(cardStyle1?.value?.includes('opacity:0.5'), `expected running WAAPI opacity:0.5, got ${JSON.stringify(cardStyle1)}`);
  assert.ok(cardStyle1?.value?.includes('transform:matrix(1, 0, 0, 1, 0, 20)'));

  // Finish animation -> finished promise wakes waitDrain immediately and mirrors final settled style.
  const waiting = obs.waitDrain(1500, false);
  cardProgress = 1;
  cardAnim.playState = 'finished';
  styles.set(card, { opacity: '1', transform: 'none' });
  cardAnim._resolve();
  const d2 = await waiting;
  const cardStyle2 = d2.ops.find(op => op.op === 'attr' && op.id === cardId && op.name === 'style');
  assert.ok(cardStyle2?.value?.includes('opacity:1') && cardStyle2?.value?.includes('transform:none'), `expected settled WAAPI style, got ${JSON.stringify(cardStyle2)}`);

  // 3. Cancelling scrimAnim restores scrim's clean inline style without opacity:0; non-in-effect cardAnim clears card style to null.
  activeAnims.splice(activeAnims.indexOf(scrimAnim), 1);
  cardProgress = null;
  const d3 = obs.drain(false);
  const scrimClear = d3.ops.find(op => op.op === 'attr' && op.id === scrimNode.id && op.name === 'style');
  assert.ok(scrimClear && scrimClear.value.includes('pointer-events') && !scrimClear.value.includes('opacity:0'), `expected scrim clean inline style restored, got ${JSON.stringify(scrimClear)}`);
  const cardClear = d3.ops.find(op => op.op === 'attr' && op.id === cardId && op.name === 'style');
  assert.equal(cardClear?.value, null, 'card with no inline style clears style attr back to null when WAAPI ends');

  // 4. Protected Vault mask nodes never receive WAAPI style ops.
  obs.protect.call(card, 'a'.repeat(64), 1);
  cardProgress = 1;
  styles.set(card, { opacity: '0.25', transform: 'none' });
  const d4 = obs.drain(false);
  const maskNode = d4.ops.flatMap(op => op.nodes ?? []).find(n => n.kind === 'mask');
  assert.ok(maskNode, 'protected node becomes a mask');
  assert.equal(maskNode.attrs?.style, undefined, 'mask snapshot omits WAAPI style');
  assert.equal(d4.ops.some(op => op.op === 'attr' && op.id === maskNode.id && op.name === 'style'), false, 'mask emits no WAAPI style attr op');

  obs.dispose();
});

test('row 1106: scroll_to and leave do not stamp stream.inputAt or pause image materialization while click still does', async () => {
  const { MirrorService } = await import('./kernel-browser-mirror.mjs');
  const connection = {
    isOpen: () => true,
    send: async (method, params) => {
      if (method === 'Runtime.evaluate') {
        if (params.expression.includes('.scrollTo(')) return { result: { value: [0, 600] } };
        if (params.expression.includes('.point(')) return { result: { value: { x: 40, y: 20, visible: true } } };
        if (params.expression.includes('.hitCheck(')) return { result: { value: true } };
      }
      return {};
    },
  };
  const host = {
    generation: 1,
    protection: { unknown: false, targets: [], values: [] },
    pageSize,
    scales: new Map(),
    viewport: () => ({ device_scale_factor: 1, css_width: 1280, css_height: 800 }),
    browser: {
      connection,
      documentIdsByTarget: new Map([['T', 'D']]),
      sessionsByTarget: new Map([['T', 's1']]),
    },
  };
  const service = new MirrorService(host);
  const stream = service.v2.stream({
    id: 'm1', scope: 'owner', audience: 'owner', tab_id: 't1',
    expires: Date.now() + 60000, policy: host.protection,
    releaseRender: async () => {}, initialDocument: 'D', density: 1,
  });
  stream.document_id = 'D';
  stream.issued = 1;
  stream.resetAt = 1;
  stream.inputAt = 0;
  stream.movedAt = 0;
  stream.world = { connection, sessionId: 's1', contextId: 1, ref: 'obs', frame: { id: 'T', loaderId: 'D' } };
  service.streams.set('m1', stream);
  try {
    const tab = { tab_id: 't1', target_id: 'T', document_id: 'D' };
    const scrolled = await service.v2.resolveInput(
      stream,
      tab,
      { kind: 'mirror', subscription_id: 'm1', sequence: 1, action: { kind: 'scroll_to', node_id: null, x: 0, y: 600 } },
      'owner',
    );
    await scrolled.perform();
    assert.equal(stream.inputAt, 0, 'scroll_to must not stamp stream.inputAt');
    assert.equal(service.v2.inputBurst(stream), false, 'scroll_to must not trigger inputBurst and pause image materialization');
    assert.equal(service.v2.recentInput(stream), false, 'scroll_to must not trigger recentInput and hold below-the-fold continuation');
    assert.ok(stream.movedAt > 0, 'scroll_to still stamps stream.movedAt for motion preview/refine');

    await service.v2.resolveInput(
      stream,
      tab,
      { kind: 'mirror', subscription_id: 'm1', sequence: 1, action: { kind: 'leave' } },
      'owner',
    );
    assert.equal(stream.inputAt, 0, 'leave must not stamp stream.inputAt');

    await service.v2.resolveInput(
      stream,
      tab,
      { kind: 'mirror', subscription_id: 'm1', sequence: 1, action: { kind: 'move', node_id: 'n1', x: 5, y: 5 } },
      'owner',
    );
    // Row 924 (union base) supersedes: move, like scroll/scroll_to/leave, never stamps inputAt; click/key still do.
    assert.equal(stream.inputAt, 0, 'move does not stamp stream.inputAt (Row 924)');

    stream.inputAt = 0;
    await service.v2.resolveInput(
      stream,
      tab,
      { kind: 'mirror', subscription_id: 'm1', sequence: 1, action: { kind: 'click', node_id: 'n1', x: 5, y: 5 } },
      'owner',
    );
    assert.ok(stream.inputAt > 0, 'click still stamps stream.inputAt so click echoes stay fast');
  } finally {
    service.clear();
    clearInterval(service.expiry);
  }
});

test('row 1106: mirror2 detects subtree non-passive wheel listeners, emits chariox-wheel attrs without bumping attrSequence, and strips untrusted page chariox-wheel', async () => {
  const vm = await import('node:vm');
  const { MirrorService } = await import('./kernel-browser-mirror.mjs');
  const { mirror2ObserverExpression } = await import('./kernel-browser-mirror2-observer.mjs');

  // 1. Verify observer DENY_ATTR strips untrusted page-supplied chariox-wheel attribute.
  const mkEl = (tag, attrs = {}) => {
    const map = new Map(Object.entries(attrs));
    const el = {
      nodeType: 1, localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml',
      parentNode: null, childNodes: [], isConnected: true, baseURI: 'https://example.test/',
      attributes: [...map.entries()].map(([name, value]) => ({ name, value })),
      getAttribute: n => map.get(n) ?? null,
      hasAttribute: n => map.has(n),
      matches: () => false, addEventListener() {}, removeEventListener() {},
      getBoundingClientRect: () => ({ x: 0, y: 0, width: 200, height: 100, top: 0, left: 0, right: 200, bottom: 100 }),
    };
    return el;
  };
  const html = mkEl('html'), body = mkEl('body'), spoof = mkEl('div', { 'chariox-wheel': '1', class: 'box' });
  html.childNodes.push(body); body.parentNode = html;
  body.childNodes.push(spoof); spoof.parentNode = body;
  const doc = {
    nodeType: 9, documentElement: html, body, childNodes: [html], title: 'T', readyState: 'complete',
    compatMode: 'CSS1Compat', baseURI: 'https://example.test/', location: { href: 'https://example.test/', hash: '' },
    fonts: { size: 0, [Symbol.iterator]: function* () {}, addEventListener() {} },
    styleSheets: [], adoptedStyleSheets: [], activeElement: body,
    getSelection: () => null, getElementsByTagName: () => [html, body, spoof],
    addEventListener() {}, removeEventListener() {},
  };
  html.parentNode = doc; for (const n of [html, body, spoof]) n.ownerDocument = doc;
  const win = {
    document: doc,
    MutationObserver: class { observe() {} disconnect() {} },
    PerformanceObserver: class { observe() {} disconnect() {} },
    AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
    devicePixelRatio: 1, innerWidth: 1280, innerHeight: 800, scrollX: 0, scrollY: 0,
    performance: { now: () => 1000 },
    getComputedStyle: () => ({ display: 'block', visibility: 'visible', opacity: '1', filter: 'none', transform: 'none', rotate: 'none', scale: 'none', mixBlendMode: 'normal', contentVisibility: 'visible', fontFamily: 'sans-serif' }),
    addEventListener() {}, removeEventListener() {}, URL, setTimeout: () => 0, clearTimeout() {},
  };
  win.window = win; win.top = win; win.globalThis = win; doc.defaultView = win;
  vm.runInNewContext(mirror2ObserverExpression(), win);
  const obs = win.__charioxMirror2.get('s1');
  const snap = obs.snapshot([]);
  const spoofRec = snap.nodes.find(n => n.attrs?.class === 'box');
  assert.ok(spoofRec, 'box node mirrored');
  assert.equal(spoofRec.attrs['chariox-wheel'], undefined, 'untrusted page chariox-wheel attribute must be stripped');
  obs.dispose();

  // 2. Verify Mirror2.askWheel + packet() discovers subtree non-passive wheel listeners via depth:-1 and emits chariox-wheel attr ops.
  let docListeners = [
    { type: 'wheel', passive: false, backendNodeId: 128 },
    { type: 'wheel', passive: true, backendNodeId: 129 },
  ];
  const resolvedByBackend = new Map([[128, 'n5'], [129, 'n6'], [130, 'n7']]);
  let sawDepthMinusOne = false;
  const connection = {
    isOpen: () => true,
    send: async (method, params) => {
      if (method === 'Runtime.evaluate') {
        if (params.expression === 'globalThis') return { result: { objectId: 'obj-global' } };
        if (params.expression === 'document') return { result: { objectId: 'obj-doc' } };
        return { result: { value: true } };
      }
      if (method === 'DOMDebugger.getEventListeners') {
        if (params.objectId === 'obj-global') return { listeners: [] };
        if (params.depth === -1) sawDepthMinusOne = true;
        return { listeners: params.depth === -1 ? docListeners : [] };
      }
      if (method === 'DOM.resolveNode') return { object: { objectId: `node-${params.backendNodeId}` } };
      if (method === 'Runtime.callFunctionOn') {
        const bid = Number(String(params.objectId).replace('node-', ''));
        return { result: { value: resolvedByBackend.get(bid) ?? null } };
      }
      return {};
    },
  };
  const service = new MirrorService({
    generation: 1,
    protection: { unknown: false, targets: [], values: [] },
    pageSize,
    scales: new Map(),
    viewport: () => ({ device_scale_factor: 1, css_width: 1280, css_height: 800 }),
    browser: { connection, documentIdsByTarget: new Map([['T', 'D']]), sessionsByTarget: new Map([['T', 's1']]) },
  });
  const stream = service.v2.stream({ id: 'm1', scope: 'owner', audience: 'owner', tab_id: 't1', expires: Date.now() + 60000, policy: { unknown: false, targets: [], values: [] }, releaseRender: async () => {}, initialDocument: 'D', density: 1 });
  const world = { connection, sessionId: 's1', contextId: 1, ref: 'obs', frame: { id: 'T', loaderId: 'D' } };
  try {
    await service.v2.askWheel(stream, world);
    assert.equal(sawDepthMinusOne, true, 'askWheel must inspect full document depth (-1) for subtree wheel listeners');
    assert.equal(stream.pageWheel, false, 'subtree wheel listener must not force full-page pageWheel');
    assert.deepEqual([...(stream.wheelNodes ?? [])], ['n5'], 'non-passive subtree wheel target resolved (passive ignored)');

    // Verify reset injection skips masks (n7) and marks eligible element (n5).
    stream.wheelNodes = new Set(['n5', 'n7']);
    const nodes = [
      { id: 'n1', parent: null, kind: 'document' },
      { id: 'n2', parent: 'n1', kind: 'element', tag: 'html', attrs: {} },
      { id: 'n3', parent: 'n2', kind: 'element', tag: 'head', attrs: {} },
      { id: 'n4', parent: 'n2', kind: 'element', tag: 'body', attrs: {} },
      { id: 'n5', parent: 'n4', kind: 'element', tag: 'div', attrs: {} },
      { id: 'n6', parent: 'n4', kind: 'tile', tag: 'canvas', size: [300, 150], attrs: {} },
      { id: 'n7', parent: 'n4', kind: 'mask', tag: 'div', size: [100, 30], attrs: {} },
    ];
    const resetOps = service.v2.applyWheelAttrs(stream, true, nodes, []);
    assert.deepEqual(resetOps, []);
    assert.equal(nodes.find(n => n.id === 'n5').attrs['chariox-wheel'], '1');
    assert.equal(nodes.find(n => n.id === 'n7').attrs['chariox-wheel'], undefined, 'mask must never receive chariox-wheel');

    // Delta: listener moves from n5 to n6 (canvas tile) -> removes on n5, adds on n6.
    stream.wheelNodes = new Set(['n6']);
    assert.equal(service.v2.wheelNodeOpsDue(stream), true);
    const deltaOps = service.v2.applyWheelAttrs(stream, false, null, []);
    assert.deepEqual(deltaOps, [
      { op: 'attr', id: 'n6', name: 'chariox-wheel', value: '1' },
      { op: 'attr', id: 'n5', name: 'chariox-wheel', value: null },
    ]);
    assert.equal(service.v2.wheelNodeOpsDue(stream), false);

    // Non-passive listener on body/document/html sets pageWheel=true and clears subtree wheelNodes.
    resolvedByBackend.set(131, 'page');
    docListeners = [{ type: 'wheel', passive: false, backendNodeId: 131 }];
    stream.wheelAt = 0;
    await service.v2.askWheel(stream, world);
    assert.equal(stream.pageWheel, true, 'body/document/html wheel listener sets pageWheel=true');
    assert.deepEqual([...(stream.wheelNodes ?? [])], [], 'pageWheel=true leaves subtree wheelNodes empty');
    assert.equal(service.v2.wheelNodeOpsDue(stream), true, 'previously sent subtree wheel attr must be cleared');
    assert.deepEqual(service.v2.applyWheelAttrs(stream, false, null, []), [
      { op: 'attr', id: 'n6', name: 'chariox-wheel', value: null },
    ]);
    assert.equal(stream.attrSequence.size, 0, 'synthetic chariox-wheel ops must not bump attrSequence');
  } finally {
    service.clear();
    clearInterval(service.expiry);
  }
});

test('row 1449: pageWheelTargets short-circuits before document depth:-1 walk when globalThis has active wheel listener, and defers mid-scroll/input polls', async () => {
  const { MirrorService } = await import('./kernel-browser-mirror.mjs');
  let globalListeners = [{ type: 'wheel', passive: false }];
  let docEvals = 0;
  let docDepthCalls = 0;
  let globalCalls = 0;
  const connection = {
    isOpen: () => true,
    send: async (method, params) => {
      if (method === 'Runtime.evaluate') {
        if (params.expression === 'globalThis') return { result: { objectId: 'obj-global' } };
        if (params.expression === 'document') { docEvals++; return { result: { objectId: 'obj-doc' } }; }
        return { result: { value: true } };
      }
      if (method === 'DOMDebugger.getEventListeners') {
        if (params.objectId === 'obj-global') { globalCalls++; return { listeners: globalListeners }; }
        if (params.depth === -1) docDepthCalls++;
        return { listeners: [] };
      }
      return {};
    },
  };
  const service = new MirrorService({
    generation: 1,
    protection: { unknown: false, targets: [], values: [] },
    pageSize,
    scales: new Map(),
    viewport: () => ({ device_scale_factor: 1, css_width: 1280, css_height: 800 }),
    browser: { connection, documentIdsByTarget: new Map([['T', 'D']]), sessionsByTarget: new Map([['T', 's1']]) },
  });
  const stream = service.v2.stream({ id: 'm-wheel-perf', scope: 'owner', audience: 'owner', tab_id: 't1', expires: Date.now() + 60000, policy: { unknown: false, targets: [], values: [] }, releaseRender: async () => {}, initialDocument: 'D', density: 1 });
  const world = { connection, sessionId: 's1', contextId: 1, ref: 'obs', frame: { id: 'T', loaderId: 'D' } };
  stream.world = world;
  try {
    // 1. Short-circuit: active wheel listener on globalThis must not evaluate document or run depth:-1 getEventListeners.
    await service.v2.askWheel(stream, world);
    assert.equal(stream.pageWheel, true);
    assert.equal(globalCalls, 1);
    assert.equal(docEvals, 0, 'must not evaluate document when globalThis already has an active wheel listener');
    assert.equal(docDepthCalls, 0, 'must not run depth:-1 DOMDebugger.getEventListeners when globalThis already has an active wheel listener');

    // 2. Active scroll / movedAt / interactive input must defer non-reset wheel target refreshes without clearing wheelDirty.
    globalCalls = 0;
    stream.wheelAt = Date.now() - 5000;
    stream.wheelDirty = true;
    stream.scrollInputAt = Date.now();
    await service.v2.askWheel(stream, world);
    assert.equal(globalCalls, 0, 'askWheel must defer during active scroll input');
    service.v2.askWheelBackground(stream, world);
    assert.equal(globalCalls, 0, 'askWheelBackground must defer during active scroll input');
    assert.equal(stream.wheelDirty, true, 'deferred refresh must preserve wheelDirty');

    stream.scrollInputAt = 0;
    stream.movedAt = Date.now();
    service.v2.askWheelBackground(stream, world);
    assert.equal(globalCalls, 0, 'askWheelBackground must defer during active scroll motion (movedAt)');

    stream.movedAt = 0;
    stream.inputAt = Date.now();
    service.v2.askWheelBackground(stream, world);
    assert.equal(globalCalls, 0, 'askWheelBackground must defer during recent interactive input');

    // 3. Once input & scroll settle past QUIET_MS, background refresh runs and updates pageWheel cleanly.
    stream.inputAt = Date.now() - 5000;
    globalListeners = [];
    service.v2.askWheelBackground(stream, world);
    await new Promise(r => setTimeout(r, 20));
    assert.equal(globalCalls, 1, 'background refresh runs once quiet');
    assert.equal(docDepthCalls, 1, 'depth:-1 runs when globalThis has no active wheel listener');
    assert.equal(stream.pageWheel, false);
  } finally {
    service.clear();
    clearInterval(service.expiry);
  }
});

test('row 1106: nearImages includes horizontal carousel margin and container scroll invalidates nearStamp even when ownScrolls filters the scroll op', async () => {
  const vm = await import('node:vm');
  const { MirrorService } = await import('./kernel-browser-mirror.mjs');
  const { mirror2ObserverExpression } = await import('./kernel-browser-mirror2-observer.mjs');

  // 1. Verify observer nearImages(800) pre-hydrates adjacent horizontal carousel images within +-800px.
  const mkEl = (tag, attrs = {}, rect = { x: 0, y: 0, width: 300, height: 200, top: 100, left: 0, right: 300, bottom: 300 }) => {
    const map = new Map(Object.entries(attrs));
    return {
      nodeType: 1, localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml',
      parentNode: null, childNodes: [], isConnected: true, baseURI: 'https://example.test/',
      src: attrs.src ?? '', currentSrc: attrs.src ?? '', complete: true, naturalWidth: 300, naturalHeight: 200,
      attributes: [...map.entries()].map(([name, value]) => ({ name, value })),
      getAttribute: n => map.get(n) ?? null,
      hasAttribute: n => map.has(n),
      matches: () => false, addEventListener() {}, removeEventListener() {},
      getBoundingClientRect: () => rect,
    };
  };
  const html = mkEl('html'), body = mkEl('body');
  const imgVis = mkEl('img', { src: 'https://example.test/vis.png' }, { x: 100, y: 100, width: 300, height: 200, top: 100, left: 100, right: 400, bottom: 300 });
  const imgNearRight = mkEl('img', { src: 'https://example.test/near-right.png' }, { x: 1500, y: 100, width: 300, height: 200, top: 100, left: 1500, right: 1800, bottom: 300 });
  const imgNearLeft = mkEl('img', { src: 'https://example.test/near-left.png' }, { x: -500, y: 100, width: 300, height: 200, top: 100, left: -500, right: -200, bottom: 300 });
  const imgFarRight = mkEl('img', { src: 'https://example.test/far-right.png' }, { x: 2500, y: 100, width: 300, height: 200, top: 100, left: 2500, right: 2800, bottom: 300 });
  const imgFarLeft = mkEl('img', { src: 'https://example.test/far-left.png' }, { x: -1200, y: 100, width: 300, height: 200, top: 100, left: -1200, right: -900, bottom: 300 });
  html.childNodes.push(body); body.parentNode = html;
  for (const img of [imgVis, imgNearRight, imgNearLeft, imgFarRight, imgFarLeft]) { body.childNodes.push(img); img.parentNode = body; }
  const doc = {
    nodeType: 9, documentElement: html, body, childNodes: [html], title: 'T', readyState: 'complete',
    compatMode: 'CSS1Compat', baseURI: 'https://example.test/', location: { href: 'https://example.test/', hash: '' },
    fonts: { size: 0, [Symbol.iterator]: function* () {}, addEventListener() {} },
    styleSheets: [], adoptedStyleSheets: [], activeElement: body,
    getSelection: () => null, getElementsByTagName: () => [html, body, imgVis, imgNearRight, imgNearLeft, imgFarRight, imgFarLeft],
    addEventListener() {}, removeEventListener() {},
  };
  html.parentNode = doc; for (const n of [html, body, imgVis, imgNearRight, imgNearLeft, imgFarRight, imgFarLeft]) n.ownerDocument = doc;
  const win = {
    document: doc,
    MutationObserver: class { observe() {} disconnect() {} },
    PerformanceObserver: class { observe() {} disconnect() {} },
    AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
    devicePixelRatio: 1, innerWidth: 1280, innerHeight: 800, scrollX: 0, scrollY: 0,
    performance: { now: () => 1000, getEntriesByType: () => [] },
    getComputedStyle: () => ({ display: 'block', visibility: 'visible', opacity: '1', filter: 'none', transform: 'none', rotate: 'none', scale: 'none', mixBlendMode: 'normal', contentVisibility: 'visible', fontFamily: 'sans-serif' }),
    addEventListener() {}, removeEventListener() {}, URL, setTimeout: () => 0, clearTimeout() {},
  };
  win.window = win; win.top = win; win.globalThis = win; doc.defaultView = win;
  vm.runInNewContext(mirror2ObserverExpression(), win);
  const obs = win.__charioxMirror2.get('s1');
  const snap = obs.snapshot([]);
  const keyByUrl = new Map(snap.resources.map(r => [r.url, r.key]));
  const near = obs.nearImages(800);
  const nearKeys = new Set(near.near.map(([k]) => k));
  assert.equal(nearKeys.has(keyByUrl.get('https://example.test/vis.png')), true, 'in-viewport image included');
  assert.equal(nearKeys.has(keyByUrl.get('https://example.test/near-right.png')), true, 'off-right carousel image within +800px must be included');
  assert.equal(nearKeys.has(keyByUrl.get('https://example.test/near-left.png')), true, 'off-left carousel image within -800px must be included');
  assert.equal(nearKeys.has(keyByUrl.get('https://example.test/far-right.png')), false, 'distant off-right image stays deferred');
  assert.equal(nearKeys.has(keyByUrl.get('https://example.test/far-left.png')), false, 'distant off-left image stays deferred');
  obs.dispose();

  // 2. Verify container scroll op matching ownScrolls still bumps stream.scrollEpoch and invalidates nearStamp.
  const pngBytes = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==', 'base64');
  let containerScrolled = false;
  let drainStep = 0;
  const evalCalls = [];
  const connection = { isOpen: () => true, send: async () => ({}) };
  const protection = { unknown: false, targets: [], values: [] };
  const service = new MirrorService({
    generation: 1,
    protection,
    pageSize,
    scales: new Map([['t1', 1]]),
    viewport: () => ({ device_scale_factor: 1, css_width: 1280, css_height: 800 }),
    tabs: new Map([['t1', { tab_id: 't1', target_id: 'T', document_id: 'D', url: 'https://example.test/' }]]),
    browser: {
      connection,
      documentIdsByTarget: new Map([['T', 'D']]),
      sessionsByTarget: new Map([['T', 's1']]),
      responseBodies: { read: async (_w, url) => (url === 'https://example.test/far.png' ? pngBytes : null) },
    },
  });
  const v2 = service.v2;
  v2.askWheel = async () => false;
  v2.askWheelBackground = () => {};
  v2.syncScriptFonts = async () => {};
  v2.refreshFonts = async () => false;
  v2.tiles = async () => [];
  const world = { connection, sessionId: 's1', contextId: 1, ref: 'obs', frame: { id: 'T', loaderId: 'D', url: 'https://example.test/' } };
  const stream = v2.stream({ id: 'm1', scope: 'owner', audience: 'owner', tab_id: 't1', expires: Date.now() + 60000, policy: protection, releaseRender: async () => {}, initialDocument: 'D', density: 1 });
  service.streams.set('m1', stream);
  stream.world = world;
  stream.document_id = 'D';
  stream.policy = protection;
  stream.issued = 1;
  stream.acked = 1;
  stream.resetAt = 1;
  stream.layoutKey = v2.layoutKey('t1');
  stream.pageScroll = '[0,0]';
  stream.sentScroll = [0, 0];
  stream.header = {
    snapshot_complete: 'true', font_failures: '[]', scroll: '[0,0]', focused: 'null',
    focus_visible: 'false', selection: 'null', fragment: 'null', page_wheel: 'false', media_playing: 'false',
  };
  stream.resources.set('r1', { key: 'r1', kind: 'image', url: 'https://example.test/far.png', state: 'new', tries: 0, sent: false });
  stream.ownScrolls.set('n5', '[2200,0]');
  v2.evaluate = async (_w, expr) => {
    evalCalls.push(expr);
    if (expr.includes('.nearImages(')) return containerScrolled ? { near: [['r1', 300, 200]], all: ['r1'] } : { near: [], all: ['r1'] };
    if (expr.includes('.drain(')) {
      drainStep++;
      return { ops: [], sheets: [], resources: [], changed: [], scroll: [0, 0], snapshot_complete: true, focused: null, focus_visible: false, selection: null, fragment: null, loaded: 1 };
    }
    if (expr.includes('.waitDrain(')) {
      containerScrolled = true;
      return { ops: [{ op: 'scroll', id: 'n5', scroll: [2200, 0] }], sheets: [], resources: [], changed: [], scroll: [0, 0], snapshot_complete: true, focused: null, focus_visible: false, selection: null, fragment: null, loaded: 1 };
    }
    return null;
  };
  try {
    // First materialize caches nearStamp with r1 off-screen.
    const before = await v2.materialize(world, stream, null, 1);
    assert.equal(before.length, 0, 'far image initially deferred');
    assert.ok(stream.nearStamp, 'nearStamp cached');
    // Next credit long-polls, receives container scroll op (matching ownScrolls -> filtered out, pageScroll/issued/loadedCount unchanged!).
    const packet = await v2.build(stream, { subscription_id: 'm1', generation: 1, after_sequence: 1, wait_ms: 500 }, 'owner', undefined, Date.now() + 500, stream.hurry);
    assert.equal(packet.resources?.length, 1, 'container scroll must invalidate nearStamp and hydrate newly visible image');
    assert.equal(packet.resources[0].key, 'r1');
  } finally {
    service.clear();
    clearInterval(service.expiry);
  }
});

test('row 1106: hover move survives benign attrSequence churn while skipping identity-changed targets and preserving click/scroll refusal', async () => {
  const { MirrorService } = await import('./kernel-browser-mirror.mjs');
  const protection = { unknown: false, targets: [], values: [] };
  const connection = { isOpen: () => true, send: async () => ({}) };
  const tab = { tab_id: 't1', target_id: 'T', document_id: 'D', url: 'https://example.test/' };
  const service = new MirrorService({
    generation: 1,
    protection,
    pageSize,
    scales: new Map([['t1', 1]]),
    viewport: () => ({ device_scale_factor: 1, css_width: 1280, css_height: 800 }),
    tabs: new Map([['t1', tab]]),
    browser: { connection, documentIdsByTarget: new Map([['T', 'D']]), sessionsByTarget: new Map([['T', 's1']]) },
  });
  const v2 = service.v2;
  const world = { connection, sessionId: 's1', contextId: 1, ref: 'obs', frame: { id: 'T', loaderId: 'D', url: 'https://example.test/' } };
  const stream = v2.stream({ id: 'm1', scope: 'owner', audience: 'owner', tab_id: 't1', expires: Date.now() + 60000, policy: protection, releaseRender: async () => {}, initialDocument: 'D', density: 1 });
  service.streams.set('m1', stream);
  stream.world = world;
  stream.document_id = 'D';
  stream.policy = protection;
  stream.issued = 6;
  stream.resetAt = 1;
  stream.identity = new Map();
  v2.evaluate = async (_w, expr) => {
    if (expr.includes('.point(')) return { x: 240, y: 120, visible: true };
    return true;
  };
  try {
    // 1. Benign hover attr churn (style/class/aria-*) bumps attrSequence=6 while viewer's next move carries sequence=5.
    stream.attrSequence.set('n5', 6);
    const moved = await v2.resolveInput(stream, tab, { subscription_id: 'm1', sequence: 5, action: { kind: 'move', node_id: 'n5', x: 80, y: 20 } }, 'owner');
    assert.deepEqual(moved.input, { kind: 'move', x: 240, y: 120 }, 'benign attrSequence churn must not drop continuous hover move');

    // 2. Click still refuses a semantic attribute change (base: clickSequence, cosmetic churn excluded).
    stream.clickSequence.set('n5', 6);
    await assert.rejects(
      () => v2.resolveInput(stream, tab, { subscription_id: 'm1', sequence: 5, action: { kind: 'click', node_id: 'n5', x: 80, y: 20 } }, 'owner'),
      /changed mirror input target/,
      'click keeps strict semantic-attribute refusal'
    );

    // 3. Morphed/identity-changed target cleanly drops move (returns skip without throwing); scroll refuses it.
    stream.identity.set('n5', 6);
    await assert.rejects(
      () => v2.resolveInput(stream, tab, { subscription_id: 'm1', sequence: 5, action: { kind: 'scroll', node_id: 'n5', x: 80, y: 20, delta_x: 0, delta_y: 120 } }, 'owner'),
      /changed mirror input target/,
      'scroll keeps identity refusal'
    );
    const skipped = await v2.resolveInput(stream, tab, { subscription_id: 'm1', sequence: 5, action: { kind: 'move', node_id: 'n5', x: 80, y: 20 } }, 'owner');
    assert.equal(skipped.input, undefined, 'identity-changed target drops hover move silently');
    assert.equal(typeof skipped.perform, 'function');
  } finally {
    service.clear();
    clearInterval(service.expiry);
  }
});

test('cross-origin child iframe scroll_to records ownScrolls and suppresses matching echo while delivering programmatic scrolls', async () => {
  const { Mirror2 } = await import('./kernel-browser-mirror2.mjs');
  const { rebaseId } = await import('./kernel-browser-mirror2-frames.mjs');
  const childDocId = rebaseId('n1', 1);
  const childBoxId = rebaseId('n15', 1);
  let childScroll = [0, 0];
  let childBoxScroll = [0, 0];
  let childBoxDirty = false;
  const connection = { isOpen: () => true, send: async (_m, _p, sid) => ({ frameTree: { frame: { id: sid === 'S1' ? 'F1' : 'F0', loaderId: sid === 'S1' ? 'D2' : 'D1' } } }) };
  const host = {
    browser: { connection, documentIdsByTarget: new Map([['T', 'D1']]), sessionsByTarget: new Map([['T', 'S0']]) },
    tabs: new Map([['t', { tab_id: 't', target_id: 'T', document_id: 'D1' }]]),
    displayTarget: async () => ({ tab_id: 't', target_id: 'T', document_id: 'D1' }),
    mirrorTarget: async () => ({ tab_id: 't', target_id: 'T', document_id: 'D1' }),
    scales: new Map([['t', 1]]),
    protection: { mode: 'standard', revision: 1 },
    generation: 1,
    pageSize: () => ({ width: 1280, height: 800 }),
    layoutVersion: () => 1,
  };
  const streams = new Map();
  const mirror = new Mirror2({ host, streams, require: id => streams.get(id), assertWebTab: () => {} });
  const mainWorld = { ref: 'M', frame: { id: 'F0', loaderId: 'D1' }, connection, sessionId: 'S0' };
  const childWorld = { ref: 'M', frame: { id: 'F1', loaderId: 'D2' }, connection, sessionId: 'S1' };
  mirror.world = async () => mainWorld;
  mirror.encode = async (_s, packet) => packet;
  mirror.protectTargets = async () => {};
  mirror.askWheel = async () => false;
  mirror.askWheelBackground = () => {};
  mirror.tiles = async () => [];
  mirror.syncScriptFonts = async () => {};
  mirror.refreshFonts = async () => false;
  mirror.materialize = async () => [];
  const entry = { slot: 1, owner: 'n5', child: childWorld, loaderId: 'D2', hostSlot: 0, depth: 1, documentId: childDocId, scroll: '[0,0]', fragment: null, focus: { focused: null, focus_visible: false, selection: null }, playing: false, pendingSheets: [] };
  const stream = {
    id: 's', wire: 2, chain: Promise.resolve(), tab_id: 't', world: mainWorld, issued: 1, acked: 1, resetAt: 1, document_id: 'D1',
    policy: host.protection, fallback: null, resources: new Map(), attrSequence: new Map(), ownScrolls: new Map(),
    frames: new Map([['n5', entry]]), frameSlots: new Map([[1, entry]]), frameSlot: 1, tileKeys: '', hurry: 0,
    movedAt: 0, tilesAt: Date.now(), sentScroll: [0, 0], layoutKey: mirror.layoutKey('t'),
    header: { snapshot_complete: 'true', font_failures: '[]', scroll: '[0,0]', focused: 'null', focus_visible: 'false', selection: 'null', fragment: 'null', page_wheel: 'false', media_playing: 'false' },
  };
  streams.set('s', stream);
  const emptyMain = () => ({ ops: [], sheets: [], resources: [], changed: [], scroll: [0, 0], focused: null, focus_visible: false, selection: null, fragment: null, snapshot_complete: true, loaded: 0, media_playing: false });
  mirror.evaluate = async (world, expr) => {
    if (world === childWorld && expr.startsWith('M.scrollTo(')) {
      const req = JSON.parse(expr.slice('M.scrollTo('.length, -1));
      if (req.node_id === 'n1') { childScroll = [req.x, req.y]; return childScroll; }
      childBoxScroll = [req.x, req.y]; childBoxDirty = true; return childBoxScroll;
    }
    if (world === childWorld && expr.startsWith('M.drain(')) {
      const ops = childBoxDirty ? [{ op: 'scroll', id: 'n15', scroll: childBoxScroll }] : [];
      childBoxDirty = false;
      return { ops, sheets: [], resources: [], changed: [], scroll: childScroll, focused: null, focus_visible: false, selection: null, fragment: null, snapshot_complete: true, loaded: 0, media_playing: false };
    }
    if (world === mainWorld && expr.startsWith('M.waitDrain(')) {
      await new Promise(r => setTimeout(r, 20));
      return emptyMain();
    }
    if (world === mainWorld && expr.startsWith('M.drain(')) return emptyMain();
    return {};
  };

  // 1) Viewer scrolls cross-origin child document and nested container.
  const docAction = await mirror.resolveInput(stream, { tab_id: 't', target_id: 'T', document_id: 'D1' }, { subscription_id: 's', generation: 1, document_id: 'D1', sequence: 1, action: { kind: 'scroll_to', node_id: childDocId, x: 0, y: 240 } }, host.protection);
  await docAction.perform();
  const boxAction = await mirror.resolveInput(stream, { tab_id: 't', target_id: 'T', document_id: 'D1' }, { subscription_id: 's', generation: 1, document_id: 'D1', sequence: 1, action: { kind: 'scroll_to', node_id: childBoxId, x: 0, y: 120 } }, host.protection);
  await boxAction.perform();
  assert.equal(stream.ownScrolls.get(childDocId), '[0,240]', 'cross-origin child document scroll_to must record ownScrolls');
  assert.equal(stream.ownScrolls.get(childBoxId), '[0,120]', 'cross-origin child container scroll_to must record ownScrolls');

  // 2) Next delta must suppress both viewer-owned scroll echoes (0 scroll ops emitted).
  const packet1 = await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: stream.issued, wait_ms: 15 }, 'scope');
  assert.equal(stream.frames.size, 1, 'child frame must remain attached');
  assert.equal((packet1.ops ?? []).filter(op => op.op === 'scroll').length, 0, 'matching cross-origin child ownScrolls must not echo back');

  // 3) Programmatic child iframe scroll to a different position must be delivered and clear ownScrolls.
  childScroll = [0, 0];
  const packet2 = await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: stream.issued, wait_ms: 15 }, 'scope');
  assert.deepEqual((packet2.ops ?? []).filter(op => op.op === 'scroll'), [{ op: 'scroll', id: childDocId, scroll: [0, 0] }]);
  assert.equal(stream.ownScrolls.has(childDocId), false, 'emitted child scroll must clear ownScrolls');
});

test('observer emits same-origin child iframe document scrolls under the child document id using defaultView scrollX/scrollY', async () => {
  const vm = await import('node:vm');
  const { mirror2ObserverExpression } = await import('./kernel-browser-mirror2-observer.mjs');
  const makeListeners = () => {
    const map = new Map();
    return {
      addEventListener(type, fn) { (map.get(type) ?? map.set(type, []).get(type)).push(fn); },
      removeEventListener() {},
      dispatch(type, event) { for (const fn of map.get(type) ?? []) fn(event); },
    };
  };
  const makeEl = (tag, doc) => ({
    nodeType: 1, localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml', isConnected: true,
    childNodes: [], parentNode: null, ownerDocument: doc, shadowRoot: null, scrollLeft: 0, scrollTop: 0,
    attributes: [], getAttribute() { return null; }, hasAttribute() { return false; },
    getBoundingClientRect() { return { x: 0, y: 0, width: 400, height: 300, left: 0, top: 0, right: 400, bottom: 300 }; },
    matches() { return false; },
  });
  const mainDocListeners = makeListeners();
  const childDocListeners = makeListeners();
  const mainDoc = {
    nodeType: 9, compatMode: 'CSS1Compat', readyState: 'complete', title: 'main', baseURI: 'https://example.test/',
    location: { href: 'https://example.test/', hash: '' }, styleSheets: [], adoptedStyleSheets: [],
    fonts: { addEventListener() {}, removeEventListener() {}, [Symbol.iterator]: function* () {} },
    getElementsByTagName: () => [], getSelection: () => null,
    addEventListener: mainDocListeners.addEventListener, removeEventListener: mainDocListeners.removeEventListener,
  };
  const childDoc = {
    nodeType: 9, compatMode: 'BackCompat', readyState: 'complete', title: 'child', baseURI: 'https://example.test/child',
    location: { href: 'https://example.test/child', hash: '' }, styleSheets: [], adoptedStyleSheets: [],
    fonts: { addEventListener() {}, removeEventListener() {}, [Symbol.iterator]: function* () {} },
    getElementsByTagName: () => [], getSelection: () => null,
    addEventListener: childDocListeners.addEventListener, removeEventListener: childDocListeners.removeEventListener,
    dispatch: childDocListeners.dispatch,
  };
  const html = makeEl('html', mainDoc), body = makeEl('body', mainDoc), iframe = makeEl('iframe', mainDoc);
  const cHtml = makeEl('html', childDoc), cBody = makeEl('body', childDoc);
  html.parentNode = mainDoc; html.childNodes = [body]; body.parentNode = html; body.childNodes = [iframe]; iframe.parentNode = body;
  mainDoc.documentElement = html; mainDoc.body = body; mainDoc.childNodes = [html]; mainDoc.activeElement = body;
  cHtml.parentNode = childDoc; cHtml.childNodes = [cBody]; cBody.parentNode = cHtml;
  childDoc.documentElement = cHtml; childDoc.body = cBody; childDoc.childNodes = [cHtml]; childDoc.activeElement = cBody;
  const childWin = { document: childDoc, location: childDoc.location, scrollX: 0, scrollY: 0, addEventListener() {}, removeEventListener() {} };
  childDoc.defaultView = childWin;
  iframe.contentDocument = childDoc; iframe.contentWindow = childWin;
  const win = {
    document: mainDoc, location: mainDoc.location, scrollX: 0, scrollY: 0, innerWidth: 1280, innerHeight: 800,
    performance: { now: () => 1000, getEntriesByType: () => [] },
    getComputedStyle: () => ({ display: 'block', visibility: 'visible', content: 'none', fontFamily: 'sans-serif', fontWeight: '400', fontStyle: 'normal', fontStretch: '100%' }),
    addEventListener() {}, removeEventListener() {},
    MutationObserver: class { observe() {} disconnect() {} },
    PerformanceObserver: class { observe() {} disconnect() {} },
    AbortController, URL, TextEncoder, Map, Set, WeakMap, WeakSet, Promise, RegExp, Math, JSON, Object, Array, Number, String, Boolean, Error,
    setTimeout: () => 0, clearTimeout() {},
  };
  win.window = win; win.top = win; win.globalThis = win; mainDoc.defaultView = win;
  vm.runInNewContext(mirror2ObserverExpression(), win);
  const obs = win.__charioxMirror2.get('s1');
  const snap = obs.snapshot([]);
  const childDocRec = snap.nodes.find(n => n.kind === 'document' && n.parent !== null);
  assert.ok(childDocRec, 'child iframe document should be mirrored in snapshot');

  // Quirks-mode child iframe scrolls: cHtml.scrollTop stays 0 while childWin.scrollY moves to 360.
  childWin.scrollY = 360;
  childDoc.dispatch('scroll', { target: childDoc });
  const delta = obs.drain(false);
  assert.deepEqual(JSON.parse(JSON.stringify(delta.ops.filter(op => op.op === 'scroll'))), [{ op: 'scroll', id: childDocRec.id, scroll: [0, 360] }]);
  obs.dispose();
});

test('regionShape clips tile regions against enclosing overflow containers across DOM and Shadow DOM while respecting CSS containing blocks', async () => {
  const vm = await import('node:vm');
  const { mirror2ObserverExpression } = await import('./kernel-browser-mirror2-observer.mjs');
  class FakeMutationObserver { observe() {} disconnect() {} takeRecords() { return []; } }
  class FakePerformanceObserver { observe() {} disconnect() {} }
  const styles = new Map();
  const rects = new Map();
  const defaultStyle = {
    display: 'block', visibility: 'visible', opacity: '1', filter: 'none', transform: 'none',
    rotate: 'none', scale: 'none', perspective: 'none', contain: 'none', mixBlendMode: 'normal',
    contentVisibility: 'visible', fontFamily: 'sans-serif', position: 'static',
    overflowX: 'visible', overflowY: 'visible', paddingLeft: '0px', paddingTop: '0px', paddingRight: '0px', paddingBottom: '0px',
  };
  const mkEl = (tag, rect, style = {}, extra = {}) => {
    const el = {
      nodeType: 1, localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml',
      parentNode: null, parentElement: null, childNodes: [], isConnected: true, baseURI: 'https://example.test/',
      attributes: [], offsetWidth: rect.width, offsetHeight: rect.height,
      clientLeft: extra.clientLeft ?? 0, clientTop: extra.clientTop ?? 0,
      clientWidth: extra.clientWidth ?? rect.width, clientHeight: extra.clientHeight ?? rect.height,
      getAttribute: () => null, hasAttribute: () => false, matches: () => false,
      addEventListener() {}, removeEventListener() {},
      getBoundingClientRect: () => ({ ...rect, left: rect.x, top: rect.y, right: rect.x + rect.width, bottom: rect.y + rect.height }),
      getRootNode() { let r = this; while (r.parentNode) r = r.parentNode; return r; },
      ...extra,
    };
    rects.set(el, rect);
    styles.set(el, { ...defaultStyle, ...style });
    return el;
  };
  const append = (parent, child) => {
    parent.childNodes.push(child);
    child.parentNode = parent;
    child.parentElement = parent.nodeType === 1 ? parent : null;
  };
  const html = mkEl('html', { x: 0, y: 0, width: 1280, height: 800 });
  const body = mkEl('body', { x: 0, y: 0, width: 1280, height: 800 });
  // 1. Nested scroll container (#pane) clipping bottom 50px of a 320x120 canvas (1px border -> padding box y: 108..346).
  const pane = mkEl('div', { x: 20, y: 107, width: 400, height: 240 }, { overflowY: 'auto' }, { clientLeft: 1, clientTop: 1, clientWidth: 398, clientHeight: 238 });
  const cNested = mkEl('canvas', { x: 30, y: 277, width: 320, height: 120 });
  // 2. Shadow DOM scroll container clipping bottom 40px of a 320x120 canvas.
  const hostEl = mkEl('div', { x: 440, y: 107, width: 400, height: 240 });
  const shadowRoot = { nodeType: 11, host: hostEl, parentNode: null, childNodes: [], adoptedStyleSheets: [], styleSheets: [], addEventListener() {}, removeEventListener() {} };
  hostEl.shadowRoot = shadowRoot;
  const sbody = mkEl('div', { x: 440, y: 107, width: 400, height: 240 }, { overflowY: 'auto' }, { clientLeft: 1, clientTop: 1, clientWidth: 398, clientHeight: 238 });
  const cShadow = mkEl('canvas', { x: 450, y: 266, width: 320, height: 120 });
  // 3. Canvas fully scrolled outside its overflow container (still inside viewport!).
  const cOff = mkEl('canvas', { x: 30, y: 400, width: 320, height: 120 });
  // 4. position: absolute canvas inside static overflow:hidden wrapper -> must NOT be clipped by static wrapper.
  const absWrap = mkEl('div', { x: 20, y: 500, width: 100, height: 40 }, { overflowX: 'hidden', overflowY: 'hidden', position: 'static' }, { clientWidth: 100, clientHeight: 40 });
  const cAbs = mkEl('canvas', { x: 20, y: 500, width: 200, height: 90 }, { position: 'absolute' });
  // 5. position: fixed canvas inside overflow:hidden parent -> must NOT be clipped by ordinary overflow parent.
  const fixWrap = mkEl('div', { x: 20, y: 600, width: 100, height: 40 }, { overflowX: 'hidden', overflowY: 'hidden', position: 'relative' }, { clientWidth: 100, clientHeight: 40 });
  const cFix = mkEl('canvas', { x: 20, y: 600, width: 200, height: 90 }, { position: 'fixed' });
  // 6. Scaled ancestor (transform: scale(2)): 100x100 overflow:hidden container (2px border -> 96x96 padding box)
  //    has 200x200 viewport box -> padding box maps to [504, 504, 192, 192], NOT unscaled [502, 502, 96, 96].
  const scaleOuter = mkEl('div', { x: 500, y: 500, width: 200, height: 200 }, { transform: 'matrix(2, 0, 0, 2, 0, 0)' }, { offsetWidth: 100, offsetHeight: 100, clientWidth: 100, clientHeight: 100 });
  const scaleClip = mkEl('div', { x: 500, y: 500, width: 200, height: 200 }, { overflowX: 'hidden', overflowY: 'hidden' }, { offsetWidth: 100, offsetHeight: 100, clientLeft: 2, clientTop: 2, clientWidth: 96, clientHeight: 96 });
  const cScaled = mkEl('canvas', { x: 504, y: 504, width: 192, height: 240 }, {}, { offsetWidth: 96, offsetHeight: 120 });
  // 7. Rotated ancestor: skip unscaled axis-aligned intersection rather than mis-clipping rotated coordinates.
  const rotOuter = mkEl('div', { x: 800, y: 500, width: 140, height: 140 }, { transform: 'matrix(0.866, 0.5, -0.5, 0.866, 0, 0)' }, { offsetWidth: 100, offsetHeight: 100 });
  const rotClip = mkEl('div', { x: 800, y: 500, width: 140, height: 140 }, { overflowX: 'hidden', overflowY: 'hidden' }, { offsetWidth: 100, offsetHeight: 100, clientWidth: 100, clientHeight: 100 });
  const cRot = mkEl('canvas', { x: 800, y: 500, width: 140, height: 140 }, {}, { offsetWidth: 100, offsetHeight: 100 });

  append(html, body);
  append(body, pane); append(pane, cNested); append(pane, cOff);
  append(body, hostEl); append(shadowRoot, sbody); append(sbody, cShadow);
  append(body, absWrap); append(absWrap, cAbs);
  append(body, fixWrap); append(fixWrap, cFix);
  append(body, scaleOuter); append(scaleOuter, scaleClip); append(scaleClip, cScaled);
  append(body, rotOuter); append(rotOuter, rotClip); append(rotClip, cRot);

  const doc = {
    nodeType: 9, documentElement: html, body, childNodes: [html], title: 'T', readyState: 'complete',
    compatMode: 'CSS1Compat', baseURI: 'https://example.test/', location: { href: 'https://example.test/', hash: '' },
    fonts: { size: 0, [Symbol.iterator]: function* () {}, addEventListener() {} },
    styleSheets: [], adoptedStyleSheets: [], activeElement: body,
    getSelection: () => null, getElementsByTagName: () => [html, body],
    addEventListener() {}, removeEventListener() {},
  };
  html.parentNode = doc;
  for (const n of [html, body, pane, cNested, cOff, hostEl, shadowRoot, sbody, cShadow, absWrap, cAbs, fixWrap, cFix, scaleOuter, scaleClip, cScaled, rotOuter, rotClip, cRot]) n.ownerDocument = doc;
  class FakeDOMMatrixReadOnly {
    constructor(t) {
      const m = /^matrix\(([^)]+)\)$/.exec(String(t || ''));
      const [a = 1, b = 0, c = 0, d = 1] = m ? m[1].split(',').map(Number) : [];
      Object.assign(this, { is2D: true, a, b, c, d });
    }
  }
  const win = {
    document: doc, MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
    DOMMatrixReadOnly: FakeDOMMatrixReadOnly,
    AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
    devicePixelRatio: 1, innerWidth: 1280, innerHeight: 800, scrollX: 0, scrollY: 0,
    performance: { now: () => 1000 },
    getComputedStyle: el => styles.get(el) ?? defaultStyle,
    addEventListener() {}, removeEventListener() {}, URL,
    setTimeout: () => 1, clearTimeout() {},
  };
  const ctx = vm.createContext(win);
  vm.runInContext('window = globalThis; top = globalThis; document.defaultView = globalThis;', ctx);
  vm.runInContext(mirror2ObserverExpression(), ctx);
  const obs = ctx.__charioxMirror2.get('s-clip');
  obs.snapshot([]);

  const idOf = n => obs.idOfNode.call(n);
  const nestedShape = obs.regionShape(idOf(cNested));
  assert.deepEqual([...nestedShape.clip], [30, 277, 320, 69], 'nested overflow-y:auto container must clip bottom of canvas to container padding-box (108+238=346)');

  const shadowShape = obs.regionShape(idOf(cShadow));
  assert.deepEqual([...shadowShape.clip], [450, 266, 320, 80], 'Shadow DOM overflow-y:auto container must clip bottom of canvas to padding-box (108+238=346)');

  assert.throws(() => obs.regionShape(idOf(cOff)), /mirror2 region offscreen/, 'canvas scrolled completely past its overflow container must throw offscreen');

  const absShape = obs.regionShape(idOf(cAbs));
  assert.deepEqual([...absShape.clip], [20, 500, 200, 90], 'position:absolute canvas must not be clipped by a position:static overflow ancestor');

  const fixShape = obs.regionShape(idOf(cFix));
  assert.deepEqual([...fixShape.clip], [20, 600, 200, 90], 'position:fixed canvas must not be clipped by an ordinary overflow ancestor');

  const scaledShape = obs.regionShape(idOf(cScaled));
  assert.deepEqual([...scaledShape.clip], [504, 504, 192, 192], 'overflow container under scale(2) ancestor must map padding box to viewport coordinates (192x192, not 96x96)');

  const rotShape = obs.regionShape(idOf(cRot));
  assert.deepEqual([...rotShape.clip], [800, 500, 140, 140], 'overflow container under rotated ancestor must not apply unscaled axis-aligned clip');

  obs.dispose();
});

test('mirror2 observer regionBoxes skips visibility:hidden and opacity:0 regions including slotted and iframe ancestors and toggles cleanly', async () => {
  const vm = await import('node:vm');
  const { mirror2ObserverExpression } = await import('./kernel-browser-mirror2-observer.mjs');
  class FakeMutationObserver {
    observe() {}
    disconnect() {}
    takeRecords() { return []; }
  }
  class FakePerformanceObserver {
    observe() {}
    disconnect() {}
  }
  const HTML = 'http://www.w3.org/1999/xhtml';
  const styles = new Map();
  const rects = new Map();
  const baseStyle = {
    display: 'block', visibility: 'visible', opacity: '1', filter: 'none', transform: 'none',
    rotate: 'none', scale: 'none', mixBlendMode: 'normal', contentVisibility: 'visible',
    fontFamily: 'sans-serif', paddingLeft: '0px', paddingTop: '0px', paddingRight: '0px', paddingBottom: '0px',
  };
  const rect = (x, y, width, height) => ({ x, y, width, height, left: x, top: y, right: x + width, bottom: y + height });
  const makeEl = (tag, doc, attrs = {}) => {
    const el = {
      nodeType: 1, localName: tag, tagName: tag.toUpperCase(), namespaceURI: HTML, isConnected: true,
      ownerDocument: doc, parentNode: null, parentElement: null, childNodes: [],
      attributes: Object.entries(attrs).map(([name, value]) => ({ name, value })),
      getAttributeNames: () => Object.keys(attrs),
      getAttribute: k => attrs[k] ?? null, hasAttribute: k => k in attrs,
      getRootNode() { let cur = this; while (cur.parentNode) cur = cur.parentNode; return cur; },
      matches: () => false,
      getBoundingClientRect: () => rects.get(el) ?? rect(0, 0, 200, 120),
      clientLeft: 0, clientTop: 0,
      get clientWidth() { return (rects.get(el) ?? rect(0, 0, 200, 120)).width; },
      get clientHeight() { return (rects.get(el) ?? rect(0, 0, 200, 120)).height; },
      get offsetWidth() { return (rects.get(el) ?? rect(0, 0, 200, 120)).width; },
      get offsetHeight() { return (rects.get(el) ?? rect(0, 0, 200, 120)).height; },
      scrollLeft: 0, scrollTop: 0,
    };
    styles.set(el, { ...baseStyle });
    return el;
  };
  const append = (parent, child) => {
    child.parentNode = parent;
    child.parentElement = parent.nodeType === 1 ? parent : null;
    parent.childNodes.push(child);
    return child;
  };

  const doc = {
    nodeType: 9, childNodes: [], title: 'T', readyState: 'complete',
    compatMode: 'CSS1Compat', baseURI: 'https://example.test/', location: { href: 'https://example.test/', hash: '' },
    fonts: { size: 0, [Symbol.iterator]: function* () {}, addEventListener() {} },
    styleSheets: [], adoptedStyleSheets: [], activeElement: null,
    getSelection: () => null, getElementsByTagName: () => [],
    // Base coveredBy() hit-tests stacked regions; nothing stacks in this fixture.
    elementsFromPoint: () => [],
    addEventListener() {}, removeEventListener() {},
  };
  const html = makeEl('html', doc); html.parentNode = doc; doc.documentElement = html; doc.childNodes.push(html);
  const body = append(html, makeEl('body', doc)); doc.body = body; doc.activeElement = body;

  // 1. Visible canvas (control)
  const visibleCanvas = append(body, makeEl('canvas', doc, { id: 'vis', width: '200', height: '120' }));
  rects.set(visibleCanvas, rect(20, 20, 200, 120));

  // 2. Hidden canvas (Figma logo pattern: visibility: hidden; opacity: 0)
  const hiddenCanvas = append(body, makeEl('canvas', doc, { id: 'hid', width: '32', height: '48' }));
  rects.set(hiddenCanvas, rect(40, 12, 32, 48));
  styles.set(hiddenCanvas, { ...baseStyle, visibility: 'hidden', opacity: '0' });

  // 3. Canvas inside opacity:0 ancestor (faded-out carousel slide)
  const slideWrap = append(body, makeEl('div', doc, { id: 'slide' }));
  const slideCanvas = append(slideWrap, makeEl('canvas', doc, { id: 'slide-c', width: '200', height: '120' }));
  rects.set(slideCanvas, rect(240, 20, 200, 120));
  styles.set(slideWrap, { ...baseStyle, opacity: '0' });

  // 4. Visibility override: ancestor visibility:hidden, child canvas visibility:visible -> MUST stay admitted
  const visParent = append(body, makeEl('div', doc, { id: 'vp' }));
  styles.set(visParent, { ...baseStyle, visibility: 'hidden' });
  const overrideCanvas = append(visParent, makeEl('canvas', doc, { id: 'override-c', width: '160', height: '90' }));
  rects.set(overrideCanvas, rect(460, 20, 160, 90));

  // 5. Slotted canvas inside shadow ancestor with opacity: 0
  const shadowHost = append(body, makeEl('x-card', doc, { id: 'host' }));
  const shadowRoot = { nodeType: 11, host: shadowHost, ownerDocument: doc, childNodes: [], adoptedStyleSheets: [], addEventListener() {}, removeEventListener() {} };
  shadowHost.shadowRoot = shadowRoot;
  const shadowBox = append(shadowRoot, makeEl('div', doc));
  styles.set(shadowBox, { ...baseStyle, opacity: '0' });
  const slotEl = append(shadowBox, makeEl('slot', doc));
  const slottedCanvas = append(shadowHost, makeEl('canvas', doc, { id: 'slot-c', width: '140', height: '80' }));
  slottedCanvas.assignedSlot = slotEl;
  rects.set(slottedCanvas, rect(20, 180, 140, 80));

  // 6. Canvas inside a same-origin child iframe whose <iframe> owner has visibility: hidden
  const childDoc = {
    nodeType: 9, childNodes: [], title: 'Child', readyState: 'complete',
    compatMode: 'CSS1Compat', baseURI: 'https://example.test/child', location: { href: 'https://example.test/child', hash: '' },
    fonts: { size: 0, [Symbol.iterator]: function* () {}, addEventListener() {} },
    styleSheets: [], adoptedStyleSheets: [], activeElement: null,
    getSelection: () => null, getElementsByTagName: () => [],
    // Base coveredBy() hit-tests stacked regions; nothing stacks in this fixture.
    elementsFromPoint: () => [],
    addEventListener() {}, removeEventListener() {},
  };
  const childHtml = makeEl('html', childDoc); childHtml.parentNode = childDoc; childDoc.documentElement = childHtml; childDoc.childNodes.push(childHtml);
  const childBody = append(childHtml, makeEl('body', childDoc)); childDoc.body = childBody;
  const iframeCanvas = append(childBody, makeEl('canvas', childDoc, { id: 'frame-c', width: '120', height: '80' }));
  rects.set(iframeCanvas, rect(10, 10, 120, 80));
  const iframeEl = append(body, makeEl('iframe', doc, { id: 'subframe' }));
  iframeEl.contentDocument = childDoc;
  rects.set(iframeEl, rect(200, 180, 200, 140));
  styles.set(iframeEl, { ...baseStyle, visibility: 'hidden' });

  const win = {
    document: doc, MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
    AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
    devicePixelRatio: 1, innerWidth: 1280, innerHeight: 800, scrollX: 0, scrollY: 0,
    performance: { now: () => 1000 },
    getComputedStyle: el => styles.get(el) ?? baseStyle,
    addEventListener() {}, removeEventListener() {}, URL,
    setTimeout: () => 1, clearTimeout() {},
  };
  const childWin = {
    ...win, document: childDoc, innerWidth: 200, innerHeight: 140, frameElement: iframeEl, parent: null, top: null,
    getComputedStyle: el => styles.get(el) ?? baseStyle,
  };
  childWin.window = childWin; childDoc.defaultView = childWin; iframeEl.contentWindow = childWin;
  const ctx = vm.createContext(win);
  const realWin = vm.runInContext('this.window = this; this.top = this; this.globalThis = this; this', ctx);
  doc.defaultView = realWin;
  childWin.parent = realWin;
  childWin.top = realWin;

  vm.runInContext(mirror2ObserverExpression(), ctx);
  const obs = realWin.__charioxMirror2.get('s-invis');
  try {
    const snap = obs.snapshot([]);
    const idByDomId = new Map(snap.nodes.filter(n => n.attrs?.id).map(n => [n.attrs.id, n.id]));

    const initialIds = new Set(obs.regionBoxes().map(b => b.id));
    assert.ok(initialIds.has(idByDomId.get('vis')), 'visible canvas must be admitted');
    assert.ok(initialIds.has(idByDomId.get('override-c')), 'visibility:visible child inside visibility:hidden parent must remain admitted');
    assert.ok(!initialIds.has(idByDomId.get('hid')), 'visibility:hidden + opacity:0 canvas must be omitted from regionBoxes');
    assert.ok(!initialIds.has(idByDomId.get('slide-c')), 'canvas under opacity:0 ancestor must be omitted from regionBoxes');
    assert.ok(!initialIds.has(idByDomId.get('slot-c')), 'slotted canvas under opacity:0 shadow ancestor must be omitted from regionBoxes');
    assert.ok(!initialIds.has(idByDomId.get('frame-c')), 'canvas inside visibility:hidden iframe owner must be omitted from regionBoxes');

    // Dynamic transition: reveal hidden slide & iframe, fade out control canvas -> regionBoxes reflects live visibility
    styles.set(slideWrap, { ...baseStyle, opacity: '1' });
    styles.set(iframeEl, { ...baseStyle, visibility: 'visible' });
    styles.set(visibleCanvas, { ...baseStyle, opacity: '0' });
    const afterIds = new Set(obs.regionBoxes().map(b => b.id));
    assert.ok(afterIds.has(idByDomId.get('slide-c')), 'revealed slide canvas must be admitted');
    assert.ok(afterIds.has(idByDomId.get('frame-c')), 'revealed iframe canvas must be admitted');
    assert.ok(!afterIds.has(idByDomId.get('vis')), 'faded-out canvas must be omitted so its lease retires');
  } finally {
    obs.dispose();
  }
});

test('scroll_to arms scroll-settled opaque tile capture for below-the-fold canvases when tileKeys is empty', async () => {
  const policy = { targets: [] };
  const tab = { tab_id: 't', target_id: 'T', document_id: 'D1', url: 'https://example.test/' };
  const world = { ref: 'W', sessionId: 'S', documentId: 'D1', connection: { isOpen: () => true } };
  const host = {
    protection: policy, generation: 1, pageSize, scales: new Map([['t', 1]]),
    tabs: new Map([['t', tab]]), layoutRevisions: new Map(),
    browser: { connection: world.connection, documentIdsByTarget: new Map([['T', 'D1']]) },
    mirrorTarget: async () => tab,
  };
  const stream = {
    id: 's', scope: 'scope', tab_id: 't', issued: 1, acked: 1, resetAt: 1, document_id: 'D1', policy, fallback: null,
    header: {}, resources: new Map(), attrSequence: new Map(), ownScrolls: new Map(), frames: new Map(), frameSlots: new Map(), frameSlot: 0,
    tileKeys: '', tilesAt: Date.now(), tilesPending: false, hasOpaque: true, scrollTilesPending: false, movedAt: 0, inputAt: 0, chain: Promise.resolve(), world,
  };
  const mirror = new Mirror2({ host, require: () => stream, assertWebTab: () => {}, streams: new Map([['s', stream]]) });
  mirror.world = async () => world;
  let wakes = 0;
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('.wake()')) { wakes++; return true; }
    if (expr.includes('.scrollTo(')) return [0, 1200];
    if (expr.includes('.opaqueBoxes()')) return [{ id: 'n9', box: [41, 20, 289, 221], foreign: false }];
    if (expr.includes('.elementPixels(')) return { x: 0, y: 0, width: 289, height: 221, data_base64: 'iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAYAAABytg0kAAAAEklEQVR4nGP8z8DwnwEIGBgAAA/AAwH/a3cBAAAAAElFTkSuQmCC', opaque: true };
    return [];
  };
  mirror.frames = { opaqueBoxes: async () => [] };

  // 1. Viewer scrolls down to bring a below-the-fold <canvas> into view while tileKeys === '' and tilesAt is fresh.
  const resolved = await mirror.resolveInput(stream, tab, { subscription_id: 's', generation: 1, sequence: 1, action: { kind: 'scroll_to', node_id: null, x: 0, y: 1200 } }, 'scope');
  await resolved.perform();
  assert.equal(stream.scrollTilesPending, true, 'scroll_to on a document with opaque nodes arms scrollTilesPending');
  assert.ok(wakes >= 1, 'scroll_to wakes parked observer when opaque nodes exist');
  // Mid-scroll (before SETTLE_MS) does not capture yet.
  assert.equal(mirror.tilesDue(stream), false, 'scrollTilesPending waits until SETTLE_MS after scroll stops');

  // Once SETTLE_MS elapses (even while tilesAt < TILE_REFRESH_MS and recentInput is still active), tilesDue wakes and captures.
  stream.movedAt = Date.now() - 350;
  stream.inputAt = Date.now();
  assert.equal(mirror.tilesDue(stream), true, 'scrollTilesPending wakes tilesDue after SETTLE_MS even when tileKeys was empty and tilesAt is recent');
  const tiles = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.equal(tiles.length, 1, 'below-the-fold canvas still is captured immediately after scroll settles');
  assert.equal(tiles[0].node_id, 'n9');
  assert.equal(stream.scrollTilesPending, false, 'scrollTilesPending clears once captured');

  // 2. If another scroll arrives while tiles() is awaiting opaqueBoxes(), scrollTilesPending stays armed.
  stream.scrollTilesPending = true;
  stream.movedAt = Date.now() - 350;
  const origEval = mirror.evaluate;
  mirror.evaluate = async (w, expr) => {
    if (expr.includes('.opaqueBoxes()')) { stream.movedAt = Date.now(); return []; }
    return origEval(w, expr);
  };
  await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.equal(stream.scrollTilesPending, true, 'newer scroll during opaqueBoxes keeps scrollTilesPending armed');
  mirror.evaluate = origEval;
  stream.scrollTilesPending = false;

  // 3. A page with zero opaque nodes and zero child frames never arms scrollTilesPending.
  stream.hasOpaque = false;
  stream.tileKeys = '';
  const resolvedNoOpaque = await mirror.resolveInput(stream, tab, { subscription_id: 's', generation: 1, sequence: 1, action: { kind: 'scroll_to', node_id: null, x: 0, y: 1500 } }, 'scope');
  await resolvedNoOpaque.perform();
  assert.equal(stream.scrollTilesPending, false, 'non-opaque pages do not arm scrollTilesPending');
  stream.movedAt = Date.now() - 350;
  assert.equal(mirror.tilesDue(stream), false);
});

test('Row 1449: scroll_to and non-tile scroll do not trigger 24 ms inputTilesDue PNG storms during active scrolling while tile wheel and click still do', async () => {
  const policy = { targets: [] };
  const tab = { tab_id: 't', target_id: 'T', document_id: 'D1', url: 'https://example.test/' };
  const world = { ref: 'W', sessionId: 'S', documentId: 'D1', connection: { isOpen: () => true } };
  const host = {
    protection: policy, generation: 1, pageSize, scales: new Map([['t', 2]]),
    tabs: new Map([['t', tab]]), layoutRevisions: new Map(),
    browser: { connection: world.connection, documentIdsByTarget: new Map([['T', 'D1']]) },
    mirrorTarget: async () => tab,
  };
  const stream = {
    id: 's', scope: 'scope', tab_id: 't', issued: 1, acked: 1, resetAt: 1, document_id: 'D1', policy, fallback: null,
    header: {}, resources: new Map(), attrSequence: new Map(), ownScrolls: new Map(), frames: new Map(), frameSlots: new Map(), frameSlot: 0,
    regionRecords: new Map([['n4', { parent: 'n1', kind: 'tile', foreign: false, children: new Set() }], ['n5', { parent: 'n1', kind: 'element', foreign: false, children: new Set() }]]),
    tileKeys: 'n4', tilesAt: Date.now() - 2000, tilesPending: false, hasOpaque: true, scrollTilesPending: false,
    movedAt: 0, inputAt: 0, tilesDirtyAt: 0, tilesInputAt: 0, chain: Promise.resolve(), world,
  };
  const mirror = new Mirror2({ host, require: () => stream, assertWebTab: () => {}, streams: new Map([['s', stream]]) });
  mirror.world = async () => world;
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('.scrollTo(')) return [0, 300];
    if (expr.includes('.point(')) return { x: 40, y: 40, visible: true };
    if (expr.includes('.wake()')) return true;
    return null;
  };
  mirror.frames = { opaqueBoxes: async () => [] };

  // 1. Continuous scroll_to on a page with an unbacked <video>/<canvas> tile must NOT stamp tilesDirtyAt
  // or wake 24 ms inputTilesDue, and must defer periodic 1 Hz stills while scroll is actively moving (< SETTLE_MS).
  const scrollTo = await mirror.resolveInput(stream, tab, { subscription_id: 's', generation: 1, sequence: 1, action: { kind: 'scroll_to', node_id: null, x: 0, y: 300 } }, 'scope');
  await scrollTo.perform();
  assert.equal(stream.tilesDirtyAt, 0, 'scroll_to must not stamp tilesDirtyAt');
  assert.equal(mirror.inputTilesDue(stream), false, 'scroll_to must not trigger 24 ms inputTilesDue storm');
  assert.equal(stream.inputTileWakeTimer ?? null, null, 'scroll_to must not arm 24 ms inputTileWakeTimer');
  assert.equal(mirror.tilesDue(stream), false, 'active scroll (< SETTLE_MS) defers periodic 1 Hz still until scroll settles');

  // Once SETTLE_MS elapses after scrolling stops, scrollTilesDue wakes cleanly once.
  stream.movedAt = Date.now() - 200;
  assert.equal(mirror.scrollTilesDue(stream), true, 'scrollTilesDue wakes once SETTLE_MS elapses');
  assert.equal(mirror.tilesDue(stream), true, 'tilesDue wakes after scroll settles');
  stream.scrollTilesPending = false;

  // 2. Wheel scroll on a normal DOM container (non-tile) also does not stamp tilesDirtyAt.
  await mirror.resolveInput(stream, tab, { subscription_id: 's', generation: 1, sequence: 1, action: { kind: 'scroll', node_id: 'n5', x: 10, y: 10, delta_x: 0, delta_y: 120 } }, 'scope');
  assert.equal(stream.tilesDirtyAt, 0, 'DOM container scroll must not stamp tilesDirtyAt');

  // 3. Wheel scroll directly targeting an opaque tile (e.g. map/chart zoom) DOES stamp tilesDirtyAt.
  await mirror.resolveInput(stream, tab, { subscription_id: 's', generation: 1, sequence: 1, action: { kind: 'scroll', node_id: 'n4', x: 10, y: 10, delta_x: 0, delta_y: 120 } }, 'scope');
  assert.ok(stream.tilesDirtyAt > 0, 'wheel on an opaque tile still stamps tilesDirtyAt for prompt repaint');
  if (stream.inputTileWakeTimer) { clearTimeout(stream.inputTileWakeTimer); stream.inputTileWakeTimer = null; }

  // 4. Interactive click still stamps tilesDirtyAt as before (Row 1100).
  stream.tilesDirtyAt = 0;
  await mirror.resolveInput(stream, tab, { subscription_id: 's', generation: 1, sequence: 1, action: { kind: 'click', node_id: 'n4', x: 10, y: 10 } }, 'scope');
  assert.ok(stream.tilesDirtyAt > 0, 'click still stamps tilesDirtyAt');
  if (stream.inputTileWakeTimer) { clearTimeout(stream.inputTileWakeTimer); stream.inputTileWakeTimer = null; }
});

test('observer reports defaultView scrollX/scrollY for quirks-mode child iframe documents on snapshot and drain', async () => {
  const vm = await import('node:vm');
  const { mirror2ObserverExpression } = await import('./kernel-browser-mirror2-observer.mjs');
  class FakeMutationObserver { observe() {} disconnect() {} takeRecords() { return []; } }
  class FakePerformanceObserver { observe() {} disconnect() {} }
  const makeNode = (tag, parent, ownerDoc) => {
    const node = {
      nodeType: 1, tagName: tag.toUpperCase(), localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml',
      attributes: [], childNodes: [], children: [], parentNode: parent, ownerDocument: ownerDoc, isConnected: true,
      scrollLeft: 0, scrollTop: 0, scrollWidth: 640, scrollHeight: 420, clientWidth: 640, clientHeight: 420,
      offsetWidth: 640, offsetHeight: 420,
      getAttribute: () => null, hasAttribute: () => false,
      getBoundingClientRect: () => ({ left: 0, top: 0, width: 640, height: 420, right: 640, bottom: 420 }),
      matches: () => false, querySelectorAll: () => [],
    };
    if (parent) { parent.childNodes.push(node); parent.children.push(node); }
    return node;
  };
  const listeners = new Map();
  const childWin = { scrollX: 90, scrollY: 420, innerWidth: 640, innerHeight: 420, addEventListener() {}, removeEventListener() {} };
  const childDoc = {
    nodeType: 9, compatMode: 'BackCompat', readyState: 'complete', title: '', baseURI: 'https://example.test/child.html',
    location: { href: 'https://example.test/child.html', hash: '' }, styleSheets: [], adoptedStyleSheets: [],
    fonts: { addEventListener() {}, removeEventListener() {}, [Symbol.iterator]: function* () {} },
    defaultView: childWin, activeElement: null, getElementsByTagName: () => [childHtml, childBody], getSelection: () => null,
    addEventListener(type, fn) { (listeners.get(type) ?? listeners.set(type, []).get(type)).push(fn); },
    removeEventListener() {},
  };
  const childHtml = makeNode('html', null, childDoc);
  const childBody = makeNode('body', childHtml, childDoc);
  childDoc.documentElement = childHtml; childDoc.body = childBody; childDoc.childNodes = [childHtml];
  childDoc.scrollingElement = childBody;
  childHtml.parentNode = childDoc;
  childWin.document = childDoc;

  const doc = {
    nodeType: 9, compatMode: 'CSS1Compat', readyState: 'complete', title: 'host', baseURI: 'https://example.test/',
    location: { href: 'https://example.test/', hash: '' }, styleSheets: [], adoptedStyleSheets: [],
    fonts: { addEventListener() {}, removeEventListener() {}, [Symbol.iterator]: function* () {} },
    activeElement: null, getElementsByTagName: () => [html, body, iframe], addEventListener() {}, removeEventListener() {}, getSelection: () => null,
  };
  const html = makeNode('html', null, doc);
  const body = makeNode('body', html, doc);
  const iframe = makeNode('iframe', body, doc);
  iframe.contentDocument = childDoc;
  childWin.frameElement = iframe;
  doc.documentElement = html; doc.body = body; doc.childNodes = [html];
  html.parentNode = doc;

  const win = {
    document: doc, MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
    AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
    devicePixelRatio: 1, innerWidth: 1280, innerHeight: 800, scrollX: 0, scrollY: 0,
    performance: { now: () => 1000 },
    getComputedStyle: () => ({ display: 'block', visibility: 'visible', opacity: '1', filter: 'none', transform: 'none', rotate: 'none', scale: 'none', mixBlendMode: 'normal', contentVisibility: 'visible', fontFamily: 'sans-serif' }),
    addEventListener() {}, removeEventListener() {}, URL,
    setTimeout: () => 1, clearTimeout: () => {},
  };
  win.window = win; win.top = win; win.globalThis = win; doc.defaultView = win;
  childWin.getComputedStyle = win.getComputedStyle;
  vm.runInNewContext(mirror2ObserverExpression(), win);
  const obs = win.__charioxMirror2.get('s1');
  const snap = obs.snapshot([]);
  const childHtmlRec = snap.nodes.find(n => n.tag === 'html' && n.parent !== 'n1');
  assert.ok(childHtmlRec, 'child html record present');
  assert.deepEqual([...(childHtmlRec.scroll ?? [])], [90, 420], 'initial snapshot captures quirks-mode child iframe scroll from defaultView');

  // Scroll child iframe via window.scrollTo (documentElement.scrollTop stays 0 in quirks mode).
  childWin.scrollX = 120; childWin.scrollY = 600;
  for (const fn of listeners.get('scroll') ?? []) fn({ target: childDoc });
  const delta = obs.drain(false);
  // o#2304 (merged first): a child document's own scroll travels under the child document record's id, the id the
  // viewer's scroll_to names, so its echo is suppressed; the viewer scrolls that document's view either way.
  const childDocRec = snap.nodes.find(n => n.id === childHtmlRec.parent);
  assert.equal(childDocRec?.kind, 'document', 'child html sits under the child document record');
  const scrollOp = delta.ops.find(op => op.op === 'scroll' && op.id === childDocRec.id);
  assert.ok(scrollOp, 'scroll op emitted for quirks-mode child iframe');
  assert.deepEqual([...(scrollOp.scroll ?? [])], [120, 600], 'live drain captures quirks-mode child iframe scroll from defaultView');
  obs.dispose();
});

test('mirror2 observer mirrors open Shadow DOM selections and handles cross-shadow select() with mask protection', async () => {
  const vm = await import('node:vm');
  const { mirror2ObserverExpression } = await import('./kernel-browser-mirror2-observer.mjs');
  class FakeMutationObserver { observe() {} disconnect() {} takeRecords() { return []; } }
  class FakePerformanceObserver { observe() {} disconnect() {} }
  const makeNode = (nodeType, extra = {}) => ({
    nodeType, childNodes: [], isConnected: true, attributes: [],
    get firstChild() { return this.childNodes[0] ?? null; },
    get nextSibling() {
      const sibs = this.parentNode?.childNodes ?? [];
      const i = sibs.indexOf(this);
      return i >= 0 && i + 1 < sibs.length ? sibs[i + 1] : null;
    },
    getRootNode() { let cur = this; while (cur.parentNode) cur = cur.parentNode; return cur; },
    ...extra,
  });
  const makeEl = (tag, extra = {}) => makeNode(1, {
    localName: tag, tagName: tag.toUpperCase(), namespaceURI: 'http://www.w3.org/1999/xhtml',
    getAttribute: () => null, hasAttribute: () => false, matches: () => false,
    getBoundingClientRect: () => ({ x: 0, y: 0, left: 0, top: 0, right: 200, bottom: 40, width: 200, height: 40 }),
    getClientRects: () => [{ x: 0, y: 0, left: 0, top: 0, right: 200, bottom: 40, width: 200, height: 40 }],
    clientWidth: 200, clientHeight: 40, offsetWidth: 200, offsetHeight: 40,
    scrollLeft: 0, scrollTop: 0, scrollWidth: 200, scrollHeight: 40,
    ...extra,
  });
  const makeText = (data, parent) => {
    const t = makeNode(3, { data, length: data.length, parentNode: parent, parentElement: parent });
    parent.childNodes.push(t);
    return t;
  };
  const append = (parent, child) => { child.parentNode = parent; if (parent.nodeType === 1) child.parentElement = parent; parent.childNodes.push(child); return child; };

  const html = makeEl('html'), head = append(html, makeEl('head')), body = append(html, makeEl('body'));
  const lightDiv = append(body, makeEl('div'));
  const lightText = makeText('LIGHT', lightDiv);
  const maskEl = append(body, makeEl('input', { type: 'text', value: 'secret', validity: { customError: false } }));
  const host = append(body, makeEl('div'));
  const shadow = makeNode(11, { host, adoptedStyleSheets: [], styleSheets: [], addEventListener() {}, removeEventListener() {} });
  host.shadowRoot = shadow;
  const ed = append(shadow, makeEl('div', { isContentEditable: true, contentEditable: 'true' }));
  const shadowText = makeText('ALPHA BETA', ed);
  const plainSpan = append(shadow, makeEl('span', { isContentEditable: false }));
  const plainText = makeText('PLAIN', plainSpan);
  const afterDiv = append(body, makeEl('div'));
  const afterText = makeText('AFTER', afterDiv);

  const selectionState = {
    rangeCount: 1,
    isCollapsed: true,
    anchorNode: body,
    anchorOffset: 0,
    focusNode: body,
    focusOffset: 0,
    direction: 'forward',
    composed: null,
    lastApplied: null,
    getComposedRanges(opts) {
      return opts?.shadowRoots?.includes(shadow) && this.composed ? [this.composed] : [];
    },
    setBaseAndExtent(a, ao, b, bo) { this.lastApplied = [a, ao, b, bo]; },
  };
  const doc = {
    nodeType: 9, documentElement: html, head, body, childNodes: [html], title: 'T', readyState: 'complete',
    compatMode: 'CSS1Compat', baseURI: 'https://example.test/', location: { href: 'https://example.test/', hash: '' },
    fonts: { size: 0, [Symbol.iterator]: function* () {}, addEventListener() {} },
    styleSheets: [], adoptedStyleSheets: [], activeElement: body,
    getSelection: () => selectionState,
    createRange: () => {
      let sc = null, so = 0;
      return {
        setStart(n, o) { sc = n; so = o; },
        setEnd() {},
        collapse() {},
        compareBoundaryPoints(_how, other) {
          if (sc.getRootNode() !== other._sc.getRootNode()) throw new Error('WrongDocumentError');
          return 0;
        },
        intersectsNode() { return false; },
        get _sc() { return sc; },
        get _so() { return so; },
      };
    },
    getElementsByTagName: () => [html, head, body, lightDiv, maskEl, host, afterDiv],
    addEventListener() {}, removeEventListener() {},
  };
  html.parentNode = doc;
  for (const n of [html, head, body, lightDiv, lightText, maskEl, host, shadow, ed, shadowText, plainSpan, plainText, afterDiv, afterText]) n.ownerDocument = doc;
  const win = {
    document: doc, MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
    AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 }, Range: { START_TO_START: 0 },
    devicePixelRatio: 1, innerWidth: 1280, innerHeight: 800, scrollX: 0, scrollY: 0,
    performance: { now: () => 1000 },
    getComputedStyle: () => ({ display: 'block', visibility: 'visible', opacity: '1', filter: 'none', transform: 'none', rotate: 'none', scale: 'none', mixBlendMode: 'normal', contentVisibility: 'visible', fontFamily: 'sans-serif' }),
    addEventListener() {}, removeEventListener() {}, URL,
    setTimeout: () => 1, clearTimeout: () => {},
  };
  const ctx = vm.createContext(win);
  vm.runInContext('window = globalThis; top = globalThis; document.defaultView = globalThis;', ctx);
  vm.runInContext(mirror2ObserverExpression(), ctx);
  const obs = ctx.__charioxMirror2.get('s1');
  obs.protect.call(maskEl, null, 1);
  const snap = obs.snapshot([]);
  const idOf = text => snap.nodes.find(n => n.kind === 'text' && n.text === text)?.id;
  const lightId = idOf('LIGHT'), shadowId = idOf('ALPHA BETA'), plainId = idOf('PLAIN'), afterId = idOf('AFTER');
  assert.ok(snap.nodes.some(n => n.kind === 'mask'), 'protected input is mirrored as mask');
  assert.ok(lightId && shadowId && plainId && afterId);

  // 1. Forward non-collapsed selection inside open ShadowRoot
  selectionState.direction = 'forward';
  selectionState.composed = { startContainer: shadowText, startOffset: 6, endContainer: shadowText, endOffset: 10, collapsed: false };
  const s1 = obs.drain(false);
  assert.deepEqual({ ...s1.selection }, { anchor_id: shadowId, anchor_offset: 6, focus_id: shadowId, focus_offset: 10 });

  // 2. Backward selection inside open ShadowRoot preserves direction
  selectionState.direction = 'backward';
  selectionState.composed = { startContainer: shadowText, startOffset: 0, endContainer: shadowText, endOffset: 5, collapsed: false };
  const s2 = obs.drain(false);
  assert.deepEqual({ ...s2.selection }, { anchor_id: shadowId, anchor_offset: 5, focus_id: shadowId, focus_offset: 0 });

  // 3. Collapsed caret inside Shadow DOM contenteditable is mirrored; non-editable collapsed click is not
  selectionState.direction = 'forward';
  selectionState.composed = { startContainer: shadowText, startOffset: 3, endContainer: shadowText, endOffset: 3, collapsed: true };
  assert.deepEqual({ ...obs.drain(false).selection }, { anchor_id: shadowId, anchor_offset: 3, focus_id: shadowId, focus_offset: 3 });
  selectionState.composed = { startContainer: plainText, startOffset: 2, endContainer: plainText, endOffset: 2, collapsed: true };
  assert.equal(obs.drain(false).selection, null);

  // 4. Cross-shadow select() succeeds when no mask lies between endpoints (shadow -> after light text)
  assert.equal(obs.select({ anchor_id: shadowId, anchor_offset: 2, focus_id: afterId, focus_offset: 4 }), true);
  assert.deepEqual([...selectionState.lastApplied], [shadowText, 2, afterText, 4]);

  // 5. Cross-shadow select() STILL refuses when a protected mask lies between endpoints (light -> shadow across maskEl)
  assert.throws(
    () => obs.select({ anchor_id: lightId, anchor_offset: 0, focus_id: shadowId, focus_offset: 5 }),
    /mirror2 selection intersects protected content/,
  );
  // And in reverse order (shadow -> light across maskEl)
  assert.throws(
    () => obs.select({ anchor_id: shadowId, anchor_offset: 5, focus_id: lightId, focus_offset: 0 }),
    /mirror2 selection intersects protected content/,
  );
  obs.dispose();
});

test('MP-08/MP-11 mirror resolveInput maps detached stale_node to trusted stale_element_reference and skips detached hover moves', async () => {
  const { MirrorService } = await import('./kernel-browser-mirror.mjs');
  const { BrowserActionError } = await import('./browser-controller-actions.mjs');
  const { isTrustedStaleReferenceError } = await import('./browser-controller-cdp.mjs');
  let mode = 'stale';
  const connection = {
    isOpen: () => true,
    send: async (method, params) => {
      if (method === 'Runtime.evaluate') {
        if (params.expression.includes('.ancestry(')) return { result: { value: ['n1'] } };
        if (mode === 'stale') return { exceptionDetails: { exception: { description: 'Error: mirror2 stale node' } } };
        if (mode === 'invisible') return { exceptionDetails: { exception: { description: 'Error: mirror2 invisible node' } } };
        return { result: { value: { x: 20, y: 12, visible: true } } };
      }
      if (method === 'Page.getFrameTree') return { frameTree: { frame: { id: 'T', loaderId: 'D' } } };
      return {};
    },
  };
  const host = {
    generation: 1,
    protection: { unknown: false, targets: [], values: [] },
    pageSize,
    scales: new Map(),
    viewport: () => ({ device_scale_factor: 1, css_width: 1280, css_height: 800 }),
    browser: {
      connection,
      documentIdsByTarget: new Map([['T', 'D']]),
      sessionsByTarget: new Map([['T', 's1']]),
    },
  };
  const service = new MirrorService(host);
  const stream = service.v2.stream({
    id: 'm-stale', scope: 'owner', audience: 'owner', tab_id: 't1',
    expires: Date.now() + 60000, policy: host.protection,
    releaseRender: async () => {}, initialDocument: 'D', density: 1,
  });
  stream.document_id = 'D';
  stream.issued = 1;
  stream.resetAt = 1;
  stream.introduced = new Map([['n1', 1]]);
  stream.identity = new Map();
  stream.world = { connection, sessionId: 's1', contextId: 1, ref: 'obs', frame: { id: 'T', loaderId: 'D' } };
  stream.frameSlots.set(1, { slot: 1, owner: 'n9', hostSlot: 0, child: { connection, sessionId: 's1', contextId: 2, ref: 'obs', frame: { id: 'C', loaderId: 'DC' } } });
  service.streams.set('m-stale', stream);
  const tab = { tab_id: 't1', target_id: 'T', document_id: 'D' };
  const isStaleRef = error => error instanceof BrowserActionError && error.code === 'stale_element_reference' && isTrustedStaleReferenceError(error);
  try {
    // Detached node on click (top document and child frame) throws trusted stale_element_reference so viewer re-aims.
    await assert.rejects(
      service.v2.resolveInput(stream, tab, { subscription_id: 'm-stale', sequence: 1, action: { kind: 'click', node_id: 'n1', x: 5, y: 5 } }, 'owner'),
      isStaleRef,
      'top-doc detached click target must surface trusted stale_element_reference',
    );
    await assert.rejects(
      service.v2.resolveInput(stream, tab, { subscription_id: 'm-stale', sequence: 1, action: { kind: 'click', node_id: 'n1000000001', x: 5, y: 5 } }, 'owner'),
      isStaleRef,
      'child-frame detached click target must surface trusted stale_element_reference',
    );
    // Detached node on focus/set perform() also maps to trusted stale_element_reference.
    const focusResolved = await service.v2.resolveInput(stream, tab, { subscription_id: 'm-stale', sequence: 1, action: { kind: 'focus', node_id: 'n1' } }, 'owner');
    await assert.rejects(focusResolved.perform(), isStaleRef, 'detached focus target must surface trusted stale_element_reference');
    const setResolved = await service.v2.resolveInput(stream, tab, { subscription_id: 'm-stale', sequence: 1, action: { kind: 'set', node_id: 'n1', value: '5' } }, 'owner');
    await assert.rejects(setResolved.perform(), isStaleRef, 'detached set target must surface trusted stale_element_reference');
    // Detached node on hover move silently skips instead of failing with an input error.
    const movedTop = await service.v2.resolveInput(stream, tab, { subscription_id: 'm-stale', sequence: 1, action: { kind: 'move', node_id: 'n1', x: 5, y: 5 } }, 'owner');
    assert.equal(typeof movedTop.perform, 'function');
    assert.equal(movedTop.input, undefined, 'top-doc hover move on detached node must skip silently');
    const movedFrame = await service.v2.resolveInput(stream, tab, { subscription_id: 'm-stale', sequence: 1, action: { kind: 'move', node_id: 'n1000000001', x: 5, y: 5 } }, 'owner');
    assert.equal(movedFrame.input, undefined, 'child-frame hover move on detached node must skip silently');
    // Non-stale observer refusals (e.g. invisible_node) keep existing observation-unavailable refusal, never stale_element_reference.
    mode = 'invisible';
    await assert.rejects(
      service.v2.resolveInput(stream, tab, { subscription_id: 'm-stale', sequence: 1, action: { kind: 'click', node_id: 'n1', x: 5, y: 5 } }, 'owner'),
      error => !(error instanceof BrowserActionError) && error.mirrorReason === 'invisible_node',
      'invisible_node must remain an ordinary mirror observation refusal',
    );
  } finally {
    service.clear();
    clearInterval(service.expiry);
  }
});

test('Row 1320: font stacks re-scan timer keeps armed long poll parked when absent fonts are unchanged and wakes when absent fonts change', async () => {
  const vm = await import('node:vm');
  const { installMirror2, MIRROR2_FRAGMENT_BODY } = await import('./kernel-browser-mirror2-observer.mjs');
  const observers = [], timers = [];
  let now = 1000;
  let currentAbsent = [];
  class FakeMutationObserver { constructor(cb) { this.cb = cb; observers.push(this); } observe() {} disconnect() {} }
  class FakePerformanceObserver { observe() {} disconnect() {} }
  const mkEl = (tag, attrs = {}) => {
    const map = new Map(Object.entries(attrs));
    const el = {
      nodeType: 1, localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml',
      parentNode: null, childNodes: [], isConnected: true, baseURI: 'https://example.test/',
      attributes: [...map.entries()].map(([name, value]) => ({ name, value })),
      style: { cssText: '' },
      getAttribute: n => map.get(n) ?? null,
      hasAttribute: n => map.has(n),
      matches: () => false,
      addEventListener() {}, removeEventListener() {},
      getBoundingClientRect: () => ({ x: 0, y: 0, width: 100, height: 100, top: 0, left: 0, right: 100, bottom: 100 }),
    };
    return el;
  };
  const html = mkEl('html'), body = mkEl('body'), p = mkEl('p', { class: 'a' });
  html.childNodes.push(body); body.parentNode = html;
  body.childNodes.push(p); p.parentNode = body;
  const doc = {
    nodeType: 9, documentElement: html, body, childNodes: [html], title: 'Stacks Test', readyState: 'complete',
    compatMode: 'CSS1Compat', baseURI: 'https://example.test/', location: { href: 'https://example.test/', hash: '' },
    fonts: { size: 0, [Symbol.iterator]: function* () {}, addEventListener() {} },
    styleSheets: [], adoptedStyleSheets: [], activeElement: body,
    getAnimations: () => [], getSelection: () => null, getElementsByTagName: () => [html, body, p],
    addEventListener() {}, removeEventListener() {},
  };
  html.parentNode = doc; html.ownerDocument = doc; body.ownerDocument = doc; p.ownerDocument = doc;
  const win = {
    document: doc, MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
    AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
    devicePixelRatio: 1, innerWidth: 1280, innerHeight: 800, scrollX: 0, scrollY: 0,
    performance: { now: () => now },
    getComputedStyle: () => ({ display: 'block', visibility: 'visible', opacity: '1', filter: 'none', transform: 'none', rotate: 'none', scale: 'none', mixBlendMode: 'normal', contentVisibility: 'visible', fontFamily: 'sans-serif', getPropertyValue: () => '' }),
    addEventListener() {}, removeEventListener() {}, URL, TextEncoder,
    setTimeout: (fn, ms) => { const id = timers.length + 1; timers.push({ id, fn, ms, cleared: false }); return id; },
    clearTimeout: id => { const t = timers.find(x => x.id === id); if (t) t.cleared = true; },
  };
  win.window = win; win.top = win; win.globalThis = win; doc.defaultView = win;
  win.MIRROR2_FRAGMENT_BODY = MIRROR2_FRAGMENT_BODY;
  const runObserver = `(${installMirror2.toString()})(css => css, () => [], () => __getAbsent(), () => [])`;
  win.__getAbsent = () => [...currentAbsent];
  vm.runInNewContext(runObserver, win);
  const obs = win.__charioxMirror2.get('s-r1320');

  // 1. Initial snapshot defers absent-font scan and schedules the 400 ms stacks timer.
  obs.snapshot([], {});
  const stacksTimer1 = timers.find(t => t.ms === 400 && !t.cleared);
  assert.ok(stacksTimer1, 'snapshot schedules 400 ms stacks timer');

  // Arm waitDrain; when the 400 ms timer fires with unchanged absent fonts ([]), it must NOT wake waitDrain.
  let settled1 = false;
  const wait1 = obs.waitDrain(1500, false).then(d => { settled1 = true; return d; });
  now += 450;
  stacksTimer1.fn();
  await new Promise(setImmediate);
  assert.equal(settled1, false, 'unchanged absent fonts must not wake an armed long poll');

  // 2. A class mutation introducing a new absent font schedules another 400 ms stacks scan;
  // after draining the class mutation, the 400 ms scan DOES wake the armed long poll with the absent font op.
  observers[0].cb([{ type: 'attributes', target: p, attributeName: 'class' }]);
  const dMut = await wait1;
  assert.equal(settled1, true);
  assert.ok(dMut);

  currentAbsent = ['MissingFont1320'];
  const stacksTimer2 = timers.filter(t => t.ms === 400 && !t.cleared).at(-1);
  assert.ok(stacksTimer2, 'class mutation schedules 400 ms stacks timer');
  let settled2 = false;
  const wait2 = obs.waitDrain(1500, false).then(d => { settled2 = true; return d; });
  now += 450;
  stacksTimer2.fn();
  const dAbsent = await wait2;
  assert.equal(settled2, true, 'changed absent fonts must wake the armed long poll');
  const fontOp = dAbsent.ops.find(op => op.op === 'fonts');
  assert.deepEqual(fontOp?.absent, ['MissingFont1320']);

  // 3. Another class mutation with the SAME absent font list does NOT wake an armed long poll at 400 ms.
  observers[0].cb([{ type: 'attributes', target: p, attributeName: 'class' }]);
  obs.drain(false);
  const stacksTimer3 = timers.filter(t => t.ms === 400 && !t.cleared).at(-1);
  assert.ok(stacksTimer3);
  let settled3 = false;
  const wait3 = obs.waitDrain(1500, false).then(d => { settled3 = true; return d; });
  now += 450;
  stacksTimer3.fn();
  await new Promise(setImmediate);
  assert.equal(settled3, false, 'steady absent font list must not wake an armed long poll');

  // Clean up wait3 via dispose.
  obs.dispose();
  await wait3;
});

test('Row 1319: Mirror2 holds focus-only click deltas on both initial drain and long-poll wake, and skips hold on synchronous ops', async () => {
  const { inflateRawSync } = await import('node:zlib');
  const decode = p => p.encoding === 'deflate' ? JSON.parse(inflateRawSync(Buffer.from(p.packet_base64, 'base64')).toString('utf8')) : p;
  const policy = { targets: [] };
  const tab = { tab_id: 't', target_id: 'T', document_id: 'D1', url: 'https://example.test/' };
  const connection = { isOpen: () => true, send: async () => ({}) };
  const world = { connection, sessionId: 'S', ref: 'm', frame: { id: 'f0', loaderId: 'D1', url: tab.url }, cssFailed: false };
  const host = {
    protection: policy, generation: 1, pageSize: () => ({ width: 800, height: 600 }), scales: new Map([['t', 1]]),
    tabs: new Map([['t', tab]]),
    layoutRevisions: new Map(),
    browser: { connection, documentIdsByTarget: new Map([['T', 'D1']]), sessionsByTarget: new Map([['T', 'S']]), whenDocumentMoves: () => ({ promise: new Promise(() => {}), cancel() {} }) },
  };
  const stream = { id: 's', scope: 'scope', tab_id: 't', world };
  const mirror = new Mirror2({ host, require: () => stream, assertWebTab: () => {}, streams: new Map([['s', stream]]) });
  mirror.stream(stream);
  mirror.world = async () => world;
  mirror.syncScriptFonts = async () => {};
  mirror.refreshFonts = async () => {};
  mirror.askWheel = async () => false;
  mirror.askWheelBackground = () => {};
  mirror.tiles = async () => [];
  mirror.frames = { attach: async () => ({ records: [], ops: [], opaque: [] }), drain: async () => ({ ops: [], resources: [], changed: [] }), project: (_s, src) => src };

  const base = { ops: [], changed: [], resources: [], sheets: [], scroll: [0, 0], focused: null, selection: null, fragment: null, opaque: false, pressed: 0, loaded: 1 };
  const queue = [];
  const waitCalls = [];
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('.snapshot(')) {
      return { root: 'n1', nodes: [{ id: 'n1', parent: null, kind: 'document' }, { id: 'n2', parent: 'n1', kind: 'element', tag: 'button' }], ...base, snapshot_complete: true };
    }
    if (expr.includes('.waitDrain(')) {
      waitCalls.push(expr);
      return queue.shift() ?? base;
    }
    if (expr.includes('.drain(')) return queue.shift() ?? base;
    return false;
  };

  // Initial snapshot.
  const p1 = await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 0, wait_ms: 50 }, 'scope');
  assert.equal(p1.sequence, 1);

  // 1. Initial drain returns focus-only with pressed=25 -> holds via waitDrain(25) and merges overlay op into one packet.
  queue.push(
    { ...base, focused: 'n2', pressed: 25 },
    { ...base, focused: 'n2', ops: [{ op: 'attr', id: 'n2', name: 'aria-expanded', value: 'true' }], pressed: 0 },
  );
  waitCalls.length = 0;
  const p2 = decode(await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 200 }, 'scope'));
  assert.equal(p2.focused, 'n2');
  assert.equal(p2.ops.some(op => op.op === 'attr' && op.name === 'aria-expanded'), true);
  assert.equal(waitCalls.length, 1);
  assert.match(waitCalls[0], /\.waitDrain\(25\b/);

  // 2. Armed long-poll wakes with focus-only + pressed=22 -> finishes click hold with waitDrain(22) and merges overlay.
  queue.push(
    { ...base, focused: 'n2', pressed: 0 }, // initial drain: empty (focus unchanged) -> enters while long-poll
    { ...base, focused: 'n1', pressed: 22 }, // long-poll wake: focus moved during active click hold, no ops yet
    { ...base, focused: 'n1', ops: [{ op: 'text', id: 'n2', text: 'overlay' }], pressed: 0 }, // hold follow-up
  );
  waitCalls.length = 0;
  const p3 = decode(await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 2, wait_ms: 200 }, 'scope'));
  assert.equal(p3.focused, 'n1');
  assert.equal(p3.ops.some(op => op.op === 'text' && op.text === 'overlay'), true);
  assert.equal(waitCalls.length, 2);
  assert.match(waitCalls[1], /\.waitDrain\(22\b/);

  // 3. Synchronous click mutation (ops present) skips the hold with zero waitDrain calls.
  queue.push({ ...base, focused: 'n2', ops: [{ op: 'text', id: 'n2', text: 'sync' }], pressed: 0 });
  waitCalls.length = 0;
  const p4 = decode(await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 3, wait_ms: 200 }, 'scope'));
  assert.equal(p4.ops.some(op => op.op === 'text' && op.text === 'sync'), true);
  assert.equal(waitCalls.length, 0);

  // 4. An early non-op wake (e.g. press hold ending after click refreshed clickedAt) continues holding
  //    for the remaining pressed window so the 1-frame overlay still lands in the same packet.
  queue.push(
    { ...base, focused: 'n1', pressed: 12 }, // initial drain during pointerdown press hold
    { ...base, focused: 'n1', ops: [], pressed: 38 }, // early wake after click refreshed CLICK_HOLD_MS
    { ...base, focused: 'n1', ops: [{ op: 'children', id: 'n1', children: ['n2'], nodes: [] }], pressed: 0 }, // overlay lands
  );
  waitCalls.length = 0;
  const p5 = decode(await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 4, wait_ms: 200 }, 'scope'));
  assert.equal(p5.focused, 'n1');
  assert.equal(p5.ops.some(op => op.op === 'children'), true);
  assert.equal(waitCalls.length, 2);
  assert.match(waitCalls[0], /\.waitDrain\(12\b/);
  assert.match(waitCalls[1], /\.waitDrain\(38\b/);
});

test('MP-08/MP-10: materializeWorld orders on-screen nearImages ahead of off-screen buffer images while keeping fonts first', async () => {
  const { MirrorService } = await import('./kernel-browser-mirror.mjs');
  const host = {
    browser: { responseBodies: { read: async (_w, url) => Buffer.from(url.endsWith('.woff2') ? 'wOF2' + 'x'.repeat(48) : '\x89PNG\r\n\x1a\n' + 'y'.repeat(120), 'latin1') } },
    tabs: new Map([['t1', { tab_id: 't1', target_id: 'T1', document_id: 'D1' }]]),
  };
  const service = new MirrorService(host);
  const stream = {
    wire: 2, tab_id: 't1', document_id: 'D1', issued: 2, loadedCount: 1, movedAt: 0, pageScroll: '[0,2400]', scrollEpoch: 1, nearStamp: null,
    resources: new Map([
      ['r1', { key: 'r1', url: 'https://example.test/above1.png', kind: 'image', state: 'new', tries: 0, sent: false }],
      ['r2', { key: 'r2', url: 'https://example.test/above2.png', kind: 'image', state: 'new', tries: 0, sent: false }],
      ['r3', { key: 'r3', url: 'https://example.test/onscreen.png', kind: 'image', state: 'new', tries: 0, sent: false }],
      ['r4', { key: 'r4', url: 'https://example.test/face.woff2', kind: 'font', state: 'new', tries: 0, sent: false }],
    ]),
  };
  const world = { ref: 'obs', frame: { id: 'T1', loaderId: 'D1' } };
  // nearImages returns on-screen r3 first, then off-screen buffer r2, r1.
  service.v2.evaluate = async (_w, expr) => expr.includes('.nearImages(')
    ? { near: [['r3', 200, 150], ['r2', 200, 150], ['r1', 200, 150]], all: ['r1', 'r2', 'r3'] }
    : [];
  try {
    const out = await service.v2.materializeWorld(world, [...stream.resources.values()], 0, 1024 * 1024, stream);
    assert.deepEqual(out.map(r => r.key), ['r4', 'r3', 'r2', 'r1'], 'fonts stay first, followed by on-screen nearImages rank ahead of earlier-registered off-screen buffer images');
  } finally {
    service.clear();
    clearInterval(service.expiry);
  }
});

test('MP-08/MP-10 Row 1449: clamped root scroll_to keeps ownRootTarget while non-clamped refusal and immediate page scroll back to 0 propagate', async () => {
  const { MirrorService } = await import('./kernel-browser-mirror.mjs');
  let scrollResult = { pos: [0, 371], clamped: [true, true] };
  const connection = {
    isOpen: () => true,
    send: async (method, params) => {
      if (method === 'Runtime.evaluate' && params?.expression?.includes('.scrollTo(')) return { result: { value: scrollResult } };
      return { result: { value: null } };
    },
  };
  const host = {
    generation: 1,
    protection: { key: 'p', values: [] },
    scales: new Map([['t1', 1]]),
    browser: { connection, documentIdsByTarget: new Map([['T', 'D']]) },
    pageSize: () => ({ width: 768, height: 842 }),
  };
  const service = new MirrorService(host);
  const stream = service.v2.stream({ id: 'm-clamp', tab_id: 't1', scope: 'owner', audience: 'owner', generation: 1, expires: Date.now() + 60000, document_id: 'D', policy: host.protection, releaseRender: async () => {}, initialDocument: 'D', density: 1, sentScroll: [0, 0], header: { snapshot_complete: 'true', font_failures: '[]', scroll: '[0,0]', focused: 'null', focus_visible: 'false', selection: 'null', fragment: 'null', page_wheel: 'false', media_playing: 'false' } });
  stream.document_id = 'D'; stream.issued = 1; stream.resetAt = 1;
  stream.world = { connection, sessionId: 's1', contextId: 1, ref: 'obs', frame: { id: 'T', loaderId: 'D' } };
  service.streams.set('m-clamp', stream);
  const tab = { tab_id: 't1', target_id: 'T', document_id: 'D' };
  const baseSource = scroll => ({ ops: [], sheets: [], snapshot_complete: true, font_failures: [], scroll, focused: null, focus_visible: false, selection: null, fragment: null });
  try {
    // 1. Clamped root scroll_to (405.5 clamped to kernel maxY 371): records ownRootTarget [0, 405.5] and keeps emptyDom quiet at [0, 371].
    const clampedRun = await service.v2.resolveInput(stream, tab, { subscription_id: 'm-clamp', sequence: 1, action: { kind: 'scroll_to', node_id: null, x: 0, y: 405.5 } }, 'owner');
    await clampedRun.perform();
    assert.equal(stream.ownScrolls.get(null), '[0,371]');
    assert.deepEqual(stream.ownRootTarget, [0, 405.5]);
    assert.equal(service.v2.emptyDom(stream, baseSource([0, 371])), true, 'unchanged clamped own scroll must stay quiet');
    // Immediate page scroll back to [0, 0] BEFORE any packet was sent must still wake emptyDom!
    assert.equal(service.v2.emptyDom(stream, baseSource([0, 0])), false, 'page scroll back to [0, 0] away from ownScrolls must wake emptyDom');

    // 2. Non-clamped refusal (page scroll listener reset scrollY to 0 while maxY > 0): clamped=[true, false], so ownRootTarget is NOT set.
    scrollResult = { pos: [0, 0], clamped: [true, false] };
    const refusedRun = await service.v2.resolveInput(stream, tab, { subscription_id: 'm-clamp', sequence: 1, action: { kind: 'scroll_to', node_id: null, x: 0, y: 200 } }, 'owner');
    await refusedRun.perform();
    assert.equal(stream.ownScrolls.get(null), '[0,0]');
    assert.equal(stream.ownRootTarget, null, 'non-clamped page refusal must not override kernel scroll position');
  } finally {
    service.clear();
    clearInterval(service.expiry);
  }
});

test('row 1449: materialize prioritizes active loaded/loading fonts ahead of unloaded preloaded fonts and lets active fonts precede images while unloaded preloads yield', async () => {
  const { MirrorService } = await import('./kernel-browser-mirror.mjs');
  const protection = { unknown: false, targets: [], values: [] };
  const connection = { isOpen: () => true, send: async () => ({}) };
  const tab = { tab_id: 't1', target_id: 'T', document_id: 'D', url: 'https://example.test/' };
  const woff2 = Buffer.concat([Buffer.from('wOF2'), Buffer.alloc(150 * 1024, 0x41)]);
  const smallWoff2 = Buffer.concat([Buffer.from('wOF2'), Buffer.alloc(32 * 1024, 0x42)]);
  const png = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==', 'base64');
  const bodies = new Map([
    ['https://example.test/italic-unused.woff2', woff2],
    ['https://example.test/roman-loaded.woff2', smallWoff2],
    ['https://example.test/hero.png', png],
  ]);
  const service = new MirrorService({
    generation: 1,
    protection,
    tabs: new Map([['t1', tab]]),
    browser: {
      connection,
      documentIdsByTarget: new Map([['T', 'D']]),
      responseBodies: { read: async (_w, url) => bodies.get(url) ?? null },
    },
    pageSize: () => ({ width: 768, height: 842 }),
  });
  const v2 = service.v2;
  const world = { ref: 'globalThis.__m', connection, sessionId: 's1', frame: { id: 'F', loaderId: 'D', url: tab.url }, patience: () => 5000 };
  const stream = {
    tab_id: 't1', wire: 2, world, document_id: 'D', policy: protection, fallback: null,
    issued: 1, acked: 1, resetAt: 1, pageScroll: '[0,0]', sentScroll: [0, 0], movedAt: 0,
    resources: new Map(), attrSequence: new Map(), ownScrolls: new Map(), frames: new Map(),
    frameSlots: new Map(), frameSlot: 0, tileKeys: '', hurry: 0, header: {},
  };
  // Unloaded italic preload is registered FIRST (200 KB b64, fills budget); active loaded roman is registered SECOND.
  stream.resources.set('r1', { key: 'r1', kind: 'font', url: 'https://example.test/italic-unused.woff2', state: 'new', tries: 0, sent: false });
  stream.resources.set('r2', { key: 'r2', kind: 'font', url: 'https://example.test/roman-loaded.woff2', state: 'new', tries: 0, sent: false });
  stream.resources.set('r3', { key: 'r3', kind: 'image', url: 'https://example.test/hero.png', state: 'new', tries: 0, sent: false });
  const readOrder = [];
  v2.resourceBody = async (_w, url) => { readOrder.push(url); return bodies.get(url) ?? null; };
  v2.evaluate = async (_w, expr) => {
    if (expr.includes('.activeFontKeys()')) return { active: ['r2'] };
    if (expr.includes('.nearImages(')) return { near: [['r3', 100, 100]], all: ['r3'] };
    return null;
  };
  try {
    // 1) Font-only pass (fontsDue): active loaded font r2 must materialize strictly BEFORE unloaded preload r1.
    const fontPass = await v2.materialize(world, stream, 'font', 1);
    assert.equal(fontPass[0]?.key, 'r2', 'active loaded font must precede unloaded preloaded font');
    assert.equal(readOrder[0], 'https://example.test/roman-loaded.woff2', 'active font must be read/subsetted first');

    // 2) General pass (kind = null): active font first, then near image, then unloaded preloaded font.
    stream.resources.clear();
    stream.nearStamp = null;
    readOrder.length = 0;
    stream.resources.set('r1', { key: 'r1', kind: 'font', url: 'https://example.test/italic-unused.woff2', state: 'new', tries: 0, sent: false });
    stream.resources.set('r2', { key: 'r2', kind: 'font', url: 'https://example.test/roman-loaded.woff2', state: 'new', tries: 0, sent: false });
    stream.resources.set('r3', { key: 'r3', kind: 'image', url: 'https://example.test/hero.png', state: 'new', tries: 0, sent: false });
    const allPass = await v2.materialize(world, stream, null, 2);
    assert.deepEqual(allPass.map(r => r.key), ['r2', 'r3', 'r1'], 'active font -> visible image -> unloaded preloaded font');

    // 3) Fallback when activeFontKeys returns empty/unsupported: all fonts keep priority ahead of images.
    stream.resources.clear();
    stream.nearStamp = null;
    stream.resources.set('r1', { key: 'r1', kind: 'font', url: 'https://example.test/italic-unused.woff2', state: 'new', tries: 0, sent: false });
    stream.resources.set('r3', { key: 'r3', kind: 'image', url: 'https://example.test/hero.png', state: 'new', tries: 0, sent: false });
    v2.evaluate = async (_w, expr) => {
      if (expr.includes('.activeFontKeys()')) return { active: [] };
      if (expr.includes('.nearImages(')) return { near: [['r3', 100, 100]], all: ['r3'] };
      return null;
    };
    const fallbackPass = await v2.materialize(world, stream, null, 3);
    assert.deepEqual(fallbackPass.map(r => r.key), ['r1', 'r3'], 'empty activeFontKeys preserves fonts-before-images');
  } finally {
    service.clear();
    clearInterval(service.expiry);
  }
});

test('row 1449: sanitizeMirrorCss and observer activeFontKeys map @font-face rules (same-origin and cross-origin sheetKeys) to loaded/loading document.fonts faces', async () => {
  const vm = await import('node:vm');
  const { sanitizeMirrorCss, mirror2ObserverExpression } = await import('./kernel-browser-mirror2-observer.mjs');
  const seen = [];
  sanitizeMirrorCss(
    `@font-face { font-family: "BrandSans"; font-style: italic; font-weight: 400; src: url("/italic.woff2") format("woff2"); }
     @font-face { font-family: BrandSans; font-style: normal; font-weight: bold; unicode-range: U+0000-00FF, U+0131; src: url("/bold.woff2") format("woff2"); }
     .hero { background-image: url("/bg.png"); }`,
    'https://example.test/app.css',
    (value, base, kind, face) => { seen.push({ value, base, kind, face }); return `r${seen.length}`; },
  );
  assert.equal(seen.length, 3);
  assert.equal(seen[0].kind, 'font');
  assert.deepEqual(seen[0].face, { family: '"BrandSans"', style: 'italic', weight: '400', stretch: 'normal', unicodeRange: 'U+0-10FFFF' });
  assert.equal(seen[1].kind, 'font');
  assert.deepEqual(seen[1].face, { family: 'BrandSans', style: 'normal', weight: 'bold', stretch: 'normal', unicodeRange: 'U+0000-00FF, U+0131' });
  assert.equal(seen[2].kind, 'image');
  assert.equal(seen[2].face, undefined);

  // End-to-end observer activeFontKeys() check via mirror2ObserverExpression() + sheetKeys().
  class FakeObs { observe() {} disconnect() {} }
  const faces = [
    { family: 'BrandSans', style: 'italic', weight: 'normal', stretch: 'normal', unicodeRange: 'U+0-10FFFF', status: 'unloaded' },
    { family: 'BrandSans', style: 'normal', weight: '700', stretch: '100%', unicodeRange: 'U+0-FF, U+131', status: 'loaded' },
    { family: 'BrandMono', style: 'normal', weight: '400', stretch: 'normal', unicodeRange: 'U+0-10FFFF', status: 'loading' },
    { family: 'DeadFont', style: 'normal', weight: '400', stretch: 'normal', unicodeRange: 'U+0-10FFFF', status: 'error' },
  ];
  const doc = {
    nodeType: 9, readyState: 'complete', compatMode: 'CSS1Compat', baseURI: 'https://example.test/',
    location: { href: 'https://example.test/', hash: '' },
    fonts: { size: faces.length, [Symbol.iterator]: function* () { yield* faces; }, addEventListener() {} },
    styleSheets: [], adoptedStyleSheets: [], addEventListener() {}, removeEventListener() {},
  };
  const ctx = vm.createContext({
    document: doc, MutationObserver: FakeObs, PerformanceObserver: FakeObs, AbortController,
    Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 }, performance: { now: () => 1000 }, scrollX: 0, scrollY: 0,
    addEventListener() {}, removeEventListener() {}, URL, setTimeout: () => 1, clearTimeout: () => {},
  });
  vm.runInContext('window = globalThis; top = globalThis; document.defaultView = globalThis;', ctx);
  vm.runInContext(mirror2ObserverExpression(), ctx);
  const obs = ctx.__charioxMirror2.get('s-fonts');
  const [keys] = obs.sheetKeys([{
    urls: [
      ['/italic.woff2', 'https://example.test/', 'font', seen[0].face],
      ['/bold.woff2', 'https://example.test/', 'font', seen[1].face],
      ['/mono.woff2', 'https://example.test/', 'font', { family: '"BrandMono"', style: 'normal', weight: '400 400', stretch: '100% 100%', unicodeRange: 'U+0-10FFFF' }],
      ['/dead.woff2', 'https://example.test/', 'font', { family: 'DeadFont', style: 'normal', weight: 'normal', stretch: 'normal', unicodeRange: 'U+0-10FFFF' }],
    ],
    imageSets: '',
    values: [],
  }]);
  assert.deepEqual([...obs.activeFontKeys().active], [keys[1], keys[2]], 'activeFontKeys must return only loaded/loading faces and exclude unloaded preloads and error faces');
});

test('row 1449: continuous DOM animations without recent input must not starve tilesPending, 1 Hz tilesDue, or settled scrollTilesDue stills while interactive echoes still stay tile-free', async () => {
  const { MirrorService } = await import('./kernel-browser-mirror.mjs');
  const protection = { unknown: false, targets: [], values: [] };
  const connection = { isOpen: () => true, send: async () => ({}) };
  const tab = { tab_id: 't1', target_id: 'T', document_id: 'D', url: 'https://example.test/' };
  const service = new MirrorService({
    generation: 1,
    protection,
    pageSize: () => ({ width: 768, height: 842 }),
    scales: new Map([['t1', 1]]),
    viewport: () => ({ device_scale_factor: 1, css_width: 768, css_height: 842 }),
    tabs: new Map([['t1', tab]]),
    browser: { connection, documentIdsByTarget: new Map([['T', 'D']]), sessionsByTarget: new Map([['T', 's1']]) },
  });
  const v2 = service.v2;
  v2.askWheel = async () => false;
  v2.askWheelBackground = () => {};
  v2.syncScriptFonts = async () => {};
  v2.refreshFonts = async () => false;
  const world = { ref: 'obs', connection, sessionId: 's1', contextId: 1, frame: { id: 'T', loaderId: 'D', url: tab.url }, patience: () => 5000 };
  const stream = v2.stream({ id: 'm-anim', scope: 'owner', audience: 'owner', tab_id: 't1', expires: Date.now() + 60_000, policy: protection, releaseRender: async () => {}, initialDocument: 'D', density: 1 });
  service.streams.set('m-anim', stream);
  stream.world = world;
  stream.document_id = 'D';
  stream.policy = protection;
  stream.issued = 1;
  stream.acked = 1;
  stream.resetAt = 1;
  stream.layoutKey = v2.layoutKey('t1');
  stream.pageScroll = '[0,0]';
  stream.sentScroll = [0, 0];
  stream.movedAt = 0;
  stream.inputAt = 0;
  stream.tileKeys = 'n9';
  stream.tilesAt = 0;
  stream.tilesPending = true;
  stream.hasOpaque = true;
  stream.scrollTilesPending = false;
  stream.header = { snapshot_complete: 'true', font_failures: '[]', scroll: '[0,0]', focused: 'null', focus_visible: 'false', selection: 'null', fragment: 'null', page_wheel: 'false', media_playing: 'false' };
  let frame = 0;
  v2.evaluate = async (_w, expr) => {
    if (expr.includes('.drain(')) {
      frame++;
      return {
        ops: [{ op: 'attr', id: 'n594', name: 'style', value: `transform: translateX(-${frame}px);` }],
        sheets: [], resources: [], changed: [], scroll: [0, 0], snapshot_complete: true,
        focused: null, focus_visible: false, selection: null, fragment: null, loaded: 1, opaque: true,
      };
    }
    return null;
  };
  const tileCalls = [];
  v2.tiles = async (_w, _t, s, reset, still, _noOpaque, force) => {
    tileCalls.push({ reset, still, force });
    if (still) { s.tilesAt = Date.now(); s.tilesPending = false; s.scrollTilesPending = false; }
    return [];
  };
  try {
    // 1) Idle page with continuous 60 Hz marquee animation and deferred tilesPending: must capture still.
    await v2.build(stream, { subscription_id: 'm-anim', generation: 1, after_sequence: 1, wait_ms: 200 }, 'owner', undefined, Date.now() + 200, stream.hurry);
    assert.equal(tileCalls.at(-1)?.still, true, 'continuous DOM animation without recent input must not starve due/pending tile capture');
    assert.equal(tileCalls.at(-1)?.force, false);

    // 2) Immediately next animation frame (< TILE_REFRESH_MS, not scroll-settled): must NOT recapture.
    await v2.build(stream, { subscription_id: 'm-anim', generation: 1, after_sequence: 2, wait_ms: 200 }, 'owner', undefined, Date.now() + 200, stream.hurry);
    assert.equal(tileCalls.at(-1)?.still, false, 'fresh tilesAt must not re-capture on every animation frame');

    // 3) Scroll settled (scrollTilesPending + movedAt > SETTLE_MS) during continuous animation: must capture with force=true.
    stream.scrollTilesPending = true;
    stream.movedAt = Date.now() - 300;
    await v2.build(stream, { subscription_id: 'm-anim', generation: 1, after_sequence: 3, wait_ms: 200 }, 'owner', undefined, Date.now() + 200, stream.hurry);
    assert.equal(tileCalls.at(-1)?.still, true, 'settled scrollTilesPending must capture despite continuous DOM animation');
    assert.equal(tileCalls.at(-1)?.force, true, 'scrollTilesDue must pass force=true when tilesAt is recent');

    // 4) Interactive click/key echo (recentInput true + DOM change): must NOT capture tile on the echo packet.
    stream.inputAt = Date.now();
    stream.tilesAt = 0;
    stream.tilesPending = true;
    await v2.build(stream, { subscription_id: 'm-anim', generation: 1, after_sequence: 4, wait_ms: 200 }, 'owner', undefined, Date.now() + 200, stream.hurry);
    assert.equal(tileCalls.at(-1)?.still, false, 'interactive DOM echo during recentInput must stay tile-free');
  } finally {
    service.clear();
    clearInterval(service.expiry);
  }
});

test('Row 1449: active region video displays and 0x0 closed_shadow overlays do not starve unbacked Mirror2 stills via regionOverBudget', async () => {
  const { encodePng } = await import('./kernel-browser-pixels.mjs');
  const size = { width: 768, height: 842 };
  const shots = [];
  const host = {
    pageSize: () => size,
    scales: new Map([['tab', 1]]),
    chromium: { display: { active: true } },
    async screenshot(_tab, clip) {
      shots.push(clip);
      return { data_base64: encodePng(clip.width, clip.height, Buffer.alloc(clip.width * clip.height * 4, 200)) };
    },
  };
  const mirror = new Mirror2({ host });
  const active = new Set(['n227']);
  mirror.regions = { hasActiveDisplay: (_stream, id) => active.has(id) };
  mirror.frames = { opaqueBoxes: async () => [] };
  mirror.evaluate = async () => null;
  const world = { ref: 'world', connection: { send: async () => ({}) }, sessionId: 's' };
  const tab = { tab_id: 'tab' };

  // 1. datadoghq.com geometry: playing <video> (45%) with active display + overlapping 0x0 closed_shadow banner (44%)
  //    total 89% raw area, yet only the closed_shadow needs a still.
  mirror.opaqueBoxes = async () => [
    { id: 'n227', box: [24, 261, 720, 405] },
    { id: 'n671', box: [0, 0, 0, 0], ink: [5, 441, 758, 379] },
  ];
  const stream = { frames: new Map(), movedAt: 0, tilesAt: 0 };
  const tiles1 = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.equal(tiles1.length, 1, '0x0 closed_shadow banner receives its still even while an overlapping video has an active display');
  assert.equal(tiles1[0].node_id, 'n671');
  assert.deepEqual([tiles1[0].x, tiles1[0].y, tiles1[0].width, tiles1[0].height], [5, 441, 758, 379]);

  // 2. A 0x0 closed_shadow overlay larger than 60% of the viewport cannot open a region display, so it still gets a still.
  mirror.opaqueBoxes = async () => [{ id: 'n9', box: [0, 0, 0, 0], ink: [0, 0, 768, 700] }];
  const tiles2 = await mirror.tiles(world, tab, { frames: new Map(), movedAt: 0, tilesAt: 0 }, false, true, false, true);
  assert.equal(tiles2.length, 1, 'large 0x0 closed_shadow overlay still captures its ink still');
  assert.equal(tiles2[0].node_id, 'n9');

  // 3. Row 448 + Row 2961: an over-budget full-viewport <canvas> whose own pixels cannot be read never falls through
  //    to a whole-page Page.captureScreenshot (shots); its region video display carries its pixels.
  const shotsBefore3 = shots.length;
  mirror.opaqueBoxes = async () => [{ id: 'n10', box: [0, 0, 768, 842] }];
  const tiles3 = await mirror.tiles(world, tab, { frames: new Map(), movedAt: 0, tilesAt: 0 }, false, true, false, true);
  assert.equal(tiles3.length, 0, 'over-budget canvas with no own pixels must not emit a whole-page screenshot still');
  assert.equal(shots.length, shotsBefore3, 'no Page.captureScreenshot taken for over-budget display-eligible canvas');

  // 4. Once that full-viewport <canvas> has a presented live display, its still is skipped while a 0x0 closed_shadow overlay still gets its still.
  active.add('n10');
  const shotsBefore = shots.length;
  mirror.opaqueBoxes = async () => [
    { id: 'n10', box: [0, 0, 768, 842] },
    { id: 'n671', box: [0, 0, 0, 0], ink: [5, 441, 758, 379] },
  ];
  const tiles4 = await mirror.tiles(world, tab, { frames: new Map(), movedAt: 0, tilesAt: 0 }, false, true, false, true);
  assert.equal(tiles4.length, 1, '0x0 closed_shadow overlay still captures its still while the presented canvas skips stills');
  assert.equal(tiles4[0].node_id, 'n671');
  assert.equal(shots.length, shotsBefore + 1);
});

test('Row 1449: sanitizeMirrorCss prunes redundant legacy data: font fallbacks after unconditional woff2 data: sources while preserving tech(), local(), empty, non-woff2-first, and http fallbacks', async () => {
  const { sanitizeMirrorCss } = await import('./kernel-browser-mirror2-observer.mjs');
  const seen = [];
  const reg = (url, _base, kind) => { seen.push({ url, kind }); return `r${seen.length}`; };
  const woff2 = 'data:application/font-woff2;charset=utf-8;base64,d09GMgABAAAA';
  const woff1 = 'data:application/font-woff;charset=utf-8;base64,d09GRgABAAAA';
  const ttf = 'data:font/ttf;base64,AAEAAAALAIAA';
  const eot = 'data:application/vnd.ms-fontobject;base64,AAAAAQAA';

  // 1. Standard woff2 + woff1 + ttf data: list (CNBC / Tinypass pattern): only woff2 is registered, local() kept, !important preserved.
  seen.length = 0;
  const out1 = sanitizeMirrorCss(`
    @font-face {
      font-family: "Proxima Nova";
      src: local("Proxima Nova"), url("${woff2}") format("woff2"), url("${woff1}") format("woff"), url("${ttf}") format("truetype") !important;
      font-weight: 600;
    }
  `, 'https://buy.tinypass.com/', reg);
  assert.deepEqual(seen.map(s => s.url), [woff2], 'must skip legacy woff1/ttf data: fallbacks after unconditional woff2 data: source');
  assert.match(out1, /local\("Proxima Nova"\)/);
  assert.match(out1, /url\("mr:r1"\)\s*format\("woff2"\)\s*!important/);
  assert.doesNotMatch(out1, /format\("woff"\)|format\("truetype"\)/);

  // 2. Conditional tech(...) on woff2 MUST NOT prune later data: fallback.
  seen.length = 0;
  sanitizeMirrorCss(`
    @font-face {
      font-family: "VarFace";
      src: url("${woff2}") format("woff2") tech(variations), url("${woff1}") format("woff");
    }
  `, 'https://example.test/', reg);
  assert.deepEqual(seen.map(s => s.url), [woff2, woff1], 'tech(...) woff2 must preserve subsequent data: fallback');

  // 3. Empty dummy woff2 data: payload MUST NOT prune later data: fallback.
  seen.length = 0;
  sanitizeMirrorCss(`
    @font-face {
      font-family: "EmptyFirst";
      src: url("data:font/woff2;base64,") format("woff2"), url("${woff1}") format("woff");
    }
  `, 'https://example.test/', reg);
  assert.deepEqual(seen.map(s => s.url), ['data:font/woff2;base64,', woff1], 'empty woff2 data: payload must preserve fallback');

  // 4. Non-woff2-first ordering keeps earlier entry before woff2, and preserves https: fallbacks.
  seen.length = 0;
  sanitizeMirrorCss(`
    @font-face {
      font-family: "WoffFirst";
      src: url("${woff1}") format("woff"), url("${woff2}") format("woff2"), url("https://cdn.example/f.ttf") format("truetype"), url("${ttf}") format("truetype");
    }
  `, 'https://example.test/', reg);
  assert.deepEqual(seen.map(s => s.url), [woff1, woff2, 'https://cdn.example/f.ttf'], 'must preserve earlier entries and https: fallbacks while dropping later data: ttf');

  // 5. Bulletproof dual-src (@font-face with legacy data: EOT src followed by woff2 data: src): drops overridden legacy data: src.
  seen.length = 0;
  sanitizeMirrorCss(`
    @font-face {
      font-family: "Bulletproof";
      src: url("${eot}");
      src: url("${woff2}") format("woff2"), url("${woff1}") format("woff");
    }
  `, 'https://example.test/', reg);
  assert.deepEqual(seen.map(s => s.url), [woff2], 'overridden earlier data:-only src declaration must be dropped when later src has unconditional woff2 data:');
});

test('Row 1449: mirrorResourceType sniffs AVIF compatible/animated brands and transcodableImageType recognizes valid ICO/BMP headers', () => {
  const ftyp = (major, compat = [], size = null) => {
    const buf = Buffer.alloc(16 + compat.length * 4);
    buf.writeUInt32BE(size ?? buf.length, 0);
    buf.write(`ftyp${major}`, 4, 'ascii');
    compat.forEach((b, i) => buf.write(b, 16 + i * 4, 'ascii'));
    return buf;
  };
  assert.equal(mirrorResourceType(ftyp('avif'), 'image'), 'image/avif');
  assert.equal(mirrorResourceType(ftyp('avis'), 'image'), 'image/avif');
  assert.equal(mirrorResourceType(ftyp('mif1', ['mif1', 'avif']), 'image'), 'image/avif');
  assert.equal(mirrorResourceType(ftyp('mif1', ['mif1', 'avis']), 'image'), 'image/avif');
  assert.equal(mirrorResourceType(ftyp('mp42', ['isom', 'mp42']), 'image'), null);
  assert.equal(mirrorResourceType(ftyp('heic', ['mif1', 'heic']), 'image'), null);
  // Compatible brand past ftyp box size must not be mistaken for AVIF.
  assert.equal(mirrorResourceType(ftyp('mp42', ['isom', 'avif'], 20), 'image'), null);

  const ico = Buffer.alloc(22); ico.writeUInt16LE(1, 2); ico.writeUInt16LE(1, 4);
  const icoZero = Buffer.alloc(22); icoZero.writeUInt16LE(1, 2); icoZero.writeUInt16LE(0, 4);
  const bmp = Buffer.alloc(26); bmp.write('BM', 0, 'ascii');
  assert.equal(transcodableImageType(ico), 'image/x-icon');
  assert.equal(transcodableImageType(icoZero), null);
  assert.equal(transcodableImageType(ico.subarray(0, 10)), null);
  assert.equal(transcodableImageType(bmp), 'image/bmp');
  assert.equal(transcodableImageType(bmp.subarray(0, 10)), null);
});

test('MP-08/MP-10 Row 1449: navigation during Mirror2.world() setup maps to stale_document_reference and retries on the new document', async () => {
  const { MirrorService } = await import('./kernel-browser-mirror.mjs');
  const { BrowserActionError } = await import('./browser-controller-actions.mjs');
  // 1. Ordered navigation event already arrived during world() Runtime.evaluate probe -> zero Page.getFrameTree query, mirror.next() retries on D2.
  {
    let frameTreeQueries = 0;
    const docs = new Map([['T', 'D1']]);
    let currentFrame = { connection: null, sessionId: 's1', frame: { id: 'F1', loaderId: 'D1', url: 'https://a.test/redir' } };
    const connection = {
      isOpen: () => true,
      send: async (method, params) => {
        if (method === 'Page.getFrameTree') { frameTreeQueries++; return { frameTree: { frame: currentFrame.frame } }; }
        if (method === 'Runtime.evaluate' && params.uniqueContextId === 'u-d1') {
          docs.set('T', 'D2');
          currentFrame = { connection, sessionId: 's1', frame: { id: 'F1', loaderId: 'D2', url: 'https://a.test/dest' } };
          throw Object.assign(new Error('Runtime.evaluate: uniqueContextId not found'), { code: 'browser_cdp_command_failed' });
        }
        if (method === 'Runtime.evaluate' && params.uniqueContextId === 'u-d2') {
          return { result: { value: { ok: true, large: false } } };
        }
        return {};
      },
    };
    currentFrame.connection = connection;
    const browser = {
      connection,
      documentIdsByTarget: docs,
      sessionsByTarget: new Map([['T', 's1']]),
      currentPageFrame: () => currentFrame,
      ensureFocusWorld: async (_c, _s, _t, frame) => ({
        contextId: frame.loaderId === 'D1' ? 2 : 3,
        uniqueContextId: frame.loaderId === 'D1' ? 'u-d1' : 'u-d2',
      }),
    };
    const host = {
      generation: 1,
      protection: { unknown: false, values: [], targets: [] },
      tabs: new Map([['tab-1', { tab_id: 'tab-1', target_id: 'T', document_id: 'D1', url: 'https://a.test/redir' }]]),
      scales: new Map([['tab-1', 2]]),
      pageSize: () => ({ width: 768, height: 842 }),
      layoutRevision: () => 0,
      mirrorTarget: async () => ({ tab_id: 'tab-1', target_id: 'T', document_id: currentFrame.frame.loaderId, url: currentFrame.frame.url }),
      browser,
    };
    const service = new MirrorService(host);
    const stream = service.v2.stream({
      id: 'sub-world-retry', version: 2, tab_id: 'tab-1', scope: 'owner',
      expires: Date.now() + 60000, policy: null, releaseRender: async () => {}, initialDocument: 'D0', density: 2,
    });
    service.streams.set(stream.id, stream);
    service.v2.css = { watch: async () => {}, release() {} };
    service.v2.syncScriptFonts = async () => {};
    service.v2.protectTargets = async () => {};
    service.v2.prefetchSheets = () => {};
    service.v2.markClosedHosts = async () => false;
    service.v2.sheetOps = async () => [];
    service.v2.askWheel = async () => false;
    service.v2.tiles = async () => [];
    service.v2.frames = {
      attach: async () => ({ records: [], ops: [], opaque: [], sheetOps: [], resources: [] }),
      drain: async () => ({ ops: [], sheetOps: [], resources: [], changed: [] }),
      project: (_s, src) => src,
      hasPendingSheets: () => false,
    };
    service.v2.snapshotOnce = async (world) => ({
      root: 'n1', title: 'Dest', snapshot_complete: true, scroll: [0, 0],
      focused: null, focus_visible: false, selection: null, fragment: null,
      page_wheel: false, media_playing: false, font_failures: [], loaded: 0,
      nodes: [{ id: 'n1', parent: null, kind: 'element', tag: 'html', attrs: [] }], ops: [], sheets: [], resources: [],
      changed: [], full_pending: 0, doc: world.frame.loaderId,
    });
    try {
      const pkt = await service.v2.next(stream, { subscription_id: stream.id, generation: 1, after_sequence: 0, wait_ms: 500 }, 'owner');
      assert.equal(pkt.document_id, 'D2', 'credit must retry on D2 instead of rejecting with uniqueContextId not found');
      assert.equal(pkt.reset, true);
      assert.equal(pkt.fallback ?? null, null);
      assert.equal(frameTreeQueries, 0, 'ordered navigation event already proved retirement; no Page.getFrameTree query needed');
    } finally {
      service.clear();
      clearInterval(service.expiry);
    }
  }

  // 2. Navigation committed in Chrome ahead of ordered event -> assertCurrentDocument sees D2 and throws stale_document_reference.
  {
    const connection = {
      isOpen: () => true,
      send: async (method) => {
        if (method === 'Runtime.evaluate') throw Object.assign(new Error('Runtime.evaluate: uniqueContextId not found'), { code: 'browser_cdp_command_failed' });
        if (method === 'Page.getFrameTree') return { frameTree: { frame: { id: 'F1', loaderId: 'D2' } } };
        return {};
      },
    };
    const host = {
      browser: {
        connection,
        currentPageFrame: () => ({ connection, sessionId: 's1', frame: { id: 'F1', loaderId: 'D1' } }),
        ensureFocusWorld: async () => ({ contextId: 2, uniqueContextId: 'u-d1' }),
      },
    };
    const mirror = new Mirror2({ host });
    await assert.rejects(
      mirror.world({ target_id: 'T', document_id: 'D1' }, { id: 's' }),
      error => error instanceof BrowserActionError && error.code === 'stale_document_reference',
    );
  }

  // 3. Stale cached loaderId at world() entry throws stale_document_reference (with MP-11 message preserved).
  {
    const connection = { isOpen: () => true, send: async () => ({}) };
    const host = {
      browser: {
        connection,
        currentPageFrame: () => ({ connection, sessionId: 's1', frame: { id: 'F1', loaderId: 'D2' } }),
      },
    };
    const mirror = new Mirror2({ host });
    await assert.rejects(
      mirror.world({ target_id: 'T', document_id: 'D1' }, { id: 's' }),
      error => error instanceof BrowserActionError && error.code === 'stale_document_reference' && /MP-11: stale mirror document/.test(error.message),
    );
  }

  // 4. Busy timeout on same document propagates browser_cdp_timeout without querying Page.getFrameTree, and real non-nav error propagates unchanged.
  for (const kind of ['timeout', 'other']) {
    let frameTreeQueries = 0;
    const connection = {
      isOpen: () => true,
      send: async (method) => {
        if (method === 'Page.getFrameTree') { frameTreeQueries++; return { frameTree: { frame: { id: 'F1', loaderId: 'D1' } } }; }
        if (method === 'Runtime.evaluate') {
          throw Object.assign(new Error(kind === 'timeout' ? 'timed out' : 'internal failure'), { code: kind === 'timeout' ? 'browser_cdp_timeout' : 'browser_cdp_command_failed' });
        }
        return {};
      },
    };
    const host = {
      browser: {
        connection,
        documentIdsByTarget: new Map([['T', 'D1']]),
        sessionsByTarget: new Map([['T', 's1']]),
        currentPageFrame: () => ({ connection, sessionId: 's1', frame: { id: 'F1', loaderId: 'D1' } }),
        ensureFocusWorld: async () => ({ contextId: 2, uniqueContextId: 'u-d1' }),
      },
    };
    const mirror = new Mirror2({ host });
    await assert.rejects(
      mirror.world({ target_id: 'T', document_id: 'D1' }, { id: 's' }),
      error => !(error instanceof BrowserActionError) && error.code === (kind === 'timeout' ? 'browser_cdp_timeout' : 'browser_cdp_command_failed'),
    );
    assert.equal(frameTreeQueries, kind === 'timeout' ? 0 : 1);
  }
});

test('MP-08/MP-10/MP-11 Row 1449: MirrorFrames.regionBoxes skips detached/navigated child frames without breaking sibling frames while preserving live protectTargets errors', async () => {
  const { MirrorFrames } = await import('./kernel-browser-mirror2-frames.mjs');
  const topWorld = { ref: 'top', frame: { id: 'F0', loaderId: 'D0' } };
  const tab = { tab_id: 'tab-1', target_id: 'T', document_id: 'D0' };
  const policy = { unknown: false, targets: [], values: [] };

  // 1. Detached OOPIF (loaderId throws), mid-eval navigated child (evaluate throws then loaderId changes),
  //    nested child whose intermediate host disappears, plus a healthy sibling child frame.
  {
    const loaders = new Map([['F-nav', 'D-nav-1'], ['F-host', 'D-host-1'], ['F-nested', 'D-nested-1'], ['F-ok', 'D-ok']]);
    const deadChild = { slot: 1, owner: 'n2', hostSlot: 0, loaderId: 'D-dead', child: { ref: 'c1', frame: { id: 'F-dead' } } };
    const navChild = { slot: 2, owner: 'n3', hostSlot: 0, loaderId: 'D-nav-1', child: { ref: 'c2', frame: { id: 'F-nav' } } };
    const hostChild = { slot: 3, owner: 'n4', hostSlot: 0, loaderId: 'D-host-1', child: { ref: 'c3', frame: { id: 'F-host' } } };
    const nestedChild = { slot: 4, owner: 'n3000000009', hostSlot: 3, loaderId: 'D-nested-1', child: { ref: 'c4', frame: { id: 'F-nested' } } };
    const okChild = { slot: 5, owner: 'n5', hostSlot: 0, loaderId: 'D-ok', child: { ref: 'c5', frame: { id: 'F-ok' } } };
    const stream = {
      frames: new Map([
        ['n2', deadChild],
        ['n3', navChild],
        ['n4', hostChild],
        ['n3000000009', nestedChild],
        ['n5', okChild],
      ]),
      frameSlots: new Map([[1, deadChild], [2, navChild], [3, hostChild], [4, nestedChild], [5, okChild]]),
    };
    const frames = new MirrorFrames({
      parentWorld: () => topWorld,
      protectTargets: async () => {},
      evaluate: async (world, expr) => {
        if (expr.includes('.regionShape("n3")')) return { contentBox: [0, 0, 200, 150], clip: [0, 0, 200, 150], moved: false, distorted: false };
        if (expr.includes('.regionShape("n4")')) return { contentBox: [10, 10, 300, 200], clip: [10, 10, 300, 200], moved: false, distorted: false };
        if (expr.includes('.regionShape("n9")')) {
          // Intermediate host frame detaches and is forgotten while querying nested owner shape.
          loaders.delete('F-host');
          stream.frameSlots.delete(3);
          throw Object.assign(new Error('Runtime.evaluate: Cannot find context with specified id'), { code: 'browser_cdp_command_failed' });
        }
        if (expr.includes('.regionShape("n5")')) return { contentBox: [50, 40, 320, 180], clip: [50, 40, 320, 180], moved: false, distorted: false };
        if (world.ref === 'c2' && expr.includes('.regionBoxes()')) {
          loaders.set('F-nav', 'D-nav-2');
          throw Object.assign(new Error('Runtime.evaluate: uniqueContextId not found'), { code: 'browser_cdp_command_failed' });
        }
        if (world.ref === 'c3' && expr.includes('.regionBoxes()')) return [];
        if (world.ref === 'c5' && expr.includes('.regionBoxes()')) {
          return [{ id: 'n8', box: [0, 0, 320, 180], clip: [0, 0, 320, 180], distorted: false, media: true }];
        }
        throw new Error(`unexpected evaluate: ${world.ref} ${expr}`);
      },
    });
    frames.loaderId = async (child) => {
      if (child.frame.id === 'F-dead') throw Object.assign(new Error('Page.getFrameTree: Session with given id not found'), { code: 'browser_cdp_command_failed' });
      return loaders.get(child.frame.id) ?? null;
    };

    const boxes = await frames.regionBoxes(stream, topWorld, tab, policy);
    assert.equal(boxes.length, 1, 'healthy sibling iframe region box must survive detached/navigated sibling iframes');
    assert.equal(boxes[0].id, 'n5000000008');
    assert.deepEqual(boxes[0].box, [50, 40, 320, 180]);
    assert.equal(boxes[0].media, true);
  }

  // 2. Post-evaluate navigation of a parent child frame must NOT publish its boxes or stale placed entry to nested children.
  {
    let hostChecks = 0;
    const hostChild = { slot: 1, owner: 'n4', hostSlot: 0, loaderId: 'D-host-1', child: { ref: 'c1', frame: { id: 'F-host' } } };
    const nestedChild = { slot: 2, owner: 'n1000000009', hostSlot: 1, loaderId: 'D-nested-1', child: { ref: 'c2', frame: { id: 'F-nested' } } };
    const stream = {
      frames: new Map([['n4', hostChild], ['n1000000009', nestedChild]]),
      frameSlots: new Map([[1, hostChild], [2, nestedChild]]),
    };
    let nestedVisited = false;
    const frames = new MirrorFrames({
      parentWorld: () => topWorld,
      protectTargets: async () => {},
      evaluate: async (world, expr) => {
        if (world.ref === 'c2') nestedVisited = true;
        if (expr.includes('.regionShape(')) return { contentBox: [0, 0, 200, 150], clip: [0, 0, 200, 150], moved: false, distorted: false };
        return [{ id: 'n8', box: [0, 0, 100, 100], clip: [0, 0, 100, 100], distorted: false, media: true }];
      },
    });
    frames.loaderId = async (child) => {
      if (child.frame.id === 'F-host') return ++hostChecks === 1 ? 'D-host-1' : 'D-host-2';
      return 'D-nested-1';
    };
    const boxes = await frames.regionBoxes(stream, topWorld, tab, policy);
    assert.deepEqual(boxes, []);
    assert.equal(nestedVisited, false, 'nested child must not inherit stale placed coordinates from a navigated host child');
  }

  // 3. MP-11 security invariant: a live child frame whose protectTargets fails MUST still throw.
  {
    const liveChild = { slot: 1, owner: 'n5', hostSlot: 0, loaderId: 'D-live', child: { ref: 'c1', frame: { id: 'F-live' } } };
    const stream = { frames: new Map([['n5', liveChild]]), frameSlots: new Map([[1, liveChild]]) };
    const frames = new MirrorFrames({
      parentWorld: () => topWorld,
      protectTargets: async () => { throw new Error('MP-11: protected target unavailable'); },
      evaluate: async () => [],
    });
    frames.loaderId = async () => 'D-live';
    await assert.rejects(
      frames.regionBoxes(stream, topWorld, tab, policy),
      /MP-11: protected target unavailable/,
    );
  }
});

test('MP-08/MP-10 Row 1449: sanitizeMirrorCss strips @import without corrupting comments/strings/semicolon-URLs and rewrites :target/:defined after escaped colons', () => {
  const { resource } = keys();
  const base = 'https://example.test/';

  // 1. @import mention inside a CSS comment must NOT eat the closing */ or the following rule.
  const commentCss = sanitizeMirrorCss('/* do not use @import here */\n.hero { color: rgb(1, 2, 3); }', base, resource);
  assert.ok(!/@import/i.test(commentCss), 'residual @import must still be neutralized for viewer CSS validator');
  assert.match(commentCss, /\/\*[\s\S]*?\*\/\s*\.hero\s*\{\s*color:\s*rgb\(1,\s*2,\s*3\);\s*\}/, 'comment must stay closed and .hero rule intact');

  // 2. @import inside a quoted string must NOT delete the closing quote or corrupt later rules.
  const stringCss = sanitizeMirrorCss('.badge::after { content: "use @import for css"; color: green; } .next { display: grid; }', base, resource);
  assert.ok(!/@import/i.test(stringCss));
  assert.match(stringCss, /content:\s*"use @x-import for css";\s*color:\s*green;/, 'string quote and declaration must stay intact');
  assert.match(stringCss, /\.next\s*\{\s*display:\s*grid;\s*\}/);

  // 3. Real top-level @import with a semicolon inside its quoted URL string or comment must strip cleanly without leaving a dangling quote.
  const semiUrlCss = sanitizeMirrorCss('@import "https://cdn.test/a;b.css" layer(base); @import /* a;b */ "https://cdn.test/c.css"; .after { color: blue; }', base, resource);
  assert.ok(!/@import/i.test(semiUrlCss));
  assert.equal(semiUrlCss.trim(), '.after { color: blue; }');

  // 4. :target and :defined immediately after an escaped colon (\:) must be rewritten, while ::target and .d\\::target stay untouched.
  const pseudoCss = sanitizeMirrorCss('.icon\\::target { color: red; } .tag\\::defined { display: block; } .d\\\\::target { color: gray; } ::target { color: black; }', base, resource);
  assert.match(pseudoCss, /\.icon\\:\[chariox-target\]\s*\{\s*color:\s*red;\s*\}/, 'escaped colon followed by :target must rewrite');
  assert.match(pseudoCss, /\.tag\\::not\(\[chariox-undefined\]\)\s*\{\s*display:\s*block;\s*\}/, 'escaped colon followed by :defined must rewrite');
  assert.match(pseudoCss, /\.d\\\\::target\s*\{\s*color:\s*gray;\s*\}/, 'escaped backslash followed by ::target pseudo-element must stay untouched');
  assert.match(pseudoCss, /(?:^|\s)::target\s*\{\s*color:\s*black;\s*\}/, 'pseudo-element ::target must stay untouched');
});

test('Row 1449: delta-loaded large external stylesheets are pruned to fit one packet while reloading fresh bodies', async () => {
  const { MirrorService } = await import('./kernel-browser-mirror.mjs');
  const mkChunk = (activeClass, unusedPrefix) => {
    const unused = Array.from({ length: 1400 }, (_, i) => `.${unusedPrefix}_${i} { padding: ${i}px; margin: 1px; background-color: rgb(1, 2, 3); }\n`).join('');
    return `.${activeClass} { max-width: 468px; display: flex; }\n${unused}`;
  };
  const bodies = new Map([
    ['https://site.example/chunk-a.css', mkChunk('hero_a', 'ua')],
    ['https://site.example/chunk-b.css', mkChunk('hero_b', 'ub')],
    ['https://site.example/chunk-c.css', mkChunk('hero_c', 'uc')],
    ['https://site.example/chunk-d.css', mkChunk('hero_d', 'ud')],
  ]);
  const reads = [];
  const connection = { isOpen: () => true, send: async () => ({}), subscribe: () => () => {} };
  const host = {
    generation: 1,
    protection: { unknown: false, values: [], targets: [] },
    tabs: new Map([['t1', { tab_id: 't1', target_id: 'T', document_id: 'D', url: 'https://site.example/' }]]),
    scales: new Map([['t1', 2]]),
    pageSize: () => ({ width: 768, height: 842 }),
    viewport: () => ({ device_scale_factor: 2, css_width: 768, css_height: 842 }),
    browser: {
      connection,
      documentIdsByTarget: new Map([['T', 'D']]),
      sessionsByTarget: new Map([['T', 's1']]),
      responseBodies: {
        async read(_world, url) { reads.push(url); const text = bodies.get(url); return text ? Buffer.from(text, 'utf8') : null; },
      },
    },
  };
  const service = new MirrorService(host);
  const mirror = service.v2;
  const stream = mirror.stream({
    id: 'm-delta-sheets', scope: 'owner', audience: 'owner', tab_id: 't1',
    expires: Date.now() + 60000, policy: host.protection,
    releaseRender: async () => {}, initialDocument: 'D', density: 2,
  });
  service.streams.set('m-delta-sheets', stream);
  stream.document_id = 'D';
  stream.issued = 1;
  stream.acked = 1;
  stream.resetAt = 1;
  stream.header = {
    title: 'Site', url: 'https://site.example/', snapshot_complete: 'true', font_failures: '[]',
    scroll: '[0,0]', focused: 'null', focus_visible: 'false', selection: 'null', fragment: 'null',
    page_wheel: 'false', media_playing: 'false',
  };
  const world = {
    connection, sessionId: 's1', contextId: 1, ref: 'obs', quirks: false,
    frame: { id: 'T', loaderId: 'D', url: 'https://site.example/' },
    sheetSources: new Map([['https://site.example/chunk-a.css', '.stale_old_css { color: red; }\n']]),
  };
  stream.world = world;
  mirror.ensureWorld = async () => world;
  mirror.protectTargets = async () => {};
  mirror.syncScriptFonts = async () => {};
  mirror.askWheelBackground = () => {};
  mirror.frames = {
    attach: async () => ({ records: [], ops: [], sheetOps: [], resources: [], opaque: [] }),
    drain: async () => ({ ops: [], sheetOps: [], resources: [], changed: [] }),
    project: (_, s) => s,
    opaqueBoxes: async () => [],
    hasPendingSheets: () => false,
  };
  let drainCount = 0;
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('obs.drain')) {
      drainCount++;
      if (drainCount === 1) {
        return {
          title: 'Site',
          ops: [],
          sheets: [
            { id: 'n4', url: 'https://site.example/chunk-a.css', top: true },
            { id: 'n5', url: 'https://site.example/chunk-b.css', top: true },
            { id: 'n6', url: 'https://site.example/chunk-c.css', top: true },
            { id: 'n7', url: 'https://site.example/chunk-d.css', top: true },
          ],
          resources: [], changed: [], scroll: [0, 0], focused: null, focus_visible: false,
          selection: null, fragment: null, snapshot_complete: true, font_failures: [], opaque: false, loaded: 0,
        };
      }
      return {
        title: 'Site', ops: [], sheets: [], resources: [], changed: [], scroll: [0, 0], focused: null,
        focus_visible: false, selection: null, fragment: null, snapshot_complete: true, font_failures: [], opaque: false, loaded: 0,
      };
    }
    if (expr.includes('.sheetKeys(')) {
      const m = /\.sheetKeys\((.*)\)$/.exec(expr);
      return JSON.parse(m[1]).map(p => p.urls.map((_, i) => `r${i + 1}`));
    }
    if (expr.includes('.usedSelectors(')) {
      const m = /\.usedSelectors\(([^,]+),(.*)\)$/.exec(expr);
      const selectors = JSON.parse(m[2]);
      return selectors.map(s => /^\.hero_[abcd]$/.test(s) ? '1' : '0').join('');
    }
    if (expr.includes('const parse=text=>')) {
      const m = /\)\((\[[\s\S]*\])\)$/.exec(expr);
      return JSON.parse(m[1]).map(s => s.text);
    }
    if (expr.includes('.loadedCount()')) return 0;
    return {};
  };

  let deflateCtx = Buffer.alloc(0);
  const decodePacket = pkt => {
    if (pkt.reset) deflateCtx = Buffer.alloc(0);
    if (pkt.encoding !== 'deflate') return pkt;
    deflateCtx = Buffer.concat([deflateCtx, Buffer.from(pkt.packet_base64, 'base64')]);
    const out = inflateRawSync(deflateCtx, { finishFlush: zlib.Z_SYNC_FLUSH });
    return JSON.parse(out.subarray(out.length - pkt.packet_bytes).toString('utf8'));
  };
  const sheetTextOf = (pkt, op) => op.css ?? pkt.sheets?.[op.css_ref] ?? '';
  try {
    // Delta 1: all 4 large newly-loaded external stylesheets (>420 KB unpruned) must ship together pruned in packet 2.
    const raw2 = await mirror.packet(stream, { subscription_id: 'm-delta-sheets', generation: 1, after_sequence: 1, wait_ms: 0 }, 'owner', undefined, Date.now() + 5000);
    const pkt2 = decodePacket(raw2);
    const cssOps2 = (pkt2.ops ?? []).filter(op => op.op === 'css');
    assert.deepEqual(cssOps2.map(op => op.id), ['n4', 'n5', 'n6', 'n7'], 'all four delta-loaded stylesheets must arrive in the same packet without splitting across RTTs');
    assert.ok(cssOps2.every(op => { const t = sheetTextOf(pkt2, op); return t.includes('max-width: 468px') && t.length < 2048 && !t.includes('stale_old_css'); }), 'each pruned delta sheet keeps active rules, stays small, and reads fresh response bytes rather than stale world.sheetSources');
    assert.ok(reads.includes('https://site.example/chunk-a.css'), 'delta sheet read must fetch fresh response instead of reusing cached world.sheetSources');
    assert.deepEqual((stream.deferredSheets ?? []).map(op => op.id), ['n4', 'n5', 'n6', 'n7'], 'full unpruned copies must be queued on stream.deferredSheets for background backfill');

    // Quiet backfill packet delivers full unpruned sheets once viewer acks packet 2.
    stream.acked = raw2.sequence;
    const raw3 = await mirror.packet(stream, { subscription_id: 'm-delta-sheets', generation: 1, after_sequence: raw2.sequence, wait_ms: 0 }, 'owner', undefined, Date.now() + 5000);
    const pkt3 = decodePacket(raw3);
    const cssOps3 = (pkt3.ops ?? []).filter(op => op.op === 'css');
    assert.ok(cssOps3.length >= 1 && cssOps3.every(op => sheetTextOf(pkt3, op).length > 50_000), 'subsequent quiet packet backfills full unpruned CSS');

    // Top-document duplicate URLs on a delta share a single read/prune pass, while a shadow-root sheet (top: false) reads separately.
    reads.length = 0;
    const deduped = await mirror.sheetOps(world, [
      { id: 'n10', url: 'https://site.example/chunk-b.css', top: true },
      { id: 'n11', url: 'https://site.example/chunk-b.css', top: true },
      { id: 'n12', url: 'https://site.example/chunk-b.css', top: false },
    ], true, false);
    assert.equal(deduped.length, 3);
    assert.equal(reads.filter(u => u === 'https://site.example/chunk-b.css').length, 2, 'two top-doc links share one read; shadow-root link reads separately');

    // A pruned delta sheet that still overflows sheetsWithinBudget is upgraded to its full copy in deferredSheets without duplication.
    stream.deferredSheets = [];
    stream.acked = raw3.sequence;
    stream.inputAt = Date.now(); // shrinks packetBytes to INPUT_PACKET_BYTES (24 KB) so 2nd pruned sheet overflows
    const bigPruned = '.hero_a { color: blue; }\n' + '.hero_b { padding: 1px; }\n'.repeat(1200);
    bodies.set('https://site.example/chunk-over1.css', bigPruned + '.unused_1 { color: red; }\n'.repeat(200));
    bodies.set('https://site.example/chunk-over2.css', bigPruned + '.unused_2 { color: red; }\n'.repeat(200));
    const origEval = mirror.evaluate;
    mirror.evaluate = async (w, expr) => {
      if (expr.includes('obs.drain')) {
        return {
          title: 'Site', ops: [],
          sheets: [
            { id: 'n20', url: 'https://site.example/chunk-over1.css', top: true },
            { id: 'n21', url: 'https://site.example/chunk-over2.css', top: true },
          ],
          resources: [], changed: [], scroll: [0, 0], focused: null, focus_visible: false,
          selection: null, fragment: null, snapshot_complete: true, font_failures: [], opaque: false, loaded: 0,
        };
      }
      return origEval(w, expr);
    };
    const raw4 = await mirror.packet(stream, { subscription_id: 'm-delta-sheets', generation: 1, after_sequence: raw3.sequence, wait_ms: 0 }, 'owner', undefined, Date.now() + 5000);
    const pkt4 = decodePacket(raw4);
    assert.deepEqual((pkt4.ops ?? []).filter(op => op.op === 'css').map(op => op.id), ['n20']);
    const n21Deferred = (stream.deferredSheets ?? []).filter(op => op.id === 'n21');
    assert.equal(n21Deferred.length, 1, 'overflowing pruned delta sheet must appear once in deferredSheets');
    assert.ok(n21Deferred[0].css.includes('.unused_2'), 'overflowing deferred entry must be upgraded to the full unpruned sheet');
  } finally {
    service.clear();
    clearInterval(service.expiry);
  }
});

test('observer updates imageNodes on img morph, preserves dirty.attrs on img load, and re-evaluates sibling img on picture/source mutations', async () => {
  const vm = await import('node:vm');
  const { mirror2ObserverExpression } = await import('./kernel-browser-mirror2-observer.mjs');
  let moCallback = null;
  class FakeMutationObserver {
    constructor(cb) { moCallback = cb; }
    observe() {}
    disconnect() {}
    takeRecords() { return []; }
  }
  class FakePerformanceObserver { observe() {} disconnect() {} }
  const docListeners = new Map();
  const mkEl = (tag, attrs = {}) => {
    const map = new Map(Object.entries(attrs));
    const el = {
      nodeType: 1, localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml',
      parentNode: null, parentElement: null, childNodes: [],
      get children() { return this.childNodes.filter(c => c.nodeType === 1); },
      isConnected: true, baseURI: 'https://example.test/',
      get attributes() { return [...map.entries()].map(([name, value]) => ({ name, value })); },
      getAttribute: name => (map.has(name) ? map.get(name) : null),
      setAttribute: (name, value) => { map.set(name, String(value)); },
      hasAttribute: name => map.has(name),
      matches: () => false,
      addEventListener() {}, removeEventListener() {},
      getBoundingClientRect: () => ({ x: 0, y: 0, width: 100, height: 100, top: 0, left: 0, right: 100, bottom: 100 }),
      complete: true, naturalWidth: 100, naturalHeight: 100,
      get src() { return map.get('src') ?? ''; },
      get currentSrc() { return map.get('src') ?? ''; },
      referrerPolicy: '', crossOrigin: null,
    };
    return el;
  };
  const html = mkEl('html'), head = mkEl('head'), body = mkEl('body');
  html.childNodes.push(head, body); head.parentNode = head.parentElement = html; body.parentNode = body.parentElement = html;
  const picture = mkEl('picture', { id: 'pic' });
  const source = mkEl('source', { id: 'src1', srcset: 'https://example.test/p1.png 1x, https://example.test/p2.png 2x' });
  const pimg = mkEl('img', { id: 'pimg', src: 'https://example.test/p1.png' });
  picture.childNodes.push(source, pimg);
  source.parentNode = source.parentElement = picture;
  pimg.parentNode = pimg.parentElement = picture;

  const wrap = mkEl('div', { id: 'wrap' });
  const oldImg = mkEl('img', { id: 'mimg', src: 'https://example.test/old.png' });
  wrap.childNodes.push(oldImg); oldImg.parentNode = oldImg.parentElement = wrap;
  body.childNodes.push(picture, wrap);
  picture.parentNode = picture.parentElement = body;
  wrap.parentNode = wrap.parentElement = body;

  const all = [html, head, body, picture, source, pimg, wrap, oldImg];
  const doc = {
    nodeType: 9, documentElement: html, body, childNodes: [html], title: 'T', readyState: 'complete',
    compatMode: 'CSS1Compat', baseURI: 'https://example.test/', location: { href: 'https://example.test/', hash: '' },
    fonts: { size: 0, [Symbol.iterator]: function* () {}, addEventListener() {} },
    styleSheets: [], adoptedStyleSheets: [], activeElement: body,
    createElement: tag => mkEl(tag),
    getSelection: () => null, getElementsByTagName: () => all,
    addEventListener(type, fn) { if (!docListeners.has(type)) docListeners.set(type, []); docListeners.get(type).push(fn); },
    removeEventListener() {},
  };
  html.parentNode = doc;
  for (const n of all) n.ownerDocument = doc;
  const win = {
    document: doc, MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
    AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
    CSSStyleSheet: class { constructor() { this.cssRules = []; } replaceSync(t) { this.cssRules = [{ cssText: t }]; } },
    CSSLayerStatementRule: class {},
    devicePixelRatio: 1, innerWidth: 768, innerHeight: 842, scrollX: 0, scrollY: 0,
    performance: { now: () => 1000, getEntriesByType: () => [] },
    matchMedia: () => ({ matches: true }),
    getComputedStyle: () => ({ display: 'block', visibility: 'visible', opacity: '1', filter: 'none', transform: 'none', rotate: 'none', scale: 'none', mixBlendMode: 'normal', contentVisibility: 'visible', fontFamily: 'sans-serif' }),
    addEventListener() {}, removeEventListener() {}, URL,
    setTimeout: () => 1, clearTimeout() {},
  };
  win.window = win; win.top = win; win.globalThis = win; doc.defaultView = win;
  vm.runInNewContext(mirror2ObserverExpression('s1'), win);
  const obs = win.__charioxMirror2.get('s1');
  try {
    const snap = obs.snapshot([], { density: 2 });
    const pimgRec = snap.nodes.find(n => n.attrs?.id === 'pimg');
    const mimgRec = snap.nodes.find(n => n.attrs?.id === 'mimg');

    // 1. Mutating <source srcset> inside <picture> updates sibling <img> res/density even without an <img> load event.
    source.setAttribute('srcset', 'https://example.test/p1.png 1x, https://example.test/p3.png 3x');
    moCallback([{ type: 'attributes', target: source, attributeName: 'srcset' }]);
    const d1 = obs.drain();
    const res1 = d1.ops.find(o => o.op === 'res' && o.id === pimgRec.id);
    const den1 = d1.ops.find(o => o.op === 'attr' && o.id === pimgRec.id && o.name === 'chariox-density');
    assert.ok(res1 && res1.res !== pimgRec.res, 'mutating <source srcset> must emit updated res op for sibling <img>');
    assert.equal(den1?.value, '3', 'mutating <source srcset> must emit updated chariox-density for sibling <img>');

    // 2. Replacing <source> child inside <picture> re-evaluates sibling <img>.
    const source2 = mkEl('source', { id: 'src2', srcset: 'https://example.test/p1.png 1x, https://example.test/p4.png 4x' });
    source2.ownerDocument = doc; source2.parentNode = source2.parentElement = picture;
    source.isConnected = false;
    picture.childNodes = [source2, pimg];
    moCallback([{ type: 'childList', target: picture, removedNodes: [source], addedNodes: [source2] }]);
    const d2 = obs.drain();
    const den2 = d2.ops.find(o => o.op === 'attr' && o.id === pimgRec.id && o.name === 'chariox-density');
    assert.equal(den2?.value, '4', 'replacing <source> in <picture> must re-evaluate sibling <img>');

    // 3. Morphing <img> updates imageNodes so loaded() tracks the live morphed <img> rather than detached oldImg.
    const newImg = mkEl('img', { id: 'mimg', src: 'https://example.test/morphed.png' });
    newImg.ownerDocument = doc; newImg.parentNode = newImg.parentElement = wrap;
    oldImg.isConnected = false;
    wrap.childNodes = [newImg];
    moCallback([{ type: 'childList', target: wrap, removedNodes: [oldImg], addedNodes: [newImg] }]);
    const d3 = obs.drain();
    const morphedRes = d3.ops.find(o => o.op === 'res' && o.id === mimgRec.id)?.res;
    assert.ok(morphedRes, 'morphed <img> must emit a res op');
    assert.ok(obs.loaded().includes(morphedRes), 'obs.loaded() must include morphed <img> resource key via updated imageNodes');

    // 4. Capture-phase load event on <img> must merge 'src' into dirty.attrs without clobbering queued attributes.
    // Trigger an attribute mutation and a load event before drain.
    newImg.setAttribute('class', 'loaded');
    for (const fn of docListeners.get('load') ?? []) fn({ target: newImg });
    moCallback([{ type: 'attributes', target: newImg, attributeName: 'class' }]);
    const d4 = obs.drain();
    assert.ok(d4.ops.some(o => o.op === 'attr' && o.id === mimgRec.id && o.name === 'class' && o.value === 'loaded'), 'load event on <img> must not clobber dirty.attrs');
  } finally {
    obs.dispose();
  }
});

test('tiles() preserves already-captured elementPixels stills when a shot clips empty and skips screenshot when budget is exhausted', async () => {
  const { MirrorService } = await import('./kernel-browser-mirror.mjs');
  let screenshotCalls = 0;
  let elemPng = 'AAAA'.repeat(20);
  const boxes = [
    { id: 'n1', box: [0, 0, 100, 100], distorted: false },
    { id: 'n2', box: [2000, 2000, 100, 100], foreign: true },
  ];
  const connection = {
    async send(method, params) {
      if (method === 'Runtime.evaluate') {
        const expr = params.expression;
        if (expr.includes('.opaqueBoxes()')) return { result: { value: boxes } };
        if (expr.includes('.coveredBy(')) return { result: { value: {} } };
        if (expr.includes('.elementPixels(')) return { result: { value: { x: 0, y: 0, width: 100, height: 100, data_base64: elemPng, opaque: true } } };
      }
      return { result: { value: null } };
    },
  };
  const host = {
    protection: {},
    pageSize: () => ({ width: 800, height: 600 }),
    scales: new Map([['t1', 1]]),
    screenshot: async () => { screenshotCalls++; return { data_base64: '' }; },
    browser: { connection, documentIdsByTarget: new Map([['T', 'D']]), sessionsByTarget: new Map([['T', 's1']]) },
  };
  const service = new MirrorService(host);
  const stream = service.v2.stream({
    id: 'm-tiles', scope: 'owner', audience: 'owner', tab_id: 't1',
    expires: Date.now() + 60000, policy: host.protection,
    releaseRender: async () => {}, initialDocument: 'D', density: 1,
  });
  const world = { connection, sessionId: 's1', contextId: 1, ref: 'obs', frame: { id: 'T', loaderId: 'D' } };
  const tab = { tab_id: 't1', target_id: 'T', document_id: 'D' };
  try {
    // 1. Off-screen shot n2 clips to empty (x1 <= x0): already-captured n1 still must still be returned.
    const out1 = await service.v2.tiles(world, tab, stream, true, true);
    assert.equal(out1.length, 1, 'tiles() must return already-captured elementPixels stills when shots clip empty');
    assert.equal(out1[0].node_id, 'n1');
    assert.equal(screenshotCalls, 0);

    // 2. When elementPixels fills STILL_PACKET_BYTES (budget <= 0), skip viewport screenshot for on-screen shots.
    boxes[1] = { id: 'n2', box: [10, 10, 100, 100], foreign: true };
    elemPng = 'A'.repeat(2 * 1024 * 1024);
    stream.tilesAt = 0;
    const out2 = await service.v2.tiles(world, tab, stream, true, true);
    assert.equal(out2.length, 1, 'tiles() must return the captured elementPixels still');
    assert.equal(screenshotCalls, 0, 'tiles() must not capture a viewport screenshot when still packet budget is exhausted');
  } finally {
    service.clear();
    clearInterval(service.expiry);
  }
});

test('MirrorFrames.opaqueBoxes preserves foreign and posterOnly flags and sheetOps deduplicates duplicate child sheet URLs', async () => {
  const { MirrorFrames } = await import('./kernel-browser-mirror2-frames.mjs');
  let crossOriginReads = 0;
  const mirror = {
    async evaluate(_world, expr) {
      if (expr.includes('.frameOrigin(')) return [10, 20, 1, 1];
      if (expr.includes('.opaqueBoxes()')) {
        return [
          { id: 'n5', box: [0, 0, 200, 100], foreign: true },
          { id: 'n6', box: [0, 120, 320, 180], posterOnly: true },
        ];
      }
      return null;
    },
    async crossOriginSheet(_child, url) {
      crossOriginReads += 1;
      return `/* ${url} */ body{color:red}`;
    },
    parentWorld: () => ({ ref: 'obs' }),
  };
  const frames = new MirrorFrames(mirror);
  const childWorld = { ref: 'obs' };
  const entry = { slot: 1, owner: 'n2', child: childWorld, hostSlot: 0 };
  const stream = { frames: new Map([['n2', entry]]), frameSlots: new Map([[1, entry]]) };

  const boxes = await frames.opaqueBoxes(stream, { ref: 'obs' });
  assert.equal(boxes.length, 2);
  assert.equal(boxes[0].foreign, true, 'unattached nested foreign frame must preserve foreign: true');
  assert.equal(boxes[1].posterOnly, true, 'unloaded child-frame <video poster> must preserve posterOnly: true');

  const ops = await frames.sheetOps(childWorld, 1, [
    { id: 'n10', url: 'https://cdn.example.test/shared.css' },
    { id: 'n11', url: 'https://cdn.example.test/shared.css' },
    { id: 'n12', url: 'https://cdn.example.test/other.css' },
  ]);
  assert.equal(ops.length, 3);
  assert.equal(crossOriginReads, 2, 'duplicate child-frame stylesheet URLs must share one crossOriginSheet read');
});

test('observer opaqueBoxes, regionBoxes, and measureRegion iterate only tracked opaque ids instead of scanning all mirrored nodes', async () => {
  const vm = await import('node:vm');
  const { mirror2ObserverExpression } = await import('./kernel-browser-mirror2-observer.mjs');
  class FakeMutationObserver { observe() {} disconnect() {} takeRecords() { return []; } }
  class FakePerformanceObserver { observe() {} disconnect() {} }
  let nonOpaqueConnectedReads = 0;
  const mkRect = (x, y, w, h) => ({ x, y, width: w, height: h, left: x, top: y, right: x + w, bottom: y + h });
  const mkEl = (tag, attrs = {}, rect = mkRect(0, 0, 1280, 800), track = false) => {
    const map = new Map(Object.entries(attrs));
    let connected = true;
    const el = {
      nodeType: 1, localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml',
      parentNode: null, parentElement: null, childNodes: [],
      get isConnected() { if (track) nonOpaqueConnectedReads++; return connected; },
      set isConnected(v) { connected = v; },
      baseURI: 'https://example.test/',
      get attributes() { return [...map.entries()].map(([name, value]) => ({ name, value })); },
      getAttribute: name => (map.has(name) ? map.get(name) : null),
      hasAttribute: name => map.has(name),
      matches: () => false,
      contains: () => false,
      compareDocumentPosition: () => 0,
      getRootNode() { return el.ownerDocument; },
      addEventListener() {}, removeEventListener() {},
      getBoundingClientRect: () => rect,
      clientLeft: 0, clientTop: 0, clientWidth: rect.width, clientHeight: rect.height, offsetWidth: rect.width, offsetHeight: rect.height,
      scrollLeft: 0, scrollTop: 0,
    };
    return el;
  };
  const html = mkEl('html'), head = mkEl('head'), body = mkEl('body');
  html.childNodes.push(head, body); head.parentNode = head.parentElement = html; body.parentNode = body.parentElement = html;
  const canvas = mkEl('canvas', { id: 'c' }, mkRect(10, 10, 200, 100));
  const video = mkEl('video', { id: 'v' }, mkRect(240, 10, 200, 100));
  body.childNodes.push(canvas, video);
  canvas.parentNode = canvas.parentElement = body;
  video.parentNode = video.parentElement = body;
  const all = [html, head, body, canvas, video];
  for (let i = 0; i < 400; i++) {
    const span = mkEl('span', {}, mkRect(0, 0, 10, 10), true);
    span.parentNode = span.parentElement = body;
    body.childNodes.push(span);
    all.push(span);
  }
  const doc = {
    nodeType: 9, documentElement: html, body, childNodes: [html], title: 'T', readyState: 'complete',
    compatMode: 'CSS1Compat', baseURI: 'https://example.test/', location: { href: 'https://example.test/', hash: '' },
    fonts: { size: 0, [Symbol.iterator]: function* () {}, addEventListener() {} },
    styleSheets: [], adoptedStyleSheets: [], activeElement: body,
    getSelection: () => null, getElementsByTagName: () => all,
    elementsFromPoint: () => [],
    addEventListener() {}, removeEventListener() {},
  };
  html.parentNode = doc;
  for (const n of all) n.ownerDocument = doc;
  const baseStyle = {
    display: 'block', visibility: 'visible', opacity: '1', filter: 'none', transform: 'none',
    rotate: 'none', scale: 'none', mixBlendMode: 'normal', contentVisibility: 'visible',
    pointerEvents: 'auto', overflowX: 'visible', overflowY: 'visible',
    clipPath: 'none', maskImage: 'none', position: 'static', zIndex: 'auto', contain: 'none',
    backdropFilter: 'none', isolation: 'auto', perspective: 'none', willChange: 'auto',
    borderLeftWidth: '0px', borderTopWidth: '0px', borderRightWidth: '0px', borderBottomWidth: '0px',
    borderTopLeftRadius: '0px', borderTopRightRadius: '0px', borderBottomLeftRadius: '0px', borderBottomRightRadius: '0px',
    backgroundColor: 'rgba(0, 0, 0, 0)', fontFamily: 'sans-serif',
  };
  const win = {
    document: doc, MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
    AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
    CSSStyleSheet: class { constructor() { this.cssRules = []; } replaceSync(t) { this.cssRules = [{ cssText: t }]; } },
    CSSLayerStatementRule: class {},
    ShadowRoot: class {},
    devicePixelRatio: 1, innerWidth: 1280, innerHeight: 800, scrollX: 0, scrollY: 0,
    performance: { now: () => 1000, getEntriesByType: () => [] },
    getComputedStyle: el => (el === canvas ? { ...baseStyle, pointerEvents: 'none' } : baseStyle),
    addEventListener() {}, removeEventListener() {}, URL,
    setTimeout: () => 1, clearTimeout() {},
  };
  const ctx = vm.createContext(win);
  const realWin = vm.runInContext(`
    this.window = this; this.top = this; this.globalThis = this;
    this.__largeMapSteps = 0;
    const origIter = Map.prototype[Symbol.iterator];
    Map.prototype[Symbol.iterator] = function () {
      const iter = origIter.call(this);
      if (this.size < 400) return iter;
      const self = globalThis;
      return {
        next() {
          const res = iter.next();
          if (!res.done) self.__largeMapSteps++;
          return res;
        },
        [Symbol.iterator]() { return this; },
      };
    };
    this;
  `, ctx);
  doc.defaultView = realWin;
  vm.runInContext(mirror2ObserverExpression('s1'), ctx);
  const obs = realWin.__charioxMirror2.get('s1');
  try {
    const snap = obs.snapshot([]);
    while (obs.pending()) obs.drain();
    const cid = snap.nodes.find(n => n.attrs?.id === 'c').id;
    nonOpaqueConnectedReads = 0;
    realWin.__largeMapSteps = 0;
    const oboxes = obs.opaqueBoxes();
    assert.equal(oboxes.length, 2, 'opaqueBoxes must return both opaque tile regions');
    assert.equal(realWin.__largeMapSteps, 0, 'opaqueBoxes must not iterate the full nodes Map');
    assert.equal(nonOpaqueConnectedReads, 0, 'opaqueBoxes must not visit non-opaque mirrored nodes');
    realWin.__largeMapSteps = 0;
    const rboxes = obs.regionBoxes();
    assert.equal(rboxes.length, 2, 'regionBoxes must return both opaque tile regions');
    assert.equal(realWin.__largeMapSteps, 0, 'regionBoxes must not iterate the full nodes Map');
    realWin.__largeMapSteps = 0;
    const measured = obs.measureRegion(cid);
    assert.ok(measured && measured.box, 'measureRegion must still measure opaque canvas');
    assert.equal(realWin.__largeMapSteps, 0, 'measureRegion must not iterate the full nodes Map');
    assert.equal(nonOpaqueConnectedReads, 0, 'regionBoxes and measureRegion must not visit non-opaque mirrored nodes');
  } finally {
    obs.dispose();
  }
});

test('MP-08/MP-10/MP-11: observer strips untrusted chariox-intrinsic, emits decoded intrinsic size, and clears pending/broken/morphed images', async () => {
  const vm = await import('node:vm');
  const { mirror2ObserverExpression } = await import('./kernel-browser-mirror2-observer.mjs');
  const mk = (tag, attrs = {}, extra = {}) => {
    const map = new Map(Object.entries(attrs));
    const el = {
      nodeType: 1, localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml',
      baseURI: 'https://example.test/', childNodes: [], firstChild: null, firstElementChild: null,
      textContent: '', isConnected: true, scrollLeft: 0, scrollTop: 0, style: { cssText: '' },
      get attributes() { return [...map.entries()].map(([name, value]) => ({ name, value })); },
      getAttribute(n) { return map.has(n) ? map.get(n) : null; },
      hasAttribute(n) { return map.has(n); },
      getBoundingClientRect: () => ({ left: 0, top: 0, width: 0, height: 0, right: 0, bottom: 0 }),
      matches: () => false, closest: () => null,
      ...extra,
    };
    el._map = map;
    return el;
  };
  const decoded = mk('img', { id: 'decoded', src: '/ok.png' }, { complete: true, naturalWidth: 768, naturalHeight: 768, currentSrc: 'https://example.test/ok.png', src: 'https://example.test/ok.png' });
  const pending = mk('img', { id: 'pending', src: '/slow.png', 'chariox-intrinsic': '999x999' }, { complete: false, naturalWidth: 0, naturalHeight: 0, currentSrc: '', src: 'https://example.test/slow.png' });
  const broken = mk('img', { id: 'broken', src: '/404.png', 'chariox-intrinsic': '500x500' }, { complete: true, naturalWidth: 0, naturalHeight: 0, currentSrc: '', src: 'https://example.test/404.png' });
  const body = mk('body'); body.childNodes = [decoded, pending, broken]; body.firstChild = decoded; body.firstElementChild = decoded;
  const html = mk('html'); html.childNodes = [body]; html.firstChild = body; html.firstElementChild = body;
  for (const n of [decoded, pending, broken]) n.parentNode = body;
  body.parentNode = html;
  const listeners = new Map();
  const doc = {
    nodeType: 9, documentElement: html, body, childNodes: [html], title: 'T', readyState: 'complete',
    compatMode: 'CSS1Compat', baseURI: 'https://example.test/', location: { href: 'https://example.test/', hash: '' },
    fonts: { size: 0, [Symbol.iterator]: function* () {}, addEventListener() {} },
    styleSheets: [], adoptedStyleSheets: [], activeElement: body,
    getSelection: () => null, getElementsByTagName: () => [html, body, decoded, pending, broken],
    addEventListener(type, fn) { if (!listeners.has(type)) listeners.set(type, []); listeners.get(type).push(fn); },
    removeEventListener() {},
  };
  html.parentNode = doc; for (const n of [html, body, decoded, pending, broken]) n.ownerDocument = doc;
  let mutCb = null;
  const win = {
    document: doc,
    MutationObserver: class { constructor(cb) { mutCb = cb; } observe() {} disconnect() {} },
    PerformanceObserver: class { observe() {} disconnect() {} },
    AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
    devicePixelRatio: 1, innerWidth: 1280, innerHeight: 800, scrollX: 0, scrollY: 0,
    performance: { now: () => 1000 },
    getComputedStyle: () => ({ display: 'block', visibility: 'visible', opacity: '1', filter: 'none', transform: 'none', rotate: 'none', scale: 'none', mixBlendMode: 'normal', contentVisibility: 'visible', fontFamily: 'sans-serif' }),
    addEventListener() {}, removeEventListener() {}, URL, setTimeout: () => 0, clearTimeout() {},
  };
  win.window = win; win.top = win; win.globalThis = win; doc.defaultView = win;
  vm.runInNewContext(mirror2ObserverExpression(), win);
  const obs = win.__charioxMirror2.get('s1');
  const snap = obs.snapshot([]);
  const byId = id => snap.nodes.find(n => n.attrs?.id === id);
  const decRec = byId('decoded'), pendRec = byId('pending'), brkRec = byId('broken');
  assert.equal(decRec.attrs['chariox-intrinsic'], '768x768', 'decoded image carries intrinsic size');
  assert.equal(pendRec.attrs['chariox-intrinsic'], undefined, 'pending image omits intrinsic size and strips spoofed value');
  assert.equal(brkRec.attrs['chariox-intrinsic'], undefined, 'broken image omits intrinsic size and strips spoofed value');

  // Pending image finishes loading -> capture-phase load event emits chariox-intrinsic.
  pending.complete = true; pending.naturalWidth = 300; pending.naturalHeight = 180; pending.currentSrc = 'https://example.test/slow.png';
  for (const fn of listeners.get('load') ?? []) fn({ target: pending });
  const loadDelta = obs.drain();
  assert.deepEqual(
    JSON.parse(JSON.stringify(loadDelta.ops.filter(o => o.id === pendRec.id && o.name === 'chariox-intrinsic'))),
    [{ op: 'attr', id: pendRec.id, name: 'chariox-intrinsic', value: '300x180' }],
    'load event emits decoded intrinsic size',
  );

  // Loaded image errors after src swap -> capture-phase error event clears chariox-intrinsic and updates res.
  decoded.complete = true; decoded.naturalWidth = 0; decoded.naturalHeight = 0; decoded.currentSrc = ''; decoded.src = 'https://example.test/missing.png'; decoded._map.set('src', '/missing.png');
  for (const fn of listeners.get('error') ?? []) fn({ target: decoded });
  const errDelta = obs.drain();
  assert.deepEqual(
    JSON.parse(JSON.stringify(errDelta.ops.filter(o => o.id === decRec.id && o.name === 'chariox-intrinsic'))),
    [{ op: 'attr', id: decRec.id, name: 'chariox-intrinsic', value: null }],
    'error event clears stale intrinsic size',
  );
  assert.ok(errDelta.ops.some(o => o.op === 'res' && o.id === decRec.id), 'error event updates image res key');

  // DOM morph replacing pending (now 300x180) with a new pending <img> clears chariox-intrinsic on the morphed id.
  pending.isConnected = false;
  const fresh = mk('img', { id: 'pending', src: '/fresh.png' }, { complete: false, naturalWidth: 0, naturalHeight: 0, currentSrc: '', src: 'https://example.test/fresh.png' });
  fresh.parentNode = body; fresh.ownerDocument = doc;
  body.childNodes = [decoded, fresh, broken];
  mutCb([{ type: 'childList', target: body, addedNodes: [fresh], removedNodes: [pending] }]);
  const morphDelta = obs.drain();
  assert.deepEqual(
    JSON.parse(JSON.stringify(morphDelta.ops.filter(o => o.id === pendRec.id && o.name === 'chariox-intrinsic'))),
    [{ op: 'attr', id: pendRec.id, name: 'chariox-intrinsic', value: null }],
    'morphing a loaded img into a pending img clears chariox-intrinsic',
  );
  obs.dispose();
});

test('Row 1449: unpackObserverSheets expands sheet_table refs across records and ops and fails closed on invalid indices', async () => {
  const { unpackObserverSheets, dedupeMirrorSheets } = await import('./kernel-browser-mirror2.mjs');
  const bigA = '.a{color:red}' + 'x'.repeat(2200);
  const bigB = '.b{color:blue}' + 'y'.repeat(2200);
  const payload = {
    sheet_table: [bigA, bigB],
    nodes: [
      { id: 'n1', parent: null, kind: 'document' },
      { id: 'n2', parent: 'n1', kind: 'element', tag: 'style', sheet_idx: 0 },
      { id: 'n3', parent: 'n1', kind: 'shadow', adopted: [{ sheet_idx: 0 }, 'p{margin:0}', { sheet_idx: 1 }] },
    ],
    ops: [
      { op: 'children', id: 'n1', children: ['n4'], nodes: [{ id: 'n4', parent: 'n1', kind: 'shadow', adopted: [{ sheet_idx: 0 }] }] },
      { op: 'css', id: 'n2', sheet_idx: 1 },
      { op: 'adopted', id: 'n3', sheets: [{ sheet_idx: 1 }, { sheet_idx: 0 }] },
    ],
  };
  const unpacked = unpackObserverSheets(payload);
  assert.equal(unpacked.sheet_table, undefined, 'sheet_table must be removed after unpacking');
  assert.equal(unpacked.nodes[1].css, bigA);
  assert.equal(unpacked.nodes[1].sheet_idx, undefined);
  assert.deepEqual(unpacked.nodes[2].adopted, [bigA, 'p{margin:0}', bigB]);
  assert.deepEqual(unpacked.ops[0].nodes[0].adopted, [bigA]);
  assert.equal(unpacked.ops[1].css, bigB);
  assert.equal(unpacked.ops[1].sheet_idx, undefined);
  assert.deepEqual(unpacked.ops[2].sheets, [bigB, bigA]);

  // dedupeMirrorSheets collapses repeated expanded strings into single packet.sheets entries.
  const sent = new Set();
  dedupeMirrorSheets(unpacked, sent);
  assert.equal(Object.keys(unpacked.sheets).length, 2);
  assert.equal(unpacked.nodes[1].css_ref, unpacked.nodes[2].adopted[0].ref);
  assert.equal(unpacked.nodes[2].adopted[0].ref, unpacked.ops[0].nodes[0].adopted[0].ref);

  // Invalid indices fail closed.
  assert.throws(() => unpackObserverSheets({ sheet_table: [bigA], nodes: [{ id: 'n2', kind: 'element', sheet_idx: 1 }] }), /invalid observer sheet reference/);
  assert.throws(() => unpackObserverSheets({ sheet_table: [bigA], ops: [{ op: 'adopted', id: 'n3', sheets: [{ sheet_idx: -1 }] }] }), /invalid observer sheet reference/);
});

test('Row 1449: nearImages reports visible area and materializeWorld prioritizes in-viewport images (largest visible area first) ahead of off-screen near images', async () => {
  const vm = await import('node:vm');
  const { Mirror2 } = await import('./kernel-browser-mirror2.mjs');
  const { mirror2ObserverExpression } = await import('./kernel-browser-mirror2-observer.mjs');

  const mkEl = (tag, attrs = {}, rect = { x: 0, y: 0, width: 0, height: 0, top: 0, left: 0, right: 0, bottom: 0 }) => {
    const map = new Map(Object.entries(attrs));
    return {
      nodeType: 1, localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml',
      parentNode: null, childNodes: [], isConnected: true, baseURI: 'https://example.test/',
      src: attrs.src ?? '', currentSrc: attrs.src ?? '', complete: true, naturalWidth: 300, naturalHeight: 200,
      attributes: [...map.entries()].map(([name, value]) => ({ name, value })),
      getAttribute: n => map.get(n) ?? null,
      hasAttribute: n => map.has(n),
      matches: () => false, addEventListener() {}, removeEventListener() {},
      getBoundingClientRect: () => rect,
    };
  };
  const html = mkEl('html'), body = mkEl('body');
  // Off-screen carousel and below-fold images appear FIRST in DOM order, as on Spotify/TechCrunch.
  const imgOffRight = mkEl('img', { src: 'https://example.test/off-right.png' }, { x: 1400, y: 100, width: 300, height: 200, top: 100, left: 1400, right: 1700, bottom: 300 });
  const imgOffBelow = mkEl('img', { src: 'https://example.test/off-below.png' }, { x: 100, y: 1000, width: 500, height: 400, top: 1000, left: 100, right: 600, bottom: 1400 });
  const imgDupVisible = mkEl('img', { src: 'https://example.test/dup.png' }, { x: 50, y: 500, width: 200, height: 150, top: 500, left: 50, right: 250, bottom: 650 });
  const imgDupOffscreen = mkEl('img', { src: 'https://example.test/dup.png' }, { x: 1500, y: 100, width: 100, height: 100, top: 100, left: 1500, right: 1600, bottom: 200 });
  const imgSmallVis = mkEl('img', { src: 'https://example.test/small.png' }, { x: 20, y: 20, width: 40, height: 40, top: 20, left: 20, right: 60, bottom: 60 });
  const imgHeroVis = mkEl('img', { src: 'https://example.test/hero.png' }, { x: 100, y: 200, width: 600, height: 300, top: 200, left: 100, right: 700, bottom: 500 });
  const imgSliverVis = mkEl('img', { src: 'https://example.test/sliver.png' }, { x: 1279.6, y: 799.6, width: 10, height: 10, top: 799.6, left: 1279.6, right: 1289.6, bottom: 809.6 });
  const imgs = [imgOffRight, imgOffBelow, imgDupVisible, imgDupOffscreen, imgSmallVis, imgHeroVis, imgSliverVis];
  html.childNodes.push(body); body.parentNode = html;
  for (const img of imgs) { body.childNodes.push(img); img.parentNode = body; }
  const doc = {
    nodeType: 9, documentElement: html, body, childNodes: [html], title: 'T', readyState: 'complete',
    compatMode: 'CSS1Compat', baseURI: 'https://example.test/', location: { href: 'https://example.test/', hash: '' },
    fonts: { size: 0, [Symbol.iterator]: function* () {}, addEventListener() {} },
    styleSheets: [], adoptedStyleSheets: [], activeElement: body,
    getSelection: () => null, getElementsByTagName: () => [html, body, ...imgs],
    addEventListener() {}, removeEventListener() {},
  };
  html.parentNode = doc; for (const n of [html, body, ...imgs]) n.ownerDocument = doc;
  const win = {
    document: doc,
    MutationObserver: class { observe() {} disconnect() {} },
    PerformanceObserver: class { observe() {} disconnect() {} },
    AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
    devicePixelRatio: 1, innerWidth: 1280, innerHeight: 800, scrollX: 0, scrollY: 0,
    performance: { now: () => 1000, getEntriesByType: () => [] },
    getComputedStyle: () => ({ display: 'block', visibility: 'visible', opacity: '1', filter: 'none', transform: 'none', rotate: 'none', scale: 'none', mixBlendMode: 'normal', contentVisibility: 'visible', fontFamily: 'sans-serif' }),
    addEventListener() {}, removeEventListener() {}, URL, setTimeout: () => 0, clearTimeout() {},
  };
  win.window = win; win.top = win; win.globalThis = win; doc.defaultView = win;
  vm.runInNewContext(mirror2ObserverExpression(), win);
  const obs = win.__charioxMirror2.get('s1');
  const snap = obs.snapshot([]);
  const keyByUrl = new Map(snap.resources.map(r => [r.url, r.key]));
  const view = obs.nearImages(800);
  obs.dispose();

  const nearByKey = new Map(view.near.map(item => [item[0], item]));
  assert.equal(nearByKey.size, view.near.length, 'nearImages must deduplicate repeated resource keys');
  assert.equal(nearByKey.get(keyByUrl.get('https://example.test/off-right.png'))?.[3], 0, 'off-screen right image has 0 visible area');
  assert.equal(nearByKey.get(keyByUrl.get('https://example.test/off-below.png'))?.[3], 0, 'off-screen below-fold image has 0 visible area');
  assert.equal(nearByKey.get(keyByUrl.get('https://example.test/dup.png'))?.[3], 30000, 'duplicate key keeps max visible area even when off-screen copy follows in DOM');
  assert.equal(nearByKey.get(keyByUrl.get('https://example.test/hero.png'))?.[3], 180000, 'hero visible area matches viewport intersection');
  assert.equal(nearByKey.get(keyByUrl.get('https://example.test/sliver.png'))?.[3], 1, 'sub-pixel viewport intersection rounds up to >= 1 so it stays ranked visible');

  // Verify materializeWorld sends in-viewport images (largest visible area first) before off-screen near images and CSS images.
  const makeEntry = (key, url) => ({
    key, kind: 'image', url, state: 'ok', sent: false,
    resource: { key, resource_id: key, mime_type: 'image/png', data_base64: 'AAAA'.repeat(10) },
  });
  const due = [
    makeEntry(keyByUrl.get('https://example.test/off-right.png'), 'https://example.test/off-right.png'),
    makeEntry(keyByUrl.get('https://example.test/off-below.png'), 'https://example.test/off-below.png'),
    makeEntry(keyByUrl.get('https://example.test/dup.png'), 'https://example.test/dup.png'),
    makeEntry(keyByUrl.get('https://example.test/small.png'), 'https://example.test/small.png'),
    makeEntry(keyByUrl.get('https://example.test/hero.png'), 'https://example.test/hero.png'),
    makeEntry(keyByUrl.get('https://example.test/sliver.png'), 'https://example.test/sliver.png'),
    makeEntry('r99', 'https://example.test/css-bg.png'),
  ];
  const mirror = new Mirror2({ host: {} });
  mirror.evaluate = async (_w, expr) => expr.includes('nearImages') ? view : [];
  const stream = { issued: 1, movedAt: 0, loadedCount: 1, pageScroll: '[0,0]', scrollEpoch: 0, resources: new Map(due.map(e => [e.key, e])) };
  // Budget fits exactly 2 images (80 base64 chars): must pick hero (180000) and dup (30000).
  const firstPacket = await mirror.materializeWorld({ ref: 'm' }, due, 0, 80, stream);
  assert.deepEqual(
    firstPacket.map(r => r.key),
    [keyByUrl.get('https://example.test/hero.png'), keyByUrl.get('https://example.test/dup.png')],
    'tight first packet must deliver largest in-viewport images ahead of earlier off-screen DOM images',
  );
  // Full budget orders: visible desc (hero, dup, small, sliver), then off-screen near (off-right, off-below), then CSS-only (r99).
  for (const e of due) { e.sent = false; e.offset = 0; }
  stream.nearStamp = null;
  const fullPacket = await mirror.materializeWorld({ ref: 'm' }, due, 0, 10000, stream);
  assert.deepEqual(
    fullPacket.map(r => r.key),
    [
      keyByUrl.get('https://example.test/hero.png'),
      keyByUrl.get('https://example.test/dup.png'),
      keyByUrl.get('https://example.test/small.png'),
      keyByUrl.get('https://example.test/sliver.png'),
      keyByUrl.get('https://example.test/off-right.png'),
      keyByUrl.get('https://example.test/off-below.png'),
      'r99',
    ],
    'resource order must rank visible area desc > off-screen near > non-near CSS images',
  );

  // Legacy 3-tuple nearImages mocks remain compatible and keep insertion order ahead of non-near CSS images.
  const legacyDue = [makeEntry('r10', 'https://example.test/css.png'), makeEntry('r1', 'https://example.test/a.png'), makeEntry('r2', 'https://example.test/b.png')];
  mirror.evaluate = async (_w, expr) => expr.includes('nearImages') ? { near: [['r1', 10, 10], ['r2', 400, 300]], all: ['r1', 'r2'] } : [];
  const legacyOut = await mirror.materializeWorld({ ref: 'm' }, legacyDue, 0, 10000, { issued: 1, movedAt: 0, loadedCount: 1, pageScroll: '[0,0]', scrollEpoch: 0, resources: new Map(legacyDue.map(e => [e.key, e])) });
  assert.deepEqual(legacyOut.map(r => r.key), ['r1', 'r2', 'r10'], '3-tuple nearImages mocks preserve insertion order ahead of CSS images');
});

test('Row 1449: materialize() prioritizes in-viewport child-frame images ahead of off-screen main-doc and off-screen child-frame images', async () => {
  const pngBytes = size => {
    const header = Buffer.from('89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c489', 'hex');
    return Buffer.concat([header, Buffer.alloc(Math.max(0, size - header.length), 0x41)]);
  };
  const bodies = new Map([
    ['https://example.test/main-vp.png', pngBytes(12000)],
    ['https://example.test/main-offscreen-1.png', pngBytes(120000)],
    ['https://example.test/main-offscreen-2.png', pngBytes(120000)],
    ['https://example.test/frame-offscreen.png', pngBytes(30000)],
    ['https://example.test/frame-visible-small.png', pngBytes(15000)],
    ['https://example.test/frame-visible-large.png', pngBytes(18000)],
  ]);
  const mirror = new Mirror2({
    host: {
      browser: { responseBodies: { async read(_world, url) { return bodies.get(url) ?? null; } } },
    },
  });
  const main = { ref: 'main', connection: { send: async () => ({}) }, sessionId: 's0', frame: { id: 'top', loaderId: 'd0' } };
  const c1 = { ref: 'c1', connection: { send: async () => ({}) }, sessionId: 's1', frame: { id: 'f1', loaderId: 'd1' } };
  const c2 = { ref: 'c2', connection: { send: async () => ({}) }, sessionId: 's2', frame: { id: 'f2', loaderId: 'd2' } };
  const c3 = { ref: 'c3', connection: { send: async () => ({}) }, sessionId: 's3', frame: { id: 'f3', loaderId: 'd3' } };
  mirror.evaluate = async (world, expr) => {
    if (expr.includes('.loadedCount()')) return 1;
    if (expr.includes('.frameAreas(')) return { n10: 0, n20: 40000, n30: 120000 };
    if (expr.includes('.nearImages(0)')) return { near: [['r1', 100, 100]], all: ['r1', 'r2', 'r3'] };
    if (expr.includes('.nearImages(')) return { near: [['r1', 100, 100], ['r2', 400, 400], ['r3', 400, 400]], all: ['r1', 'r2', 'r3'] };
    return [];
  };
  const frameSlots = new Map([
    [1, { slot: 1, owner: 'n10', hostSlot: 0, child: c1 }], // off-screen carousel iframe (earlier DOM order!)
    [2, { slot: 2, owner: 'n20', hostSlot: 0, child: c2 }], // visible smaller hero iframe
    [3, { slot: 3, owner: 'n30', hostSlot: 0, child: c3 }], // visible larger hero iframe
  ]);
  const stream = {
    issued: 1, movedAt: 0, pageScroll: '0,0', scrollEpoch: 0, loadedCount: 1,
    frameSlots, frames: new Map([['n10', frameSlots.get(1)], ['n20', frameSlots.get(2)], ['n30', frameSlots.get(3)]]),
    resources: new Map([
      ['r2', { key: 'r2', slot: 0, kind: 'image', url: 'https://example.test/main-offscreen-1.png', state: 'new', tries: 0, sent: false }],
      ['r3', { key: 'r3', slot: 0, kind: 'image', url: 'https://example.test/main-offscreen-2.png', state: 'new', tries: 0, sent: false }],
      ['r1', { key: 'r1', slot: 0, kind: 'image', url: 'https://example.test/main-vp.png', state: 'new', tries: 0, sent: false }],
      ['r1000001', { key: 'r1000001', slot: 1, kind: 'image', url: 'https://example.test/frame-offscreen.png', state: 'new', tries: 0, sent: false }],
      ['r2000001', { key: 'r2000001', slot: 2, kind: 'image', url: 'https://example.test/frame-visible-small.png', state: 'new', tries: 0, sent: false }],
      ['r3000001', { key: 'r3000001', slot: 3, kind: 'image', url: 'https://example.test/frame-visible-large.png', state: 'new', tries: 0, sent: false }],
    ]),
  };
  const pkt1 = await mirror.materialize(main, stream, null, 1);
  const keys1 = pkt1.map(r => r.key);
  assert.deepEqual(
    keys1.slice(0, 3),
    ['r1', 'r3000001', 'r2000001'],
    `expected in-viewport main image + largest/smaller visible child frames before off-screen images, got ${JSON.stringify(keys1)}`,
  );
  assert.equal(stream.resources.get('r3000001').sent, true, 'largest visible child frame delivered whole in pkt 1');
  assert.equal(stream.resources.get('r2000001').sent, true, 'second visible child frame delivered whole in pkt 1');
  // Subsequent packet drains off-screen main and off-screen child frame cleanly.
  const pkt2 = await mirror.materialize(main, stream, null, 1);
  const pkt3 = await mirror.materialize(main, stream, null, 1);
  const allDelivered = new Set([...keys1, ...pkt2.map(r => r.key), ...pkt3.map(r => r.key)]);
  assert.equal(allDelivered.has('r1000001'), true, 'off-screen child frame still drains on later packet');
});

test('Row 1449: materializeWorld streams visible near images and CSS images ahead of hidden near images while still delivering hidden ones afterward', async () => {
  const { MirrorService } = await import('./kernel-browser-mirror.mjs');
  const fakePng = Buffer.concat([Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]), Buffer.alloc(6000, 0x42)]);
  const fakeFont = Buffer.concat([Buffer.from('wOF2'), Buffer.alloc(4000, 0x33)]);
  const bodies = new Map([
    ['https://example.test/hidden-rollover.png', fakePng],
    ['https://example.test/shared.png', fakePng],
    ['https://example.test/css-bg.png', fakePng],
    ['https://example.test/hero.png', fakePng],
    ['https://example.test/font.woff2', fakeFont],
  ]);
  const host = {
    generation: 1,
    tabs: new Map(),
    browser: { responseBodies: { read: (_w, url) => bodies.get(url) ?? null } },
  };
  const service = new MirrorService(host);
  try {
    service.v2.evaluate = async (_world, expr) => {
      if (expr.includes('.nearImages(')) {
        return {
          near: [['r2', 200, 200], ['r4', 600, 400]],
          hidden: [['r1', 300, 200], ['r2', 100, 100]],
          all: ['r1', 'r2', 'r4', 'r5'],
        };
      }
      return [];
    };
    const mk = (key, url, kind = 'image') => ({ key, url, kind, state: 'waiting', sent: false, tries: 0 });
    const stream = {
      tab_id: 't1', document_id: 'd1', pageScroll: '0,0', scrollEpoch: 0, issued: 1, loadedCount: 1, movedAt: 0,
      resources: new Map([
        ['r1', mk('r1', 'https://example.test/hidden-rollover.png')],
        ['r2', mk('r2', 'https://example.test/shared.png')],
        ['r3', mk('r3', 'https://example.test/css-bg.png')],
        ['r4', mk('r4', 'https://example.test/hero.png')],
        ['r5', mk('r5', 'https://example.test/far.png')],
        ['r6', mk('r6', 'https://example.test/font.woff2', 'font')],
      ]),
    };
    const world = { ref: 'obs', frame: { loaderId: 'd1' }, sessionId: 's1' };
    // Tight budget (26 KB base64) fits font (~5.4 KB) + 2 visible images (~16 KB) + partial/full css-bg, excluding hidden r1.
    const first = await service.v2.materializeWorld(world, [...stream.resources.values()], 0, 26000, stream);
    const firstKeys = first.map(r => r.key);
    assert.deepEqual(firstKeys.slice(0, 3), ['r6', 'r2', 'r4'], 'font then visible/shared near images must stream ahead of hidden rollover image');
    assert.equal(firstKeys.includes('r1'), false, 'hidden near image must not consume budget ahead of visible images');

    // Second pass with remaining unsent resources delivers hidden r1 once visible & CSS resources finish.
    stream.issued = 2;
    const second = await service.v2.materializeWorld(world, [...stream.resources.values()].filter(e => !e.sent), 0, 64000, stream);
    assert.equal(second.some(r => r.key === 'r1'), true, 'hidden near image still delivers once visible images complete');
    assert.equal(second.some(r => r.key === 'r5'), false, 'far off-screen image remains deferred');
  } finally {
    service.clear();
    clearInterval(service.expiry);
  }
});

test('Row 1449: materialize defers un-subsettable jumbo fonts (>512 KiB base64) behind normal fonts and near images while keeping retained and jumbo-only packets immediate', async () => {
  const { createHash } = await import('node:crypto');
  const { MirrorService } = await import('./kernel-browser-mirror.mjs');
  const jumboFont = Buffer.concat([Buffer.from('wOF2'), Buffer.alloc(600 * 1024, 0x41)]);
  const normalFont = Buffer.concat([Buffer.from('wOF2'), Buffer.alloc(20 * 1024, 0x42)]);
  const heroPng = Buffer.concat([Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]), Buffer.alloc(60 * 1024, 0x43)]);
  const logoSvg = Buffer.from('<svg xmlns="http://www.w3.org/2000/svg" width="120" height="24"><rect width="120" height="24"/></svg>');
  const bodies = new Map([
    ['https://fonts.gstatic.com/jumbo-symbols.woff2', jumboFont],
    ['https://fonts.gstatic.com/sans-text.woff2', normalFont],
    ['https://example.test/logo.svg', logoSvg],
    ['https://example.test/hero.png', heroPng],
  ]);
  const host = {
    generation: 1,
    tabs: new Map(),
    browser: { responseBodies: { read: (_w, url) => bodies.get(url) ?? null } },
  };
  const service = new MirrorService(host);
  try {
    service.v2.subsetFont = async (_w, body) => body; // simulate un-subsettable variable icon font
    service.v2.evaluate = async (_w, expr) => expr.includes('.nearImages(')
      ? { near: [['r3', 120, 24], ['r4', 600, 400]], all: ['r3', 'r4'] }
      : 1;
    const mk = (key, url, kind = 'image', slot = 0) => ({ key, url, kind, slot, state: 'waiting', sent: false, tries: 0 });
    const stream = {
      tab_id: 't1', document_id: 'd1', pageScroll: '0,0', scrollEpoch: 0, issued: 1, loadedCount: 0, movedAt: 0,
      knownFonts: new Set(),
      frameSlots: new Map(),
      resources: new Map([
        ['r1', mk('r1', 'https://fonts.gstatic.com/jumbo-symbols.woff2', 'font')],
        ['r2', mk('r2', 'https://fonts.gstatic.com/sans-text.woff2', 'font')],
        ['r3', mk('r3', 'https://example.test/logo.svg', 'image')],
        ['r4', mk('r4', 'https://example.test/hero.png', 'image')],
      ]),
    };
    const world = { ref: 'obs', frame: { loaderId: 'd1' }, sessionId: 's1' };

    // Packet 1 via materialize() (256 KiB budget): Pass 1 emits normal font, marks jumbo font without
    // consuming budget, Pass 2 emits logo + hero photo, and Pass 3 slices jumbo font into leftover room.
    const pkt1 = await service.v2.materialize(world, stream, null, 1);
    assert.deepEqual(pkt1.slice(0, 3).map(r => r.key), ['r2', 'r3', 'r4'], 'normal font, logo, and hero photo must arrive ahead of jumbo font');
    assert.equal(pkt1.at(-1)?.key, 'r1', 'leftover packet room must begin slicing jumbo font in pass 3');
    assert.equal(stream.resources.get('r1').sent, false, 'jumbo font stays partially sliced');

    // Packet 2: newly added near image still runs in Pass 2 ahead of jumbo font continuation in Pass 3.
    bodies.set('https://example.test/hero2.png', heroPng);
    stream.resources.set('r5', mk('r5', 'https://example.test/hero2.png', 'image'));
    service.v2.evaluate = async (_w, expr) => expr.includes('.nearImages(')
      ? { near: [['r3', 120, 24], ['r4', 600, 400], ['r5', 400, 300]], all: ['r3', 'r4', 'r5'] }
      : 2;
    stream.issued = 2;
    const pkt2 = await service.v2.materialize(world, stream, null, 2);
    assert.equal(pkt2[0].key, 'r5', 'newly due near image must still stream ahead of jumbo font continuation');
    assert.equal(pkt2[1].key, 'r1', 'jumbo font continues slicing in remaining packet budget');

    // Font-only pass (e.g. legacy reset / fontsDue): normal child-frame font precedes main-frame jumbo font.
    const childWorld = { ref: 'childObs', frame: { loaderId: 'd2' }, sessionId: 's2' };
    const streamFontOnly = {
      tab_id: 't1', document_id: 'd1', pageScroll: '0,0', scrollEpoch: 0, issued: 1, loadedCount: 0, movedAt: 0,
      knownFonts: new Set(),
      frameSlots: new Map([[1, { child: childWorld }]]),
      resources: new Map([
        ['r1', mk('r1', 'https://fonts.gstatic.com/jumbo-symbols.woff2', 'font', 0)],
        ['r2', mk('r2', 'https://fonts.gstatic.com/sans-text.woff2', 'font', 1)],
      ]),
    };
    const pktFonts = await service.v2.materialize(world, streamFontOnly, 'font', 1);
    assert.deepEqual(pktFonts.map(r => r.key), ['r2', 'r1'], 'normal child-frame font must precede main-frame jumbo font even on font-only pass');

    // Retained jumbo font already held by viewer emits 0-byte retained receipt immediately without deferral.
    const jumboDigest = createHash('sha256').update(jumboFont).digest('hex').slice(0, 24);
    const stream2 = {
      tab_id: 't1', document_id: 'd1', pageScroll: '0,0', scrollEpoch: 0, issued: 1, loadedCount: 0, movedAt: 0,
      knownFonts: new Set([jumboDigest]),
      frameSlots: new Map(),
      resources: new Map([
        ['r1', mk('r1', 'https://fonts.gstatic.com/jumbo-symbols.woff2', 'font')],
        ['r4', mk('r4', 'https://example.test/hero.png', 'image')],
      ]),
    };
    const pktRetained = await service.v2.materialize(world, stream2, null, 1);
    assert.equal(pktRetained[0].key, 'r1', 'retained jumbo font must emit immediately');
    assert.equal(pktRetained[0].retained, true);
  } finally {
    service.clear();
    clearInterval(service.expiry);
  }
});

test('Row 1449: sanitizeMirrorCss classifies @font-face URLs as font across case, comments, and quoted/commented braces without leaking into images', () => {
  const seen = [];
  const resource = (value, _base, kind) => { seen.push([value, kind]); return `r${seen.length}`; };
  const css = [
    '@FONT-FACE { font-family: Upper; src: url(/upper.woff2); }',
    '@font-face /* latin */ { font-family: Commented; src: url(/commented.woff2); }',
    '@font-face { font-family: "Brace}Name"; /* } */ src: url(/braced.woff2); }',
    '/* @font-face { */ .bg1 { background-image: url(/bg1.png); }',
    '.c::after { content: "@font-face {"; background-image: url(/bg2.png); }',
    '@font-face { src: url(/plain.woff2); } .bg3 { background-image: url(/bg3.png); }',
  ].join('\n');
  sanitizeMirrorCss(css, 'https://site.example/', resource);
  assert.deepEqual(seen, [
    ['/upper.woff2', 'font'],
    ['/commented.woff2', 'font'],
    ['/braced.woff2', 'font'],
    ['/bg1.png', 'image'],
    ['/bg2.png', 'image'],
    ['/plain.woff2', 'font'],
    ['/bg3.png', 'image'],
  ]);
});

test('Row 1449: materializeWorld delivers visible above-the-fold images ahead of off-screen near-viewport images', async () => {
  const png = size => Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), Buffer.alloc(size - 8, 9)]);
  const bodies = {
    'https://x/offscreen1.png': png(180_000),
    'https://x/offscreen2.png': png(180_000),
    'https://x/hero.png': png(100_000),
    'https://x/bg.png': png(40_000),
  };
  const world = {
    connection: {
      send: async (method, params) => method === 'Page.getResourceTree'
        ? { frameTree: { frame: { id: 'f' }, resources: Object.keys(bodies).map(url => ({ url })) } }
        : { base64Encoded: true, content: bodies[params.url].toString('base64') },
    },
    sessionId: 's',
    ref: 'm',
    frame: { id: 'f' },
  };
  const mirror = new Mirror2({ host: {} });
  mirror.evaluate = async (_w, expression) => {
    if (expression.includes('nearImages')) {
      return {
        near: [['r3', 800, 450, 360000], ['r1', 600, 400, 0], ['r2', 600, 400, 0]],
        all: ['r1', 'r2', 'r3'],
      };
    }
    if (expression.includes('loadedCount')) return 4;
    return ['r1', 'r2', 'r3', 'r4'];
  };
  const stream = { resources: new Map(), frameSlots: new Map(), movedAt: 0, inputAt: 0, issued: 1 };
  mirror.register(stream, {
    resources: [
      { key: 'r1', url: 'https://x/offscreen1.png', kind: 'image' },
      { key: 'r2', url: 'https://x/offscreen2.png', kind: 'image' },
      { key: 'r3', url: 'https://x/hero.png', kind: 'image' },
      { key: 'r4', url: 'https://x/bg.png', kind: 'image' },
    ],
  });
  const firstPacket = await mirror.materialize(world, stream, null);
  assert.equal(firstPacket[0]?.key, 'r3', `expected visible above-the-fold hero r3 first, got ${JSON.stringify(firstPacket.map(r => r.key))}`);
  assert.equal(firstPacket[0]?.offset, undefined, 'expected visible hero r3 delivered whole in the first packet');
});

test('observer resolves literal CSS sizes units without matchMedia bisection, skips non-matching media lengths, and evaluates imageChoice once per img', async () => {
  const vm = await import('node:vm');
  const { mirror2ObserverExpression } = await import('./kernel-browser-mirror2-observer.mjs');
  let moCallback = null;
  class FakeMutationObserver {
    constructor(cb) { moCallback = cb; }
    observe() {}
    disconnect() {}
    takeRecords() { return []; }
  }
  class FakePerformanceObserver { observe() {} disconnect() {} }
  class FakeCSSUnitValue {
    constructor(value, unit) { this.value = value; this.unit = unit; }
    type() { return this.unit === 'number' ? {} : { length: 1 }; }
  }
  class FakeCSSMathSum {
    type() { return { length: 1 }; }
  }
  const FakeCSSNumericValue = {
    parse(text) {
      const m = /^(-?\d*\.?\d+)(px|vw|vh|vmin|vmax|in|cm|mm|q|pt|pc|rem|em)?$/i.exec(text.trim());
      if (m) return new FakeCSSUnitValue(Number(m[1]), (m[2] || 'number').toLowerCase());
      if (/^calc\(/i.test(text.trim())) return new FakeCSSMathSum();
      throw new SyntaxError('invalid length');
    },
  };
  const mkEl = (tag, attrs = {}) => {
    const map = new Map(Object.entries(attrs));
    let rectCalls = 0;
    const el = {
      nodeType: 1, localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml',
      parentNode: null, parentElement: null, childNodes: [], isConnected: true,
      baseURI: 'https://example.test/',
      get attributes() { return [...map.entries()].map(([name, value]) => ({ name, value })); },
      getAttribute: name => (map.has(name) ? map.get(name) : null),
      setAttribute: (name, value) => { map.set(name, String(value)); },
      hasAttribute: name => map.has(name),
      matches: () => false,
      addEventListener() {}, removeEventListener() {},
      getBoundingClientRect: () => { rectCalls++; return { x: 0, y: 0, width: 320, height: 180, top: 0, left: 0, right: 320, bottom: 180 }; },
      get rectCalls() { return rectCalls; },
      complete: true, naturalWidth: 800, naturalHeight: 400,
      get src() { return map.get('src') ?? ''; },
      get currentSrc() { return map.get('src') ?? ''; },
      referrerPolicy: '', crossOrigin: null,
    };
    return el;
  };
  const html = mkEl('html'), head = mkEl('head'), body = mkEl('body');
  html.childNodes.push(head, body); head.parentNode = head.parentElement = html; body.parentNode = body.parentElement = html;
  const imgA = mkEl('img', {
    id: 'a',
    src: 'https://example.test/a1.png',
    srcset: 'https://example.test/a1.png 400w, https://example.test/a2.png 800w',
    sizes: '(min-width: 1600px) 567px, (min-width: 1200px) 35vw, (min-width: 640px) 400px, 256px',
  });
  const imgB = mkEl('img', {
    id: 'b',
    src: 'https://example.test/b1.png',
    srcset: 'https://example.test/b1.png 400w, https://example.test/b2.png 800w',
    sizes: '(min-width: 1200px) auto, (min-width: 1200px) calc(100vw - 2rem), 50vw',
  });
  const imgC = mkEl('img', {
    id: 'c',
    src: 'https://example.test/c1.png',
    srcset: 'https://example.test/c1.png 400w, https://example.test/c2.png 800w',
    sizes: '2in',
  });
  for (const img of [imgA, imgB, imgC]) { body.childNodes.push(img); img.parentNode = img.parentElement = body; }
  const all = [html, head, body, imgA, imgB, imgC];
  const doc = {
    nodeType: 9, documentElement: html, body, childNodes: [html], title: 'T', readyState: 'complete',
    compatMode: 'CSS1Compat', baseURI: 'https://example.test/', location: { href: 'https://example.test/', hash: '' },
    fonts: { size: 0, [Symbol.iterator]: function* () {}, addEventListener() {} },
    styleSheets: [], adoptedStyleSheets: [], activeElement: body,
    createElement: tag => Object.assign(mkEl(tag), { complete: false, naturalWidth: 0, naturalHeight: 0 }),
    getSelection: () => null, getElementsByTagName: () => all,
    addEventListener() {}, removeEventListener() {},
  };
  html.parentNode = doc;
  for (const n of all) n.ownerDocument = doc;
  let mmCalls = 0, bisectCalls = 0;
  const win = {
    document: doc, MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
    AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
    CSSStyleSheet: class { constructor() { this.cssRules = []; } replaceSync(t) { this.cssRules = [{ cssText: t }]; } },
    CSSLayerStatementRule: class {},
    CSSUnitValue: FakeCSSUnitValue,
    CSSNumericValue: FakeCSSNumericValue,
    devicePixelRatio: 1, innerWidth: 768, innerHeight: 842, scrollX: 0, scrollY: 0,
    performance: { now: () => 1000, getEntriesByType: () => [] },
    matchMedia: q => {
      mmCalls++;
      if (q.includes('calc(') && q.includes('100vw')) bisectCalls++;
      if (q === '(min-width: 640px)') return { matches: true };
      return { matches: false };
    },
    getComputedStyle: () => ({ display: 'block', visibility: 'visible', opacity: '1', filter: 'none', transform: 'none', rotate: 'none', scale: 'none', mixBlendMode: 'normal', contentVisibility: 'visible', fontFamily: 'sans-serif' }),
    addEventListener() {}, removeEventListener() {}, URL,
    setTimeout: () => 1, clearTimeout() {},
  };
  win.window = win; win.top = win; win.globalThis = win; doc.defaultView = win;
  vm.runInNewContext(mirror2ObserverExpression('s1'), win);
  const obs = win.__charioxMirror2.get('s1');
  try {
    const snap = obs.snapshot([], { density: 2 });
    assert.equal(bisectCalls, 0, 'literal px/vw/in sizes and non-matching calc() must never trigger matchMedia bisection');
    assert.equal(imgB.rectCalls, 0, 'non-matching (min-width: 1200px) auto entry must not force getBoundingClientRect()');
    assert.equal(mmCalls, 5, 'visit() must evaluate imageChoice once per <img> rather than 3x');
    const byId = Object.fromEntries(snap.nodes.filter(n => n.tag === 'img').map(n => [n.attrs?.id, n]));
    assert.equal(byId.a.attrs['chariox-density'], undefined);
    assert.equal(byId.b.attrs['chariox-density'], String(400 / Math.fround(50 * 768 / 100)));
    assert.equal(byId.c.attrs['chariox-density'], String(400 / Math.fround(2 * 96)));

    mmCalls = 0; bisectCalls = 0;
    imgA.setAttribute('class', 'active');
    moCallback([{ type: 'attributes', target: imgA, attributeName: 'class' }]);
    obs.drain();
    assert.equal(mmCalls, 0, 'non-image attribute mutation on <img> must skip imageChoice()');

    mmCalls = 0; bisectCalls = 0;
    imgA.setAttribute('srcset', 'https://example.test/a1.png 400w, https://example.test/a3.png 820w');
    moCallback([{ type: 'attributes', target: imgA, attributeName: 'srcset' }]);
    obs.drain();
    assert.equal(bisectCalls, 0);
    assert.equal(mmCalls, 3, 'srcset mutation in drain() must evaluate imageChoice once rather than 3x');
  } finally {
    obs.dispose();
  }
});

test('Row 1449: pruned first-paint full-sheet backfills yield to ready fonts and in-viewport images while unseen sheets, DOM deltas, and scroll flush immediately', async () => {
  const { Mirror2 } = await import('./kernel-browser-mirror2.mjs');
  const policy = { targets: [] }, tab = { tab_id: 't', target_id: 'T', document_id: 'D1' };
  const connection = { isOpen: () => true, send: async () => ({}) };
  const world = { connection, sessionId: 'S', frame: { id: 'T', loaderId: 'D1', url: 'https://example.test/' }, ref: 'm' };
  const pngA = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==', 'base64');
  const makeStream = extra => ({
    tab_id: 't', world, issued: 1, acked: 1, resetAt: 1, document_id: 'D1', policy, fallback: null,
    resources: new Map([
      ['r1', { key: 'r1', kind: 'image', url: 'https://example.test/vis.png', state: 'ok', sent: false, resource: { key: 'r1', resource_id: 'h1', mime_type: 'image/png', data_base64: pngA.toString('base64') } }],
      ['r2', { key: 'r2', kind: 'image', url: 'https://example.test/off.png', state: 'ok', sent: false, resource: { key: 'r2', resource_id: 'h2', mime_type: 'image/png', data_base64: pngA.toString('base64') } }],
    ]),
    attrSequence: new Map(), identity: new Map(), introduced: new Map(), ownScrolls: new Map(),
    frames: new Map(), frameSlots: new Map(), frameSlot: 0, tileKeys: '', hurry: 0, chain: Promise.resolve(),
    deferredSheets: [{ op: 'css', id: 's1', css: 'body{color:red}/*full*/', prunedFull: true }],
    deferredAt: Date.now(), fullPending: 0, movedAt: 0, inputAt: 0, wheelAt: Date.now(),
    pageScroll: '[0,0]', sentScroll: [0, 0],
    header: { snapshot_complete: 'true', font_failures: '[]', scroll: '[0,0]', focused: 'null', focus_visible: 'false', selection: 'null', fragment: 'null', page_wheel: 'false', media_playing: 'false' },
    ...extra,
  });
  const baseDelta = { snapshot_complete: true, ops: [], changed: [], resources: [], sheets: [], scroll: [0, 0], focused: null, focus_visible: false, selection: null, fragment: null, opaque: false, pressed: 0, loaded: 2 };
  const makeMirror = (stream, deltaOverride = null) => {
    const host = {
      protection: policy, generation: 1, pageSize, scales: new Map(), tabs: new Map([['t', tab]]),
      displayTarget: async () => tab, mirrorTarget: async () => tab,
      browser: { connection, documentIdsByTarget: new Map([['T', 'D1']]), sessionsByTarget: new Map([['T', 'S']]) },
    };
    const mirror = new Mirror2({ host, require: () => stream, assertWebTab: () => {}, streams: new Map([['s', stream]]) });
    mirror.world = async () => world;
    mirror.frames = { drain: async () => ({ ops: [], resources: [], changed: [] }), project: (_, source) => source, hasPendingSheets: () => false };
    mirror.encode = async (_s, packet) => packet;
    mirror.askWheelBackground = () => {};
    mirror.syncScriptFonts = async () => {};
    mirror.refreshFonts = async () => false;
    mirror.tiles = async () => [];
    mirror.evaluate = async (_w, expr) => {
      if (expr.includes('.nearImages(0)')) return { near: [['r1', 600, 300]], all: ['r1', 'r2'] };
      if (expr.includes('.nearImages(800)')) return { near: [['r1', 600, 300], ['r2', 300, 200]], all: ['r1', 'r2'] };
      if (expr.includes('.fullSheet()')) return { id: 's-inline', css: 'main{display:grid}/*inline-full*/' };
      if (expr.includes('.drain(') || expr.includes('.waitDrain(')) return deltaOverride ? deltaOverride() : baseDelta;
      return [];
    };
    return mirror;
  };

  // 1. prunedFull deferred sheet yields to in-viewport image (r1) on pkt 2, ships on pkt 3 ahead of off-screen near image (r2) on pkt 4.
  const s1 = makeStream();
  const m1 = makeMirror(s1);
  const p2 = await m1.next(s1, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 50 }, 'owner');
  assert.deepEqual((p2.resources ?? []).map(r => r.key), ['r1'], 'pkt 2 must ship in-viewport image r1 ahead of prunedFull CSS');
  assert.equal((p2.ops ?? []).some(op => op.op === 'css'), false, 'pkt 2 must not bundle unused prunedFull CSS with viewport images');
  assert.equal(s1.deferredSheets.length, 1, 'prunedFull sheet stays queued for next packet');

  const p3 = await m1.next(s1, { subscription_id: 's', generation: 1, after_sequence: p2.sequence, wait_ms: 50 }, 'owner');
  assert.equal((p3.ops ?? []).some(op => op.op === 'css' && op.id === 's1'), true, 'pkt 3 delivers prunedFull CSS once viewport images finished');
  assert.equal((p3.resources ?? []).length, 0, 'off-screen near image waits behind prunedFull CSS');

  const p4 = await m1.next(s1, { subscription_id: 's', generation: 1, after_sequence: p3.sequence, wait_ms: 50 }, 'owner');
  assert.deepEqual((p4.resources ?? []).map(r => r.key), ['r2'], 'pkt 4 delivers off-screen near image r2 without stale nearStamp collision');

  // 2. Same-origin fullPending sheet also yields to ready in-viewport image, then ships on pkt 3.
  const sInline = makeStream({ deferredSheets: [], fullPending: 1 });
  const mInline = makeMirror(sInline);
  const pi2 = await mInline.next(sInline, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 50 }, 'owner');
  assert.deepEqual((pi2.resources ?? []).map(r => r.key), ['r1'], 'in-viewport image ships ahead of fullPending inline sheet');
  assert.equal(sInline.fullPending, 1);
  const pi3 = await mInline.next(sInline, { subscription_id: 's', generation: 1, after_sequence: pi2.sequence, wait_ms: 50 }, 'owner');
  assert.equal((pi3.ops ?? []).some(op => op.op === 'css' && op.id === 's-inline'), true, 'fullPending sheet ships on next packet');

  // 3. Unseen stylesheet (prunedFull not set, e.g. sheetsWithinBudget overflow) still ships BEFORE images.
  const sUnseen = makeStream({ deferredSheets: [{ op: 'css', id: 's-new', css: 'h1{margin:0}' }] });
  const mUnseen = makeMirror(sUnseen);
  const pu2 = await mUnseen.next(sUnseen, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 50 }, 'owner');
  assert.equal((pu2.ops ?? []).some(op => op.op === 'css' && op.id === 's-new'), true, 'unseen stylesheet must never wait behind images');
  assert.equal((pu2.resources ?? []).length, 0);

  // 4. Non-styling ops (fonts requirement updates, internal chariox-density) do not flush prunedFull ahead of viewport images,
  // while ANY author-visible attribute change (including href/src/style/class) or post-reset scroll flushes prunedFull immediately.
  const sFontsOp = makeStream();
  const mFontsOp = makeMirror(sFontsOp, () => ({ ...baseDelta, ops: [{ op: 'fonts', id: 'n1', fonts: ['Inter'] }, { op: 'attr', id: 'n2', name: 'chariox-density', value: '2' }] }));
  const pf2 = await mFontsOp.next(sFontsOp, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 50 }, 'owner');
  assert.deepEqual((pf2.resources ?? []).map(r => r.key), ['r1'], 'non-styling fonts/chariox-density ops must not force prunedFull CSS ahead of in-viewport images');
  assert.equal((pf2.ops ?? []).some(op => op.op === 'css'), false);

  const sHref = makeStream({ deferredSheets: [{ op: 'css', id: 's1', css: 'a[chariox-href^="https:"]{display:none}', prunedFull: true }] });
  const mHref = makeMirror(sHref, () => ({ ...baseDelta, ops: [{ op: 'attr', id: 'n7', name: 'chariox-href', value: 'https://example.test/ext' }] }));
  const ph2 = await mHref.next(sHref, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 50 }, 'owner');
  assert.equal((ph2.ops ?? []).some(op => op.op === 'css' && op.id === 's1'), true, 'author attribute change (href/chariox-href activating pruned selector) must flush prunedFull sheet immediately');

  const sDom = makeStream();
  const mDom = makeMirror(sDom, () => ({ ...baseDelta, ops: [{ op: 'attr', id: 'n5', name: 'class', value: 'open' }] }));
  const pd2 = await mDom.next(sDom, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 50 }, 'owner');
  assert.equal((pd2.ops ?? []).some(op => op.op === 'css' && op.id === 's1'), true, 'styling DOM delta must flush prunedFull sheet immediately');

  const now = Date.now();
  const sScroll = makeStream({ deferredAt: now - 50, movedAt: now });
  const mScroll = makeMirror(sScroll);
  const ps2 = await mScroll.next(sScroll, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 50 }, 'owner');
  assert.equal((ps2.ops ?? []).some(op => op.op === 'css' && op.id === 's1'), true, 'post-reset scroll must flush prunedFull sheet immediately');
});

test('Row 1449: observer sheetChanged (CSS.enable initial flush / imports) does not re-queue unchanged external/lossy <link> stylesheets while reload/href change still does', async () => {
  const vm = await import('node:vm');
  const { mirror2ObserverExpression } = await import('./kernel-browser-mirror2-observer.mjs');

  const mkEl = (tag, attrs = {}) => {
    const map = new Map(Object.entries(attrs));
    return {
      nodeType: 1, localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml',
      parentNode: null, childNodes: [], isConnected: true, baseURI: 'https://example.test/',
      attributes: [...map.entries()].map(([name, value]) => ({ name, value })),
      getAttribute: n => map.get(n) ?? null,
      hasAttribute: n => map.has(n),
      matches: () => false, addEventListener() {}, removeEventListener() {},
      getBoundingClientRect: () => ({ x: 0, y: 0, width: 0, height: 0, top: 0, left: 0, right: 0, bottom: 0 }),
    };
  };
  const html = mkEl('html'), head = mkEl('head'), body = mkEl('body');
  const link = mkEl('link', { rel: 'stylesheet', href: 'https://cdn.example.test/app.css' });
  link.rel = 'stylesheet';
  // Cross-origin sheet throws on cssRules (same path as lossy var() linked sheet).
  let currentHref = 'https://cdn.example.test/app.css';
  const corsSheet = {
    ownerNode: link,
    get href() { return currentHref; },
    disabled: false,
    media: { mediaText: '' },
    get cssRules() { throw new Error('SecurityError'); },
  };
  link.sheet = corsSheet;
  let inlineRule = 'body { color: red; }';
  const styleEl = mkEl('style');
  styleEl.sheet = {
    ownerNode: styleEl,
    href: null, disabled: false, media: { mediaText: '' },
    get cssRules() { return [{ type: 1, cssText: inlineRule }]; },
  };
  html.childNodes.push(head, body); head.parentNode = html; body.parentNode = html;
  head.childNodes.push(link, styleEl); link.parentNode = head; styleEl.parentNode = head;
  let loadHandler = null;
  const doc = {
    nodeType: 9, documentElement: html, head, body, childNodes: [html], title: 'T', readyState: 'complete',
    compatMode: 'CSS1Compat', baseURI: 'https://example.test/', location: { href: 'https://example.test/', hash: '' },
    fonts: { size: 0, [Symbol.iterator]: function* () {}, addEventListener() {} },
    styleSheets: [corsSheet, styleEl.sheet], adoptedStyleSheets: [], activeElement: body,
    getSelection: () => null, getElementsByTagName: () => [html, head, link, styleEl, body],
    addEventListener(type, fn) { if (type === 'load') loadHandler = fn; }, removeEventListener() {},
  };
  html.parentNode = doc; for (const n of [html, head, link, styleEl, body]) n.ownerDocument = doc;
  const win = {
    document: doc,
    MutationObserver: class { observe() {} disconnect() {} },
    PerformanceObserver: class { observe() {} disconnect() {} },
    CSSStyleSheet: class { replaceSync(t) { this.cssRules = t.trim() ? [{ type: 1, cssText: t }] : []; } },
    AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
    devicePixelRatio: 1, innerWidth: 1280, innerHeight: 800, scrollX: 0, scrollY: 0,
    performance: { now: () => 1000, getEntriesByType: () => [] },
    getComputedStyle: () => ({ display: 'block', visibility: 'visible', opacity: '1', filter: 'none', transform: 'none', rotate: 'none', scale: 'none', mixBlendMode: 'normal', contentVisibility: 'visible', fontFamily: 'sans-serif' }),
    addEventListener() {}, removeEventListener() {}, URL, setTimeout: () => 0, clearTimeout() {},
  };
  win.window = win; win.top = win; win.globalThis = win; doc.defaultView = win;
  vm.runInNewContext(mirror2ObserverExpression(), win);
  const obs = win.__charioxMirror2.get('s1');
  const snap = obs.snapshot([]);
  assert.equal(snap.sheets.length, 1, 'initial snapshot queues external <link> sheet once');

  // CSS.enable initial flush calls sheetChanged(link) and sheetChanged("imports"): must NOT re-queue unchanged URL.
  obs.sheetChanged(link);
  obs.sheetChanged('imports');
  const d1 = obs.drain();
  assert.equal(d1.sheets.length, 0, 'sheetChanged on unchanged external <link> must not re-queue CDP sheet read');

  // CSSOM edit on readable <style> notified via sheetChanged(styleEl) still mirrors immediately.
  inlineRule = 'body { color: blue; }';
  obs.sheetChanged(styleEl);
  const d2 = obs.drain();
  assert.equal(d2.ops.some(op => op.op === 'css' && op.css.includes('blue')), true, 'CSSOM edit on readable <style> still mirrors via sheetChanged');

  // Real <link> load event still re-queues external sheet via dirty.sheets.
  assert.equal(typeof loadHandler, 'function');
  loadHandler({ target: link });
  const d3 = obs.drain();
  assert.equal(d3.sheets.length, 1, 'real <link> load event must still re-queue external sheet');

  // New href on <link> also re-queues external sheet even if only sheetChanged fires.
  currentHref = 'https://cdn.example.test/app-v2.css';
  obs.sheetChanged(link);
  const d4 = obs.drain();
  assert.equal(d4.sheets.length, 1, 'changed href on <link> must re-queue external sheet');
  assert.equal(d4.sheets[0].url, 'https://cdn.example.test/app-v2.css');
  obs.dispose();
});

// A loading page answers only between long pieces of work. What a message needs besides the read is asked right behind it, so
// the page's next gap answers all of it; once the visible part is out, a read is a single question again.
test('until the visible part is out, a message asks the page everything right behind the read', async () => {
  const run = async (visible, fullPending = 0, closedNow = false) => {
    const sent = [], waiting = [], tab = { tab_id: 't', target_id: 'T', document_id: 'D1' };
    const font = 'https://site.invalid/a.woff2';
    const ops = fullPending || closedNow ? [{ op: 'attr', id: 'n5', name: 'class', value: 'late' }] : [{ op: 'text', id: 'n5', text: 'x' }];
    const answers = { drain: JSON.stringify({ ops, ...(fullPending || closedNow ? { full_pending: 1 } : {}), changed: [], resources: [{ key: 'r1', kind: 'font', url: font }], sheets: [], scroll: [0, 0], focused: null, selection: null, fragment: null, opaque: false, pressed: 0, loaded: 4, closed_candidates: true, snapshot_complete: false, snapshot_viewport_complete: true }),
      fullSheet: { id: 'n2', css: '.late{color:red}' }, activeFontKeys: { active: ['r1'] }, loaded: [], textCodePoints: [120] };
    const connection = { isOpen: () => true, send: (method, params) => {
      const name = method === 'Runtime.evaluate' ? /m\.(\w+)\(/.exec(params.expression)?.[1] ?? 'other' : method;
      sent.push(name);
      const value = name === 'fullSheet' && sent.filter(other => other === name).length > 1 ? null : answers[name] ?? null; // handed out once
      const reply = method === 'Page.getResourceTree' ? { frameTree: { frame: { id: 'F' }, resources: [] } }
        : name === 'customCandidates' ? { result: { objectId: 'none', deepSerializedValue: { type: 'array', value: [] } } }
          : { result: { value } };
      return method === 'Runtime.releaseObjectGroup' ? Promise.resolve({}) : new Promise(resolve => waiting.push(() => resolve(reply)));
    } };
    const world = { connection, sessionId: 'S', frame: { loaderId: 'D1' }, ref: 'm' };
    const header = { snapshot_complete: 'false', snapshot_viewport_complete: String(visible), font_failures: '[]', scroll: '[0,0]', focused: 'null', focus_visible: 'false', selection: 'null', fragment: 'null', page_wheel: 'false', media_playing: 'false' };
    const stream = { tab_id: 't', world, fullPending, issued: 1, acked: 1, document_id: 'D1', policy: 'p', fallback: null, viewportFirst: true, fontRequirements: true, header, sentScroll: [0, 0], resources: new Map(), attrSequence: new Map(), ownScrolls: new Map(), frames: new Map(), frameSlots: new Map(), frameSlot: 0, tilesAt: Date.now(), tileKeys: '', chain: Promise.resolve(), movedAt: 0, wheelDirty: false };
    const host = { protection: 'p', generation: 1, pageSize, scales: new Map(), tabs: new Map([['t', tab]]), displayTarget: async () => tab,
      browser: { connection, documentIdsByTarget: new Map([['T', 'D1']]), sessionsByTarget: new Map([['T', 'S']]) } };
    const mirror = new Mirror2({ host, require: () => stream, assertWebTab: () => {}, streams: new Map([['s', stream]]) });
    mirror.frames = { drain: async () => ({ ops: [], resources: [], changed: [] }), project: (_, source) => source };
    mirror.syncScriptFonts = async () => {}; mirror.resourceBody = async () => null;
    if (closedNow) { let marked = 0; mirror.markClosedHosts = async () => marked++ === 0; }
    const done = mirror.packet(stream, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 1000 }, 'scope', undefined, Date.now() + 1000);
    let over = false, gaps = 0, asked;
    done.finally(() => { over = true; }).catch(() => {});
    while (!over && gaps < 20) { // one gap in the page's work answers what is waiting then
      await new Promise(resolve => setTimeout(resolve, 5));
      asked ??= [...sent];
      if (waiting.length) { gaps++; for (const answer of waiting.splice(0)) answer(); }
    }
    const packet = await done;
    return { ops: packet.ops, asked, gaps, once: ['activeFontKeys', 'loaded', 'customCandidates', 'Page.getResourceTree'].every(name => sent.filter(other => other === name).length === 1) };
  };
  const loading = await run(false), after = await run(true);
  for (const { ops } of [loading, after]) assert.deepEqual(ops, [{ op: 'text', id: 'n5', text: 'x' }]);
  assert.deepEqual(loading.asked, ['drain', 'activeFontKeys', 'loaded', 'textCodePoints', 'customCandidates', 'Page.getResourceTree']);
  assert.equal(loading.once, true, 'an answer already asked for is not asked for again');
  assert.deepEqual(after.asked, ['drain']);
  assert.deepEqual([loading.gaps, after.gaps], [2, 6], 'one gap for the read and its questions, one for who takes the wheel');
  // A new class may need rules the first copy left out: the whole sheet travels with it, asked for in the same gap.
  const styled = await run(false, 1), styledAfter = await run(true, 1);
  assert.deepEqual(styled.ops.filter(op => op.op === 'css'), [{ op: 'css', id: 'n2', css: '.late{color:red}' }]);
  assert.deepEqual([styled.gaps, styledAfter.gaps], [2, 7]);
  // A host already sent turns out to be closed: the message reads twice, and the sheet asked for behind the second read counts.
  const readTwice = await run(false, 0, true);
  assert.equal(readTwice.asked.filter(name => name === 'fullSheet').length, 0, 'the first read did not know of the sheet');
  assert.deepEqual(readTwice.ops.filter(op => op.op === 'css'), [{ op: 'css', id: 'n2', css: '.late{color:red}' }]);
});

// Row 1448: a byte_budget/node_budget refusal unparks only the refusing viewer's parked Tab display at once.
test('a size fallback unparks the same viewer\'s parked Tab display without a viewer round trip', () => {
  const display = (tab_id, observed_by, viewParked, tabDisplay = true) => ({
    subscription_id: `${tab_id}:${observed_by}:${viewParked}:${tabDisplay}`, tab_id, observed_by, tabDisplay, viewParked, watchParked: false, expires: 0,
    get parked() { return Boolean(this.viewParked || this.watchParked); },
    park(parked) { this.viewParked = parked; },
  });
  const mine = display('t', 'viewer', true), otherTab = display('u', 'viewer', true), otherViewer = display('t', 'agent', true), region = display('t', 'viewer', true, false);
  const governed = [], armed = [], timings = [];
  const host = {
    displays: new Map([mine, otherTab, otherViewer, region].map(d => [d.subscription_id, d])),
    cpuGovernor: { setParked: (id, parked) => governed.push([id, parked]) },
    armDisplayExpiry: d => armed.push(d),
    timing: name => timings.push(name),
  };
  const mirror = new Mirror2({ host });
  mirror.unparkForFallback('t', 'viewer');
  assert.equal(mine.parked, false);
  assert.equal(mine.revealNext, true, 'its first picture may be shown at once');
  assert.ok(performance.now() - mine.revealedAt < 1000, 'and its first pictures go as video');
  for (const d of [otherTab, otherViewer, region]) { assert.equal(d.revealNext, undefined); assert.equal(d.revealedAt, undefined); }
  assert.ok(mine.expires > Date.now());
  assert.deepEqual(governed, [[mine.subscription_id, false]]);
  assert.deepEqual(armed, [mine]);
  assert.deepEqual(timings, ['mirror2_fallback_unpark']);
  for (const d of [otherTab, otherViewer, region]) assert.equal(d.parked, true);
  // An already-unparked display is left alone.
  mirror.unparkForFallback('t', 'viewer');
  assert.equal(armed.length, 1);
});

// Row 1448: viewport-first snapshot must reject an over-budget deferred subtree immediately instead of
// shipping a viewport snapshot + tiles packet that continuation drain() would immediately discard.
test('viewport_first snapshot rejects deferred display:none text exceeding byte_budget immediately', async () => {
  const vm = await import('node:vm');
  const { mirror2ObserverExpression } = await import('./kernel-browser-mirror2-observer.mjs');
  class FakeMutationObserver { observe() {} disconnect() {} }
  class FakePerformanceObserver { observe() {} disconnect() {} }
  const runViewportSnapshot = ({ hiddenTextBytes = 0, hiddenTag = 'div', hiddenStyleTextBytes = 0 }) => {
    const all = [];
    const mkEl = (tag, opts = {}) => {
      const attrs = opts.attrs ?? {};
      const map = new Map(Object.entries(attrs));
      const el = {
        nodeType: 1, localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml',
        parentNode: null, childNodes: [], isConnected: true, baseURI: 'https://example.test/',
        attributes: [...map.entries()].map(([name, value]) => ({ name, value })),
        getAttribute: n => map.get(n) ?? null,
        hasAttribute: n => map.has(n),
        getBoundingClientRect: () => opts.rect ?? { x: 0, y: 0, width: 100, height: 20, top: 0, left: 0, right: 100, bottom: 20 },
        matches: () => false, addEventListener() {}, removeEventListener() {},
        scrollLeft: 0, scrollTop: 0, textContent: '',
        _display: opts.display ?? 'block',
        get firstChild() { return this.childNodes[0] ?? null; },
        get nextSibling() { const list = this.parentNode?.childNodes ?? []; const i = list.indexOf(this); return i >= 0 ? list[i + 1] ?? null : null; },
        get parentElement() { return this.parentNode?.nodeType === 1 ? this.parentNode : null; },
        getRootNode() { return doc; },
        appendChild(c) { c.parentNode = this; this.childNodes.push(c); return c; },
      };
      all.push(el);
      return el;
    };
    const mkText = data => ({
      nodeType: 3, data, length: data.length, parentNode: null, isConnected: true,
      get nextSibling() { const list = this.parentNode?.childNodes ?? []; const i = list.indexOf(this); return i >= 0 ? list[i + 1] ?? null : null; },
      getRootNode() { return doc; },
    });
    const html = mkEl('html'), head = mkEl('head'), body = mkEl('body');
    html.appendChild(head); html.appendChild(body);
    const visible = mkEl('p'); visible.appendChild(mkText('visible')); body.appendChild(visible);
    if (hiddenTextBytes > 0) {
      const hidden = mkEl(hiddenTag, { attrs: { hidden: '' }, display: 'none', rect: { x: 0, y: 0, width: 0, height: 0, top: 0, left: 0, right: 0, bottom: 0 } });
      hidden.appendChild(mkText('x'.repeat(hiddenTextBytes)));
      body.appendChild(hidden);
    }
    if (hiddenStyleTextBytes > 0) {
      const css = 'body{color:red}' + ' '.repeat(hiddenStyleTextBytes);
      const st = mkEl('style', { display: 'none', rect: { x: 0, y: 0, width: 0, height: 0, top: 0, left: 0, right: 0, bottom: 0 } });
      st.sheet = { disabled: false, media: { mediaText: '' }, cssRules: [{ cssText: css }] };
      st.appendChild(mkText(css));
      head.appendChild(st);
    }
    const doc = {
      nodeType: 9, compatMode: 'CSS1Compat', readyState: 'complete', title: 'test',
      documentElement: html, head, body, childNodes: [html],
      fonts: { size: 0, addEventListener() {}, removeEventListener() {}, [Symbol.iterator]: function* () {} },
      adoptedStyleSheets: [], activeElement: body, location: { origin: 'https://example.test', hash: '' },
      getElementsByTagName: t => t === '*' ? all : all.filter(e => e.localName === t),
      querySelectorAll: sel => sel.includes('style') ? all.filter(e => e.localName === 'style') : [],
      getSelection: () => null, addEventListener() {}, removeEventListener() {},
      getRootNode() { return doc; },
    };
    html.parentNode = doc;
    for (const n of all) n.ownerDocument = doc;
    const win = {
      document: doc, MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
      AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
      CSSStyleSheet: class { constructor() { this.cssRules = []; } replaceSync(t) { this.cssRules = [{ cssText: t }]; } },
      CSSStyleRule: class {},
      CSSMediaRule: class {},
      CSSSupportsRule: class {},
      CSSLayerBlockRule: class {},
      CSSContainerRule: class {},
      CSSScopeRule: class {},
      CSSGroupingRule: class {},
      CSSLayerStatementRule: class {},
      devicePixelRatio: 1, innerWidth: 1280, innerHeight: 800, scrollX: 0, scrollY: 0,
      performance: { now: () => 1000 },
      getComputedStyle: el => ({ display: el._display ?? 'block', visibility: 'visible', opacity: '1', filter: 'none', transform: 'none', rotate: 'none', scale: 'none', mixBlendMode: 'normal', contentVisibility: 'visible', fontFamily: 'sans-serif', position: 'static', float: 'none', boxSizing: 'content-box', marginTop: '0px', marginBottom: '0px', paddingTop: '0px', paddingBottom: '0px', borderTopWidth: '0px', borderBottomWidth: '0px' }),
      addEventListener() {}, removeEventListener() {}, URL,
      setTimeout: () => 1, clearTimeout() {},
    };
    win.window = win; win.top = win; win.globalThis = win; doc.defaultView = win;
    vm.runInNewContext(mirror2ObserverExpression(), win);
    const obs = win.__charioxMirror2.get('s1');
    try { return obs.snapshot([], { viewport_first: true }); } finally { obs.dispose(); }
  };

  assert.throws(
    () => runViewportSnapshot({ hiddenTextBytes: 1024 * 1024 + 64 }),
    /mirror2:byte_budget/,
    'deferred display:none element with > 1 MiB text node must throw mirror2:byte_budget on snapshot()',
  );
  // Dropped (<script>), opaque (<canvas>), and <style> elements > 1 MiB must NOT false-trigger byte_budget.
  assert.ok(runViewportSnapshot({ hiddenTag: 'script', hiddenTextBytes: 2 * 1024 * 1024 }).nodes.length > 0);
  assert.ok(runViewportSnapshot({ hiddenTag: 'canvas', hiddenTextBytes: 2 * 1024 * 1024 }).nodes.length > 0);
  assert.ok(runViewportSnapshot({ hiddenStyleTextBytes: 2 * 1024 * 1024 }).nodes.length > 0);
});

// Row 1448: stale pipelined credits after a size-budget fallback must return a lightweight fallback
// without re-running mirror2_reset fallback (snapshot + tiles) on the same over-budget document.
test('stale pipelined credits after byte_budget fallback skip mirror2_reset re-snapshot', async () => {
  const policy = { id: 'p1' };
  const tab = { tab_id: 't', target_id: 'T', document_id: 'D1', url: 'https://example.test/' };
  const stream = {
    tab_id: 't', scope: 'viewer', issued: 3, resetAt: 1, acked: 2, document_id: 'D1', policy,
    fallback: 'byte_budget', header: {}, resources: new Map(), attrSequence: new Map(),
    clickSequence: new Map(), ownScrolls: new Map(), frames: new Map(), frameSlots: new Map(), frameSlot: 0, tileKeys: '',
  };
  const timings = [];
  const host = {
    generation: 1, pageSize: () => ({ width: 1280, height: 720 }), scales: new Map([['t', 1]]),
    protection: policy,
    browser: { connection: { isOpen: () => true, send: async () => ({ frameTree: { frame: { loaderId: 'D1' } } }) }, documentIdsByTarget: new Map([['T', 'D1']]), appTabs: { flushDrafts: async () => false } },
    mirrorTarget: async () => tab,
    timing: Object.assign(name => timings.push(name), { event() {} }),
  };
  const mirror = new Mirror2({ host, require: () => stream, streams: new Map([['s', stream]]) });
  const world = { connection: host.browser.connection, sessionId: 'S1', frame: { loaderId: 'D1', url: tab.url }, ref: 'obs' };
  mirror.world = async () => world;
  mirror.syncScriptFonts = async () => {};
  mirror.protectTargets = async () => {};
  mirror.prefetchSheets = () => {};
  let snapshots = 0, tileCalls = 0;
  mirror.snapshotOnce = async () => { snapshots++; throw Object.assign(new Error('should not re-snapshot stale credit'), { mirrorReason: 'byte_budget' }); };
  mirror.tiles = async () => { tileCalls++; return []; };

  const stale = await mirror.packet(stream, { subscription_id: 's', generation: 1, after_sequence: 2 }, 'viewer');
  assert.equal(stale.fallback, 'byte_budget');
  assert.equal(stale.sequence, 4);
  assert.equal(snapshots, 0, 'stale pipelined credit must not trigger snapshotOnce');
  assert.equal(tileCalls, 0, 'stale pipelined credit must not capture tiles');
  assert.ok(!timings.some(t => t.startsWith('mirror2_reset')), 'stale credit must not emit mirror2_reset fallback');

  // A fresh subscription (after_sequence === 0) must still probe the document.
  await mirror.packet(stream, { subscription_id: 's', generation: 1, after_sequence: 0 }, 'viewer');
  assert.equal(snapshots, 1, 'fresh subscription (after_sequence 0) must still probe via snapshotOnce');
});

test('stale pipelined credits after byte_budget fallback wait for mirror_close instead of flooding ahead of video', async () => {
  const policy = { id: 'p1' };
  const tab = { tab_id: 't', target_id: 'T', document_id: 'D1', url: 'https://example.test/' };
  const stream = {
    id: 's', tab_id: 't', scope: 'viewer', issued: 3, resetAt: 1, acked: 2, document_id: 'D1', policy,
    fallback: 'byte_budget', header: {}, resources: new Map(), attrSequence: new Map(),
    clickSequence: new Map(), ownScrolls: new Map(), frames: new Map(), frameSlots: new Map(), frameSlot: 0, tileKeys: '',
  };
  let closed = false;
  const host = {
    generation: 1, pageSize: () => ({ width: 1280, height: 720 }), scales: new Map([['t', 1]]),
    protection: policy,
    browser: { connection: { isOpen: () => true, send: async () => ({ frameTree: { frame: { loaderId: 'D1' } } }) }, documentIdsByTarget: new Map([['T', 'D1']]), appTabs: { flushDrafts: async () => false } },
    mirrorTarget: async () => tab,
    timing: Object.assign(() => {}, { event() {} }),
  };
  const mirror = new Mirror2({ host, require: () => { if (closed) throw new Error('MP-11: stale or foreign mirror'); return stream; }, streams: new Map([['s', stream]]) });
  const world = { connection: host.browser.connection, sessionId: 'S1', frame: { loaderId: 'D1', url: tab.url }, ref: 'obs' };
  mirror.world = async () => world;
  mirror.syncScriptFonts = async () => {};
  mirror.protectTargets = async () => {};
  mirror.prefetchSheets = () => {};

  let settled = false;
  const pending = mirror.packet(stream, { subscription_id: 's', generation: 1, after_sequence: 2 }, 'viewer', undefined, Date.now() + 5000);
  pending.then(() => { settled = true; }, () => { settled = true; });
  await new Promise(resolve => setTimeout(resolve, 25));
  assert.equal(settled, false, 'stale pipelined credit must hold off the wire while video takes over');
  closed = true;
  mirror.dispose(stream);
  await assert.rejects(pending, /stale or foreign mirror/);
  assert.equal(stream.issued, 3, 'cancelled stale credit must never issue a duplicate fallback packet');
});

test('v7 review r2 P2-2: reprioritize() skips non-element root document walk after readyState loading->interactive transition', async () => {
  const vm = await import('node:vm');
  const { installMirror2, MIRROR2_FRAGMENT_BODY } = await import('./kernel-browser-mirror2-observer.mjs');
  class FakeMutationObserver { observe() {} disconnect() {} }
  class FakePerformanceObserver { observe() {} disconnect() {} }
  const docListeners = new Map();
  let now = 1000;
  const mkEl = (tag, y, h = 100, id = null) => {
    const attrs = id ? [{ name: 'id', value: id }] : [];
    const el = {
      nodeType: 1, localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml',
      parentNode: null, childNodes: [], isConnected: true, baseURI: 'https://example.test/',
      get parentElement() { return this.parentNode?.nodeType === 1 ? this.parentNode : null; },
      get firstChild() { return this.childNodes[0] ?? null; },
      get firstElementChild() { return this.childNodes.find(c => c.nodeType === 1) ?? null; },
      get lastElementChild() { return [...this.childNodes].reverse().find(c => c.nodeType === 1) ?? null; },
      getRootNode: () => doc,
      attributes: attrs, style: { cssText: '' },
      getAttribute: n => (n === 'id' ? id : null),
      hasAttribute: n => n === 'id' && id !== null,
      matches: () => false, addEventListener() {}, removeEventListener() {},
      getBoundingClientRect: () => ({ x: 0, y, width: 390, height: h, top: y, left: 0, right: 390, bottom: y + h }),
    };
    return el;
  };
  const html = mkEl('html', 0, 900000), body = mkEl('body', 0, 900000);
  html.childNodes.push(body); body.parentNode = html;
  const allEls = [html, body];
  // 10,500 cards * 2 elements (card + child p) = 21,000+ nodes so snapshot() yields mid-walk during readyState === 'loading'.
  for (let i = 0; i < 10500; i++) {
    const y = i < 6 ? i * 120 : 3000 + i * 120;
    const card = mkEl('div', y, 100, `c-${i}`);
    const inner = mkEl('p', y, 40);
    card.childNodes.push(inner); inner.parentNode = card;
    body.childNodes.push(card); card.parentNode = body;
    allEls.push(card, inner);
  }
  const doc = {
    nodeType: 9, isConnected: true, documentElement: html, body, childNodes: [html], title: 'Loading Test',
    readyState: 'loading', compatMode: 'CSS1Compat', baseURI: 'https://example.test/',
    location: { href: 'https://example.test/', hash: '' },
    fonts: { size: 0, [Symbol.iterator]: function* () {}, addEventListener() {} },
    styleSheets: [], adoptedStyleSheets: [], activeElement: body,
    getAnimations: () => [], getSelection: () => null,
    getElementsByTagName: () => allEls,
    querySelectorAll: () => [],
    addEventListener(type, fn) { if (!docListeners.has(type)) docListeners.set(type, []); docListeners.get(type).push(fn); },
    removeEventListener() {},
  };
  html.parentNode = doc; body.ownerDocument = doc;
  for (const e of allEls) e.ownerDocument = doc;
  const win = {
    document: doc, MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
    AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
    devicePixelRatio: 1, innerWidth: 390, innerHeight: 844, scrollX: 0, scrollY: 0,
    visualViewport: { scale: 1, addEventListener() {}, removeEventListener() {} },
    performance: { now: () => (now += 0.02) },
    getComputedStyle: () => ({
      display: 'block', visibility: 'visible', opacity: '1', filter: 'none', transform: 'none',
      rotate: 'none', scale: 'none', mixBlendMode: 'normal', contentVisibility: 'visible',
      fontFamily: 'sans-serif', position: 'static', float: 'none', overflowX: 'visible', overflowY: 'visible',
      boxSizing: 'border-box', marginTop: '0px', marginBottom: '0px', paddingTop: '0px', paddingBottom: '0px',
      borderTopWidth: '0px', borderBottomWidth: '0px', getPropertyValue: () => '',
    }),
    addEventListener() {}, removeEventListener() {}, URL, TextEncoder,
    setTimeout: () => 1, clearTimeout() {},
  };
  win.window = win; win.top = win; win.globalThis = win; doc.defaultView = win;
  win.MIRROR2_FRAGMENT_BODY = MIRROR2_FRAGMENT_BODY;
  const runObserver = `(${installMirror2.toString()})(css => css, () => [], () => [], () => [])`;
  vm.runInNewContext(runObserver, win);
  const obs = win.__charioxMirror2.get('s-r2-p2-2');

  const first = obs.snapshot([], { viewport_first: true });
  assert.equal(first.snapshot_complete, false, 'loading snapshot yields mid-walk with stack[0].node === doc');

  // Flip readyState to interactive mid-walk; readystatechange installs deferral with walked=true while stack[0] is doc.
  doc.readyState = 'interactive';
  for (const fn of docListeners.get('readystatechange') ?? []) fn();

  // First drain after interactive defers off-band cards onto later and yields with stack[0].node === doc and later.length > 0.
  const d1 = obs.drain(false);
  assert.ok(d1, 'first drain after interactive returns continuation packet');
  // Second drain enters continuation.reprioritize() while stack[0].node === doc and later.length > 0.
  // Before the fix, reprioritize() calls doc.getBoundingClientRect() and throws TypeError.
  let sawViewportComplete = Boolean(d1.snapshot_viewport_complete);
  for (let i = 0; i < 60; i++) {
    const d = obs.drain(false);
    if (!d) break;
    if (d.snapshot_viewport_complete) sawViewportComplete = true;
    if (sawViewportComplete && d.ops.length === 0) break;
  }
  assert.equal(sawViewportComplete, true, 'root document walk completes cleanly without throwing in reprioritize()');
});

test('Row 2271: Mirror2.tiles skips opaqueBoxes during TILE_REFRESH_MS and when all visible tiles have active region displays', async () => {
  const mirror = new Mirror2({ host: { pageSize, scales: new Map() } });
  const calls = [];
  let activeDisplay = false;
  mirror.regions = { hasActiveDisplay: (_stream, id) => activeDisplay && id === 'n5' };
  mirror.evaluate = async (_world, expression) => {
    calls.push(expression);
    if (expression.includes('opaqueBoxes')) return [{ id: 'n5', box: [0, 0, 432, 243], video: true }];
    if (expression.includes('elementPixels')) return { x: 0, y: 0, width: 432, height: 243, data_base64: 'AAAA', opaque: true };
    return {};
  };
  mirror.frames = { opaqueBoxes: async () => [] };
  const world = { ref: 'm' };
  const stream = { frames: new Map(), tileKeys: '', tilesAt: 0, inputAt: 0, movedAt: 0 };

  // Initial reset captures the video and records tileKeys = 'n5'.
  await mirror.tiles(world, { tab_id: 't' }, stream, true, true, false);
  assert.deepEqual(calls, ['m.opaqueBoxes()', 'm.elementPixels("n5",1,524288)']);
  assert.equal(stream.tileKeys, 'n5');

  // 1. Intermediate DOM delta packets within TILE_REFRESH_MS must not call opaqueBoxes() at all.
  calls.length = 0;
  assert.deepEqual(await mirror.tiles(world, { tab_id: 't' }, stream, false, false, false), []);
  assert.deepEqual(await mirror.tiles(world, { tab_id: 't' }, stream, false, true, false), []);
  assert.deepEqual(calls, [], 'non-due delta packets must skip opaqueBoxes() instead of discarding its result');

  // 2. Once the video has an active region video display, tilesDue stays false and quiet packets skip opaqueBoxes().
  activeDisplay = true;
  stream.tilesAt = Date.now() - 2000;
  assert.equal(mirror.tilesDue(stream), false, 'a stream whose visible tiles all have active displays must not wake every TILE_REFRESH_MS');
  assert.deepEqual(await mirror.tiles(world, { tab_id: 't' }, stream, false, true, false), []);
  assert.deepEqual(calls, [], 'backed active-display video must skip opaqueBoxes()');

  // 3. If a hidden opaque tile may have been revealed (tilesPending), tilesDue wakes and checks opaqueBoxes().
  stream.tilesPending = true;
  assert.equal(mirror.tilesDue(stream), true, 'tilesPending still wakes tilesDue to discover newly revealed opaque tiles');
  await mirror.tiles(world, { tab_id: 't' }, stream, false, true, false);
  assert.deepEqual(calls, ['m.opaqueBoxes()'], 'tilesPending triggers opaqueBoxes() once and skips elementPixels for backed video');

  // 4. When the active display closes, tilesDue immediately turns true and captures the fallback still.
  calls.length = 0;
  activeDisplay = false;
  stream.tilesAt = Date.now() - 2000;
  assert.equal(mirror.tilesDue(stream), true, 'closing the active display makes the unbacked tile due again');
  await mirror.tiles(world, { tab_id: 't' }, stream, false, true, false);
  assert.deepEqual(calls, ['m.opaqueBoxes()', 'm.elementPixels("n5",1,524288)']);
});

test('Row 2271: opaqueBoxes skips layersOver hit-testing and Mirror2.tiles queries videoLayers only on screenshot fallback', async () => {
  const vm = await import('node:vm');
  const { mirror2ObserverExpression } = await import('./kernel-browser-mirror2-observer.mjs');
  const { encodePng, decodePng } = await import('./kernel-browser-pixels.mjs');
  class FakeMutationObserver { observe() {} disconnect() {} takeRecords() { return []; } }
  class FakePerformanceObserver { observe() {} disconnect() {} }
  class FakeDOMMatrixReadOnly { constructor() { this.is2D = true; this.a = 1; this.b = 0; this.c = 0; this.d = 1; } }
  const defaultStyle = {
    display: 'block', visibility: 'visible', opacity: '1',
    position: 'static', overflowX: 'visible', overflowY: 'visible',
    transform: 'none', perspective: 'none', filter: 'none', backdropFilter: 'none',
    rotate: 'none', scale: 'none', translate: 'none', contain: 'none', willChange: 'auto',
    contentVisibility: 'visible', mixBlendMode: 'normal', fontFamily: 'sans-serif',
    backgroundColor: 'rgba(0, 0, 0, 0)', backgroundImage: 'none', borderTopLeftRadius: '0px', borderBottomRightRadius: '0px',
    pointerEvents: 'auto', zIndex: 'auto', isolation: 'auto', clipPath: 'none', maskImage: 'none', webkitMaskImage: 'none',
    paddingLeft: '0px', paddingTop: '0px', paddingRight: '0px', paddingBottom: '0px',
    borderLeftWidth: '0px', borderTopWidth: '0px', borderRightWidth: '0px', borderBottomWidth: '0px',
  };
  let hitTests = 0;
  const doc = {
    nodeType: 9, compatMode: 'CSS1Compat', readyState: 'complete', title: 'video-layers',
    baseURI: 'https://example.test/', location: { href: 'https://example.test/', hash: '' },
    styleSheets: [], adoptedStyleSheets: [],
    fonts: { addEventListener() {}, removeEventListener() {}, [Symbol.iterator]: function* () {} },
    activeElement: null, addEventListener() {}, removeEventListener() {}, getSelection: () => null,
    visibilityState: 'visible', fullscreenElement: null,
  };
  const allNodes = [];
  const makeNode = (tag, parent, rect, style = {}, extra = {}) => {
    const node = {
      nodeType: 1, tagName: tag.toUpperCase(), localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml',
      attributes: extra.id ? [{ name: 'id', value: extra.id }] : [], childNodes: [], children: [],
      validity: { customError: false }, validationMessage: '',
      parentNode: parent, parentElement: parent?.nodeType === 1 ? parent : null,
      ownerDocument: doc, isConnected: true, assignedSlot: null, shadowRoot: null, nextElementSibling: null,
      scrollLeft: 0, scrollTop: 0, scrollWidth: rect.width, scrollHeight: rect.height,
      clientLeft: 0, clientTop: 0, clientWidth: rect.width, clientHeight: rect.height,
      offsetWidth: rect.width, offsetHeight: rect.height,
      readyState: extra.readyState ?? 0, controls: false,
      getAttribute: (name) => name === 'id' ? (extra.id ?? null) : null,
      hasAttribute: (name) => name === 'id' && Boolean(extra.id),
      getRootNode: () => doc,
      contains: (other) => other === node,
      getBoundingClientRect: () => ({ x: rect.x, y: rect.y, left: rect.x, top: rect.y, width: rect.width, height: rect.height, right: rect.x + rect.width, bottom: rect.y + rect.height }),
      matches: () => false, querySelectorAll: () => [],
      _style: { ...defaultStyle, ...style },
    };
    if (parent) {
      if (parent.children.length) parent.children[parent.children.length - 1].nextElementSibling = node;
      parent.childNodes.push(node); parent.children.push(node);
    }
    allNodes.push(node);
    return node;
  };
  const html = makeNode('html', null, { x: 0, y: 0, width: 432, height: 784 });
  const body = makeNode('body', html, { x: 0, y: 0, width: 432, height: 784 });
  doc.documentElement = html; doc.body = body; doc.childNodes = [html]; html.parentNode = doc;
  doc.getElementsByTagName = () => allNodes;
  const video = makeNode('video', body, { x: 0, y: 0, width: 320, height: 180 }, {}, { id: 'v', readyState: 4 });
  const scrim = makeNode('div', body, { x: 0, y: 0, width: 320, height: 180 }, { position: 'absolute', backgroundColor: 'rgba(0, 0, 0, 0.5)' }, { id: 'scrim' });
  doc.elementsFromPoint = () => { hitTests++; return [scrim, video, body, html]; };
  const win = {
    document: doc, MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
    DOMMatrixReadOnly: FakeDOMMatrixReadOnly, AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
    ShadowRoot: function ShadowRoot() {}, devicePixelRatio: 1, innerWidth: 432, innerHeight: 784, scrollX: 0, scrollY: 0,
    getComputedStyle: (el) => el._style ?? defaultStyle,
    addEventListener() {}, removeEventListener() {}, setTimeout, clearTimeout,
    requestAnimationFrame: (fn) => setTimeout(fn, 0), cancelAnimationFrame: clearTimeout, performance: { now: () => 0 },
  };
  win.window = win; win.top = win; win.parent = win; doc.defaultView = win;
  vm.runInNewContext(mirror2ObserverExpression(), { ...win, globalThis: win, window: win, document: doc });
  const obs = win.__charioxMirror2.get('s-layers');
  try {
    obs.snapshot();

    const boxes = obs.opaqueBoxes();
    assert.equal(boxes.length, 1);
    assert.equal(boxes[0].video, true, 'opaqueBoxes flags eligible video tiles without running hit tests');
    assert.equal(hitTests, 0, 'opaqueBoxes must not run elementsFromPoint() hit tests');
    assert.deepEqual(JSON.parse(JSON.stringify(obs.videoLayers(boxes[0].id))), [[0, 0, 0, 0.5]], 'videoLayers computes the translucent overlay on demand');
    assert.equal(hitTests, 5, 'videoLayers runs the 5-point hit test only when requested');
  } finally {
    obs.dispose();
  }

  // Verify Mirror2.tiles skips videoLayers when elementPixels succeeds, and uses it when falling back to screenshot.
  const calls = [];
  const px = Buffer.alloc(16 * 16 * 4);
  for (let i = 0; i < px.length; i += 4) { px[i] = 100; px[i + 1] = 60; px[i + 2] = 30; px[i + 3] = 255; }
  const shotPng = encodePng(16, 16, px);
  const mirror = new Mirror2({
    host: {
      pageSize: () => ({ width: 16, height: 16 }),
      scales: new Map([['t', 1]]),
      screenshot: async () => ({ data_base64: shotPng }),
    },
  });
  mirror.frames = { opaqueBoxes: async () => [] };
  let ownPixels = { x: 0, y: 0, width: 16, height: 16, data_base64: shotPng, opaque: true };
  mirror.evaluate = async (_world, expression) => {
    calls.push(expression);
    if (expression.includes('opaqueBoxes')) return [{ id: 'n5', box: [0, 0, 16, 16], video: true }];
    if (expression.includes('elementPixels')) return ownPixels;
    if (expression.includes('videoLayers')) return [[0, 0, 0, 0.5]];
    return {};
  };
  const world = { ref: 'm', connection: { send: async () => ({}) }, sessionId: 's' };
  const stream = { frames: new Map(), frameSlots: new Map(), tileKeys: '', tilesAt: 0, inputAt: 0, movedAt: 0 };
  await mirror.tiles(world, { tab_id: 't' }, stream, true, true, false);
  assert.equal(calls.some(c => c.includes('videoLayers')), false, 'elementPixels path must not call videoLayers');

  calls.length = 0;
  ownPixels = null;
  stream.tilesAt = 0;
  const fallbackTiles = await mirror.tiles(world, { tab_id: 't' }, stream, false, true, false, true);
  assert.equal(calls.some(c => c.includes('videoLayers("n5")')), true, 'screenshot fallback must query videoLayers');
  assert.equal(fallbackTiles.length, 1);
  const out = decodePng(fallbackTiles[0].data_base64);
  assert.deepEqual([...out.pixels.subarray(0, 3)], [200, 120, 60], 'withoutLayers strips the 50% black scrim from screenshot pixels');
});

test('Row 3087: videoLayers refuses translucent inversion under an opaque cover and flags full occlusion', async () => {
  const vm = await import('node:vm');
  const { mirror2ObserverExpression } = await import('./kernel-browser-mirror2-observer.mjs');
  class FakeMutationObserver { observe() {} disconnect() {} takeRecords() { return []; } }
  class FakePerformanceObserver { observe() {} disconnect() {} }
  class FakeDOMMatrixReadOnly { constructor() { this.is2D = true; this.a = 1; this.b = 0; this.c = 0; this.d = 1; } }
  const defaultStyle = {
    display: 'block', visibility: 'visible', position: 'static', zIndex: 'auto', opacity: '1',
    transform: 'none', perspective: 'none', rotate: 'none', scale: 'none', translate: 'none',
    filter: 'none', backdropFilter: 'none', mixBlendMode: 'normal', contain: 'none', willChange: 'auto',
    contentVisibility: 'visible', fontFamily: 'sans-serif',
    clipPath: 'none', maskImage: 'none', webkitMaskImage: 'none', backgroundImage: 'none',
    backgroundColor: 'rgba(0, 0, 0, 0)', borderTopLeftRadius: '0px', borderBottomRightRadius: '0px',
    pointerEvents: 'auto', isolation: 'auto', overflowX: 'visible', overflowY: 'visible',
    paddingLeft: '0px', paddingTop: '0px', paddingRight: '0px', paddingBottom: '0px',
    borderLeftWidth: '0px', borderTopWidth: '0px', borderRightWidth: '0px', borderBottomWidth: '0px',
  };
  const allNodes = [];
  const doc = {
    nodeType: 9, compatMode: 'CSS1Compat', readyState: 'complete', title: 'video-layers-cover',
    baseURI: 'https://example.test/', location: { href: 'https://example.test/', hash: '' },
    documentElement: null, body: null, childNodes: [], activeElement: null, styleSheets: [], adoptedStyleSheets: [],
    fonts: { addEventListener() {}, removeEventListener() {}, [Symbol.iterator]: function* () {} },
    addEventListener() {}, removeEventListener() {}, getSelection: () => null,
    visibilityState: 'visible', fullscreenElement: null,
  };
  const makeNode = (tag, parent, rect, style = {}, extra = {}) => {
    const node = {
      nodeType: 1, localName: tag, tagName: tag.toUpperCase(), namespaceURI: 'http://www.w3.org/1999/xhtml',
      ownerDocument: doc, parentNode: parent, parentElement: parent?.nodeType === 1 ? parent : null, isConnected: true,
      attributes: extra.id ? [{ name: 'id', value: extra.id }] : [], childNodes: [], children: [],
      validity: { customError: false }, validationMessage: '', assignedSlot: null, shadowRoot: null, nextElementSibling: null,
      scrollLeft: 0, scrollTop: 0, scrollWidth: rect.width, scrollHeight: rect.height,
      clientLeft: 0, clientTop: 0, clientWidth: rect.width, clientHeight: rect.height,
      offsetWidth: rect.width, offsetHeight: rect.height, readyState: extra.readyState ?? 0, controls: false,
      getBoundingClientRect: () => ({ x: rect.x, y: rect.y, left: rect.x, top: rect.y, right: rect.x + rect.width, bottom: rect.y + rect.height, width: rect.width, height: rect.height }),
      getRootNode: () => doc, matches: () => false, querySelectorAll: () => [],
      contains: other => { for (let cur = other; cur; cur = cur.parentNode) if (cur === node) return true; return false; },
      hasAttribute: name => name === 'id' && Boolean(extra.id), getAttribute: name => name === 'id' ? (extra.id ?? null) : null,
      _style: { ...defaultStyle, ...style }, ...extra,
    };
    if (parent) {
      if (parent.children.length) parent.children[parent.children.length - 1].nextElementSibling = node;
      parent.childNodes.push(node); parent.children.push(node);
    }
    allNodes.push(node);
    return node;
  };
  const html = makeNode('html', null, { x: 0, y: 0, width: 1280, height: 800 });
  const body = makeNode('body', html, { x: 0, y: 0, width: 1280, height: 800 });
  doc.documentElement = html; doc.body = body; doc.childNodes = [html]; html.parentNode = doc;
  doc.getElementsByTagName = () => allNodes;
  const video = makeNode('video', body, { x: 100, y: 100, width: 600, height: 360 }, {}, { id: 'v', readyState: 4 });
  const scrim = makeNode('div', body, { x: 0, y: 0, width: 1280, height: 800 }, { position: 'fixed', backgroundColor: 'rgba(0, 0, 0, 0.75)' });
  const fullModal = makeNode('div', body, { x: 0, y: 0, width: 1280, height: 800 }, { position: 'fixed', backgroundColor: 'rgb(255, 255, 255)' });
  const centerModal = makeNode('div', body, { x: 250, y: 140, width: 300, height: 260 }, { position: 'fixed', backgroundColor: 'rgb(255, 255, 255)' });
  const centerModalButton = makeNode('button', centerModal, { x: 340, y: 260, width: 120, height: 40 }, { position: 'relative', backgroundColor: 'rgb(1, 108, 162)' });
  const bottomBanner = makeNode('div', body, { x: 0, y: 360, width: 1280, height: 140 }, { position: 'fixed', backgroundColor: 'rgb(255, 255, 255)' });
  const cornerBadge = makeNode('div', body, { x: 105, y: 105, width: 32, height: 24 }, { position: 'fixed', backgroundColor: 'rgb(255, 255, 255)' });
  const secondCornerBadge = makeNode('div', body, { x: 660, y: 105, width: 32, height: 24 }, { position: 'fixed', backgroundColor: 'rgb(255, 255, 255)' });
  const fadedModal = makeNode('div', body, { x: 0, y: 0, width: 1280, height: 800 }, { position: 'fixed', backgroundColor: 'rgb(255, 255, 255)', opacity: '0.5' });
  const titleText = makeNode('h1', body, { x: 100, y: 100, width: 600, height: 360 }, { position: 'fixed', backgroundColor: 'rgba(0, 0, 0, 0)' });
  const consentIframe = makeNode('iframe', body, { x: 0, y: 0, width: 1280, height: 800 }, { position: 'fixed', backgroundColor: 'rgba(0, 0, 0, 0)' });

  let mode = 'fullModal';
  const hitIn = (el, x, y) => { const r = el.getBoundingClientRect(); return x >= r.left && x <= r.right && y >= r.top && y <= r.bottom; };
  doc.elementsFromPoint = (x, y) => {
    const stack = [video, body, html];
    if (hitIn(scrim, x, y)) stack.unshift(scrim);
    if (mode === 'fullModal' && hitIn(fullModal, x, y)) stack.unshift(fullModal);
    if (mode === 'centerModal' && hitIn(centerModal, x, y)) stack.unshift(centerModal);
    if (mode === 'centerModalWithButton' && hitIn(centerModal, x, y)) stack.unshift(centerModal);
    if (mode === 'centerModalWithButton' && hitIn(centerModalButton, x, y)) stack.unshift(centerModalButton);
    if (mode === 'bottomBanner' && hitIn(bottomBanner, x, y)) stack.unshift(bottomBanner);
    if ((mode === 'cornerBadge' || mode === 'twoBadges') && hitIn(cornerBadge, x, y)) stack.unshift(cornerBadge);
    if (mode === 'twoBadges' && hitIn(secondCornerBadge, x, y)) stack.unshift(secondCornerBadge);
    if (mode === 'fadedModal' && hitIn(fadedModal, x, y)) stack.unshift(fadedModal);
    if (mode === 'titleText' && hitIn(titleText, x, y)) stack.unshift(titleText);
    if (mode === 'consentIframe' && hitIn(consentIframe, x, y)) stack.unshift(consentIframe);
    return stack;
  };
  const win = {
    document: doc, MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
    DOMMatrixReadOnly: FakeDOMMatrixReadOnly, AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
    ShadowRoot: function ShadowRoot() {}, devicePixelRatio: 1, innerWidth: 1280, innerHeight: 800, scrollX: 0, scrollY: 0,
    getComputedStyle: el => el._style ?? defaultStyle,
    addEventListener() {}, removeEventListener() {}, setTimeout, clearTimeout,
    requestAnimationFrame: fn => setTimeout(fn, 0), cancelAnimationFrame: clearTimeout, performance: { now: () => 0 },
  };
  win.window = win; win.top = win; win.parent = win; doc.defaultView = win;
  vm.runInNewContext(mirror2ObserverExpression(), { ...win, globalThis: win, window: win, document: doc });
  const obs = win.__charioxMirror2.get('s-layers-cover');
  try {
    obs.snapshot();
    const id = obs.opaqueBoxes()[0].id;
    mode = 'fullModal';
    assert.equal(obs.videoLayers(id), null, 'full opaque modal over backdrop marks video occluded');
    mode = 'consentIframe';
    assert.equal(obs.videoLayers(id), null, 'full consent iframe over backdrop marks video occluded');
    mode = 'centerModal';
    assert.deepEqual(JSON.parse(JSON.stringify(obs.videoLayers(id))), { layers: [[0, 0, 0, 0.75]], exclude: [[150, 40, 300, 260]] }, 'partial centered opaque modal preserves scrim for exposed strips and excludes modal rect');
    mode = 'centerModalWithButton';
    assert.deepEqual(JSON.parse(JSON.stringify(obs.videoLayers(id))), { layers: [[0, 0, 0, 0.75]], exclude: [[240, 160, 120, 40], [150, 40, 300, 260]] }, 'opaque child button inside centered modal still excludes the enclosing modal card rect');
    mode = 'bottomBanner';
    assert.deepEqual(JSON.parse(JSON.stringify(obs.videoLayers(id))), { layers: [[0, 0, 0, 0.75]], exclude: [[0, 260, 600, 100]] }, 'partial bottom opaque banner preserves scrim for exposed top and excludes banner rect');
    mode = 'cornerBadge';
    assert.deepEqual(JSON.parse(JSON.stringify(obs.videoLayers(id))), [[0, 0, 0, 0.75]], 'tiny single-corner badge still preserves scrim inversion');
    mode = 'twoBadges';
    assert.deepEqual(JSON.parse(JSON.stringify(obs.videoLayers(id))), [[0, 0, 0, 0.75]], 'two tiny corner badges still preserve scrim inversion');
    mode = 'fadedModal';
    assert.deepEqual(JSON.parse(JSON.stringify(obs.videoLayers(id))), [[0, 0, 0, 0.75], [255, 255, 255, 0.5]], 'semi-transparent cover is treated as a layer, not an opaque cover');
    mode = 'titleText';
    assert.deepEqual(JSON.parse(JSON.stringify(obs.videoLayers(id))), [[0, 0, 0, 0.75]], 'transparent-bg title text still preserves scrim inversion');
  } finally {
    obs.dispose();
  }
});

test('Row 3087: Mirror2.tiles skips occluded video stills and discards stills raced across layer removal', async () => {
  const { encodePng } = await import('./kernel-browser-pixels.mjs');
  const px = Buffer.alloc(16 * 16 * 4);
  for (let i = 0; i < px.length; i += 4) { px[i] = 200; px[i + 1] = 150; px[i + 2] = 86; px[i + 3] = 255; }
  const shotPng = encodePng(16, 16, px);
  let shots = 0;
  const mirror = new Mirror2({
    host: {
      pageSize: () => ({ width: 16, height: 16 }),
      scales: new Map([['t', 1]]),
      screenshot: async () => { shots += 1; return { data_base64: shotPng }; },
    },
  });
  mirror.frames = { opaqueBoxes: async () => [] };
  let layerAnswers = [null];
  mirror.evaluate = async (_world, expression) => {
    if (expression.includes('opaqueBoxes')) return [{ id: 'n5', box: [0, 0, 16, 16], video: true }];
    if (expression.includes('elementPixels')) return null;
    if (expression.includes('videoLayers')) return layerAnswers.length > 1 ? layerAnswers.shift() : layerAnswers[0];
    return {};
  };
  const world = { ref: 'm', connection: { send: async () => ({}) }, sessionId: 's' };
  const stream = { frames: new Map(), frameSlots: new Map(), tileKeys: '', tilesAt: 0, inputAt: 0, movedAt: 0 };

  // 1. Fully occluded video: no screenshot captured, no modal baked into tile, tilesPending kept true without spinning tilesAt=0.
  const occludedTiles = await mirror.tiles(world, { tab_id: 't' }, stream, false, true, false, true);
  assert.equal(occludedTiles.length, 0, 'occluded video emits no screenshot still');
  assert.equal(shots, 0, 'occluded video skips CDP screenshot completely');
  assert.equal(stream.tilesPending, true, 'occluded video stays pending for when the cover clears');
  assert.ok(stream.tilesAt > 0, 'occluded video keeps tilesAt stamped so tilesDue does not spin-loop');

  // 2. TOCTOU race: backdrop present before screenshot, removed before screenshot returns -> discard raced still.
  layerAnswers = [[[0, 0, 0, 0.75]], []];
  stream.tilesAt = 0;
  stream.tilesPending = false;
  const racedTiles = await mirror.tiles(world, { tab_id: 't' }, stream, false, true, false, true);
  assert.equal(shots, 1, 'screenshot ran once');
  assert.equal(racedTiles.length, 0, 'raced still whose layers changed during capture is discarded instead of blown out 4x');
  assert.equal(stream.tilesPending, true, 'raced still marks tilesPending for prompt clean re-capture');

  // 3. Partial opaque modal over scrim: strips scrim from exposed video edges while keeping modal pixels un-brightened.
  const partialPx = Buffer.alloc(16 * 16 * 4);
  for (let y = 0; y < 16; y++) for (let x = 0; x < 16; x++) {
    const i = (y * 16 + x) * 4;
    if (x >= 4 && x < 12) { partialPx[i] = 1; partialPx[i + 1] = 108; partialPx[i + 2] = 162; partialPx[i + 3] = 255; }
    else { partialPx[i] = 50; partialPx[i + 1] = 38; partialPx[i + 2] = 22; partialPx[i + 3] = 255; }
  }
  const partialPng = encodePng(16, 16, partialPx);
  mirror.host.screenshot = async () => ({ data_base64: partialPng });
  layerAnswers = [{ layers: [[0, 0, 0, 0.75]], exclude: [[4, 0, 8, 16]] }];
  stream.tilesAt = 0;
  stream.tilesPending = false;
  const partialTiles = await mirror.tiles(world, { tab_id: 't' }, stream, false, true, false, true);
  assert.equal(partialTiles.length, 1);
  const { decodePng } = await import('./kernel-browser-pixels.mjs');
  const decodedPartial = decodePng(partialTiles[0].data_base64);
  assert.deepEqual([...decodedPartial.pixels.subarray(0, 3)], [200, 152, 88], 'exposed strip restored so mirrored backdrop counts once');
  assert.deepEqual([...decodedPartial.pixels.subarray(6 * 4, 6 * 4 + 3)], [1, 108, 162], 'modal pixels inside excluded rect are not brightened to cyan');
});

test('Row 2271: Mirror2.build keeps tilesPending false for progress-bar ticks when opaque_count matches backed tiles, and sets it when a hidden or new tile may appear', async () => {
  const policy = { id: 'p1' };
  const tab = { tab_id: 't', target_id: 'T', document_id: 'D1', url: 'https://example.test/' };
  const connection = { isOpen: () => true, send: async () => ({ frameTree: { frame: { loaderId: 'D1' } } }) };
  const world = { connection, sessionId: 'S1', frame: { loaderId: 'D1', url: tab.url }, ref: 'm' };
  const header = {
    snapshot_complete: 'true', font_failures: '[]', scroll: '[0,0]', focused: 'null', focus_visible: 'false',
    selection: 'null', fragment: 'null', page_wheel: 'false', media_playing: 'true',
  };
  const stream = {
    id: 's-build', tab_id: 't', scope: 'viewer', world, issued: 1, resetAt: 1, acked: 1, document_id: 'D1', policy,
    fallback: null, header, sentScroll: [0, 0], resources: new Map(), attrSequence: new Map(), clickSequence: new Map(),
    ownScrolls: new Map(), frames: new Map(), frameSlots: new Map(), frameSlot: 0, tileKeys: 'n5', opaqueCount: 1,
    tilesAt: Date.now() - 2000, tilesPending: false, inputAt: 0, movedAt: 0, hurry: 0,
  };
  const host = {
    protection: policy, generation: 1, pageSize, scales: new Map([['t', 1]]), tabs: new Map([['t', tab]]),
    mirrorTarget: async () => tab,
    browser: { connection, documentIdsByTarget: new Map([['T', 'D1']]), sessionsByTarget: new Map([['T', 'S1']]), appTabs: { flushDrafts: async () => false } },
    timing: Object.assign(() => {}, { event() {} }),
  };
  const mirror = new Mirror2({ host, require: () => stream, assertWebTab: () => {}, streams: new Map([['s-build', stream]]) });
  mirror.regions = { hasActiveDisplay: (_s, id) => id === 'n5', record() {}, noteAttrNodes() {}, endDirectLeasesForNodes() {}, revalidateStreamLeases() {} };
  mirror.world = async () => world;
  mirror.protectTargets = async () => {};
  mirror.syncScriptFonts = async () => {};
  mirror.askWheel = async () => false;
  mirror.askWheelBackground = () => {};
  mirror.sheetOps = async () => [];
  mirror.markClosedHosts = async () => false;
  mirror.frames = { drain: async () => ({ ops: [], resources: [], changed: [] }), project: (_, s) => s, opaqueBoxes: async () => [] };
  let opaqueCalls = 0;
  let nextDelta;
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('opaqueBoxes')) { opaqueCalls++; return [{ id: 'n5', box: [0, 0, 432, 243], video: true }]; }
    if (expr.includes('drain')) return nextDelta;
    return {};
  };

  // 1. Video-only playback tick (opaque_count === 1 === tileKeys.length): zero opaqueBoxes() calls and tilesPending stays false.
  nextDelta = {
    ops: [{ op: 'attr', id: 'n9', name: 'style', value: 'transform: scaleX(0.5)' }, { op: 'text', id: 'n10', text: '0:30' }],
    changed: [], resources: [], sheets: [], snapshot_complete: true, font_failures: [], scroll: [0, 0],
    focused: null, focus_visible: false, selection: null, fragment: null, opaque: true, opaque_count: 1, media_playing: true, pressed: 0, loaded: 0,
  };
  await mirror.build(stream, { subscription_id: 's-build', generation: 1, after_sequence: 1, wait_ms: 0 }, 'viewer', undefined, Date.now() + 1000);
  assert.equal(opaqueCalls, 0, 'video-only progress tick must not run opaqueBoxes()');
  assert.equal(stream.tilesPending, false);
  assert.equal(mirror.tilesDue(stream), false);

  // 2. Exiting fullscreen raises opaque_count from 1 to 2 even with no styling ops -> wakes opaqueBoxes() to discover the unoccluded tile.
  nextDelta = {
    ops: [{ op: 'text', id: 'n10', text: '0:31' }],
    changed: [], resources: [], sheets: [], snapshot_complete: true, font_failures: [], scroll: [0, 0],
    focused: null, focus_visible: false, selection: null, fragment: null, opaque: true, opaque_count: 2, media_playing: true, pressed: 0, loaded: 0,
  };
  await mirror.build(stream, { subscription_id: 's-build', generation: 1, after_sequence: 2, wait_ms: 0 }, 'viewer', undefined, Date.now() + 1000);
  assert.equal(opaqueCalls, 1, 'opaque_count growth (e.g. exiting fullscreen) must wake opaqueBoxes()');

  // 3. Hidden opaque tile already counted (opaque_count: 2 > 1) and styling op arrives -> wakes opaqueBoxes() to discover it.
  stream.tilesAt = Date.now() - 2000;
  nextDelta = {
    ops: [{ op: 'attr', id: 'n20', name: 'style', value: 'display: block' }],
    changed: [], resources: [], sheets: [], snapshot_complete: true, font_failures: [], scroll: [0, 0],
    focused: null, focus_visible: false, selection: null, fragment: null, opaque: true, opaque_count: 2, media_playing: true, pressed: 0, loaded: 0,
  };
  await mirror.build(stream, { subscription_id: 's-build', generation: 1, after_sequence: 3, wait_ms: 0 }, 'viewer', undefined, Date.now() + 1000);
  assert.equal(opaqueCalls, 2, 'styling op with hidden opaque node (opaque_count > known) must run opaqueBoxes()');

  // 4. Hidden/0x0 opaque tiles revealed by size, state, css, adopted, width/height attrs, or external sheets must also wake opaqueBoxes().
  for (const [label, deltaPatch] of [
    ['size', { ops: [{ op: 'size', id: 'n20', size: [320, 180] }] }],
    ['state', { ops: [{ op: 'state', id: 'n20', state: { modal: true } }] }],
    ['css', { ops: [{ op: 'css', id: 'n21', css: '#c{display:block}' }] }],
    ['adopted', { ops: [{ op: 'adopted', id: 'n1', sheets: ['#c{display:block}'] }] }],
    ['attr width', { ops: [{ op: 'attr', id: 'n20', name: 'width', value: '320' }] }],
    ['attr height', { ops: [{ op: 'attr', id: 'n20', name: 'height', value: '180' }] }],
    ['sheets', { ops: [], sheets: [{ id: 'n21', url: 'https://example.test/reveal.css' }] }],
  ]) {
    const before = opaqueCalls;
    stream.tilesAt = Date.now() - 2000;
    stream.tilesPending = false;
    nextDelta = {
      ops: [], changed: [], resources: [], sheets: [], snapshot_complete: true, font_failures: [], scroll: [0, 0],
      focused: null, focus_visible: false, selection: null, fragment: null, opaque: true, opaque_count: 2, media_playing: true, pressed: 0, loaded: 0,
      ...deltaPatch,
    };
    await mirror.build(stream, { subscription_id: 's-build', generation: 1, after_sequence: stream.issued, wait_ms: 0 }, 'viewer', undefined, Date.now() + 1000);
    assert.equal(opaqueCalls, before + 1, `${label} delta with hidden opaque node (opaque_count > known) must wake opaqueBoxes()`);
  }
});

test('Row 2271 review P1: MirrorFrames.drain strips opaque_count from real observer drain output without re-mounting child frames', async () => {
  const vm = await import('node:vm');
  const { mirror2ObserverExpression } = await import('./kernel-browser-mirror2-observer.mjs');
  const { MirrorFrames } = await import('./kernel-browser-mirror2-frames.mjs');
  class FakeMutationObserver { observe() {} disconnect() {} takeRecords() { return []; } }
  class FakePerformanceObserver { observe() {} disconnect() {} }
  class FakeDOMMatrixReadOnly { constructor() { this.is2D = true; this.a = 1; this.b = 0; this.c = 0; this.d = 1; } }
  const defaultStyle = {
    display: 'block', visibility: 'visible', opacity: '1', position: 'static', overflowX: 'visible', overflowY: 'visible',
    transform: 'none', perspective: 'none', filter: 'none', backdropFilter: 'none', rotate: 'none', scale: 'none', translate: 'none',
    contain: 'none', willChange: 'auto', contentVisibility: 'visible', mixBlendMode: 'normal', fontFamily: 'sans-serif',
    paddingLeft: '0px', paddingTop: '0px', paddingRight: '0px', paddingBottom: '0px',
    borderLeftWidth: '0px', borderTopWidth: '0px', borderRightWidth: '0px', borderBottomWidth: '0px',
  };
  const doc = {
    nodeType: 9, compatMode: 'CSS1Compat', readyState: 'complete', title: 'child-frame',
    baseURI: 'https://child.example/', location: { href: 'https://child.example/', hash: '' },
    styleSheets: [], adoptedStyleSheets: [],
    fonts: { addEventListener() {}, removeEventListener() {}, [Symbol.iterator]: function* () {} },
    activeElement: null, addEventListener() {}, removeEventListener() {}, getSelection: () => null,
    visibilityState: 'visible', fullscreenElement: null,
  };
  const allNodes = [];
  const makeNode = (tag, parent) => {
    const node = {
      nodeType: 1, tagName: tag.toUpperCase(), localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml',
      attributes: [], childNodes: [], children: [], validity: { customError: false }, validationMessage: '',
      parentNode: parent, parentElement: parent?.nodeType === 1 ? parent : null,
      ownerDocument: doc, isConnected: true, assignedSlot: null, shadowRoot: null,
      scrollLeft: 0, scrollTop: 0, scrollWidth: 300, scrollHeight: 150, clientLeft: 0, clientTop: 0, clientWidth: 300, clientHeight: 150,
      offsetWidth: 300, offsetHeight: 150, getAttribute: () => null, hasAttribute: () => false, getRootNode: () => doc,
      getBoundingClientRect: () => ({ x: 0, y: 0, left: 0, top: 0, width: 300, height: 150, right: 300, bottom: 150 }),
      matches: () => false, querySelectorAll: () => [], _style: { ...defaultStyle },
    };
    if (parent) { parent.childNodes.push(node); parent.children.push(node); }
    allNodes.push(node);
    return node;
  };
  const html = makeNode('html', null);
  const body = makeNode('body', html);
  makeNode('video', body);
  doc.documentElement = html; doc.body = body; doc.childNodes = [html]; html.parentNode = doc;
  doc.getElementsByTagName = () => allNodes;
  const win = {
    document: doc, MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
    DOMMatrixReadOnly: FakeDOMMatrixReadOnly, AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
    ShadowRoot: function ShadowRoot() {}, devicePixelRatio: 1, innerWidth: 300, innerHeight: 150, scrollX: 0, scrollY: 0,
    getComputedStyle: (el) => el._style ?? defaultStyle,
    addEventListener() {}, removeEventListener() {}, setTimeout, clearTimeout,
    requestAnimationFrame: (fn) => setTimeout(fn, 0), cancelAnimationFrame: clearTimeout, performance: { now: () => 0 },
  };
  win.window = win; win.top = win; win.parent = win; doc.defaultView = win;
  vm.runInNewContext(mirror2ObserverExpression(), { ...win, globalThis: win, window: win, document: doc });
  const obs = win.__charioxMirror2.get('s-child');
  try {
    obs.snapshot();
    const realDelta = JSON.parse(JSON.stringify(obs.drain()));
    assert.equal(realDelta.opaque_count, 1, 'real observer drain() includes opaque_count');

    let forgot = 0;
    const childWorld = { ref: 'c', frame: { id: 'F2' } };
    const entry = { slot: 1, owner: 'n4', child: childWorld, loaderId: 'L2', hostSlot: 0, depth: 1, documentId: 'n1000001', scroll: '[0,0]', fragment: null, opaqueCount: 0, pendingSheets: [] };
    const stream = { frames: new Map([['n4', entry]]), frameSlots: new Map([[1, entry]]), frameSlot: 1 };
    const frames = new MirrorFrames({ evaluate: async () => ({ ...realDelta }), markClosedHosts: async () => false });
    frames.loaderId = async () => 'L2';
    const origForget = frames.forget.bind(frames);
    frames.forget = (...args) => { forgot++; return origForget(...args); };

    const out = await frames.drain(stream, { id: 'p1' }, { tab_id: 't' });
    assert.equal(forgot, 0, 'MirrorFrames.drain must not fail rebaseDelta or forget/remount child frame on opaque_count');
    assert.equal(stream.frames.get('n4'), entry, 'child frame entry stays mounted with intact slot');
    assert.equal(out.opaqueGrew, true, 'child frame opaque_count growth (0 -> 1) is surfaced for tile discovery');
    assert.equal(entry.opaqueCount, 1);
  } finally {
    obs.dispose();
  }
});

test('Rows 1667/1768 review F2/F3: push resync/overflow triggers reset, stale pre-reset pushes are discarded, and leaving pushed metadata is preserved', async () => {
  const policy = { id: 'p1', targets: [] };
  const tab = { tab_id: 't', target_id: 'T', document_id: 'D1', url: 'https://example.test/' };
  const conn = { isOpen: () => true };
  let leaving = false;
  let notified = 0;
  const host = {
    generation: 1, pageSize: () => ({ width: 1280, height: 720 }), scales: new Map([['t', 1]]),
    protection: policy, tabs: new Map([['t', tab]]), stateSignal: { notify: () => { notified++; } },
    browser: { connection: conn, documentIdsByTarget: new Map([['T', 'D1']]), leavingPage: () => leaving, arrivingTargets: new Set(['T']) },
    timing: () => {},
  };
  const stream = {
    id: 's', wire: 2, tab_id: 't', scope: 'viewer', issued: 5, resetAt: 1, document_id: 'D1', policy,
    snapshotCopy: 10, title: 'Before', world: { connection: conn, sessionId: 'S1', contextId: 7 },
    header: {}, resources: new Map(), attrSequence: new Map(), clickSequence: new Map(), ownScrolls: new Map(),
    frames: new Map(), frameSlots: new Map(), frameSlot: 0, tileKeys: '', pushedDeltas: [],
  };
  const mirror = new Mirror2({ host, require: () => stream, streams: new Map([['s', stream]]) });

  // F3: push whose observer copy predates stream.snapshotCopy is discarded.
  mirror.onPushBinding(conn, { method: 'Runtime.bindingCalled', sessionId: 'S1', params: { name: '__charioxMirror2Push', executionContextId: 7, payload: JSON.stringify({ id: 's', copy: 9, delta: { ops: [{ op: 'text', id: 'n2', text: 'stale' }], changed: [], resources: [], sheets: [] } }) } });
  assert.equal(stream.pushedDeltas.length, 0, 'pre-reset push copy < snapshotCopy must be discarded');

  // F2: push resync signal triggers stream.resetAt on non-leaving page.
  mirror.onPushBinding(conn, { method: 'Runtime.bindingCalled', sessionId: 'S1', params: { name: '__charioxMirror2Push', executionContextId: 7, payload: JSON.stringify({ id: 's', copy: 10, resync: true }) } });
  assert.equal(stream.resetAt, 6, 'push resync signal schedules reset');

  // F2: >64 pushed deltas trigger resync instead of silently dropping delta #65.
  stream.resetAt = 1;
  for (let i = 0; i < 65; i++) {
    mirror.onPushBinding(conn, { method: 'Runtime.bindingCalled', sessionId: 'S1', params: { name: '__charioxMirror2Push', executionContextId: 7, payload: JSON.stringify({ id: 's', copy: 10, delta: { ops: [], changed: [], resources: [], sheets: [] } }) } });
  }
  assert.equal(stream.pushedDeltas.length, 0, 'overflow clears truncated pushed delta queue');
  assert.equal(stream.resetAt, 6, 'overflow schedules reset');

  // F2: adoptLeavingPushed preserves resources, title, ownScrolls, and flags leavingNeedsResync when sheets arrive.
  leaving = true;
  stream.ownScrolls.set('n1', '[0,10]');
  const adopted = mirror.adoptLeavingPushed(stream, {
    title: 'After',
    ops: [{ op: 'scroll', id: 'n1', scroll: [0, 10] }, { op: 'text', id: 'n2', text: 'live' }],
    resources: [{ key: 'r1', url: 'https://example.test/a.png', kind: 'image' }],
    sheets: [{ id: 'n3', url: 'https://example.test/new.css' }],
    changed: ['n2'],
  });
  assert.equal(stream.title, 'After', 'leaving pushed title updates stream.title');
  assert.equal(notified, 1, 'leaving pushed title change notifies stateSignal');
  assert.equal(adopted.ops.some(op => op.op === 'scroll'), false, 'ownScroll echo filtered while leaving');
  assert.equal(stream.resources.has('r1'), true, 'leaving pushed resources are registered instead of dropped');
  assert.equal(stream.leavingNeedsResync, true, 'leaving pushed stylesheets mark post-leaving resync');

  // Row 3074: adoptLeavingPushed must convert foreign iframe records via opaque() so
  // the internal `foreign: true` flag never leaks onto the wire and trips validateMirror2Record -> Video fallback.
  stream.leavingNeedsResync = false;
  const foreignRecord = { id: 'n9', parent: 'n1', kind: 'frame', tag: 'iframe', size: [300, 250], foreign: true };
  const unsizedForeign = { id: 'n10', parent: 'n1', kind: 'frame', tag: 'iframe', foreign: true };
  const adoptedForeign = mirror.adoptLeavingPushed(stream, {
    ops: [{ op: 'children', id: 'n1', children: ['n9', 'n10'], nodes: [foreignRecord, unsizedForeign] }],
    resources: [],
    changed: [],
  });
  assert.equal(stream.leavingNeedsResync, true, 'leaving pushed foreign frames mark post-leaving resync');
  const wireNodes = adoptedForeign.ops.find(op => op.op === 'children')?.nodes ?? [];
  assert.equal(wireNodes.length, 2);
  for (const node of wireNodes) {
    assert.equal('foreign' in node, false, `wire node ${node.id} must not carry internal foreign flag`);
    assert.equal(node.kind, 'tile', `unattached leaving foreign frame ${node.id} becomes opaque tile`);
    assert.equal(node.reason, 'cross_origin_frame');
    assert.equal(Array.isArray(node.size) && node.size.length === 2, true, `wire tile ${node.id} must include size`);
  }
  assert.deepEqual(wireNodes[0].size, [300, 250]);
  assert.deepEqual(wireNodes[1].size, [0, 0]);
  assert.equal(foreignRecord.foreign, true, 'caller record is not mutated in place');
});

test('Rows 1667/1768 review F5/F6: leaving cache misses never fall through to Runtime.evaluate or type into wrong element, and text_click queues press+release via click+after', async () => {
  const policy = { id: 'p1', targets: [] };
  const tab = { tab_id: 't', target_id: 'T', document_id: 'D1', url: 'https://example.test/' };
  const conn = { isOpen: () => true, send: async () => ({}) };
  const host = {
    generation: 1, pageSize: () => ({ width: 1280, height: 720 }), scales: new Map([['t', 1]]),
    protection: policy, tabs: new Map([['t', tab]]),
    browser: { connection: conn, documentIdsByTarget: new Map([['T', 'D1']]), sessionsByTarget: new Map([['T', 'S1']]), leavingPage: () => true, arrivingTargets: new Set(['T']) },
    timing: () => {},
  };
  const stream = {
    id: 's', wire: 2, tab_id: 't', scope: 'viewer', issued: 2, resetAt: 1, document_id: 'D1', policy,
    world: { connection: conn, sessionId: 'S1', ref: 'obs', frame: { loaderId: 'D1' } },
    leavingBoxes: new Map([['n10', [10, 20, 120, 30]], ['n1', [0, 0, 1280, 720, 1]]]),
    nodeParents: new Map([['n11', 'n10'], ['n404', 'n1']]),
    maskedNodes: new Set(['n99']),
    lastFocused: 'n5', sentScroll: [0, 0],
    copies: [], introduced: new Map([['n10', 1], ['n5', 1], ['n404', 1], ['n1', 1]]), identity: new Map(),
    attrSequence: new Map(), clickSequence: new Map(),
    frames: new Map(), frameSlots: new Map(), frameSlot: 0,
  };
  const mirror = new Mirror2({ host, require: () => stream, streams: new Map([['s', stream]]) });
  let evalCalls = 0;
  mirror.evaluate = async () => { evalCalls++; throw new Error('must not evaluate while leaving'); };

  // F5/r2-F2: uncached click / focus / text whose ancestor is a scroll-only container (body/html, box[4]===1) must NOT match the container midpoint; scroll MAY use scroll-only containers.
  assert.equal(mirror.canResolveLeaving({ tab_id: 't', input: { kind: 'mirror', subscription_id: 's', action: { kind: 'click', node_id: 'n404', x: 5, y: 5 } } }), false);
  assert.equal(mirror.canResolveLeaving({ tab_id: 't', input: { kind: 'mirror', subscription_id: 's', action: { kind: 'focus', node_id: 'n404' } } }), false);
  assert.equal(mirror.canResolveLeaving({ tab_id: 't', input: { kind: 'mirror', subscription_id: 's', action: { kind: 'click', node_id: 'n10', button: 'right', x: 5, y: 5 } } }), false);
  assert.equal(mirror.canResolveLeaving({ tab_id: 't', input: { kind: 'mirror', subscription_id: 's', action: { kind: 'scroll', node_id: 'n404', x: 5, y: 5, delta_x: 0, delta_y: 40 } } }), true);
  assert.equal(mirror.canResolveLeaving({ tab_id: 't', input: { kind: 'mirror', subscription_id: 's', action: { kind: 'scroll', node_id: 'n999', x: 5, y: 5, delta_x: 0, delta_y: 40 } } }), false);
  assert.equal(mirror.canResolveLeaving({ tab_id: 't', input: { kind: 'mirror', subscription_id: 's', action: { kind: 'click', node_id: 'n99', x: 5, y: 5 } } }), false);
  await assert.rejects(
    mirror.resolveInput(stream, tab, { subscription_id: 's', generation: 1, sequence: 1, action: { kind: 'click', node_id: 'n404', x: 5, y: 5 } }, 'viewer'),
    { code: 'browser_cdp_timeout' },
  );
  assert.equal(evalCalls, 0, 'leaving cache miss must never fall through to Runtime.evaluate');

  // F6: leaving text targeting an uncached DIFFERENT node_id must NOT fall back to typing into lastFocused ('n5').
  assert.equal(mirror.canResolveLeaving({ tab_id: 't', input: { kind: 'mirror', subscription_id: 's', action: { kind: 'text', node_id: 'n404', text: 'abc' } } }), false);
  await assert.rejects(
    mirror.resolveInput(stream, tab, { subscription_id: 's', generation: 1, sequence: 1, action: { kind: 'text', node_id: 'n404', text: 'abc' } }, 'viewer'),
    { code: 'browser_cdp_timeout' },
  );

  // F6: leaving text targeting a cached DIFFERENT node_id uses input.kind==='click' + after (atomic press+release in inputHostTab).
  assert.equal(mirror.canResolveLeaving({ tab_id: 't', input: { kind: 'mirror', subscription_id: 's', action: { kind: 'text', node_id: 'n10', text: 'hi' } } }), true);
  const resolved = await mirror.resolveInput(stream, tab, { subscription_id: 's', generation: 1, sequence: 1, action: { kind: 'text', node_id: 'n10', text: 'hi' } }, 'viewer');
  assert.equal(resolved.input.kind, 'click', 'text targeting another node uses click path for atomic mousePressed+mouseReleased');
  assert.equal(typeof resolved.after, 'function', 'text insertion runs in click after hook with guard');
  assert.equal(evalCalls, 0);

  // r3-F3: adoptLeavingPushed root and container scroll end direct region leases so moved crops retire fail-closed.
  const ended = [];
  mirror.regions = { endDirectLeases: (_s, scrollerId = null) => ended.push(scrollerId) };
  stream.ownScrolls = new Map();
  stream.pageScroll = JSON.stringify([0, 0]);
  stream.scrollEpoch = 0;
  mirror.adoptLeavingPushed(stream, { scroll: [0, 300], ops: [{ op: 'scroll', id: 'n1', scroll: [0, 50] }] });
  assert.deepEqual(ended, [null, 'n1'], 'adoptLeavingPushed must end direct leases on both root and container scroll');
});

test('Row 2564: scroll_to refreshes kernel pointer hover via 1px nudge+return when scrolled, skips after leave/no-op, and avoids Blink dedup on post-scroll move', async () => {
  const policy = { targets: [] };
  const tab = { tab_id: 't', target_id: 'T', document_id: 'D1', url: 'https://example.test/' };
  const mouseMoves = [];
  const connection = {
    isOpen: () => true,
    send: async (method, params) => {
      if (method === 'Input.dispatchMouseEvent' && params?.type === 'mouseMoved') {
        mouseMoves.push([params.x, params.y]);
      }
      return {};
    },
  };
  const world = { connection, sessionId: 'S', frame: { loaderId: 'D1' }, ref: 'm' };
  const stream = {
    tab_id: 't', world, issued: 5, acked: 5, resetAt: 1, document_id: 'D1', policy,
    resources: new Map(), attrSequence: new Map(), identity: new Map(),
    ownScrolls: new Map(), frames: new Map(), frameSlots: new Map(), frameSlot: 0,
    pageScroll: JSON.stringify([0, 0]), scrollEpoch: 0,
  };
  const host = {
    protection: policy, generation: 1, pageSize: () => ({ width: 800, height: 600 }),
    scales: new Map(), tabs: new Map([['t', tab]]),
    browser: { connection, documentIdsByTarget: new Map([['T', 'D1']]), sessionsByTarget: new Map([['T', 'S']]) },
  };
  const mirror = new Mirror2({ host, require: () => stream, streams: new Map([['s', stream]]) });
  mirror.world = async () => world;
  let scrollPos = [0, 0];
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('.point(')) return { x: 200, y: 150, visible: true };
    if (expr.includes('.scrollTo(')) {
      const m = /\.scrollTo\((\{.*\})\)/.exec(expr);
      const arg = m ? JSON.parse(m[1]) : { x: 0, y: 0 };
      scrollPos = [arg.x, arg.y];
      return { pos: scrollPos };
    }
    return null;
  };

  // 1. Hover at (200, 150) records stream.lastPointer once admitted by guard().
  const moveRes = await mirror.resolveInput(stream, tab, { subscription_id: 's', generation: 1, sequence: 5, action: { kind: 'move', node_id: 'n1', x: 10, y: 10 } }, 'viewer');
  assert.deepEqual(moveRes.input, { kind: 'move', x: 200, y: 150 });
  await moveRes.guard();

  // 2. scroll_to that actually moves the page does not block on or emit mouseMoved synchronously,
  // and refreshes hover once after scrolling settles via 1px step and return.
  const scrollRes = await mirror.resolveInput(stream, tab, { subscription_id: 's', generation: 1, sequence: 5, action: { kind: 'scroll_to', node_id: null, x: 0, y: 400 } }, 'viewer');
  await scrollRes.perform();
  assert.deepEqual(mouseMoves, [], 'scroll_to must not synchronously dispatch mouseMoved');
  await new Promise(resolve => setTimeout(resolve, 120));
  assert.deepEqual(mouseMoves, [[201, 150], [200, 150]], 'scroll_to nudges 1px and returns once scrolling settles');

  // 3. A follow-up move at the exact same (200, 150) at the same hoverScrollEpoch does NOT double-nudge.
  mouseMoves.length = 0;
  const sameMove = await mirror.resolveInput(stream, tab, { subscription_id: 's', generation: 1, sequence: 5, action: { kind: 'move', node_id: 'n2', x: 10, y: 10 } }, 'viewer');
  assert.deepEqual(sameMove.input, { kind: 'move', x: 200, y: 150 });
  await sameMove.guard();

  // 4. No-op scroll_to to the same position [0, 400] does NOT emit redundant mouseMoved nudges.
  const noopScroll = await mirror.resolveInput(stream, tab, { subscription_id: 's', generation: 1, sequence: 5, action: { kind: 'scroll_to', node_id: null, x: 0, y: 400 } }, 'viewer');
  await noopScroll.perform();
  await new Promise(resolve => setTimeout(resolve, 120));
  assert.deepEqual(mouseMoves, [], 'no-op scroll_to does not emit spurious mouseMoved');

  // 5. Script/page scroll bumps hoverScrollEpoch; a viewer move at the same viewport coords (200, 150) sets nudge: true
  // and inputHostTab dispatches the 1px step + return with viewScale.
  mirror.adoptLeavingPushed(stream, { scroll: [0, 600], ops: [] });
  const postScriptMove = await mirror.resolveInput(stream, tab, { subscription_id: 's', generation: 1, sequence: 5, action: { kind: 'move', node_id: 'n3', x: 10, y: 10 } }, 'viewer');
  assert.deepEqual(postScriptMove.input, { kind: 'move', x: 200, y: 150, nudge: true }, 'post-scroll same-coord move requests nudge to defeat Blink dedup');
  const { inputHostTab } = await import('./kernel-browser-input.mjs');
  const inputBrowser = {
    committedPageDocument: () => ({ connection, sessionId: 'S' }),
    inputCapture: { run: async (_c, _s, fn) => fn() },
  };
  await inputHostTab(inputBrowser, tab, { kind: 'mirror' }, {
    viewport: { css_width: 800, css_height: 600 },
    viewScale: 0.5,
    documentCurrent: () => true,
    resolveMirror: async () => postScriptMove,
  });
  assert.deepEqual(mouseMoves, [[100.5, 75], [100, 75]], 'inputHostTab nudges 1 CSS px (scaled by viewScale) and returns');

  // 6. After leave, scroll_to does NOT re-hover.
  mouseMoves.length = 0;
  const leaveRes = await mirror.resolveInput(stream, tab, { subscription_id: 's', generation: 1, sequence: 5, action: { kind: 'leave' } }, 'viewer');
  await leaveRes.guard();
  const afterLeaveScroll = await mirror.resolveInput(stream, tab, { subscription_id: 's', generation: 1, sequence: 5, action: { kind: 'scroll_to', node_id: null, x: 0, y: 800 } }, 'viewer');
  await afterLeaveScroll.perform();
  await new Promise(resolve => setTimeout(resolve, 120));
  assert.deepEqual(mouseMoves, [], 'scroll_to after leave must not re-hover');
});

test('Row 2564 settle: N scroll_to steps emit zero mouseMoved during scrolling, at most one refresh after settling, and cancel on wheel, move, press, leave, document change, and close', async () => {
  const policy = { targets: [] };
  const tab = { tab_id: 't', target_id: 'T', document_id: 'D1', url: 'https://example.test/' };
  const mouseMoves = [];
  const connection = {
    isOpen: () => true,
    send: async (method, params) => {
      if (method === 'Input.dispatchMouseEvent' && params?.type === 'mouseMoved') {
        mouseMoves.push([params.x, params.y]);
      }
      return {};
    },
  };
  const world = { connection, sessionId: 'S', frame: { loaderId: 'D1' }, ref: 'm' };
  const makeStream = () => ({
    id: 's', tab_id: 't', world, issued: 5, acked: 5, resetAt: 1, document_id: 'D1', policy,
    resources: new Map(), attrSequence: new Map(), identity: new Map(),
    ownScrolls: new Map(), frames: new Map(), frameSlots: new Map(), frameSlot: 0,
    pageScroll: JSON.stringify([0, 0]), scrollEpoch: 0,
  });
  const stream = makeStream();
  const host = {
    protection: policy, generation: 1, pageSize: () => ({ width: 800, height: 600 }),
    scales: new Map(), tabs: new Map([['t', tab]]),
    browser: { connection, documentIdsByTarget: new Map([['T', 'D1']]), sessionsByTarget: new Map([['T', 'S']]) },
  };
  const streams = new Map([['s', stream]]);
  const mirror = new Mirror2({ host, require: () => stream, streams });
  mirror.world = async () => world;
  let scrollPos = [0, 0];
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('.point(')) return { x: 200, y: 150, visible: true };
    if (expr.includes('.hitCheck(')) return true;
    if (expr.includes('.scrollTo(')) {
      const m = /\.scrollTo\((\{.*\})\)/.exec(expr);
      const arg = m ? JSON.parse(m[1]) : { x: 0, y: 0 };
      scrollPos = [arg.x, arg.y];
      return { pos: scrollPos };
    }
    return null;
  };
  const seedPointer = async () => {
    const moveRes = await mirror.resolveInput(stream, tab, { subscription_id: 's', generation: 1, sequence: 5, action: { kind: 'move', node_id: 'n1', x: 10, y: 10 } }, 'viewer');
    await moveRes.guard();
  };
  const scrollToY = async y => {
    const r = await mirror.resolveInput(stream, tab, { subscription_id: 's', generation: 1, sequence: 5, action: { kind: 'scroll_to', node_id: null, x: 0, y } }, 'viewer');
    await r.perform();
  };

  // N = 8 consecutive scroll_to steps at 15ms cadence: ZERO mouseMoved during all 8 steps, ONE refresh after settle.
  await seedPointer();
  for (let i = 1; i <= 8; i++) {
    await scrollToY(i * 40);
    assert.deepEqual(mouseMoves, [], `step ${i} of 8 must emit zero mouseMoved while scrolling`);
    await new Promise(resolve => setTimeout(resolve, 15));
  }
  assert.deepEqual(mouseMoves, [], 'still zero mouseMoved immediately after the 8th scroll step');
  await new Promise(resolve => setTimeout(resolve, 120));
  assert.deepEqual(mouseMoves, [[201, 150], [200, 150]], 'exactly one 1px nudge+return refresh after scrolling settles');

  // Cancellation 1: a new wheel (scroll) input cancels a pending refresh.
  mouseMoves.length = 0;
  await scrollToY(400);
  const wheelRes = await mirror.resolveInput(stream, tab, { subscription_id: 's', generation: 1, sequence: 5, action: { kind: 'scroll', node_id: 'n1', x: 10, y: 10, delta_x: 0, delta_y: 40 } }, 'viewer');
  await wheelRes.guard();
  await new Promise(resolve => setTimeout(resolve, 120));
  assert.deepEqual(mouseMoves, [], 'wheel step cancels pending post-scroll refresh');

  // Cancellation 2: a real pointer move cancels a pending refresh.
  await scrollToY(460);
  const realMove = await mirror.resolveInput(stream, tab, { subscription_id: 's', generation: 1, sequence: 5, action: { kind: 'move', node_id: 'n1', x: 12, y: 14 } }, 'viewer');
  await realMove.guard();
  await new Promise(resolve => setTimeout(resolve, 120));
  assert.deepEqual(mouseMoves, [], 'real pointer move cancels pending post-scroll refresh');

  // Cancellation 3: a press (click) cancels a pending refresh.
  await scrollToY(520);
  const clickRes = await mirror.resolveInput(stream, tab, { subscription_id: 's', generation: 1, sequence: 5, action: { kind: 'click', node_id: 'n1', x: 10, y: 10 } }, 'viewer');
  await clickRes.guard();
  await new Promise(resolve => setTimeout(resolve, 120));
  assert.deepEqual(mouseMoves, [], 'click/press cancels pending post-scroll refresh');

  // Cancellation 4: leave cancels a pending refresh.
  await scrollToY(580);
  const leaveRes = await mirror.resolveInput(stream, tab, { subscription_id: 's', generation: 1, sequence: 5, action: { kind: 'leave' } }, 'viewer');
  await leaveRes.guard();
  await new Promise(resolve => setTimeout(resolve, 120));
  assert.deepEqual(mouseMoves, [], 'leave cancels pending post-scroll refresh');

  // Cancellation 5: another document cancels a pending refresh.
  await seedPointer();
  await scrollToY(640);
  tab.document_id = 'D2';
  await new Promise(resolve => setTimeout(resolve, 120));
  assert.deepEqual(mouseMoves, [], 'document change cancels pending post-scroll refresh');
  tab.document_id = 'D1';

  // Cancellation 6: stream close/dispose cancels a pending refresh.
  await seedPointer();
  await scrollToY(700);
  mirror.dispose(stream);
  await new Promise(resolve => setTimeout(resolve, 120));
  assert.deepEqual(mouseMoves, [], 'stream dispose cancels pending post-scroll refresh');
});

test('materialize waits while an image request is in-flight instead of caching partial Page.getResourceContent bytes', async () => {
  const bodies = new BrowserResponseBodies();
  const obs = (method, params) => bodies.observe({ sessionId: 'S', method, params });
  const photo = 'https://www.debian.org/Pics/debconf26_group_photo.jpg';
  const partialJpeg = Buffer.concat([Buffer.from([0xff, 0xd8, 0xff, 0xe0]), Buffer.alloc(64, 0x11)]);
  const fullJpeg = Buffer.concat([Buffer.from([0xff, 0xd8, 0xff, 0xe0]), Buffer.alloc(128, 0x22), Buffer.from([0xff, 0xd9])]);
  let getResourceContentCalls = 0;
  const world = {
    sessionId: 'S',
    ref: 'obs',
    frame: { id: 'F', loaderId: 'D1', url: 'https://www.debian.org/' },
    connection: {
      async send(method, params) {
        if (method === 'Page.getResourceTree') return { frameTree: { frame: { id: 'F' }, resources: [{ url: photo }] } };
        if (method === 'Page.getResourceContent') {
          getResourceContentCalls++;
          return { base64Encoded: true, content: partialJpeg.toString('base64') };
        }
        if (method === 'Network.getResponseBody' && params.requestId === 'req-photo') {
          return { base64Encoded: true, body: fullJpeg.toString('base64') };
        }
        throw new Error(`unexpected ${method}`);
      },
    },
  };
  const mirror = new Mirror2({ host: { browser: { responseBodies: bodies } } });
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('.loadedCount()')) return 3;
    if (expr.includes('.loaded()')) return [];
    if (expr.includes('.nearImages(')) return { near: [['r1', 684, 420, 287280]], all: ['r1'], hidden: [] };
    throw new Error(`unexpected eval ${expr}`);
  };
  const stream = {
    tab_id: 't1',
    document_id: 'D1',
    issued: 1,
    acked: 1,
    movedAt: 0,
    pageScroll: '[0,0]',
    frameSlots: new Map(),
    resources: new Map([['r1', { key: 'r1', kind: 'image', url: photo, state: 'new', tries: 0, sent: false }]]),
  };

  // Start the image download: headers received, body still streaming (not finished yet).
  obs('Network.requestWillBeSent', { requestId: 'req-photo', frameId: 'F', loaderId: 'D1', type: 'Image', request: { url: photo, method: 'GET' } });
  obs('Network.responseReceived', { requestId: 'req-photo', frameId: 'F', loaderId: 'D1', type: 'Image', response: { url: photo, status: 200 } });

  // While in-flight, materialize must NOT read partial bytes from Page.getResourceContent or cache entry as ok.
  const whileInFlight = await mirror.materialize(world, stream, null, 3);
  assert.equal(whileInFlight.length, 0, 'must not emit truncated in-flight image');
  assert.equal(getResourceContentCalls, 0, 'must not call Page.getResourceContent while request is pending');
  assert.equal(stream.resources.get('r1').state, 'waiting');

  // Once Network.loadingFinished arrives (even with unchanged page loadedCount=3), materialize retries and emits full bytes.
  obs('Network.loadingFinished', { requestId: 'req-photo' });
  const afterFinish = await mirror.materialize(world, stream, null, 3);
  assert.equal(afterFinish.length, 1, 'must emit image once loadingFinished arrives');
  assert.equal(Buffer.from(afterFinish[0].data_base64, 'base64').equals(fullJpeg), true, 'must emit complete JPEG bytes');
  assert.equal(getResourceContentCalls, 0);

  // A slow/hung download falls back to provisional Page.getResourceContent bytes once pendingUntil expires,
  // and later replaces those provisional bytes with the complete response when Network.loadingFinished arrives.
  const hungPhoto = 'https://www.debian.org/Pics/hung_photo.jpg';
  stream.resources.set('r2', { key: 'r2', kind: 'image', url: hungPhoto, state: 'new', tries: 0, sent: false });
  world.connection.send = async (method, params) => {
    if (method === 'Page.getResourceTree') return { frameTree: { frame: { id: 'F' }, resources: [{ url: hungPhoto }] } };
    if (method === 'Page.getResourceContent') {
      getResourceContentCalls++;
      return { base64Encoded: true, content: partialJpeg.toString('base64') };
    }
    if (method === 'Network.getResponseBody' && params.requestId === 'req-hung') {
      return { base64Encoded: true, body: fullJpeg.toString('base64') };
    }
    throw new Error(`unexpected ${method}`);
  };
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('.loadedCount()')) return 3;
    if (expr.includes('.loaded()')) return [];
    if (expr.includes('.nearImages(')) return { near: [['r2', 684, 420, 287280]], all: ['r2'], hidden: [] };
    throw new Error(`unexpected eval ${expr}`);
  };
  obs('Network.requestWillBeSent', { requestId: 'req-hung', frameId: 'F', loaderId: 'D1', type: 'Image', request: { url: hungPhoto, method: 'GET' } });
  obs('Network.responseReceived', { requestId: 'req-hung', frameId: 'F', loaderId: 'D1', type: 'Image', response: { url: hungPhoto, status: 200, mimeType: 'image/jpeg' } });
  const beforeExpiry = await mirror.materialize(world, stream, null, 3);
  assert.equal(beforeExpiry.length, 0, 'slow request still waits before bounded expiry');
  assert.ok(stream.resources.get('r2').pendingUntil > Date.now(), 'waiting entry records pendingUntil');
  // Expire the request timestamp and verify materialize delivers provisional fallback bytes.
  const reqEntry = [...bodies.requests.values()].find(e => e.requestId === 'req-hung');
  reqEntry.startedAt = Date.now() - 10_000;
  reqEntry.responseAt = Date.now() - 10_000;
  stream.resources.get('r2').pendingUntil = Date.now() - 1;
  const afterExpiry = await mirror.materialize(world, stream, null, 3);
  assert.equal(afterExpiry.length, 1, 'slow/hung request must deliver provisional fallback after bounded wait');
  assert.equal(Buffer.from(afterExpiry[0].data_base64, 'base64').equals(partialJpeg), true);
  assert.equal(stream.resources.get('r2').provisional, true, 'timed-out fallback bytes stay marked provisional');
  assert.equal(getResourceContentCalls, 1);

  // When the slow download later finishes (after the 4 s provisional preview), full bytes replace the provisional ones.
  obs('Network.loadingFinished', { requestId: 'req-hung' });
  const afterLateFinish = await mirror.materialize(world, stream, null, 3);
  assert.equal(afterLateFinish.length, 1, 'completed response must replace earlier provisional fallback bytes');
  assert.equal(Buffer.from(afterLateFinish[0].data_base64, 'base64').equals(fullJpeg), true, 'replacement must deliver complete JPEG bytes');
  assert.equal(stream.resources.get('r2').provisional, false, 'provisional flag clears once complete bytes arrive');
});

test('batched provisional replacements apply both full bodies even when the second read resolves before the first', async () => {
  const bodies = new BrowserResponseBodies();
  const obs = (method, params) => bodies.observe({ sessionId: 'S', method, params });
  const urlA = 'https://www.debian.org/Pics/slow_a.jpg';
  const urlB = 'https://www.debian.org/Pics/slow_b.jpg';
  const partialA = Buffer.concat([Buffer.from([0xff, 0xd8, 0xff, 0xe0]), Buffer.alloc(64, 0x11)]);
  const partialB = Buffer.concat([Buffer.from([0xff, 0xd8, 0xff, 0xe0]), Buffer.alloc(64, 0x22)]);
  const fullA = Buffer.concat([Buffer.from([0xff, 0xd8, 0xff, 0xe0]), Buffer.alloc(128, 0xaa), Buffer.from([0xff, 0xd9])]);
  const fullB = Buffer.concat([Buffer.from([0xff, 0xd8, 0xff, 0xe0]), Buffer.alloc(128, 0xbb), Buffer.from([0xff, 0xd9])]);

  let releaseFirstRead;
  const firstReadGate = new Promise(resolve => { releaseFirstRead = resolve; });
  let secondReadResolved = false;

  const world = {
    sessionId: 'S',
    frame: { id: 'F', loaderId: 'D1' },
    documentId: 'D1',
    ref: 'obs',
    connection: {
      send: async (method, params) => {
        if (method === 'Page.getResourceTree') {
          return { frameTree: { frame: { id: 'F' }, resources: [{ url: urlA }, { url: urlB }] } };
        }
        if (method === 'Page.getResourceContent') {
          const buf = params.url === urlA ? partialA : partialB;
          return { content: buf.toString('base64'), base64Encoded: true };
        }
        if (method === 'Network.getResponseBody') {
          if (params.requestId === 'req-b') {
            secondReadResolved = true;
            queueMicrotask(() => releaseFirstRead());
            return { body: fullB.toString('base64'), base64Encoded: true };
          }
          if (params.requestId === 'req-a') {
            await firstReadGate;
            return { body: fullA.toString('base64'), base64Encoded: true };
          }
        }
        throw new Error(`unexpected CDP ${method}`);
      },
    },
  };

  const mirror = new Mirror2({ host: { browser: { responseBodies: bodies } } });
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('.loadedCount()')) return 2;
    if (expr.includes('.loaded()')) return [];
    if (expr.includes('.nearImages(')) {
      return {
        near: [['r1', 320, 240, 76800], ['r2', 320, 240, 76800]],
        hidden: [],
        all: ['r1', 'r2'],
      };
    }
    return null;
  };
  const stream = {
    tab_id: 'tab-1',
    document_id: 'D1',
    issued: 1,
    movedAt: 0,
    pageScroll: '0,0',
    scrollEpoch: 0,
    loadedCount: -1,
    frameSlots: new Map(),
    resources: new Map([
      ['r1', { key: 'r1', kind: 'image', url: urlA, state: 'new', tries: 0, sent: false }],
      ['r2', { key: 'r2', kind: 'image', url: urlB, state: 'new', tries: 0, sent: false }],
    ]),
  };

  // Both slow images time out past 4 s and deliver provisional previews.
  obs('Network.requestWillBeSent', { requestId: 'req-a', frameId: 'F', loaderId: 'D1', type: 'Image', request: { url: urlA, method: 'GET' } });
  obs('Network.responseReceived', { requestId: 'req-a', frameId: 'F', loaderId: 'D1', type: 'Image', response: { url: urlA, status: 200, mimeType: 'image/jpeg' } });
  obs('Network.requestWillBeSent', { requestId: 'req-b', frameId: 'F', loaderId: 'D1', type: 'Image', request: { url: urlB, method: 'GET' } });
  obs('Network.responseReceived', { requestId: 'req-b', frameId: 'F', loaderId: 'D1', type: 'Image', response: { url: urlB, status: 200, mimeType: 'image/jpeg' } });
  for (const req of bodies.requests.values()) {
    req.startedAt = Date.now() - 10_000;
    req.responseAt = Date.now() - 10_000;
  }
  const previews = await mirror.materialize(world, stream, null, 2);
  assert.equal(previews.length, 2, 'both expired slow images deliver provisional previews');
  assert.equal(stream.resources.get('r1').provisional, true);
  assert.equal(stream.resources.get('r2').provisional, true);

  // Simulate viewer ack pruning of the provisional preview bytes (line 1425): resource buffer is freed,
  // while url and provisionalResourceId remain so late completion can still replace the preview.
  for (const entry of [stream.resources.get('r1'), stream.resources.get('r2')]) {
    entry.resource = entry.preview = null;
    if (!entry.provisional) entry.url = '';
  }

  // Both finish together; startReading prefetches r2 alongside r1, and r2 resolves BEFORE r1.
  obs('Network.loadingFinished', { requestId: 'req-a' });
  obs('Network.loadingFinished', { requestId: 'req-b' });
  const replacements = await mirror.materialize(world, stream, null, 2);
  assert.equal(secondReadResolved, true, 'second prefetched read must have resolved while awaiting first');
  assert.equal(replacements.length, 2, 'both completed images must replace their provisional previews');
  const byKey = new Map(replacements.map(r => [r.key, Buffer.from(r.data_base64, 'base64')]));
  assert.equal(byKey.get('r1')?.equals(fullA), true, 'r1 must receive complete bytes');
  assert.equal(byKey.get('r2')?.equals(fullB), true, 'r2 must receive complete bytes even after out-of-order prefetch');
  assert.equal(stream.resources.get('r1').provisional, false);
  assert.equal(stream.resources.get('r2').provisional, false);
});

test('initial reset waits once for pending @import sub-sheets and delivers imported CSS in the first packet', async () => {
  const policy = { id: 'p1' };
  const tab = { tab_id: 't', target_id: 'T', document_id: 'D1', url: 'https://example.test/' };
  const stream = {
    id: 's', tab_id: 't', scope: 'viewer', issued: 0, resetAt: 1, acked: 0, document_id: 'D1', policy,
    viewportFirst: true, header: {}, resources: new Map(), attrSequence: new Map(),
    clickSequence: new Map(), ownScrolls: new Map(), frames: new Map(), frameSlots: new Map(), frameSlot: 0, tileKeys: '',
  };
  const decode = p => p.encoding === 'deflate' ? JSON.parse(inflateRawSync(Buffer.from(p.packet_base64, 'base64'), { finishFlush: zlib.Z_SYNC_FLUSH }).toString('utf8')) : p;
  let snapCalls = 0, waitCalls = 0, prefetchCalls = 0;
  const host = {
    generation: 1, pageSize: () => ({ width: 768, height: 842 }), scales: new Map([['t', 1]]),
    protection: policy,
    browser: {
      connection: {
        isOpen: () => true,
        send: async (method, params) => {
          if (method === 'Runtime.evaluate') {
            const expr = params.expression;
            if (expr.includes('.snapshot(')) {
              snapCalls++;
              const loaded = snapCalls > 1;
              const snap = {
                root: 'n1', copy: snapCalls,
                nodes: [
                  { id: 'n1', parent: null, kind: 'document' },
                  { id: 'n2', parent: 'n1', kind: 'element', tag: 'html', attrs: {} },
                  { id: 'n3', parent: 'n2', kind: 'element', tag: 'style', attrs: {}, css: loaded ? '.hidecss{display:none}' : '.outer{color:red}' },
                ],
                ops: [], resources: [], sheets: [],
                title: 'Debian', snapshot_complete: false,
                snapshot_viewport_complete: loaded,
                ...(loaded ? {} : { pending_imports: true }),
                font_failures: [], scroll: [0, 0], focused: null, focus_visible: false,
                selection: null, fragment: null, revision: snapCalls, opaque: false,
                closed_candidates: false, full_pending: 0, media_playing: false,
              };
              return { result: { value: JSON.stringify(snap) } };
            }
            if (expr.includes('.waitPendingImports(')) {
              waitCalls++;
              return { result: { value: true } };
            }
            if (expr.includes('.opaqueBoxes()')) return { result: { value: [] } };
          }
          return { result: { value: null } };
        },
      },
      documentIdsByTarget: new Map([['T', 'D1']]),
      sessionsByTarget: new Map([['T', 'S1']]),
      appTabs: { flushDrafts: async () => false },
    },
    mirrorTarget: async () => tab,
    timing: Object.assign(() => {}, { event() {} }),
  };
  const mirror = new Mirror2({ host, require: () => stream, streams: new Map([['s', stream]]) });
  const world = { connection: host.browser.connection, sessionId: 'S1', frame: { loaderId: 'D1', url: tab.url }, ref: 'obs' };
  mirror.world = async () => world;
  mirror.syncScriptFonts = async () => {};
  mirror.protectTargets = async () => {};
  mirror.askWheelBackground = () => {};
  mirror.prefetchSheets = w => { prefetchCalls++; w.sheetReads = new Map(); };
  mirror.sheetOps = async () => [];
  mirror.frames = {
    attach: async () => ({ records: [], ops: [], sheetOps: [], resources: [], opaque: [] }),
    project: (_s, p) => p,
    hasPendingSheets: () => false,
  };

  const packet = decode(await mirror.packet(stream, { subscription_id: 's', generation: 1, after_sequence: 0 }, 'viewer', undefined, Date.now() + 5000));
  assert.equal(waitCalls, 1, 'must wait once for pending @import sub-sheets');
  assert.equal(snapCalls, 2, 'must re-snapshot after @import sub-sheets settle');
  assert.equal(prefetchCalls, 2, 'must refresh sheet prefetch after @import sub-sheets load');
  assert.equal(packet.snapshot_viewport_complete, true, 'first packet delivered to viewer is viewport-complete');
  assert.equal('pending_imports' in packet, false, 'internal pending_imports flag must not leak onto wire packet');
  assert.ok(JSON.stringify(packet.nodes).includes('.hidecss{display:none}'), 'first packet must contain imported CSS');

  // Subsequent resync on the same document_id must NOT wait a second time.
  stream.resetAt = stream.issued + 1;
  snapCalls = 0;
  await mirror.packet(stream, { subscription_id: 's', generation: 1, after_sequence: packet.sequence }, 'viewer', undefined, Date.now() + 5000);
  assert.equal(waitCalls, 1, 'must wait at most once per document_id');

  // Timeout fallback (waitPendingImports returns false) still re-snapshots.
  stream.waitedPendingImportsFor = null;
  stream.resetAt = stream.issued + 1;
  snapCalls = 0;
  let timeoutWaitCalls = 0;
  const origEval = host.browser.connection.send;
  host.browser.connection.send = async (method, params) => {
    if (method === 'Runtime.evaluate' && String(params?.expression ?? '').includes('.waitPendingImports(')) {
      timeoutWaitCalls++;
      return { result: { value: false } };
    }
    return origEval(method, params);
  };
  const timeoutPacket = decode(await mirror.packet(stream, { subscription_id: 's', generation: 1, after_sequence: packet.sequence }, 'viewer', undefined, Date.now() + 5000));
  assert.equal(timeoutWaitCalls, 1, 'waitPendingImports ran on fresh document reset');
  assert.equal(snapCalls, 2, 'timeout fallback must still re-snapshot instead of shipping a stale pre-wait snapshot');
  assert.equal(timeoutPacket.snapshot_viewport_complete, true, 're-snapshot after timeout reports fresh viewport completion');

  // Flush command bypasses waitPendingImports.
  stream.waitedPendingImportsFor = null;
  stream.resetAt = stream.issued + 1;
  snapCalls = 0;
  await mirror.packet(stream, { subscription_id: 's', generation: 1, after_sequence: timeoutPacket.sequence, flush: true }, 'viewer', undefined, Date.now() + 5000);
  assert.equal(timeoutWaitCalls, 1, 'flush must bypass waitPendingImports');
  assert.equal(snapCalls, 1, 'flush must not re-snapshot');
});

test('initial reset waits once for render-blocking stylesheets and delivers styled CSS in the first packet', async () => {
  const policy = { id: 'p1' };
  const tab = { tab_id: 't', target_id: 'T', document_id: 'D1', url: 'https://example.test/' };
  const stream = {
    id: 's', tab_id: 't', scope: 'viewer', issued: 0, resetAt: 1, acked: 0, document_id: 'D1', policy,
    viewportFirst: true, header: {}, resources: new Map(), attrSequence: new Map(),
    clickSequence: new Map(), ownScrolls: new Map(), frames: new Map(), frameSlots: new Map(), frameSlot: 0, tileKeys: '',
  };
  let snapCalls = 0, waitCalls = 0, prefetchCalls = 0;
  const host = {
    generation: 1, pageSize: () => ({ width: 768, height: 842 }), scales: new Map([['t', 1]]),
    protection: policy,
    browser: {
      connection: {
        isOpen: () => true,
        send: async (method, params) => {
          if (method === 'Runtime.evaluate') {
            const expr = params.expression;
            if (expr.includes('.snapshot(')) {
              snapCalls++;
              const loaded = snapCalls > 1;
              const snap = {
                root: 'n1', copy: snapCalls,
                nodes: [
                  { id: 'n1', parent: null, kind: 'document' },
                  { id: 'n2', parent: 'n1', kind: 'element', tag: 'html', attrs: {} },
                  { id: 'n3', parent: 'n2', kind: 'element', tag: 'style', attrs: {}, css: loaded ? 'body{margin:0}' : '' },
                ],
                ops: [], resources: [], sheets: [],
                title: 'Styled', snapshot_complete: false,
                snapshot_viewport_complete: loaded,
                ...(loaded ? {} : { blocking_sheets: true }),
                font_failures: [], scroll: [0, 0], focused: null, focus_visible: false,
                selection: null, fragment: null, revision: snapCalls, opaque: false,
                closed_candidates: false, full_pending: 0, media_playing: false,
              };
              return { result: { value: JSON.stringify(snap) } };
            }
            if (expr.includes('.waitBlockingSheets(')) {
              waitCalls++;
              return { result: { value: true } };
            }
            if (expr.includes('.opaqueBoxes()')) return { result: { value: [] } };
          }
          return { result: { value: null } };
        },
      },
      documentIdsByTarget: new Map([['T', 'D1']]),
      sessionsByTarget: new Map([['T', 'S1']]),
      appTabs: { flushDrafts: async () => false },
    },
    mirrorTarget: async () => tab,
    timing: Object.assign(() => {}, { event() {} }),
  };
  const mirror = new Mirror2({ host, require: () => stream, streams: new Map([['s', stream]]) });
  const world = { connection: host.browser.connection, sessionId: 'S1', frame: { loaderId: 'D1', url: tab.url }, ref: 'obs' };
  mirror.world = async () => world;
  mirror.syncScriptFonts = async () => {};
  mirror.protectTargets = async () => {};
  mirror.askWheelBackground = () => {};
  mirror.prefetchSheets = w => { prefetchCalls++; w.sheetReads = new Map(); };
  mirror.sheetOps = async () => [];
  mirror.frames = {
    attach: async () => ({ records: [], ops: [], sheetOps: [], resources: [], opaque: [] }),
    project: (_s, p) => p,
    hasPendingSheets: () => false,
  };

  const packet = await mirror.packet(stream, { subscription_id: 's', generation: 1, after_sequence: 0 }, 'viewer', undefined, Date.now() + 5000);
  assert.equal(waitCalls, 1, 'must wait once for pending render-blocking stylesheets');
  assert.equal(snapCalls, 2, 'must re-snapshot after render-blocking stylesheets settle');
  assert.equal(prefetchCalls, 2, 'must refresh sheet prefetch after render-blocking stylesheets load');
  assert.equal(packet.snapshot_viewport_complete, true, 'first packet delivered to viewer is viewport-complete and styled');
  assert.equal('blocking_sheets' in packet, false, 'internal blocking_sheets flag must not leak onto the wire packet');
  assert.equal(packet.nodes.find(n => n[0] === 1 && Array.isArray(n) === false), undefined);
  assert.ok(JSON.stringify(packet.nodes).includes('body{margin:0}'), 'first packet must contain loaded stylesheet CSS');

  // A subsequent resync on the same document_id must NOT wait a second time.
  stream.resetAt = stream.issued + 1;
  snapCalls = 0;
  await mirror.packet(stream, { subscription_id: 's', generation: 1, after_sequence: packet.sequence }, 'viewer', undefined, Date.now() + 5000);
  assert.equal(waitCalls, 1, 'must wait at most once per document_id');

  // Timeout fallback (waitBlockingSheets returns false) still re-snapshots so the viewer receives
  // fresh DOM and snapshot_viewport_complete:true once the hold budget has elapsed.
  stream.waitedBlockingSheetsFor = null;
  stream.resetAt = stream.issued + 1;
  snapCalls = 0;
  let timeoutWaitCalls = 0;
  const origEval = host.browser.connection.send;
  host.browser.connection.send = async (method, params) => {
    if (method === 'Runtime.evaluate' && String(params?.expression ?? '').includes('.waitBlockingSheets(')) {
      timeoutWaitCalls++;
      return { result: { value: false } };
    }
    return origEval(method, params);
  };
  const timeoutPacket = await mirror.packet(stream, { subscription_id: 's', generation: 1, after_sequence: packet.sequence }, 'viewer', undefined, Date.now() + 5000);
  assert.equal(timeoutWaitCalls, 1, 'waitBlockingSheets ran on fresh document reset');
  assert.equal(snapCalls, 2, 'timeout fallback must still re-snapshot instead of shipping a stale pre-wait snapshot');
  assert.equal(timeoutPacket.snapshot_viewport_complete, true, 're-snapshot after timeout reports fresh viewport completion');
});

test('non-input DOM mutations coalesce until after animation-frame callbacks while user input and hidden tabs wake immediately', async () => {
  const vm = await import('node:vm');
  const { mirror2ObserverExpression } = await import('./kernel-browser-mirror2-observer.mjs');
  let moCallback = null;
  class FakeMutationObserver { constructor(cb) { moCallback = cb; } observe() {} disconnect() {} takeRecords() { return []; } }
  class FakePerformanceObserver { observe() {} disconnect() {} }
  const mkEl = (tag, attrs = {}) => {
    const map = new Map(Object.entries(attrs));
    return {
      nodeType: 1, localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml',
      parentNode: null, childNodes: [], isConnected: true, baseURI: 'https://example.test/',
      attributes: [...map.entries()].map(([name, value]) => ({ name, value })),
      getAttribute: n => map.get(n) ?? null, hasAttribute: n => map.has(n),
      getAttributeNames: () => [...map.keys()],
      matches: () => false, addEventListener() {}, removeEventListener() {},
      getBoundingClientRect: () => ({ x: 0, y: 0, width: 100, height: 20, top: 0, left: 0, right: 100, bottom: 20 }),
    };
  };
  const html = mkEl('html'), head = mkEl('head'), body = mkEl('body'), mount = mkEl('div', { id: 'mount' });
  const styleEl = mkEl('style', { id: 'cssinjs' });
  styleEl.sheet = { cssRules: [], disabled: false, media: { mediaText: '' }, ownerNode: styleEl };
  html.childNodes = [head, body]; head.parentNode = html; body.parentNode = html;
  head.childNodes = [styleEl]; styleEl.parentNode = head;
  body.childNodes = [mount]; mount.parentNode = body;
  const all = [html, head, styleEl, body, mount];
  const listeners = new Map();
  let nowMs = 5000;
  let nextRafId = 0;
  const rafQueue = new Map();
  const doc = {
    nodeType: 9, compatMode: 'CSS1Compat', readyState: 'complete', title: 'test', hidden: false,
    documentElement: html, head, body, childNodes: [html],
    fonts: { size: 0, addEventListener() {}, removeEventListener() {}, [Symbol.iterator]: function* () {} },
    adoptedStyleSheets: [], activeElement: body, location: { origin: 'https://example.test', hash: '' },
    getElementsByTagName: t => t === '*' ? all : all.filter(e => e.localName === t),
    querySelectorAll: sel => sel.includes('style') ? [styleEl] : [],
    getSelection: () => null,
    addEventListener(type, fn) { (listeners.get(type) ?? listeners.set(type, []).get(type)).push(fn); },
    removeEventListener() {},
    getRootNode() { return doc; },
  };
  html.parentNode = doc;
  for (const n of all) n.ownerDocument = doc;
  const win = {
    document: doc, MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
    AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
    CSSStyleSheet: class { constructor() { this.cssRules = []; } replaceSync(t) { this.cssRules = [{ cssText: t }]; } },
    CSSStyleRule: class {}, CSSMediaRule: class {}, CSSSupportsRule: class {}, CSSLayerBlockRule: class {},
    CSSContainerRule: class {}, CSSScopeRule: class {}, CSSGroupingRule: class {}, CSSLayerStatementRule: class {},
    devicePixelRatio: 1, innerWidth: 1280, innerHeight: 800, scrollX: 0, scrollY: 0,
    performance: { now: () => nowMs },
    getComputedStyle: () => ({ display: 'block', visibility: 'visible', opacity: '1', filter: 'none', transform: 'none', rotate: 'none', scale: 'none', mixBlendMode: 'normal', contentVisibility: 'visible', fontFamily: 'sans-serif', position: 'static', float: 'none', boxSizing: 'content-box', marginTop: '0px', marginBottom: '0px', paddingTop: '0px', paddingBottom: '0px', borderTopWidth: '0px', borderBottomWidth: '0px' }),
    addEventListener(type, fn) { (listeners.get(type) ?? listeners.set(type, []).get(type)).push(fn); },
    removeEventListener() {}, URL,
    requestAnimationFrame: cb => { const id = ++nextRafId; rafQueue.set(id, cb); return id; },
    cancelAnimationFrame: id => { rafQueue.delete(id); },
    setTimeout, clearTimeout,
  };
  win.window = win; win.top = win; win.globalThis = win; doc.defaultView = win;
  vm.runInNewContext(mirror2ObserverExpression(), win);
  const obs = win.__charioxMirror2.get('s-raf');
  try {
    obs.snapshot([], {});
    // 1. Non-input DOM mutation holds waitDrain until after rAF callbacks finish so CSS-in-JS flushes atomically.
    let settled = false;
    const parked = obs.waitDrain(500).then(delta => { settled = true; return delta; });
    const hero = mkEl('div', { class: '_7bs28v' }); hero.ownerDocument = doc; hero.parentNode = mount;
    mount.childNodes.push(hero); all.push(hero);
    moCallback([{ type: 'childList', target: mount, addedNodes: [hero], removedNodes: [] }]);
    await new Promise(r => setTimeout(r, 2));
    assert.equal(settled, false, 'non-input mutation must wait for animation frame before waking waitDrain');
    assert.equal(rafQueue.size, 1, 'observer scheduled one rAF frame wake');
    // Simulate Aphrodite flushing CSS during the same rAF frame.
    styleEl.sheet.cssRules = [{ cssText: '._7bs28v { height: 240px; }' }];
    moCallback([{ type: 'childList', target: styleEl, addedNodes: [], removedNodes: [] }]);
    for (const [id, cb] of [...rafQueue]) { rafQueue.delete(id); cb(nowMs); }
    const delta = await parked;
    assert.ok(JSON.stringify(delta.ops).includes('_7bs28v'), 'hydrated DOM included');
    assert.ok(delta.ops.some(o => o.op === 'css' && String(o.css).includes('height: 240px')), 'same-frame CSS-in-JS flush included in the same delta');

    // 2. User click updates lastInputAt so subsequent DOM mutation wakes immediately without waiting for rAF.
    nowMs = 6000;
    for (const fn of listeners.get('click') ?? []) fn({ composedPath: () => [body], target: body });
    const parkedInput = obs.waitDrain(500);
    const echo = mkEl('p', { id: 'echo' }); echo.ownerDocument = doc; echo.parentNode = mount;
    mount.childNodes.push(echo); all.push(echo);
    moCallback([{ type: 'childList', target: mount, addedNodes: [echo], removedNodes: [] }]);
    const inputDelta = await Promise.race([parkedInput, new Promise((_, rej) => setTimeout(() => rej(new Error('input echo stalled on rAF')), 15))]);
    assert.ok(JSON.stringify(inputDelta.ops).includes('echo'), 'user input echo wakes immediately without waiting for rAF');
    assert.equal(rafQueue.size, 0, 'input-driven mutation must not schedule rAF wake');

    // 3. Hidden/background document wakes immediately without waiting for throttled rAF.
    nowMs = 9000;
    doc.hidden = true;
    const parkedHidden = obs.waitDrain(500);
    const bgNode = mkEl('p', { id: 'bg' }); bgNode.ownerDocument = doc; bgNode.parentNode = mount;
    mount.childNodes.push(bgNode); all.push(bgNode);
    moCallback([{ type: 'childList', target: mount, addedNodes: [bgNode], removedNodes: [] }]);
    const hiddenDelta = await Promise.race([parkedHidden, new Promise((_, rej) => setTimeout(() => rej(new Error('hidden tab stalled on rAF')), 15))]);
    assert.ok(JSON.stringify(hiddenDelta.ops).includes('bg'), 'hidden document mutation wakes immediately');

    // 4. Non-input mutation arriving BEFORE a credit enters read()/drain(), and external wake() (bulk ack),
    //    must keep records coalescing until rAF fires (while forced drain(false, true) for command.flush drains immediately).
    nowMs = 12000;
    doc.hidden = false;
    const betweenNode = mkEl('div', { class: '_between' }); betweenNode.ownerDocument = doc; betweenNode.parentNode = mount;
    mount.childNodes.push(betweenNode); all.push(betweenNode);
    moCallback([{ type: 'childList', target: mount, addedNodes: [betweenNode], removedNodes: [] }]);
    assert.equal(rafQueue.size, 1, 'mutation between credits armed rAF wake');
    const preRead = obs.drain();
    assert.equal(preRead.ops.length, 0, 'non-forced drain() must leave coalescing records pending for waitDrain');
    assert.equal(rafQueue.size, 1, 'non-forced drain() must keep rAF wake armed');
    // Bulk ack wakes parked waitDrain via obs.wake() without cancelling rAF coalescing.
    const parkedAck = obs.waitDrain(500);
    obs.wake();
    const ackDelta = await parkedAck;
    assert.equal(ackDelta.ops.length, 0, 'external obs.wake() must not prematurely drain coalescing records');
    assert.equal(rafQueue.size, 1, 'external obs.wake() must keep rAF wake armed');
    // Now park waitDrain again, flush CSS in the same rAF frame, and verify DOM + CSS arrive atomically.
    const parkedAfter = obs.waitDrain(500);
    styleEl.sheet.cssRules.push({ cssText: '._between { padding: 20px; }' });
    moCallback([{ type: 'childList', target: styleEl, addedNodes: [], removedNodes: [] }]);
    for (const [id, cb] of [...rafQueue]) { rafQueue.delete(id); cb(nowMs); }
    const atomicDelta = await parkedAfter;
    assert.ok(JSON.stringify(atomicDelta.ops).includes('_between'), 'between-credit DOM included after rAF');
    assert.ok(atomicDelta.ops.some(o => o.op === 'css' && String(o.css).includes('padding: 20px')), 'same-frame CSS flush included atomically');
    // 5. Explicit flush (drain(false, true)) forces immediate drain even while rAF is armed.
    const flushNode = mkEl('div', { class: '_flushed' }); flushNode.ownerDocument = doc; flushNode.parentNode = mount;
    mount.childNodes.push(flushNode); all.push(flushNode);
    moCallback([{ type: 'childList', target: mount, addedNodes: [flushNode], removedNodes: [] }]);
    assert.equal(rafQueue.size, 1, 'mutation armed rAF wake before flush');
    const flushed = obs.drain(false, true);
    assert.ok(JSON.stringify(flushed.ops).includes('_flushed'), 'forced drain(false, true) flushes coalescing records immediately');
    assert.equal(rafQueue.size, 0, 'forced drain(false, true) cancels pending rAF wake');
  } finally {
    obs.dispose();
  }
});

test('observer morph() only reuses detached nodes with matching id and class', async () => {
  const vm = await import('node:vm');
  const { mirror2ObserverExpression } = await import('./kernel-browser-mirror2-observer.mjs');
  let moCallback = null;
  class FakeMutationObserver {
    constructor(cb) { moCallback = cb; }
    observe() {}
    disconnect() {}
    takeRecords() { return []; }
  }
  class FakePerformanceObserver { observe() {} disconnect() {} }
  const mkEl = (tag, attrs = {}) => {
    const map = new Map(Object.entries(attrs));
    return {
      nodeType: 1, localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml',
      parentNode: null, parentElement: null, childNodes: [],
      get children() { return this.childNodes.filter(c => c.nodeType === 1); },
      isConnected: true, baseURI: 'https://example.test/',
      get attributes() { return [...map.entries()].map(([name, value]) => ({ name, value })); },
      getAttribute: name => (map.has(name) ? map.get(name) : null),
      setAttribute: (name, value) => { map.set(name, String(value)); },
      hasAttribute: name => map.has(name),
      matches: () => false,
      addEventListener() {}, removeEventListener() {},
      getBoundingClientRect: () => ({ x: 0, y: 0, width: 100, height: 100, top: 0, left: 0, right: 100, bottom: 100 }),
    };
  };
  const mkText = data => ({ nodeType: 3, data, parentNode: null, isConnected: true, ownerDocument: null });
  const attach = (parent, ...kids) => {
    for (const k of kids) {
      k.parentNode = parent;
      if (k.nodeType === 1) k.parentElement = parent;
      k.ownerDocument = doc;
      parent.childNodes.push(k);
    }
  };
  const html = mkEl('html'), head = mkEl('head'), body = mkEl('body');
  const host = mkEl('div', { id: 'host' });
  const skelA = mkEl('div', { class: '_9wgqyv wb-view' });
  const skelB = mkEl('div', { class: '_izxg20 wb-view' });
  const idHost = mkEl('div', { id: 'id-host' });
  const panelOld = mkEl('div', { id: 'panel-a', class: 'box' });
  const listWrap = mkEl('div', { class: 'suggestions' });
  const itemOld = mkEl('div', { class: 'item' });
  const itemTextOld = mkText('Ada');
  const all = [html, head, body, host, skelA, skelB, idHost, panelOld, listWrap, itemOld];
  const doc = {
    nodeType: 9, documentElement: html, body, childNodes: [html], title: 'T', readyState: 'complete',
    compatMode: 'CSS1Compat', baseURI: 'https://example.test/', location: { href: 'https://example.test/', hash: '' },
    fonts: { size: 0, [Symbol.iterator]: function* () {}, addEventListener() {} },
    styleSheets: [], adoptedStyleSheets: [], activeElement: body,
    createElement: tag => mkEl(tag),
    getSelection: () => null, getElementsByTagName: () => all,
    addEventListener() {}, removeEventListener() {},
  };
  html.parentNode = doc; html.ownerDocument = doc;
  attach(html, head, body);
  attach(body, host, idHost, listWrap);
  attach(host, skelA, skelB);
  attach(idHost, panelOld);
  attach(listWrap, itemOld);
  attach(itemOld, itemTextOld);
  const win = {
    document: doc, MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
    AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
    CSSStyleSheet: class { constructor() { this.cssRules = []; } replaceSync(t) { this.cssRules = [{ cssText: t }]; } },
    CSSLayerStatementRule: class {},
    devicePixelRatio: 1, innerWidth: 768, innerHeight: 842, scrollX: 0, scrollY: 0,
    performance: { now: () => 1000, getEntriesByType: () => [] },
    matchMedia: () => ({ matches: true }),
    getComputedStyle: () => ({ display: 'block', visibility: 'visible', opacity: '1', filter: 'none', transform: 'none', rotate: 'none', scale: 'none', mixBlendMode: 'normal', contentVisibility: 'visible', fontFamily: 'sans-serif' }),
    addEventListener() {}, removeEventListener() {}, URL,
    setTimeout: () => 1, clearTimeout() {},
  };
  win.window = win; win.top = win; win.globalThis = win; doc.defaultView = win;
  vm.runInNewContext(mirror2ObserverExpression('s-morph-id'), win);
  const obs = win.__charioxMirror2.get('s-morph-id');
  try {
    const snap = obs.snapshot([], { density: 1 });
    const recOf = pred => snap.nodes.find(pred);
    const hostRec = recOf(n => n.attrs?.id === 'host');
    const idHostRec = recOf(n => n.attrs?.id === 'id-host');
    const skelARec = recOf(n => n.attrs?.class === '_9wgqyv wb-view');
    const skelBRec = recOf(n => n.attrs?.class === '_izxg20 wb-view');
    const panelRec = recOf(n => n.attrs?.id === 'panel-a');
    const itemRec = recOf(n => n.attrs?.class === 'item');
    assert.ok(hostRec && idHostRec && skelARec && skelBRec && panelRec && itemRec, 'initial nodes mirrored');

    // 1a. Replacing skeleton divs with different-class banner divs must NOT morph.
    skelA.isConnected = false; skelB.isConnected = false;
    const bannerA = mkEl('div', { class: '_7bs28v wb-view' });
    const bannerB = mkEl('div', { class: '_7bs28v wb-view' });
    host.childNodes = [];
    attach(host, bannerA, bannerB);
    moCallback([{ type: 'childList', target: host, removedNodes: [skelA, skelB], addedNodes: [bannerA, bannerB] }]);
    const d1 = obs.drain();
    const hostCh = d1.ops.find(o => o.op === 'children' && o.id === hostRec.id);
    assert.ok(hostCh, 'host children op emitted');
    assert.ok(!hostCh.children.includes(skelARec.id), 'different-class banner must not reuse skeleton A node id');
    assert.ok(!hostCh.children.includes(skelBRec.id), 'different-class banner must not reuse skeleton B node id');
    assert.equal(hostCh.nodes.filter(n => n.tag === 'div').length, 2, 'both different-class replacement divs serialize as fresh nodes');

    // 1b. Replacing a panel with the SAME class ('box') but different id ('panel-a' -> 'panel-b') must NOT morph.
    panelOld.isConnected = false;
    const panelNew = mkEl('div', { id: 'panel-b', class: 'box' });
    idHost.childNodes = [];
    attach(idHost, panelNew);
    moCallback([{ type: 'childList', target: idHost, removedNodes: [panelOld], addedNodes: [panelNew] }]);
    const d1b = obs.drain();
    const idHostCh = d1b.ops.find(o => o.op === 'children' && o.id === idHostRec.id);
    assert.ok(idHostCh, 'id-host children op emitted');
    assert.ok(!idHostCh.children.includes(panelRec.id), 'different-id panel with same class must not reuse old panel node id');
    assert.equal(idHostCh.nodes.filter(n => n.attrs?.id === 'panel-b').length, 1, 'different-id panel serializes as fresh node');

    // 2. Rebuilding a suggestion item with the SAME id and class still morphs in place (same id, only text op).
    itemOld.isConnected = false; itemTextOld.isConnected = false;
    const itemNew = mkEl('div', { class: 'item' });
    const itemTextNew = mkText('Bob');
    attach(itemNew, itemTextNew);
    listWrap.childNodes = [];
    attach(listWrap, itemNew);
    moCallback([{ type: 'childList', target: listWrap, removedNodes: [itemOld], addedNodes: [itemNew] }]);
    const d2 = obs.drain();
    assert.ok(d2.ops.some(o => o.op === 'text' && o.text === 'Bob'), 'same-class suggestion item still morphs text in place');
    assert.ok(!d2.ops.some(o => o.op === 'children' && o.nodes?.length), 'same-class morph emits no fresh element nodes');

    // 3. Recursive morph: same-class wrapper morphs, but a different-class child inside it gets a fresh node id.
    itemNew.isConnected = false; itemTextNew.isConnected = false;
    const subSkel = mkEl('div', { class: 'sub-skel' });
    const itemWithChild = mkEl('div', { class: 'item' });
    attach(itemWithChild, subSkel);
    listWrap.childNodes = [];
    attach(listWrap, itemWithChild);
    moCallback([{ type: 'childList', target: listWrap, removedNodes: [itemNew], addedNodes: [itemWithChild] }]);
    const d3 = obs.drain();
    const subSkelRec = d3.ops.find(o => o.op === 'children' && o.id === itemRec.id)?.nodes?.find(n => n.attrs?.class === 'sub-skel');
    assert.ok(subSkelRec, 'nested child serialized under morphed wrapper');
    itemWithChild.isConnected = false; subSkel.isConnected = false;
    const itemWithReal = mkEl('div', { class: 'item' });
    const subReal = mkEl('div', { class: 'sub-real' });
    attach(itemWithReal, subReal);
    listWrap.childNodes = [];
    attach(listWrap, itemWithReal);
    moCallback([{ type: 'childList', target: listWrap, removedNodes: [itemWithChild], addedNodes: [itemWithReal] }]);
    const d4 = obs.drain();
    const itemCh = d4.ops.find(o => o.op === 'children' && o.id === itemRec.id);
    assert.ok(itemCh, 'wrapper kept its id while swapping child');
    assert.ok(!itemCh.children.includes(subSkelRec.id), 'different-class nested child must not reuse detached skeleton id');
    assert.equal(itemCh.nodes.filter(n => n.attrs?.class === 'sub-real').length, 1, 'different-class nested child serializes fresh');
  } finally {
    obs.dispose();
  }
});

test('Row 2430: Mirror2 observer marks password inputs with inert chariox-password="1", strips untrusted chariox-password, and updates on type toggle', async () => {
  const vm = await import('node:vm');
  const { mirror2ObserverExpression } = await import('./kernel-browser-mirror2-observer.mjs');
  let observerCb = null;
  class FakeMutationObserver {
    constructor(cb) { observerCb = cb; }
    observe() {}
    disconnect() {}
    takeRecords() { return []; }
  }
  class FakePerformanceObserver { observe() {} disconnect() {} }
  class FakeDOMMatrixReadOnly { constructor() { this.is2D = true; this.a = 1; this.b = 0; this.c = 0; this.d = 1; } }
  const defaultStyle = {
    display: 'block', visibility: 'visible', opacity: '1', position: 'static', overflowX: 'visible', overflowY: 'visible',
    transform: 'none', perspective: 'none', filter: 'none', backdropFilter: 'none', rotate: 'none', scale: 'none', translate: 'none',
    contain: 'none', willChange: 'auto', contentVisibility: 'visible', mixBlendMode: 'normal', fontFamily: 'sans-serif',
    paddingLeft: '0px', paddingTop: '0px', paddingRight: '0px', paddingBottom: '0px',
    borderLeftWidth: '0px', borderTopWidth: '0px', borderRightWidth: '0px', borderBottomWidth: '0px',
  };
  const doc = {
    nodeType: 9, compatMode: 'CSS1Compat', readyState: 'complete', title: 'pw-test',
    baseURI: 'https://pw.example/', location: { href: 'https://pw.example/', hash: '' },
    styleSheets: [], adoptedStyleSheets: [],
    fonts: { addEventListener() {}, removeEventListener() {}, [Symbol.iterator]: function* () {} },
    activeElement: null, addEventListener() {}, removeEventListener() {}, getSelection: () => null,
    visibilityState: 'visible', fullscreenElement: null,
  };
  const allNodes = [];
  const makeEl = (tag, attrMap, parent) => {
    const map = new Map(Object.entries(attrMap ?? {}));
    const node = {
      nodeType: 1, tagName: tag.toUpperCase(), localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml',
      get attributes() { return [...map.entries()].map(([name, value]) => ({ name, value })); },
      childNodes: [], children: [], validity: { customError: false }, validationMessage: '',
      parentNode: parent, parentElement: parent?.nodeType === 1 ? parent : null,
      ownerDocument: doc, isConnected: true, assignedSlot: null, shadowRoot: null,
      value: '', checked: false, selectedIndex: -1, selectionStart: 0, selectionEnd: 0,
      get type() { return (map.get('type') ?? 'text').toLowerCase(); },
      setAttr(k, v) { if (v === null) map.delete(k); else map.set(k, v); },
      getAttribute: (k) => (map.has(k) ? map.get(k) : null),
      hasAttribute: (k) => map.has(k),
      getRootNode: () => doc,
      getBoundingClientRect: () => ({ x: 0, y: 0, left: 0, top: 0, width: 200, height: 32, right: 200, bottom: 32 }),
      matches: () => false, querySelectorAll: () => [], _style: { ...defaultStyle },
    };
    if (parent) { parent.childNodes.push(node); parent.children.push(node); }
    allNodes.push(node);
    return node;
  };
  const html = makeEl('html', {}, null);
  const body = makeEl('body', {}, html);
  const pw = makeEl('input', { id: 'pw', type: 'password' }, body);
  const spoof = makeEl('input', { id: 'spoof', type: 'text', 'chariox-password': '1' }, body);
  doc.documentElement = html; doc.body = body; doc.childNodes = [html]; html.parentNode = doc;
  doc.getElementsByTagName = () => allNodes;
  const win = {
    document: doc, MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
    DOMMatrixReadOnly: FakeDOMMatrixReadOnly, AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
    ShadowRoot: function ShadowRoot() {}, devicePixelRatio: 1, innerWidth: 390, innerHeight: 684, scrollX: 0, scrollY: 0,
    getComputedStyle: (el) => el._style ?? defaultStyle,
    addEventListener() {}, removeEventListener() {}, setTimeout, clearTimeout,
    requestAnimationFrame: (fn) => setTimeout(fn, 0), cancelAnimationFrame: clearTimeout, performance: { now: () => 0 },
  };
  win.window = win; win.top = win; win.parent = win; doc.defaultView = win;
  vm.runInNewContext(mirror2ObserverExpression(), { ...win, globalThis: win, window: win, document: doc });
  const obs = win.__charioxMirror2.get('s-pw');
  try {
    const snap = JSON.parse(JSON.stringify(obs.snapshot()));
    const byId = new Map(snap.nodes.filter(n => n.attrs?.id).map(n => [n.attrs.id, n]));
    const pwRec = byId.get('pw');
    const spoofRec = byId.get('spoof');
    assert.equal(pwRec.attrs.type, 'text', 'password input still travels as type="text"');
    assert.equal(pwRec.attrs['chariox-password'], '1', 'password input carries inert chariox-password="1"');
    assert.equal(spoofRec.attrs['chariox-password'], undefined, 'untrusted page chariox-password attribute on text input is stripped');

    // Dynamic "Show password" toggle: type="password" -> type="text" re-serializes without chariox-password.
    pw.setAttr('type', 'text');
    observerCb([{ type: 'attributes', target: pw, attributeName: 'type' }]);
    const showDelta = JSON.parse(JSON.stringify(await obs.waitDrain(500)));
    const shownNode = showDelta.ops.flatMap(o => o.nodes ?? []).find(n => n.attrs?.id === 'pw');
    assert.ok(shownNode, 'toggling input type password -> text re-serializes input node');
    assert.equal(shownNode.attrs['chariox-password'], undefined, 'shown password input omits chariox-password');

    // Dynamic hide toggle: type="text" -> type="password" re-serializes with chariox-password="1".
    pw.setAttr('type', 'password');
    observerCb([{ type: 'attributes', target: pw, attributeName: 'type' }]);
    const hideDelta = JSON.parse(JSON.stringify(await obs.waitDrain(500)));
    const hiddenNode = hideDelta.ops.flatMap(o => o.nodes ?? []).find(n => n.attrs?.id === 'pw');
    assert.ok(hiddenNode, 'toggling input type text -> password re-serializes input node');
    assert.equal(hiddenNode.attrs.type, 'text', 'hidden password input still travels as type="text"');
    assert.equal(hiddenNode.attrs['chariox-password'], '1', 'hidden password input restores chariox-password="1"');
  } finally {
    obs.dispose();
  }
});

test('Row 2285 / 1826: noteHidden distinguishes dark-screen plain flush from Home left:true on activeTarget', () => {
  const retired = [];
  const hiddenNotified = [];
  const host = {
    activeTarget: 'target-fg',
    tabs: new Map([
      ['tab-fg', { tab_id: 'tab-fg', target_id: 'target-fg' }],
      ['tab-bg', { tab_id: 'tab-bg', target_id: 'target-bg' }],
    ]),
    noteMirrorHidden: tabId => { hiddenNotified.push(tabId); },
  };
  const mirror = new Mirror2({ host, streams: new Map() });
  const origRetire = mirror.regions.retireStream.bind(mirror.regions);
  mirror.regions.retireStream = (stream, reason) => {
    retired.push({ id: stream.id, reason });
    return origRetire(stream, reason);
  };

  // Dark screen (plain flush without left:true) on activeTarget keeps region leases and does not set stream.left.
  const fgStream = { id: 'm-fg', tab_id: 'tab-fg' };
  mirror.noteHidden(fgStream);
  assert.ok(fgStream.hiddenAt !== undefined, 'dark-screen flush marks hiddenAt for credit fairness');
  assert.equal(Boolean(fgStream.left), false, 'dark-screen flush does not mark stream left');
  assert.deepEqual(retired, [], 'dark-screen flush on activeTarget does not retire region leases');

  // Home / lit lock (flush:true, left:true) on activeTarget immediately sets stream.left and retires region leases.
  mirror.noteHidden(fgStream, { left: true });
  assert.equal(fgStream.left, true, 'left:true marks stream left');
  assert.deepEqual(retired, [{ id: 'm-fg', reason: 'stream_hidden' }], 'left:true retires region leases immediately');

  // Background tab plain flush still retires region leases immediately.
  const bgStream = { id: 'm-bg', tab_id: 'tab-bg' };
  mirror.noteHidden(bgStream);
  assert.deepEqual(retired, [
    { id: 'm-fg', reason: 'stream_hidden' },
    { id: 'm-bg', reason: 'stream_hidden' },
  ], 'background tab flush retires region leases');
  assert.deepEqual(hiddenNotified, ['tab-fg', 'tab-fg', 'tab-bg'], 'host notified on each hide');
});

test('a new document can push while the previous document is still the last one issued', () => {
  const connection = {};
  const tab = { target_id: 'T' };
  const host = { tabs: new Map([['t', tab]]), browser: { documentIdsByTarget: new Map([['T', 'new']]) } };
  const stream = {
    id: 's', wire: 2, tab_id: 't', issued: 4, document_id: 'old', resetAt: 5,
    world: { connection, sessionId: 'session', contextId: 7, frame: { loaderId: 'new' } },
    snapshotCopy: 2,
  };
  const mirror = new Mirror2({ host, streams: new Map([['s', stream]]) });
  const push = (text, copy, context = 7) => mirror.onPushBinding(connection, {
    method: 'Runtime.bindingCalled', sessionId: 'session', params: {
      name: '__charioxMirror2Push', executionContextId: context,
      payload: JSON.stringify({ id: 's', copy, delta: { ops: [{ op: 'text', id: 'n2', text }], changed: [], resources: [], sheets: [] } }),
    },
  });
  push('retired context', 2, 6);
  push('older snapshot', 1);
  push('first', 2);
  push('second', 2);
  host.browser.documentIdsByTarget.set('T', 'next');
  push('retired document', 2);
  assert.deepEqual(mirror.takePushedDeltas(stream)?.ops.map(op => op.text), ['first', 'second']);
  assert.equal(mirror.takePushedDeltas(stream), null);
});

// A small page: one value the page changes, and a viewer that applies every packet. Whatever happens to a change on its
// way, the viewer ends with the page's value.
for (const [kind, name] of [['kept_snapshot', 'pushed after a snapshot whose credit gave up'], ['cancelled', 'read by a credit that is then cancelled'],
  ['failed_credit', 'read by a credit that then fails'], ['order', 'pushed while the next read is asked'], ['order_waiting', 'pushed before the answer a waiting credit gets'],
  ['child_only', 'read from a nested page by a credit that then fails'], ['encoding', 'in a packet that cannot be encoded'], ['encoding_empty', 'after an empty packet that cannot be encoded']]) {
  test(`a page change reaches the viewer: ${name}`, async () => {
    const policy = { id: 'p1' }, tab = { tab_id: 't', target_id: 'T', document_id: 'D1', url: 'https://example.test/' };
    const page = { value: 'v0', pending: [], copy: 0, turn: 0, snapshots: 0 }, hook = {}, lines = [];
    const set = value => { page.value = value; page.pending.push({ op: 'attr', id: 'n2', name: 'title', value }); };
    const state = { scroll: [0, 0], resources: [], sheets: [], focused: null, focus_visible: false, selection: null, media_playing: false, opaque: false, revision: 1, snapshot_complete: true, snapshot_viewport_complete: true };
    const take = () => ({ ...state, turn: ++page.turn, changed: [], loaded: 0, ops: page.pending.splice(0) });
    const snapshot = () => {
      page.snapshots++; page.copy++; page.pending = [];
      return { ...state, root: 'n1', copy: page.copy, ops: [], title: 'x', font_failures: [], fragment: null, closed_candidates: false, full_pending: 0,
        nodes: [{ id: 'n1', parent: null, kind: 'document' }, { id: 'n2', parent: 'n1', kind: 'element', tag: 'html', attrs: { title: page.value } }] };
    };
    const once = async (key, otherwise) => { const run = hook[key]; hook[key] = null; return run ? run() : otherwise(); };
    const send = async (method, { expression = '' }) => {
      if (expression.includes('.snapshot(')) { const value = JSON.stringify(snapshot()); await once('snapshot', () => {}); return { result: { value } }; }
      if (expression.includes('.waitDrain(')) return { result: { value: await once('wait', take) } };
      if (expression.includes('.drain(')) return { result: { value: JSON.stringify(await once('drain', take)) } };
      return { result: { value: expression.includes('.opaqueBoxes()') ? [] : null } };
    };
    const connection = { isOpen: () => true, send };
    const world = { connection, sessionId: 'S1', contextId: 7, frame: { loaderId: 'D1', url: tab.url }, ref: 'obs' };
    const stream = { id: 's', wire: 2, chain: Promise.resolve(), tab_id: 't', scope: 'viewer', issued: 0, resetAt: 0, acked: 0, document_id: null, policy, fallback: null, viewportFirst: true, header: {},
      resources: new Map(), attrSequence: new Map(), clickSequence: new Map(), ownScrolls: new Map(), frames: new Map(), frameSlots: new Map(), frameSlot: 0, tileKeys: '' };
    const host = { generation: 1, pageSize: () => ({ width: 768, height: 842 }), scales: new Map([['t', 1]]), protection: policy, tabs: new Map([['t', tab]]), mirrorTarget: async () => tab,
      browser: { connection, documentIdsByTarget: new Map([['T', 'D1']]), sessionsByTarget: new Map([['T', 'S1']]), appTabs: { flushDrafts: async () => { await once('later', () => {}); return false; } } },
      timing: Object.assign(line => { if (line.startsWith('mirror2_late_change')) lines.push(line); }, { event() {} }) };
    const mirror = new Mirror2({ host, require: () => stream, streams: new Map([['s', stream]]) });
    Object.assign(mirror, { world: async () => world, syncScriptFonts: async () => false, protectTargets: async () => {}, askWheelBackground() {}, askWheel: async () => {}, askBehindRead() {}, refreshFonts: async () => {}, prefetchSheets() {}, sheetOps: async () => [],
      frames: { attach: async () => ({ records: [], ops: [], sheetOps: [], resources: [], opaque: [] }), project: (_stream, source) => source, drain: async () => ({ ops: await once('child', () => []), resources: [], sheetOps: [], changed: [] }), hasPendingSheets: () => false } });
    const push = () => mirror.onPushBinding(connection, { method: 'Runtime.bindingCalled', sessionId: 'S1', params: { name: '__charioxMirror2Push', executionContextId: 7, payload: JSON.stringify({ id: 's', copy: page.copy, delta: take() }) } });
    const viewer = { value: null, sequence: 0 };
    const ask = async (extra = {}, options) => {
      const reply = await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: viewer.sequence, wait_ms: 0, ...extra }, 'viewer', options);
      const packet = reply.encoding === 'deflate' ? JSON.parse(inflateRawSync(Buffer.from(reply.packet_base64, 'base64'), { finishFlush: zlib.Z_SYNC_FLUSH }).toString('utf8')) : reply;
      assert.equal(packet.fallback ?? null, null);
      if (packet.reset) viewer.value = /v\d/.exec(JSON.stringify(packet.nodes))?.[0] ?? null;
      for (const op of packet.ops ?? []) if (op.op === 'attr' && op.name === 'title') viewer.value = op.value;
      viewer.sequence = Math.max(viewer.sequence, packet.sequence);
    };
    let failed = false;
    if (kind === 'kept_snapshot') {
      let answer; const gate = new Promise(resolve => { answer = resolve; }); hook.snapshot = () => gate;
      mirror.busyMs = 60; await assert.rejects(ask(), { code: 'browser_cdp_timeout' }); mirror.busyMs = undefined;
      set('v1'); push(); answer(); failed = true;
    } else {
      await ask();
      if (kind === 'cancelled') { set('v1'); const abort = new AbortController(); hook.later = () => abort.abort(); await assert.rejects(ask({}, { signal: abort.signal })); failed = true; }
      if (kind === 'failed_credit') { set('v1'); hook.later = () => { throw new Error('a later step failed'); }; await assert.rejects(ask(), /a later step failed/); failed = true; }
      if (kind === 'child_only') { set('v1'); const nested = page.pending.splice(0); hook.child = () => nested; hook.later = () => { throw new Error('a later step failed'); }; }
      if (kind.startsWith('encoding')) {
        if (kind === 'encoding') set('v1');
        const encode = mirror.encode.bind(mirror); mirror.encode = async () => { mirror.encode = encode; throw new Error('encoding failed'); };
      }
      if (kind === 'child_only' || kind.startsWith('encoding')) { await assert.rejects(ask(), /failed/); failed = true; if (kind === 'encoding_empty') set('v1'); }
      if (kind === 'order') { set('v1'); hook.drain = () => { push(); set('v2'); return take(); }; }
      if (kind === 'order_waiting') { hook.wait = () => { set('v1'); push(); set('v2'); return take(); }; await ask({ wait_ms: 200 }); }
    }
    for (let i = 0; i < 4; i++) await ask(i === 0 && failed ? { resend: true } : {});
    assert.equal(viewer.value, page.value);
    assert.deepEqual(lines, [`mirror2_late_change ${kind === 'order_waiting' ? 'order' : ['order', 'kept_snapshot'].includes(kind) ? kind : 'failed_credit'}`], 'one line for the one change');
    assert.equal(page.snapshots, ['order', 'order_waiting', 'kept_snapshot'].includes(kind) ? 1 : 2, 'only a failed credit takes the page again');
  });
}

test('a pushed change newer than the answer waits for the next packet', () => {
  const mirror = new Mirror2({ host: {}, streams: new Map() }), op = text => ({ op: 'text', id: 'n2', text });
  const stream = { pushedDeltas: [{ copy: 1, delta: { turn: 1, ops: [op('first')] } }, { copy: 1, delta: { turn: 3, ops: [op('third')] } }] };
  assert.deepEqual(mirror.received(stream, { turn: 2, ops: [op('second')] }, 2, false).ops.map(entry => entry.text), ['first', 'second']);
  assert.deepEqual(mirror.received(stream, { turn: 4, ops: [] }, 1, false).ops.map(entry => entry.text), ['third']);
});

test('a failed credit without changes, or on a page that is leaving, asks for no snapshot at once', () => {
  const lines = [], leaving = { now: false }, tab = { tab_id: 't', target_id: 'T' };
  const host = { tabs: new Map([['t', tab]]), browser: { documentIdsByTarget: new Map([['T', 'D1']]), leavingPage: () => leaving.now }, timing: line => lines.push(line) };
  const mirror = new Mirror2({ host, streams: new Map() }), stream = { tab_id: 't', document_id: 'D1', issued: 4, resetAt: 1, world: {} };
  mirror.received(stream, { turn: 1, ops: [] }, 0, false); mirror.creditFailed(stream);
  assert.deepEqual([stream.resetAt, lines.length], [1, 0]);
  leaving.now = true; mirror.received(stream, { turn: 2, ops: [{ op: 'text', id: 'n2', text: 'a' }] }, 0, false); mirror.creditFailed(stream);
  assert.deepEqual([stream.resetAt, stream.leavingNeedsResync], [1, true]);
  leaving.now = false; host.browser.documentIdsByTarget.set('T', 'D2'); mirror.received(stream, { turn: 3, ops: [{ op: 'text', id: 'n2', text: 'b' }] }, 0, false); mirror.creditFailed(stream);
  assert.equal(stream.resetAt, 1, 'a new document starts with a snapshot anyway');
});

test('Row 3011: Mirror2 never snapshots uncommitted about:blank of a deferred tab past 250ms, and delivers the real document once committed', async () => {
  const policy = { unknown: false, revision: 0, values: [], targets: [] };
  const tab = { tab_id: 't-def', target_id: 'T-def', document_id: 'blank-doc', url: 'https://example.com/' };
  const pageFramesByTarget = new Map([['T-def', { frame: { loaderId: 'blank-doc', url: 'about:blank' } }]]);
  const documentIdsByTarget = new Map([['T-def', 'blank-doc']]);
  let resolveMove;
  const deferredRestoreTabs = new Map([['t-def', { url: 'https://example.com/', title: 'Example Domain', blankDocId: 'blank-doc', navigated: true }]]);
  let snapshotDocs = [];
  const connection = {
    isOpen: () => true,
    send: async (method, { expression = '' } = {}) => {
      if (method === 'Page.getFrameTree') {
        const curDoc = documentIdsByTarget.get('T-def');
        const curUrl = pageFramesByTarget.get('T-def')?.frame?.url ?? 'about:blank';
        return { frameTree: { frame: { id: 'F1', loaderId: curDoc, url: curUrl } } };
      }
      if (expression.includes('.snapshot(')) {
        const curDoc = documentIdsByTarget.get('T-def');
        snapshotDocs.push(curDoc);
        const real = curDoc === 'real-doc';
        return { result: { value: JSON.stringify({
          root: 'n1', copy: 1, ops: [], title: real ? 'Example Domain' : '', font_failures: [], fragment: null, closed_candidates: false, full_pending: 0,
          scroll: [0, 0], resources: [], sheets: [], focused: null, focus_visible: false, selection: null, media_playing: false, opaque: false, revision: 1, snapshot_complete: true, snapshot_viewport_complete: true,
          nodes: [
            { id: 'n1', parent: null, kind: 'document' },
            { id: 'n2', parent: 'n1', kind: 'element', tag: 'html' },
            { id: 'n3', parent: 'n2', kind: 'element', tag: 'body' },
            ...(real ? [{ id: 'n4', parent: 'n3', kind: 'text', text: 'Example Domain' }] : []),
          ],
        }) } };
      }
      return { result: { value: expression.includes('.opaqueBoxes()') ? [] : null } };
    },
  };
  const host = {
    generation: 1,
    pageSize: () => ({ width: 800, height: 600 }),
    scales: new Map([['t-def', 1]]),
    protection: policy,
    tabs: new Map([['t-def', tab]]),
    deferredRestoreTabs,
    isUncommittedDeferredBlank(targetTab) {
      const def = deferredRestoreTabs.get(targetTab?.tab_id);
      if (!def || def.url === 'about:blank') return false;
      const frameUrl = pageFramesByTarget.get(targetTab.target_id)?.frame?.url;
      if (frameUrl && frameUrl !== 'about:blank') return false;
      const liveDoc = documentIdsByTarget.get(targetTab.target_id) ?? targetTab.document_id;
      if (def.blankDocId && liveDoc && liveDoc !== def.blankDocId) return false;
      return true;
    },
    mirrorTarget: async () => {
      const docId = documentIdsByTarget.get('T-def');
      const url = pageFramesByTarget.get('T-def')?.frame?.url ?? tab.url;
      return { ...tab, document_id: docId, url };
    },
    browser: {
      connection,
      documentIdsByTarget,
      pageFramesByTarget,
      sessionsByTarget: new Map([['T-def', 'S1']]),
      whenDocumentMoves: () => ({ promise: new Promise(resolve => { resolveMove = resolve; }), cancel() {} }),
    },
  };
  const stream = {
    id: 's-def', wire: 2, chain: Promise.resolve(), tab_id: 't-def', scope: 'viewer', issued: 0, resetAt: 0, acked: 0,
    document_id: null, initialDocument: 'blank-doc', policy, fallback: null, navigationPreview: true, header: {},
    resources: new Map(), attrSequence: new Map(), clickSequence: new Map(), ownScrolls: new Map(), frames: new Map(), frameSlots: new Map(), frameSlot: 0, tileKeys: '',
  };
  const mirror = new Mirror2({ host, require: () => stream, streams: new Map([['s-def', stream]]) });
  Object.assign(mirror, {
    world: async targetTab => ({ connection, sessionId: 'S1', contextId: 7, frame: { loaderId: targetTab.document_id, url: targetTab.url }, ref: 'obs' }),
    syncScriptFonts: async () => false, protectTargets: async () => {}, askWheelBackground() {}, askWheel: async () => {}, askBehindRead() {}, refreshFonts: async () => {}, prefetchSheets() {}, sheetOps: async () => [],
    frames: { attach: async () => ({ records: [], ops: [], sheetOps: [], resources: [], opaque: [] }), project: (_s, source) => source, drain: async () => ({ ops: [], resources: [], sheetOps: [], changed: [] }), hasPendingSheets: () => false },
  });

  mirror.begin(stream, 'viewer', 1, { await_navigation: true });
  let resolvedPacket = null;
  const creditPromise = mirror.next(stream, { subscription_id: 's-def', generation: 1, after_sequence: 0, wait_ms: 0 }, 'viewer')
    .then(reply => {
      resolvedPacket = reply.encoding === 'deflate'
        ? JSON.parse(inflateRawSync(Buffer.from(reply.packet_base64, 'base64'), { finishFlush: zlib.Z_SYNC_FLUSH }).toString('utf8'))
        : reply;
      return resolvedPacket;
    });

  // Wait past the old 250ms begin() cap while the page is still uncommitted at about:blank.
  await new Promise(resolve => setTimeout(resolve, 350));
  assert.equal(resolvedPacket === null, true, `must never emit about:blank as a finished packet for a deferred tab (got doc=${resolvedPacket?.document_id} url=${resolvedPacket?.url} complete=${resolvedPacket?.snapshot_complete})`);
  assert.deepEqual(snapshotDocs, [], 'must never run snapshot against uncommitted about:blank');

  // Now Chrome commits the real page.
  pageFramesByTarget.set('T-def', { frame: { loaderId: 'real-doc', url: 'https://example.com/' } });
  documentIdsByTarget.set('T-def', 'real-doc');
  tab.document_id = 'real-doc';
  deferredRestoreTabs.delete('t-def');
  resolveMove('real-doc');

  const packet = await creditPromise;
  assert.equal(packet.fallback ?? null, null, 'must not flash navigation_preview when deferred tab commits its first real document');
  assert.equal(packet.document_id, 'real-doc');
  assert.equal(packet.url, 'https://example.com/');
  assert.equal(packet.snapshot_complete, true);
  assert.deepEqual(snapshotDocs, ['real-doc']);
});

test('Row 3011: waitForDeferredBlankCommit bounds wait on timeout and cancels watcher on stream dispose', async () => {
  const policy = { revision: 1, unknown: false, targets: [] };
  const makeFixture = (busyMs = 60) => {
    const deferredRestoreTabs = new Map([['t-def', { url: 'https://slow.example/', title: 'Slow', blankDocId: 'blank-doc' }]]);
    const pageFramesByTarget = new Map([['T-def', { frame: { loaderId: 'blank-doc', url: 'about:blank' } }]]);
    const documentIdsByTarget = new Map([['T-def', 'blank-doc']]);
    const tab = { tab_id: 't-def', target_id: 'T-def', document_id: 'blank-doc', url: 'https://slow.example/' };
    let cancelled = 0;
    const host = {
      generation: 1,
      pageSize: () => ({ width: 800, height: 600 }),
      scales: new Map([['t-def', 1]]),
      protection: policy,
      tabs: new Map([['t-def', tab]]),
      deferredRestoreTabs,
      isUncommittedDeferredBlank: () => true,
      mirrorTarget: async () => ({ ...tab }),
      browser: {
        connection: { isOpen: () => true, send: async () => ({ result: { value: null } }) },
        documentIdsByTarget,
        pageFramesByTarget,
        sessionsByTarget: new Map([['T-def', 'S1']]),
        whenDocumentMoves: () => ({ promise: new Promise(() => {}), cancel() { cancelled++; } }),
      },
    };
    const stream = {
      id: 's-def', wire: 2, chain: Promise.resolve(), tab_id: 't-def', scope: 'viewer', issued: 0, resetAt: 0, acked: 0,
      document_id: null, initialDocument: 'blank-doc', policy, fallback: null, navigationPreview: true, header: {},
      resources: new Map(), attrSequence: new Map(), clickSequence: new Map(), ownScrolls: new Map(), frames: new Map(), frameSlots: new Map(), frameSlot: 0, tileKeys: '',
    };
    const mirror = new Mirror2({ host, require: () => stream, streams: new Map([['s-def', stream]]) });
    mirror.busyMs = busyMs;
    mirror.creditSlackMs = 20;
    return { mirror, stream, tab, getCancelled: () => cancelled };
  };

  // (a) Timeout case: never hangs indefinitely and cancels watcher.
  {
    const { mirror, stream, getCancelled } = makeFixture(60);
    await assert.rejects(
      mirror.next(stream, { subscription_id: 's-def', generation: 1, after_sequence: 0, wait_ms: 0 }, 'viewer'),
      error => error?.code === 'browser_cdp_timeout',
      'stalled deferred blank commit must fail with browser_cdp_timeout',
    );
    assert.equal(getCancelled(), 1, 'timed-out deferred wait must cancel whenDocumentMoves watcher');
  }

  // (b) Dispose case: viewer switching away immediately aborts wait and cancels watcher.
  {
    const { mirror, stream, getCancelled } = makeFixture(5000);
    const pending = mirror.next(stream, { subscription_id: 's-def', generation: 1, after_sequence: 0, wait_ms: 0 }, 'viewer');
    await new Promise(resolve => setTimeout(resolve, 25));
    mirror.dispose(stream);
    await assert.rejects(
      pending,
      /stale or foreign mirror/,
      'disposing stream during deferred wait must abort immediately with stale or foreign mirror',
    );
    assert.equal(getCancelled(), 1, 'disposed deferred wait must cancel whenDocumentMoves watcher');
  }
});

test('Row 2961: tiles above 60% viewport still get stills until a bound live region display has shown its first frame, and visible-first ordering protects STILL_PACKET_BYTES', async () => {
  const { encodePng } = await import('./kernel-browser-pixels.mjs');
  const size = { width: 1280, height: 800 };
  const shots = [];
  const host = {
    pageSize: () => size,
    scales: new Map([['tab', 1]]),
    chromium: { display: { active: true } },
    async screenshot(_tab, clip) {
      shots.push(clip);
      return { data_base64: encodePng(clip.width, clip.height, Buffer.alloc(clip.width * clip.height * 4, 180)) };
    },
  };
  const mirror = new Mirror2({ host });
  const presented = new Set();
  const bound = new Set(['n10']);
  mirror.regions = {
    hasActiveDisplay: (_stream, id) => bound.has(id),
    hasPresentedDisplay: (_stream, id) => presented.has(id),
  };
  mirror.frames = { opaqueBoxes: async () => [] };
  const pixelCalls = [];
  mirror.evaluate = async (_w, expr) => {
    pixelCalls.push(expr);
    if (expr.includes('.elementPixels("n10"')) return { x: 0, y: 0, width: 1280, height: 800, data_base64: 'OWN_HERO', opaque: true };
    return null;
  };
  const world = { ref: 'world', connection: { send: async () => ({}) }, sessionId: 's' };
  const tab = { tab_id: 'tab' };

  // 1. A 100%-viewport tile with a bound display that has NOT shown its first frame still gets its compact own-pixel start picture (0 screenshots).
  mirror.opaqueBoxes = async () => [{ id: 'n10', box: [0, 0, 1280, 800], video: true }];
  const stream = { frames: new Map(), movedAt: 0, tilesAt: 0 };
  const tilesUnpresented = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.equal(tilesUnpresented.length, 1, 'tile > 60% viewport gets its own-pixel start picture before first live frame is shown');
  assert.equal(tilesUnpresented[0].node_id, 'n10');
  assert.equal(shots.length, 0, 'over-budget own-pixel start picture must never call Page.captureScreenshot');
  assert.equal(mirror.hasUnbackedTiles(stream), true, 'unpresented display still counts as unbacked for refresh');

  // 2. Once the live display has shown its first frame, the still is skipped and hasUnbackedTiles becomes false.
  presented.add('n10');
  assert.equal(mirror.hasUnbackedTiles(stream), false, 'presented display stops redundant 1 Hz still refreshes');
  const shotsBefore = shots.length;
  const tilesPresented = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.equal(tilesPresented.length, 0, 'presented live display skips lossless still');
  assert.equal(shots.length, shotsBefore);

  // 3. Off-screen tiles are dropped and visible tiles are ordered by visible area descending (largest first).
  pixelCalls.length = 0;
  presented.clear();
  bound.clear();
  mirror.opaqueBoxes = async () => [
    { id: 'nOff', box: [0, 2400, 1200, 700] },
    { id: 'nSmall', box: [10, 10, 120, 80] },
    { id: 'nHero', box: [80, 100, 1000, 600] },
  ];
  const streamOrder = { frames: new Map(), movedAt: 0, tilesAt: 0 };
  const ordered = await mirror.tiles(world, tab, streamOrder, false, true, false, true);
  assert.deepEqual(ordered.map(t => t.node_id), ['nHero', 'nSmall'], 'off-screen tile dropped and visible tiles prioritized largest-first');
  assert.equal(pixelCalls.some(expr => expr.includes('"nOff"')), false, 'off-screen tile must never invoke elementPixels');
});

test('overBudget startOnly and pendingNear skip retrying unreadable/clear elementPixels on scroll packets, and still capture when a canvas or video becomes readable later on the same page', async () => {
  const size = { width: 1298, height: 634 };
  const shots = [];
  const host = {
    pageSize: () => size,
    scales: new Map([['tab', 1]]),
    chromium: { display: { active: true } },
    async screenshot(_tab, clip) {
      shots.push(clip);
      return { data_base64: '' };
    },
  };
  const mirror = new Mirror2({ host });
  mirror.regions = {
    hasActiveDisplay: () => false,
    hasPresentedDisplay: () => false,
  };
  mirror.frames = { opaqueBoxes: async () => [] };
  const pixelCalls = [];
  let canvasReply = { clear: true, flat: false };
  let videoReply = null;
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('.elementPixels(')) {
      pixelCalls.push(expr);
      if (expr.includes('"n10"')) return canvasReply;
      if (expr.includes('"n20"')) return videoReply;
    }
    return null;
  };
  const world = { ref: 'world', connection: { send: async () => ({}) }, sessionId: 's' };
  const tab = { tab_id: 'tab' };
  let canvasBox = [0, 0, 1298, 634];
  mirror.opaqueBoxes = async () => [
    { id: 'n10', box: canvasBox },
    { id: 'n20', box: [100, 900, 400, 240], video: true, nearVideo: true },
  ];
  const stream = {
    frames: new Map(),
    movedAt: 0,
    tilesAt: 0,
    attrSequence: new Map(),
    videoReadyGen: 0,
    inputAt: 0,
    scrollInputAt: 0,
  };

  // Packet 1: clear overBudget WebGL canvas + unreadable cross-origin near video are each probed once (0 screenshots).
  const t1 = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.deepEqual(t1, []);
  assert.equal(shots.length, 0);
  assert.equal(pixelCalls.length, 2, 'initial packet probes overBudget canvas and pendingNear video once each');

  // Packet 2 (continuous scrolling): scrollInputAt advances, but canvas/video state is unchanged -> 0 elementPixels retries.
  pixelCalls.length = 0;
  stream.scrollInputAt = 12345;
  const t2 = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.deepEqual(t2, []);
  assert.equal(pixelCalls.length, 0, 'subsequent scroll packets must not retry unreadable/clear startOnly or pendingNear regions');

  // Later on the same page: video finishes loading/decoding (videoReadyGen advances) -> picked up automatically.
  videoReply = { x: 0, y: 0, width: 400, height: 240, data_base64: 'VIDEO_READY_PNG', opaque: true };
  stream.videoReadyGen = 1;
  const t3 = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.equal(t3.length, 1, 'video that becomes readable later on the same page is picked up when videoReadyGen advances');
  assert.equal(t3[0].node_id, 'n20');
  assert.equal(pixelCalls.filter(e => e.includes('"n10"')).length, 0, 'unchanged clear canvas still skipped while video is captured');

  // Later on the same page: canvas becomes readable after resize/attr or discrete user input -> picked up automatically.
  pixelCalls.length = 0;
  canvasReply = { x: 0, y: 0, width: 1298, height: 634, data_base64: 'CANVAS_DRAWN_PNG', opaque: true };
  stream.attrSequence.set('n10', 42);
  const t4 = await mirror.tiles(world, tab, stream, false, true, false, true);
  assert.equal(t4.length, 1, 'canvas that becomes readable later on the same page is picked up when its state changes');
  assert.equal(t4[0].node_id, 'n10');
  assert.equal(shots.length, 0);
});

test('Row 2961: deferred kind=frame owners are excluded from opaqueBoxes/regionBoxes so tiles() never emits invalid mirror tile for a frame node', async () => {
  const host = {
    pageSize: () => ({ width: 1280, height: 800 }),
    scales: new Map([['tab', 1]]),
    browser: {
      connection: { isOpen: () => true, send: async () => ({ frameTree: { frame: { loaderId: 'doc1' } } }) },
      documentIdsByTarget: new Map([['target', 'doc1']]),
    },
    protection: {},
  };
  const mirror = new Mirror2({ host });
  mirror.frames = {
    opaqueBoxes: async () => [],
    regionBoxes: async () => [],
  };
  mirror.protectTargets = async () => {};
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('.opaqueBoxes()')) {
      return [
        { id: 'n17', box: [0, 0, 800, 500], foreign: true }, // deferred frame (kind: 'frame')
        { id: 'n18', box: [0, 0, 800, 500], foreign: true }, // unattached opaque foreign tile (kind: 'tile')
        { id: 'n19', box: [0, 0, 400, 300] },                // ordinary video tile
      ];
    }
    if (expr.includes('.regionBoxes()')) {
      return [
        { id: 'n17', box: [0, 0, 800, 500], clip: [0, 0, 800, 500], media: false },
        { id: 'n18', box: [0, 0, 800, 500], clip: [0, 0, 800, 500], media: false },
      ];
    }
    return [];
  };
  const world = { ref: 'world', connection: host.browser.connection, sessionId: 's' };
  const tab = { tab_id: 'tab', target_id: 'target', document_id: 'doc1' };
  const stream = {
    tab_id: 'tab',
    world,
    frames: new Map(),
    deferredFrames: new Map([['n17', { hostSlot: 0, depth: 1 }]]),
  };

  const oboxes = await mirror.opaqueBoxes(world, stream, { width: 1280, height: 800 });
  assert.deepEqual(
    oboxes.map(b => b.id),
    ['n18', 'n19'],
    'deferred kind=frame owner n17 must be excluded from opaqueBoxes so tiles() never emits a tile for a kind=frame node',
  );

  const rboxes = await mirror.regionBoxes(stream, tab);
  assert.deepEqual(
    rboxes.map(b => b.id),
    ['n18'],
    'deferred kind=frame owner n17 must be excluded from regionBoxes',
  );

  const rbox = await mirror.regionBox(stream, tab, 'n17');
  assert.deepEqual(rbox, { missing: 'frame' }, 'deferred kind=frame owner n17 must report missing=frame in regionBox');
});

test('Row 2961: inner overflow-scrolling container moves rebalance deferred frames on fixed-root pages (both element scroll ops, including locally echoed, and scroll_to with node_id)', async () => {
  const policy = { targets: [] };
  const tab = { tab_id: 't', target_id: 'T', document_id: 'D1' };
  const connection = { isOpen: () => true, send: async () => ({ frameTree: { frame: { loaderId: 'D1' } } }) };
  const world = { connection, sessionId: 'S', frame: { loaderId: 'D1' }, ref: 'm' };
  const deferredFrames = new Map(Array.from({ length: 4 }, (_, i) => [`n${17 + i}`, { hostSlot: 0, depth: 1 }]));
  const stream = {
    tab_id: 't',
    world,
    issued: 2,
    acked: 1,
    resetAt: 1,
    document_id: 'D1',
    policy,
    fallback: null,
    resources: new Map(),
    attrSequence: new Map(),
    clickSequence: new Map(),
    ownScrolls: new Map(),
    reconciledScrolls: new Map(),
    frames: new Map(),
    frameSlots: new Map(),
    deferredFrames,
    frameSlot: 16,
    movedAt: 0,
    scrollInputAt: 0,
    scrollDirY: 0,
    scrollDirX: 0,
    lastScrollPos: [0, 0],
    scrollRebalancePending: false,
    pageScroll: '[0,0]',
    tileKeys: '',
    hurry: 0,
    chain: Promise.resolve(),
    header: { snapshot_complete: 'true', font_failures: '[]', scroll: '[0,0]', focused: 'null', focus_visible: 'false', selection: 'null', fragment: 'null', page_wheel: 'false', media_playing: 'false' },
  };
  const host = {
    protection: policy,
    generation: 1,
    pageSize,
    scales: new Map([['t', 1]]),
    tabs: new Map([['t', tab]]),
    displayTarget: async () => tab,
    mirrorTarget: async () => tab,
    browser: { connection, documentIdsByTarget: new Map([['T', 'D1']]), sessionsByTarget: new Map([['T', 'S']]) },
  };
  const mirror = new Mirror2({ host, require: () => stream, assertWebTab: () => {}, streams: new Map([['s', stream]]) });
  mirror.world = async () => world;
  mirror.encode = async (_s, packet) => packet;

  let rebalanceCalls = 0;
  let wakes = 0;
  mirror.frames = {
    drain: async () => ({ ops: [], resources: [], changed: [], sheetOps: [] }),
    project: (_, source) => source,
    rebalance: async () => {
      rebalanceCalls++;
      return { ops: [{ op: 'frame_attached', id: 'n17' }], resources: [], sheetOps: [], opaqueGrew: false };
    },
  };
  mirror.wake = () => { wakes++; };

  // 1. Fixed-root page: scroll_to targeting an inner container (node_id='n50') must record direction, arm rebalance, and wake stream.
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('.scrollTo(')) return { pos: [0, 900], regions: [] };
    return null;
  };
  const step1 = await mirror.resolveInput(stream, tab, { subscription_id: 's', generation: 1, sequence: 2, action: { kind: 'scroll_to', node_id: 'n50', x: 0, y: 900 } }, 'scope');
  await step1.perform();
  assert.equal(stream.scrollRebalancePending, true, 'scroll_to on inner container must arm scrollRebalancePending');
  assert.ok(wakes >= 1, 'scroll_to on inner container must wake stream when deferredFrames is non-empty');
  assert.equal(stream.scrollDirY, 1, 'scroll_to on inner container must record downward scroll direction');

  // 2. Observer drains a locally echoed element scroll op (ownScrolls matches '[0,900]') while root delta.scroll stays [0,0].
  stream.scrollRebalancePending = false;
  const echoedDelta = {
    snapshot_complete: true,
    ops: [{ op: 'scroll', id: 'n50', scroll: [0, 900] }],
    changed: [],
    resources: [],
    sheets: [],
    scroll: [0, 0],
    focused: null,
    selection: null,
    fragment: null,
    opaque: false,
    pressed: 0,
  };
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('drain') || expr.includes('waitDrain')) return echoedDelta;
    return null;
  };
  await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 1, wait_ms: 50 }, 'scope');
  assert.equal(rebalanceCalls, 1, 'locally echoed element scroll op must still trigger deferred-frame rebalance on fixed-root page');

  // 3. Programmatic / wheel element scroll op (not in ownScrolls) while root delta.scroll stays [0,0] must also trigger rebalance and update direction.
  const wheelDelta = {
    snapshot_complete: true,
    ops: [{ op: 'scroll', id: 'n50', scroll: [0, 1600] }],
    changed: [],
    resources: [],
    sheets: [],
    scroll: [0, 0],
    focused: null,
    selection: null,
    fragment: null,
    opaque: false,
    pressed: 0,
  };
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('drain') || expr.includes('waitDrain')) return wheelDelta;
    return null;
  };
  await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 2, wait_ms: 50 }, 'scope');
  assert.equal(rebalanceCalls, 2, 'non-echoed element scroll op must trigger deferred-frame rebalance on fixed-root page');
  assert.equal(stream.scrollDirY, 1, 'element scroll op moving down must preserve downward scrollDirY');

  // 4. Scrolling the inner container back up updates scrollDirY to -1 and triggers rebalance again while root stays [0,0].
  const upDelta = {
    snapshot_complete: true,
    ops: [{ op: 'scroll', id: 'n50', scroll: [0, 300] }],
    changed: [],
    resources: [],
    sheets: [],
    scroll: [0, 0],
    focused: null,
    selection: null,
    fragment: null,
    opaque: false,
    pressed: 0,
  };
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('drain') || expr.includes('waitDrain')) return upDelta;
    return null;
  };
  await mirror.next(stream, { subscription_id: 's', generation: 1, after_sequence: 3, wait_ms: 50 }, 'scope');
  assert.equal(rebalanceCalls, 3, 'upward element scroll op must trigger deferred-frame rebalance on fixed-root page');
  assert.equal(stream.scrollDirY, -1, 'element scroll op moving up must record upward scrollDirY');
});

test('Row 2961 (#4891 review P2): children + scroll in same Mirror2.next drain at 16-slot capacity preserves newly deferred frame owners while still pruning removed owners', async () => {
  const tab = { tab_id: 't1', target_id: 'T1', document_id: 'D1' };
  const connection = { isOpen: () => true, send: async () => ({ frameTree: { frame: { loaderId: 'D1' } } }) };
  const host = {
    generation: 1,
    protection: { unknown: false, targets: [], values: [] },
    pageSize: () => ({ width: 1280, height: 800 }),
    scales: new Map([['t1', 1]]),
    viewport: () => ({ device_scale_factor: 1, css_width: 1280, css_height: 800 }),
    displayTarget: async () => tab,
    mirrorTarget: async () => tab,
    browser: {
      connection,
      documentIdsByTarget: new Map([['T1', 'D1']]),
      sessionsByTarget: new Map([['T1', 's1']]),
    },
    tabs: new Map([['t1', tab]]),
    displays: new Map(),
    sampleLane: () => ({ run: async (_k, fn) => fn() }),
    save: async () => {},
  };
  const streams = new Map();
  const mirror = new Mirror2({ host, require: () => stream, assertWebTab: () => {}, streams });
  const stream = mirror.stream({ id: 's-cap', scope: 'scope', audience: 'owner', tab_id: 't1', policy: host.protection });
  streams.set('s-cap', stream);
  stream.document_id = 'D1';
  stream.policy = host.protection;
  stream.issued = 1;
  stream.acked = 1;
  stream.resetAt = 1;
  stream.handed = true;
  stream.sentScroll = [0, 0];
  stream.pageScroll = '[0,0]';
  stream.lastScrollPos = [0, 0];
  stream.introduced = new Map();
  stream.identity = new Map();
  stream.header = { snapshot_complete: 'true', font_failures: '[]', scroll: '[0,0]', focused: 'null', focus_visible: 'false', selection: 'null', fragment: 'null', page_wheel: 'false', media_playing: 'false' };

  const world = { connection, sessionId: 's1', contextId: 1, ref: 'obs', frame: { id: 'T1', loaderId: 'D1' } };
  stream.world = world;
  mirror.world = async () => world;
  mirror.encode = async (_s, packet) => packet;
  mirror.tiles = async () => [];
  mirror.frames.drain = async () => ({ ops: [], resources: [], changed: [], sheetOps: [] });
  mirror.frames.owners = async () => new Map([['n200', { id: 'frame-200' }]]);

  // Seed 16 attached top-level frames (full MAX_FRAMES capacity) + initial regionRecords.
  const initialNodes = [{ id: 'n1', parent: null, kind: 'element', tag: 'body' }];
  for (let i = 1; i <= 16; i += 1) {
    const id = `e${i}`;
    initialNodes.push({ id, parent: 'n1', kind: 'frame', tag: 'iframe', size: [400, 300] });
    const entry = { slot: i, owner: id, hostSlot: 0, depth: 1, child: { connection, sessionId: `cs-${i}`, ref: `c${i}`, frame: { id: `ef-${i}` } } };
    stream.frames.set(id, entry);
    stream.frameSlots.set(i, entry);
  }
  stream.frameSlot = 16;
  mirror.regions.record(stream, { reset: true, nodes: initialNodes });

  // One genuinely removed owner from an earlier packet (not in regionRecords, not pendingPublish): MUST be pruned.
  stream.deferredFrames.set('n_removed', { hostSlot: 0, depth: 1 });

  let mountedNewFrame = false;
  mirror.frames.mount = async (_h, _hs, s, owner) => {
    const slot = mirror.frames.nextSlot(s);
    const entry = { slot, owner, hostSlot: 0, depth: 1, child: { connection, sessionId: 'cs-new', ref: 'cnew', frame: { id: 'frame-200' } } };
    s.frames.set(owner, entry);
    s.frameSlots.set(slot, entry);
    s.deferredFrames.delete(owner);
    mountedNewFrame = true;
    return { records: [{ id: `n${slot * 1e9 + 1}`, parent: owner, kind: 'document' }], ops: [], sheetOps: [], resources: [] };
  };

  // All 16 attached frames are currently visible/near so none can be evicted; new n200 is far below viewport.
  let currentRects = Object.fromEntries(Array.from({ length: 16 }, (_, i) => [`e${i + 1}`, [0, i * 40, 400, 300]]));
  currentRects.n200 = [0, 3200, 400, 300];
  mirror.frames.measureRects = async () => currentRects;

  // Drain 1: root scroll AND children op introducing new cross-origin frame n200 in the SAME packet at 16-slot cap.
  const drain1 = {
    snapshot_complete: true,
    ops: [{
      op: 'children',
      id: 'n1',
      children: [...Array.from({ length: 16 }, (_, i) => `e${i + 1}`), 'n200'],
      nodes: [{ id: 'n200', parent: 'n1', kind: 'frame', tag: 'iframe', foreign: true, size: [400, 300] }],
    }],
    changed: [],
    resources: [],
    sheets: [],
    scroll: [0, 300],
    focused: null,
    selection: null,
    fragment: null,
    opaque: false,
    pressed: 0,
  };
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('drain') || expr.includes('waitDrain')) return drain1;
    if (expr.includes('.opaqueBoxes()')) return [{ id: 'n200', box: [0, 3200, 400, 300], foreign: true }];
    return null;
  };

  await mirror.next(stream, { subscription_id: 's-cap', generation: 1, after_sequence: 1, wait_ms: 50 }, 'scope');
  assert.equal(stream.deferredFrames.has('n_removed'), false, 'already-removed deferred owner must still be pruned');
  assert.equal(stream.deferredFrames.has('n200'), true, 'newly deferred owner from current children+scroll drain must survive rebalance');
  assert.equal(stream.deferredFrames.get('n200')?.pendingPublish, undefined, 'pendingPublish clears once regions.record publishes the packet');
  assert.equal(stream.regionRecords.has('n200'), true, 'regions.record registers newly inserted n200');
  const opaqueAfterDrain1 = await mirror.opaqueBoxes(world, stream, { width: 1280, height: 800 });
  assert.equal(opaqueAfterDrain1.some(b => b.id === 'n200'), false, 'deferred frame owner n200 must stay excluded from opaqueBoxes');

  // Drain 2: later scroll brings n200 into view while e1 is far off-screen -> n200 mounts on scroll!
  currentRects = { ...currentRects, e1: [0, -3000, 400, 300], n200: [0, 100, 400, 300] };
  const drain2 = {
    snapshot_complete: true,
    ops: [],
    changed: [],
    resources: [],
    sheets: [],
    scroll: [0, 3100],
    focused: null,
    selection: null,
    fragment: null,
    opaque: false,
    pressed: 0,
  };
  mirror.evaluate = async (_w, expr) => (expr.includes('drain') || expr.includes('waitDrain') ? drain2 : null);
  await mirror.next(stream, { subscription_id: 's-cap', generation: 1, after_sequence: 2, wait_ms: 50 }, 'scope');
  assert.equal(mountedNewFrame, true, 'surviving deferred owner n200 must mount when later scrolled into view');
  assert.equal(stream.frames.has('n200'), true);

  mirror.dispose(stream);
});
test('Row 3138: observer mirrors selected <picture><source> width/height onto <img> across initial load, resize, and mutations', async () => {
  const vm = await import('node:vm');
  const { mirror2ObserverExpression } = await import('./kernel-browser-mirror2-observer.mjs');
  let moCallback = null;
  class FakeMutationObserver {
    constructor(cb) { moCallback = cb; }
    observe() {}
    disconnect() {}
    takeRecords() { return []; }
  }
  class FakePerformanceObserver { observe() {} disconnect() {} }
  const winListeners = new Map();
  const mkEl = (tag, attrs = {}) => {
    const map = new Map(Object.entries(attrs));
    const el = {
      nodeType: 1, localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml',
      parentNode: null, parentElement: null, childNodes: [],
      get children() { return this.childNodes.filter(c => c.nodeType === 1); },
      isConnected: true, baseURI: 'https://example.test/',
      get attributes() { return [...map.entries()].map(([name, value]) => ({ name, value })); },
      getAttribute: name => (map.has(name) ? map.get(name) : null),
      setAttribute: (name, value) => { map.set(name, String(value)); },
      removeAttribute: name => { map.delete(name); },
      hasAttribute: name => map.has(name),
      matches: () => false,
      addEventListener() {}, removeEventListener() {},
      getBoundingClientRect: () => ({ x: 0, y: 0, width: 84, height: 29, top: 0, left: 0, right: 84, bottom: 29 }),
      complete: true, naturalWidth: 84, naturalHeight: 29,
      get src() { return map.get('src') ?? ''; },
      get currentSrc() { return this._currentSrc ?? map.get('src') ?? ''; },
      referrerPolicy: '', crossOrigin: null,
    };
    return el;
  };
  const wire = (parent, ...children) => {
    parent.childNodes.push(...children);
    for (const c of children) { c.parentNode = c.parentElement = parent; }
    return parent;
  };

  const html = mkEl('html'), head = mkEl('head'), body = mkEl('body');
  wire(html, head, body);

  // Wikipedia-style wide <source> (min-width: 500px) with square fallback <img>
  const srcWm = mkEl('source', { media: '(min-width: 500px)', srcset: 'https://example.test/wm-wide.svg', width: '84', height: '29' });
  const imgWm = mkEl('img', { id: 'wm', src: 'https://example.test/wm-icon.svg', width: '25', height: '25' });
  imgWm._currentSrc = 'https://example.test/wm-wide.svg';
  const picWm = wire(mkEl('picture'), srcWm, imgWm);

  // Reverse direction: narrow <source> (max-width: 500px) with wide fallback <img>
  const srcRev = mkEl('source', { media: '(max-width: 500px)', srcset: 'https://example.test/wm-icon.svg', width: '25', height: '25' });
  const imgRev = mkEl('img', { id: 'rev', src: 'https://example.test/wm-wide.svg', width: '84', height: '29' });
  imgRev._currentSrc = 'https://example.test/wm-wide.svg';
  const picRev = wire(mkEl('picture'), srcRev, imgRev);

  // Single-dimension <source width="88"> omits <img>'s fallback height="25"
  const srcWOnly = mkEl('source', { media: '(min-width: 500px)', srcset: 'https://example.test/big.svg', width: '88' });
  const imgWOnly = mkEl('img', { id: 'wonly', src: 'https://example.test/wm-icon.svg', width: '25', height: '25' });
  imgWOnly._currentSrc = 'https://example.test/big.svg';
  const picWOnly = wire(mkEl('picture'), srcWOnly, imgWOnly);

  // <source> with neither width nor height preserves <img>'s own width/height
  const srcNeither = mkEl('source', { media: '(min-width: 500px)', srcset: 'https://example.test/big.svg' });
  const imgNeither = mkEl('img', { id: 'neither', src: 'https://example.test/wm-icon.svg', width: '25', height: '25' });
  imgNeither._currentSrc = 'https://example.test/big.svg';
  const picNeither = wire(mkEl('picture'), srcNeither, imgNeither);

  // <source> with valid width and invalid height falls back to <img>'s height
  const srcBadH = mkEl('source', { media: '(min-width: 500px)', srcset: 'https://example.test/big.svg', width: '88', height: 'abc' });
  const imgBadH = mkEl('img', { id: 'badh', src: 'https://example.test/wm-icon.svg', width: '25', height: '25' });
  imgBadH._currentSrc = 'https://example.test/big.svg';
  const picBadH = wire(mkEl('picture'), srcBadH, imgBadH);

  // Same URL across <source> and <img> (no load event on resize)
  const srcSame = mkEl('source', { media: '(min-width: 500px)', srcset: 'https://example.test/wm-wide.svg', width: '84', height: '29' });
  const imgSame = mkEl('img', { id: 'same', src: 'https://example.test/wm-wide.svg', width: '25', height: '25' });
  imgSame._currentSrc = 'https://example.test/wm-wide.svg';
  const picSame = wire(mkEl('picture'), srcSame, imgSame);

  wire(body, picWm, picRev, picWOnly, picNeither, picBadH, picSame);
  const all = [html, head, body, picWm, srcWm, imgWm, picRev, srcRev, imgRev, picWOnly, srcWOnly, imgWOnly, picNeither, srcNeither, imgNeither, picBadH, srcBadH, imgBadH, picSame, srcSame, imgSame];
  const doc = {
    nodeType: 9, documentElement: html, body, childNodes: [html], title: 'T', readyState: 'complete',
    compatMode: 'CSS1Compat', baseURI: 'https://example.test/', location: { href: 'https://example.test/', hash: '' },
    fonts: { size: 0, [Symbol.iterator]: function* () {}, addEventListener() {} },
    styleSheets: [], adoptedStyleSheets: [], activeElement: body,
    createElement: tag => mkEl(tag),
    getSelection: () => null, getElementsByTagName: () => all,
    addEventListener() {}, removeEventListener() {},
  };
  html.parentNode = doc;
  for (const n of all) n.ownerDocument = doc;
  const win = {
    document: doc, MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
    AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
    CSSStyleSheet: class { constructor() { this.cssRules = []; } replaceSync(t) { this.cssRules = [{ cssText: t }]; } },
    CSSLayerStatementRule: class {},
    devicePixelRatio: 1, innerWidth: 1440, innerHeight: 900, scrollX: 0, scrollY: 0,
    performance: { now: () => 1000, getEntriesByType: () => [] },
    matchMedia: q => {
      const min = /\(min-width:\s*(\d+)px\)/.exec(q);
      if (min) return { matches: win.innerWidth >= Number(min[1]) };
      const max = /\(max-width:\s*(\d+)px\)/.exec(q);
      if (max) return { matches: win.innerWidth <= Number(max[1]) };
      return { matches: true };
    },
    getComputedStyle: () => ({ display: 'block', visibility: 'visible', opacity: '1', filter: 'none', transform: 'none', rotate: 'none', scale: 'none', mixBlendMode: 'normal', contentVisibility: 'visible', fontFamily: 'sans-serif' }),
    addEventListener(type, fn) { if (!winListeners.has(type)) winListeners.set(type, []); winListeners.get(type).push(fn); },
    removeEventListener() {}, URL,
    setTimeout: () => 1, clearTimeout() {},
  };
  win.window = win; win.top = win; win.globalThis = win; doc.defaultView = win;
  vm.runInNewContext(mirror2ObserverExpression('s-r3138'), win);
  const obs = win.__charioxMirror2.get('s-r3138');
  try {
    const snap = obs.snapshot([]);
    const state = new Map();
    const idByDomId = new Map();
    for (const rec of snap.nodes) {
      if (rec.tag === 'img' && rec.attrs?.id) {
        idByDomId.set(rec.attrs.id, rec.id);
        state.set(rec.id, { width: rec.attrs.width ?? null, height: rec.attrs.height ?? null });
      }
    }
    const dims = domId => state.get(idByDomId.get(domId));
    const apply = ops => {
      for (const op of ops) {
        if (op.op === 'attr' && (op.name === 'width' || op.name === 'height') && state.has(op.id)) {
          state.get(op.id)[op.name] = op.value;
        }
      }
    };

    // 1. Initial 1440px viewport
    assert.deepEqual(dims('wm'), { width: '84', height: '29' }, '1440: matching <source> width/height overrides <img> 25x25');
    assert.deepEqual(dims('rev'), { width: '84', height: '29' }, '1440: non-matching <source> keeps <img> 84x29');
    assert.deepEqual(dims('wonly'), { width: '88', height: null }, '1440: width-only <source> omits <img> fallback height');
    assert.deepEqual(dims('neither'), { width: '25', height: '25' }, '1440: dimension-less <source> keeps <img> 25x25');
    assert.deepEqual(dims('badh'), { width: '88', height: '25' }, '1440: unparseable <source height> falls back to <img> height');
    assert.deepEqual(dims('same'), { width: '84', height: '29' }, '1440: same-URL <source> overrides <img> 25x25');

    // 2. Resize to 390px without firing <img> load events
    win.innerWidth = 390;
    imgWm._currentSrc = 'https://example.test/wm-icon.svg';
    imgRev._currentSrc = 'https://example.test/wm-icon.svg';
    for (const fn of winListeners.get('resize') ?? []) fn();
    apply(obs.drain().ops);
    assert.deepEqual(dims('wm'), { width: '25', height: '25' }, '390: wm falls back to <img> 25x25');
    assert.deepEqual(dims('rev'), { width: '25', height: '25' }, '390: rev takes narrow <source> 25x25');
    assert.deepEqual(dims('wonly'), { width: '25', height: '25' }, '390: wonly restores <img> 25x25');
    assert.deepEqual(dims('same'), { width: '25', height: '25' }, '390: same-URL <picture> updates on resize without load');

    // 3. Resize back to 1440px
    win.innerWidth = 1440;
    imgWm._currentSrc = 'https://example.test/wm-wide.svg';
    imgRev._currentSrc = 'https://example.test/wm-wide.svg';
    for (const fn of winListeners.get('resize') ?? []) fn();
    apply(obs.drain().ops);
    assert.deepEqual(dims('wm'), { width: '84', height: '29' }, 'back-1440: wm restores 84x29');
    assert.deepEqual(dims('rev'), { width: '84', height: '29' }, 'back-1440: rev restores 84x29');
    assert.deepEqual(dims('wonly'), { width: '88', height: null }, 'back-1440: wonly drops height again');
    assert.deepEqual(dims('same'), { width: '84', height: '29' }, 'back-1440: same-URL restores 84x29');

    // 4. Mutating <source width> updates sibling <img>; mutating <img width> does not clobber active <source>
    srcWm.setAttribute('width', '100');
    moCallback([{ type: 'attributes', target: srcWm, attributeName: 'width' }]);
    apply(obs.drain().ops);
    assert.deepEqual(dims('wm'), { width: '100', height: '29' }, 'mutating <source width> updates mirrored <img>');

    imgWm.setAttribute('width', '40');
    moCallback([{ type: 'attributes', target: imgWm, attributeName: 'width' }]);
    const dClobber = obs.drain();
    apply(dClobber.ops);
    assert.deepEqual(dims('wm'), { width: '100', height: '29' }, 'mutating <img width> does not override active <source width>');

    // 5. Non-crossing resize steps deduplicate matchMedia and do zero dirty.attrs / attributes / img getComputedStyle work.
    let mmCalls = 0, imgCsCalls = 0, imgAttrReads = 0;
    const origMatchMedia = win.matchMedia;
    const origCs = win.getComputedStyle;
    const origWmGetAttr = imgWm.getAttribute;
    win.matchMedia = q => { mmCalls++; return origMatchMedia(q); };
    win.getComputedStyle = (el, ...rest) => { if (el?.localName === 'img') imgCsCalls++; return origCs(el, ...rest); };
    imgWm.getAttribute = name => { imgAttrReads++; return origWmGetAttr(name); };
    win.innerWidth = 1360;
    for (const fn of winListeners.get('resize') ?? []) fn();
    const mmAfterResize = mmCalls;
    const attrReadsBeforeDrain = imgAttrReads;
    const csBeforeDrain = imgCsCalls;
    const dSame = obs.drain();
    assert.equal(dSame.ops.length, 0, 'non-crossing resize emits zero ops');
    assert.ok(mmAfterResize <= 2, `distinct media queries checked at most once per resize (got ${mmAfterResize})`);
    assert.equal(imgAttrReads - attrReadsBeforeDrain, 0, 'non-crossing resize does zero dirty.attrs/attributes reads in drain()');
    assert.equal(imgCsCalls - csBeforeDrain, 0, 'non-crossing resize does zero img getComputedStyle work in drain()');
    win.matchMedia = origMatchMedia;
    win.getComputedStyle = origCs;
    imgWm.getAttribute = origWmGetAttr;
  } finally {
    obs.dispose();
  }
});

test('holdBulk offscreen streams in-viewport deferred sections immediately without yielding to background DOM mutations while keeping offscreen sections paused and urgent echoes first', async () => {
  const vm = await import('node:vm');
  const { mirror2ObserverExpression } = await import('./kernel-browser-mirror2-observer.mjs');
  let scrollY = 0;
  const rects = new WeakMap();
  let docRef = null;
  const mkEl = (tag, attrs = {}) => {
    const map = new Map(Object.entries(attrs));
    const el = {
      nodeType: 1, localName: tag, tagName: tag.toUpperCase(), namespaceURI: 'http://www.w3.org/1999/xhtml',
      id: attrs.id ?? '', parentNode: null, childNodes: [], isConnected: true, baseURI: 'https://example.test/',
      ownerDocument: null, style: { cssText: '' },
      get parentElement() { return el.parentNode?.nodeType === 1 ? el.parentNode : null; },
      get firstChild() { return el.childNodes[0] ?? null; },
      get lastChild() { return el.childNodes.at(-1) ?? null; },
      get firstElementChild() { return el.childNodes.find(c => c.nodeType === 1) ?? null; },
      get lastElementChild() { for (let i = el.childNodes.length - 1; i >= 0; i--) if (el.childNodes[i].nodeType === 1) return el.childNodes[i]; return null; },
      get nextSibling() { const list = el.parentNode?.childNodes ?? []; return list[list.indexOf(el) + 1] ?? null; },
      get previousSibling() { const list = el.parentNode?.childNodes ?? []; return list[list.indexOf(el) - 1] ?? null; },
      getRootNode: () => docRef,
      get textContent() { return ''; },
      attributes: [...map.entries()].map(([name, value]) => ({ name, value })),
      getAttribute: n => map.get(n) ?? null,
      setAttribute(n, v) { map.set(n, String(v)); el.attributes = [...map.entries()].map(([k, val]) => ({ name: k, value: val })); },
      hasAttribute: n => map.has(n),
      getBoundingClientRect() {
        const y = rects.get(el);
        const top = y === undefined ? -scrollY : y - scrollY;
        const h = y === undefined ? 20000 : 500;
        return { x: 0, y: top, left: 0, top, right: 1200, bottom: top + h, width: 1200, height: h };
      },
      querySelectorAll: () => [],
      matches: () => false,
    };
    return el;
  };
  const mkText = data => ({ nodeType: 3, data, parentNode: null, isConnected: true, ownerDocument: null });
  const append = (p, c) => { c.parentNode = p; p.childNodes.push(c); return c; };
  const html = mkEl('html');
  const head = append(html, mkEl('head'));
  const body = append(html, mkEl('body'));
  const topSec = append(body, mkEl('section', { id: 'top' }));
  rects.set(topSec, 0);
  append(topSec, mkText('top'));
  const midSec = append(body, mkEl('section', { id: 'mid' }));
  rects.set(midSec, 6000);
  const farSec = append(body, mkEl('section', { id: 'far' }));
  rects.set(farSec, 12000);

  let moCb = null;
  const docListeners = new Map();
  const allEls = [html, head, body, topSec, midSec, farSec];
  for (const [sec, y, label] of [[midSec, 6000, 'mid-visible-after-scroll'], [farSec, 12000, 'far-offscreen']]) {
    for (let i = 0; i < 60; i++) {
      const p = append(sec, mkEl('p'));
      rects.set(p, y + 10);
      append(p, mkText(i === 0 ? label : `filler-${i}`));
      allEls.push(p);
    }
  }
  const doc = {
    nodeType: 9, isConnected: true, documentElement: html, head, body, childNodes: [html], scrollingElement: html,
    compatMode: 'CSS1Compat', readyState: 'complete', styleSheets: [], adoptedStyleSheets: [],
    activeElement: null, fullscreenElement: null, URL: 'https://example.test/', baseURI: 'https://example.test/',
    location: { href: 'https://example.test/', origin: 'https://example.test', hash: '' },
    documentURI: 'https://example.test/', characterSet: 'UTF-8', title: 'Test',
    fonts: { size: 0, [Symbol.iterator]: function* () {}, addEventListener() {} },
    getAnimations: () => [],
    getSelection: () => null,
    querySelectorAll: () => [],
    getElementsByTagName: () => allEls,
    addEventListener(type, fn) { (docListeners.get(type) ?? docListeners.set(type, []).get(type)).push(fn); },
    removeEventListener() {},
  };
  docRef = doc;
  html.parentNode = doc;
  for (const e of allEls) e.ownerDocument = doc;
  const win = {
    document: doc, location: { href: 'https://example.test/', origin: 'https://example.test', hash: '' },
    devicePixelRatio: 1, innerWidth: 1200, innerHeight: 800,
    visualViewport: { scale: 1, addEventListener() {}, removeEventListener() {} },
    get scrollX() { return 0; }, get scrollY() { return scrollY; },
    getComputedStyle: () => ({
      display: 'block', visibility: 'visible', opacity: '1', filter: 'none', transform: 'none',
      rotate: 'none', scale: 'none', mixBlendMode: 'normal', contentVisibility: 'visible',
      fontFamily: 'sans-serif', position: 'static', float: 'none', overflowX: 'visible', overflowY: 'visible',
      backgroundImage: 'none', content: 'normal', boxSizing: 'border-box',
      marginTop: '0px', marginBottom: '0px', paddingTop: '0px', paddingBottom: '0px',
      borderTopWidth: '0px', borderBottomWidth: '0px', getPropertyValue: () => '',
    }),
    addEventListener() {}, removeEventListener() {},
    MutationObserver: class { constructor(cb) { moCb = cb; } observe() {} disconnect() {} takeRecords() { return []; } },
    PerformanceObserver: class { observe() {} disconnect() {} },
    ResizeObserver: class { observe() {} disconnect() {} },
    IntersectionObserver: class { observe() {} disconnect() {} },
    CSSStyleSheet: class { constructor() { this.cssRules = []; } replaceSync() {} },
    Node: { ELEMENT_NODE: 1, TEXT_NODE: 3, DOCUMENT_NODE: 9, DOCUMENT_FRAGMENT_NODE: 11 },
    performance: { now: () => Date.now(), getEntriesByType: () => [] },
    requestAnimationFrame: fn => setTimeout(fn, 0), cancelAnimationFrame: clearTimeout,
    setTimeout, clearTimeout, queueMicrotask, console, AbortController, URLSearchParams, TextEncoder, CSS: { escape: s => s }, URL,
  };
  win.window = win; win.self = win; win.top = win; win.globalThis = win; doc.defaultView = win;
  vm.runInNewContext(mirror2ObserverExpression('s-inview'), win);
  const obs = win.__charioxMirror2.get('s-inview');
  try {
    const snap = obs.snapshot([], { viewport_first: true });
    assert.equal(snap.snapshot_complete, false);
    const hasText = (ops, needle) => ops.some(op => (op.nodes ?? []).some(n => n.kind === 'text' && n.text === needle));

    // 1. At scrollY=0, mid (y=6000) and far (y=12000) are offscreen -> holdBulk='offscreen' emits zero continuation ops.
    const d0 = obs.drain('offscreen');
    assert.equal(hasText(d0.ops, 'mid-visible-after-scroll'), false, 'offscreen mid section must stay held under holdBulk=offscreen');
    assert.equal(hasText(d0.ops, 'far-offscreen'), false, 'offscreen far section must stay held under holdBulk=offscreen');

    // 2. Scroll to y=6000 (mid is in viewport, far is still offscreen) + emit a non-urgent background attr mutation.
    scrollY = 6000;
    topSec.setAttribute('data-scrolled', '1');
    moCb([{ type: 'attributes', target: topSec, attributeName: 'data-scrolled' }]);
    const d1 = obs.drain('offscreen');
    assert.equal(hasText(d1.ops, 'mid-visible-after-scroll'), true, 'in-viewport deferred section must stream immediately under holdBulk=offscreen even alongside non-urgent ops');
    assert.equal(hasText(d1.ops, 'far-offscreen'), false, 'offscreen far section must NOT spill into holdBulk=offscreen chunk');

    // 3. Scroll to y=12000, but trigger an urgent keydown echo -> urgent echo must still go alone first.
    scrollY = 12000;
    for (const fn of docListeners.get('keydown') ?? []) fn({ type: 'keydown', target: topSec });
    topSec.setAttribute('data-key', '1');
    moCb([{ type: 'attributes', target: topSec, attributeName: 'data-key' }]);
    const dUrgent = obs.drain('offscreen');
    assert.equal(hasText(dUrgent.ops, 'far-offscreen'), false, 'urgent user input echo must still precede in-viewport continuation');
    const dAfterUrgent = obs.drain('offscreen');
    assert.equal(hasText(dAfterUrgent.ops, 'far-offscreen'), true, 'in-viewport deferred section streams immediately on the next drain after urgent echo');
  } finally {
    obs.dispose();
  }
});

test('materialize yields after wall-clock slice budget and resumes remaining resources without stalling', async () => {
  const png = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10, ...Array(24).fill(0)]);
  const mirror = new Mirror2({ host: { browser: { responseBodies: { settled: 1 } } } });
  mirror.materializeSliceMs = 35;
  const keys = Array.from({ length: 16 }, (_, i) => `r${i + 1}`);
  const entries = keys.map(key => ({ key, kind: 'image', url: `https://example.test/${key}.png`, state: 'new', tries: 0 }));
  const stream = { issued: 1, movedAt: 0, scrollEpoch: 0, pageScroll: '0,0', loadedCount: 0, frameSlots: new Map(), resources: new Map(entries.map(e => [e.key, e])) };
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('nearImages')) return { all: keys, near: keys.map(k => [k, 100, 100, 10000]), hidden: [] };
    return 1;
  };
  mirror.readSource = async () => {
    await new Promise(r => setTimeout(r, 12));
    return { body: png, pendingUntil: 0, provisional: false, provisionalSettled: 0 };
  };
  const t0 = Date.now();
  const first = await mirror.materialize({ ref: 'm' }, stream, null, 1);
  const dt = Date.now() - t0;
  assert.ok(first.length >= 1 && first.length < keys.length, `expected partial slice before full batch, got ${first.length}/${keys.length}`);
  assert.equal(stream.materializeYielded, true, 'stream.materializeYielded must be true when slice budget stops early');
  assert.ok(dt < 130, `expected bounded slice (<130ms), took ${dt}ms`);

  const delivered = new Set(first.map(r => r.key));
  for (let i = 0; i < 20 && delivered.size < keys.length; i++) {
    stream.issued++;
    const more = await mirror.materialize({ ref: 'm' }, stream, null, 1);
    for (const r of more) delivered.add(r.key);
  }
  assert.equal(delivered.size, keys.length, 'subsequent credits must deliver all remaining resources');
  assert.equal(stream.materializeYielded, false, 'materializeYielded clears once remaining resources finish within budget');
});

test('materialize stops immediately when a scroll arrives mid-slice', async () => {
  const png = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10, ...Array(24).fill(0)]);
  const mirror = new Mirror2({ host: { browser: { responseBodies: { settled: 1 } } } });
  mirror.materializeSliceMs = 5_000;
  const keys = Array.from({ length: 10 }, (_, i) => `r${i + 1}`);
  const entries = keys.map(key => ({ key, kind: 'image', url: `https://example.test/${key}.png`, state: 'new', tries: 0 }));
  const stream = { issued: 1, movedAt: 100, scrollEpoch: 1, pageScroll: '0,0', loadedCount: 0, frameSlots: new Map(), resources: new Map(entries.map(e => [e.key, e])) };
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('nearImages')) return { all: keys, near: keys.map(k => [k, 100, 100, 10000]), hidden: [] };
    return 1;
  };
  let calls = 0;
  mirror.readSource = async () => {
    calls++;
    if (calls === 1) {
      stream.movedAt = 250;
      stream.scrollEpoch = 2;
    }
    return { body: png, pendingUntil: 0, provisional: false, provisionalSettled: 0 };
  };
  const first = await mirror.materialize({ ref: 'm' }, stream, null, 1);
  assert.equal(first.length, 1, 'must yield right after the in-flight entry once scroll arrives');
  assert.equal(stream.materializeYielded, true, 'scroll preemption sets materializeYielded');
  stream.issued++;
  const rest = await mirror.materialize({ ref: 'm' }, stream, null, 1);
  assert.equal(rest.length, keys.length - 1, 'next credit delivers the remaining resources cleanly');
  assert.equal(stream.materializeYielded, false);
});

test('materialize stops immediately on mid-slice wheel scroll input (scrollInputSeq) before movedAt updates', async () => {
  const png = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10, ...Array(24).fill(0)]);
  const mirror = new Mirror2({ host: { browser: { responseBodies: { settled: 1 } } } });
  mirror.materializeSliceMs = 5_000;
  const keys = Array.from({ length: 8 }, (_, i) => `r${i + 1}`);
  const entries = keys.map(key => ({ key, kind: 'image', url: `https://example.test/${key}.png`, state: 'new', tries: 0 }));
  const stream = mirror.stream({ issued: 1, scrollEpoch: 1, pageScroll: '0,0', loadedCount: 0 });
  assert.equal(stream.scrollInputSeq, 0);
  assert.equal(stream.materializeYielded, false);
  for (const e of entries) stream.resources.set(e.key, e);
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('nearImages')) return { all: keys, near: keys.map(k => [k, 100, 100, 10000]), hidden: [] };
    return 1;
  };
  let calls = 0;
  mirror.readSource = async () => {
    calls++;
    if (calls === 1) {
      // Simulate wheel scroll arrival in resolveInput: scrollInputSeq increments before movedAt/scrollEpoch change.
      stream.scrollInputSeq += 1;
    }
    return { body: png, pendingUntil: 0, provisional: false, provisionalSettled: 0 };
  };
  const first = await mirror.materialize({ ref: 'm' }, stream, null, 1);
  assert.equal(first.length, 1, 'wheel scrollInputSeq must preempt materialize mid-slice even when movedAt/scrollEpoch are unchanged');
  assert.equal(stream.materializeYielded, true);
  stream.issued++;
  const rest = await mirror.materialize({ ref: 'm' }, stream, null, 1);
  assert.equal(rest.length, keys.length - 1);
  assert.equal(stream.materializeYielded, false);
});

test('waitDrain does not busy-poll at 16ms when materializeYielded is true but resourcesReady is false', async () => {
  const policy = { targets: [] };
  const tab = { tab_id: 't1', target_id: 'tgt1', document_id: 'doc1' };
  const connection = { isOpen: () => true, send: async () => ({ frameTree: { frame: { loaderId: 'doc1' } } }) };
  const world = { ref: 'm', connection, sessionId: 's1', frame: { id: 'f1', loaderId: 'doc1' } };
  const host = {
    protection: policy, generation: 1, pageSize: () => ({ width: 1280, height: 800 }), scales: new Map(),
    tabs: new Map([['t1', tab]]), displayTarget: async () => tab, mirrorTarget: async () => tab,
    browser: { connection, documentIdsByTarget: new Map([['tgt1', 'doc1']]), sessionsByTarget: new Map([['tgt1', 's1']]), responseBodies: { settled: 1 } },
  };
  const stream = {
    tab_id: 't1', document_id: 'doc1', policy, world, issued: 1, acked: 0, resetAt: 1, bulkSeq: 1,
    inflightBulk: new Map([[1, 600 * 1024]]), hurry: 0,
    header: { snapshot_complete: 'true', font_failures: '[]', scroll: '[0,0]', focused: 'null', focus_visible: 'false', selection: 'null', fragment: 'null', page_wheel: 'false', media_playing: 'false' },
  };
  const mirror = new Mirror2({ host, require: () => stream, assertWebTab: () => {}, streams: new Map([['s', stream]]) });
  mirror.stream(stream);
  stream.issued = 2; stream.acked = 1; stream.resetAt = 1; stream.bulkSeq = 2; stream.generation = 1; stream.policy = policy;
  stream.inflightBulk = new Map([[2, 600 * 1024]]);
  stream.materializeYielded = true;
  stream.resources.set('r1', { key: 'r1', kind: 'image', url: 'https://example.test/r1.png', state: 'new', tries: 0 });
  assert.equal(mirror.resourcesReady(stream), false, 'inflightBulk above pipeline cap blocks materialize');
  const waitArgs = [];
  mirror.world = async () => world;
  mirror.frames = { attach: async () => ({ records: [], ops: [], resources: [], opaque: new Set() }), drain: async () => ({ ops: [], resources: [], changed: [] }), project: (_, s) => s, opaqueBoxes: async () => [] };
  mirror.encode = async (_s, packet) => packet;
  mirror.sheetOps = async () => [];
  mirror.tiles = async () => [];
  mirror.markClosedHosts = async () => {};
  mirror.syncScriptFonts = async () => {};
  mirror.refreshFonts = async () => {};
  mirror.askBehindRead = () => {};
  mirror.askWheel = async () => {};
  mirror.askWheelBackground = () => {};
  const quiet = { snapshot_complete: true, ops: [], changed: [], resources: [], sheets: [], scroll: [0, 0], focused: null, selection: null, fragment: null, opaque: false, pressed: 0, loaded: 1 };
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('.waitDrain(')) {
      const m = expr.match(/waitDrain\((\d+)/);
      if (m) waitArgs.push(Number(m[1]));
      await new Promise(r => setTimeout(r, 130));
      return quiet;
    }
    return quiet;
  };
  await mirror.buildLive(stream, { subscription_id: 's', tab_id: 't1', after_sequence: 1, wait_ms: 120, generation: 1 }, 'scope1', new AbortController().signal, Date.now() + 120, stream.hurry);
  assert.ok(waitArgs.length >= 1, 'waitDrain must be called');
  assert.ok(waitArgs[0] >= 80, `expected waitDrain to wait ~120ms instead of 16ms busy-poll when resourcesReady=false, got ${waitArgs[0]}ms`);
});

test('materializeWorld delivers ok and new near images before retrying slow waiting entries within slice budget', async () => {
  const png = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10, ...Array(24).fill(0)]);
  const mirror = new Mirror2({ host: { browser: { responseBodies: { settled: 2 } } } });
  mirror.materializeSliceMs = 30;
  const entries = [
    { key: 'r1', kind: 'image', url: 'https://example.test/slow-retry.png', state: 'waiting', tries: 1, triedAt: 0 },
    { key: 'r2', kind: 'image', url: 'https://example.test/fresh-a.png', state: 'new', tries: 0 },
    { key: 'r3', kind: 'image', url: 'https://example.test/fresh-b.png', state: 'new', tries: 0 },
  ];
  const stream = mirror.stream({ issued: 2, scrollEpoch: 1, pageScroll: '0,0', loadedCount: 1 });
  for (const e of entries) stream.resources.set(e.key, e);
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('nearImages')) return { all: ['r1', 'r2', 'r3'], near: [['r1', 100, 100, 10000], ['r2', 100, 100, 10000], ['r3', 100, 100, 10000]], hidden: [] };
    return 2;
  };
  mirror.readSource = async (_p, entry) => {
    if (entry.key === 'r1') {
      await new Promise(r => setTimeout(r, 45));
      return { body: undefined, pendingUntil: 0, provisional: false, provisionalSettled: 0 };
    }
    return { body: png, pendingUntil: 0, provisional: false, provisionalSettled: 0 };
  };
  const out = await mirror.materialize({ ref: 'm' }, stream, null, 2);
  assert.deepEqual(out.map(r => r.key), ['r2', 'r3'], 'fresh new near images must deliver before a slow waiting retry consumes the slice budget');
});

test('materializeWorld races slow single-entry readSource against sliceDeadline without blocking or discarding in-flight read', async () => {
  const png = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10, ...Array(24).fill(0)]);
  const mirror = new Mirror2({ host: { browser: { responseBodies: { settled: 1 } } } });
  mirror.materializeSliceMs = 35;
  let resolveSlow;
  let slowCalls = 0;
  const slowPromise = new Promise(r => { resolveSlow = r; });
  const entries = [
    { key: 'r1', kind: 'image', url: 'https://example.test/slow.png', state: 'new', tries: 0 },
    { key: 'r2', kind: 'image', url: 'https://example.test/fast.png', state: 'new', tries: 0 },
  ];
  const stream = mirror.stream({ issued: 1, scrollEpoch: 1, pageScroll: '0,0', loadedCount: 0 });
  const world = { ref: 'm' };
  for (const e of entries) stream.resources.set(e.key, e);
  mirror.evaluate = async (_w, expr) => {
    if (expr.includes('nearImages')) return { all: ['r1', 'r2'], near: [['r1', 100, 100, 10000], ['r2', 100, 100, 10000]], hidden: [] };
    return 1;
  };
  mirror.sourceBody = async (_p, entry) => {
    if (entry.key === 'r1') {
      slowCalls++;
      return slowPromise;
    }
    return { body: png, pendingUntil: 0, provisional: false, provisionalSettled: 0 };
  };

  // Slice 1: r1 stalls indefinitely -> must yield within ~35ms instead of blocking forever, keeping r1.reading alive.
  const t0 = Date.now();
  const out1 = await mirror.materialize(world, stream, null, 1);
  const dt1 = Date.now() - t0;
  assert.ok(dt1 < 120, `expected bounded slice (<120ms) on stalled entry, took ${dt1}ms`);
  assert.equal(out1.length, 0);
  assert.equal(stream.materializeYielded, true);
  assert.ok(entries[0].reading, 'in-flight reading must be preserved across slice timeout');

  // Slice 2: while r1 is still in flight, fast r2 must be delivered ahead of r1 without restarting r1.
  stream.issued++;
  const out2 = await mirror.materialize(world, stream, null, 1);
  assert.deepEqual(out2.map(r => r.key), ['r2'], 'fast image must ship while slow r1 is still in flight');
  assert.equal(slowCalls, 1, 'slow r1 read must not be restarted while still in flight');

  // Now r1 completes in the background -> Slice 3 collects its already-fetched bytes immediately.
  resolveSlow({ body: png, pendingUntil: 0, provisional: false, provisionalSettled: 0 });
  await slowPromise;
  await new Promise(r => setTimeout(r, 5));
  stream.issued++;
  const out3 = await mirror.materialize(world, stream, null, 1);
  assert.deepEqual(out3.map(r => r.key), ['r1'], 'completed background read must be collected on next credit');
  assert.equal(slowCalls, 1, 'r1 must reuse its completed background read');
});

test('materializeWorld sends preview for settled multi-slice jumbo image when sibling images wait behind it, then refines exact slices', async () => {
  const bigPng = Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), Buffer.alloc(400_000 - 8, 7)]);
  const smallPng = Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), Buffer.alloc(8_000 - 8, 3)]);
  const world = { connection: { send: async () => ({}) }, sessionId: 's', ref: 'm', frame: { id: 'f' } };
  const mirror = new Mirror2({ host: {} });
  mirror.evaluate = async (w, expr) => {
    if (expr.includes('nearImages')) return { near: [['r1', 240, 360], ['r2', 240, 360]], all: ['r1', 'r2'] };
    if (expr.includes('loadedCount')) return 1;
    if (expr.includes('preview(')) return '<svg xmlns="http://www.w3.org/2000/svg"/>';
    return ['r1', 'r2'];
  };
  const stream = { resources: new Map(), frameSlots: new Map(), movedAt: 0, inputAt: 0, issued: 0 };
  mirror.register(stream, {
    resources: [
      { key: 'r1', url: 'https://x/jumbo.png', kind: 'image' },
      { key: 'r2', url: 'https://x/card.png', kind: 'image' },
    ],
  });
  mirror.sourceBody = async (page, entry) => ({
    body: entry.key === 'r1' ? bigPng : smallPng,
    pendingUntil: 0, provisional: false, provisionalSettled: 0,
  });

  // Packet 1 (settled): jumbo r1 emits preview SVG so sibling r2 ships in the very same packet.
  const out1 = await mirror.materialize(world, stream, null, 1);
  assert.deepEqual(out1.map(r => [r.key, r.mime_type]), [['r1', 'image/svg+xml'], ['r2', 'image/png']]);

  // Packet 2 (settled): now that sibling r2 is delivered, jumbo r1 streams its exact PNG slices.
  stream.issued++;
  const out2 = await mirror.materialize(world, stream, null, 1);
  assert.deepEqual(out2.map(r => [r.key, r.mime_type, r.offset]), [['r1', 'image/png', 0]]);
});

test('materializeWorld caps speculative waiting-only retries to 40ms and does not arm materializeYielded busy-loop', async () => {
  const world = { connection: { send: async () => ({}) }, sessionId: 's', ref: 'm', frame: { id: 'f' } };
  const mirror = new Mirror2({ host: {} });
  mirror.materializeSliceMs = 200;
  mirror.evaluate = async (w, expr) => {
    if (expr.includes('nearImages')) return { near: [['r1', 100, 100], ['r2', 100, 100]], all: ['r1', 'r2'] };
    if (expr.includes('loadedCount')) return 2;
    return [];
  };
  const stream = { resources: new Map(), frameSlots: new Map(), movedAt: 0, inputAt: 0, issued: 0 };
  mirror.register(stream, {
    resources: [
      { key: 'r1', url: 'https://x/wait1.png', kind: 'image' },
      { key: 'r2', url: 'https://x/wait2.png', kind: 'image' },
    ],
  });
  for (const e of stream.resources.values()) { e.state = 'waiting'; e.triedAt = 1; }
  mirror.sourceBody = async () => {
    await new Promise(r => setTimeout(r, 90));
    return { body: undefined, pendingUntil: 0, provisional: false, provisionalSettled: 0 };
  };
  const t0 = Date.now();
  const out = await mirror.materialize(world, stream, null, 2);
  const dt = Date.now() - t0;
  assert.equal(out.length, 0);
  assert.ok(dt < 120, `waiting-only retries must yield near 40ms cap, took ${dt}ms`);
  assert.equal(stream.materializeYielded, false, 'waiting-only yield must not arm 16ms materializeYielded busy-loop');
});

test('materializeWorld does not promote completed miss reading ahead of fresh new entries or livelock on SLICE_TIMEOUT', async () => {
  const png = Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), Buffer.alloc(16, 4)]);
  const world = { connection: { send: async () => ({}) }, sessionId: 's', ref: 'm', frame: { id: 'f' } };
  const mirror = new Mirror2({ host: {} });
  mirror.materializeSliceMs = 60;
  mirror.evaluate = async (w, expr) => {
    if (expr.includes('nearImages')) return { near: [['r1', 100, 100], ['r2', 100, 100]], all: ['r1', 'r2'] };
    if (expr.includes('loadedCount')) return 2;
    return [];
  };
  const stream = { resources: new Map(), frameSlots: new Map(), movedAt: 0, inputAt: 0, issued: 0 };
  mirror.register(stream, {
    resources: [
      { key: 'r1', url: 'https://x/miss.png', kind: 'image' },
      { key: 'r2', url: 'https://x/fresh.png', kind: 'image' },
    ],
  });
  const r1 = stream.resources.get('r1');
  r1.state = 'waiting';
  r1.triedAt = 1;
  // Seed a completed miss reading from an earlier packet on the same world.
  r1.reading = { page: { world }, result: Promise.resolve({ body: undefined, pendingUntil: 0, provisional: false, provisionalSettled: 0 }), done: true, hasBody: false, provisionalRefresh: false, settled: 0 };
  const order = [];
  mirror.sourceBody = async (_p, entry) => {
    order.push(entry.key);
    if (entry.key === 'r1') {
      await new Promise(r => setTimeout(r, 80));
      return { body: undefined, pendingUntil: 0, provisional: false, provisionalSettled: 0 };
    }
    return { body: png, pendingUntil: 0, provisional: false, provisionalSettled: 0 };
  };
  const out = await mirror.materialize(world, stream, null, 2);
  assert.deepEqual(out.map(r => r.key), ['r2'], 'fresh new entry r2 must run ahead of stale completed miss r1');
  assert.equal(order[0], 'r2', 'r2 must be read before retrying missed r1');
});

test('materializeWorld preserves priorTriedAt on SLICE_TIMEOUT so completed waiting resource is collected without new loadedCount', async () => {
  const png = Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), Buffer.alloc(16, 5)]);
  const world = { connection: { send: async () => ({}) }, sessionId: 's', ref: 'm', frame: { id: 'f' } };
  const mirror = new Mirror2({ host: {} });
  mirror.materializeSliceMs = 200;
  mirror.evaluate = async (w, expr) => {
    if (expr.includes('nearImages')) return { near: [['r1', 100, 100]], all: ['r1'] };
    if (expr.includes('loadedCount')) return 2;
    return [];
  };
  const stream = { resources: new Map(), frameSlots: new Map(), movedAt: 0, inputAt: 0, issued: 0 };
  mirror.register(stream, { resources: [{ key: 'r1', url: 'https://x/slow-wait.png', kind: 'image' }] });
  const r1 = stream.resources.get('r1');
  r1.state = 'waiting';
  r1.triedAt = 1;
  let resolveSlow;
  const slowPromise = new Promise(resolve => { resolveSlow = resolve; });
  mirror.sourceBody = async () => slowPromise;

  // Slice 1: r1 exceeds 40ms waitDeadline -> yields without stamping triedAt=2.
  const out1 = await mirror.materialize(world, stream, null, 2);
  assert.equal(out1.length, 0);
  assert.equal(r1.triedAt, 1, 'SLICE_TIMEOUT must not advance entry.triedAt');
  assert.ok(r1.reading, 'in-flight reading preserved');

  // Now background read completes while loadedCount stays at 2 (settled page).
  resolveSlow({ body: png, pendingUntil: 0, provisional: false, provisionalSettled: 0 });
  await slowPromise;
  await new Promise(r => setTimeout(r, 5));
  stream.issued++;
  const out2 = await mirror.materialize(world, stream, null, 2);
  assert.deepEqual(out2.map(r => r.key), ['r1'], 'completed background read must be collected on settled page');
});

test('40ms waitDeadline in active-font pass does not abort fresh new images in next pass while sliceDeadline has budget', async () => {
  const png = Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), Buffer.alloc(16, 6)]);
  const world = { connection: { send: async () => ({}) }, sessionId: 's', ref: 'm', frame: { id: 'f' } };
  const mirror = new Mirror2({ host: {} });
  mirror.materializeSliceMs = 250;
  mirror.evaluate = async (w, expr) => {
    if (expr.includes('activeFontKeys')) return { active: ['r1'] };
    if (expr.includes('nearImages')) return { near: [['r2', 100, 100]], all: ['r2'] };
    if (expr.includes('loadedCount')) return 2;
    return [];
  };
  const stream = { resources: new Map(), frameSlots: new Map(), movedAt: 0, inputAt: 0, issued: 0 };
  mirror.register(stream, {
    resources: [
      { key: 'r1', url: 'https://x/slow-font.woff2', kind: 'font' },
      { key: 'r2', url: 'https://x/fresh-img.png', kind: 'image' },
    ],
  });
  const r1 = stream.resources.get('r1');
  r1.state = 'waiting';
  r1.triedAt = 1;
  mirror.sourceBody = async (_p, entry) => {
    if (entry.key === 'r1') {
      await new Promise(r => setTimeout(r, 120));
      return { body: undefined, pendingUntil: 0, provisional: false, provisionalSettled: 0 };
    }
    return { body: png, pendingUntil: 0, provisional: false, provisionalSettled: 0 };
  };
  const out = await mirror.materialize(world, stream, null, 2);
  assert.deepEqual(out.map(r => r.key), ['r2'], 'fresh image r2 in pass=null must still ship after waiting font hits 40ms waitDeadline');
});
