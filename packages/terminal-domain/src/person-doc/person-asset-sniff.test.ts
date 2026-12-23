// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { sniffPersonAssetBytes } from "./person-asset-sniff.js"

const utf8 = (text: string) => new TextEncoder().encode(text)
const bytes = (...values: number[]) => Uint8Array.from(values)
const asciiBytes = (text: string, extra: readonly number[] = []) => Uint8Array.from([...text].map(char => char.charCodeAt(0)).concat(extra))

const validPng = bytes(0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d)
const validJpeg = bytes(0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46)
const validWebp = Uint8Array.from([
  ...asciiBytes("RIFF"),
  0x24, 0x00, 0x00, 0x00,
  ...asciiBytes("WEBP"),
  ...asciiBytes("VP8 "),
])
const validAvifMajor = Uint8Array.from([
  0x00, 0x00, 0x00, 0x14,
  ...asciiBytes("ftypavif"),
  0x00, 0x00, 0x00, 0x00,
  ...asciiBytes("mif1"),
])
const validAvifCompat = Uint8Array.from([
  0x00, 0x00, 0x00, 0x1c,
  ...asciiBytes("ftypmif1"),
  0x00, 0x00, 0x00, 0x00,
  ...asciiBytes("miaf"),
  ...asciiBytes("avis"),
  ...asciiBytes("MA1B"),
])
const validWoff2 = asciiBytes("wOF2", [0x00, 0x01, 0x00, 0x00])
const validWoff = asciiBytes("wOFF", [0x00, 0x01, 0x00, 0x00])
const validTtfSfnt = bytes(0x00, 0x01, 0x00, 0x00, 0x00, 0x0f)
const validTtfTrue = asciiBytes("true", [0x00, 0x0f, 0x00, 0x80])
const validOtf = asciiBytes("OTTO", [0x00, 0x0c, 0x00, 0x80])

const cleanSvg = utf8(
  "\uFEFF<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n"
  + "<!-- theme icon -->\n"
  + "<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" viewBox=\"0 0 24 24\">\n"
  + "  <defs><linearGradient id=\"g\"><stop offset=\"0%\" stop-color=\"#fff\"/></linearGradient><circle id=\"dot\" r=\"4\"/></defs>\n"
  + "  <style>.badge { fill: url(#g); stroke: #111; }</style>\n"
  + "  <rect class=\"badge\" width=\"24\" height=\"24\" title=\"switch on=1\"/>\n"
  + "  <use href=\"#dot\"/>\n"
  + "  <use xlink:href=\"#dot\"/>\n"
  + "</svg>",
)

test("B3-10 sniffs all 9 valid image and font formats from actual magic bytes", () => {
  const cases: ReadonlyArray<readonly [label: string, data: Uint8Array, expected: string]> = [
    ["PNG", validPng, "image/png"],
    ["JPEG", validJpeg, "image/jpeg"],
    ["WebP", validWebp, "image/webp"],
    ["AVIF (major brand)", validAvifMajor, "image/avif"],
    ["AVIF (compatible avis brand)", validAvifCompat, "image/avif"],
    ["clean SVG with BOM, XML decl, comment, internal defs & style", cleanSvg, "image/svg+xml"],
    ["WOFF2", validWoff2, "font/woff2"],
    ["WOFF", validWoff, "font/woff"],
    ["TTF (00010000)", validTtfSfnt, "font/ttf"],
    ["TTF (true)", validTtfTrue, "font/ttf"],
    ["OTF (OTTO)", validOtf, "font/otf"],
  ]
  for (const [label, data, expected] of cases) {
    assert.deepEqual(sniffPersonAssetBytes(data), { ok: true, type: expected }, `${label} without declaredType`)
    assert.deepEqual(sniffPersonAssetBytes(data, expected), { ok: true, type: expected }, `${label} with matching declaredType`)
  }
})

test("B3-10 allows compatible aliases and family wildcards, returning the canonical sniffed MIME type", () => {
  assert.deepEqual(sniffPersonAssetBytes(validWoff, "application/font-woff"), { ok: true, type: "font/woff" })
  assert.deepEqual(sniffPersonAssetBytes(validWoff2, "application/font-woff2"), { ok: true, type: "font/woff2" })
  assert.deepEqual(sniffPersonAssetBytes(validTtfSfnt, "application/x-font-ttf"), { ok: true, type: "font/ttf" })
  assert.deepEqual(sniffPersonAssetBytes(validOtf, "application/x-font-opentype"), { ok: true, type: "font/otf" })
  assert.deepEqual(sniffPersonAssetBytes(validJpeg, "image/jpg"), { ok: true, type: "image/jpeg" })
  assert.deepEqual(sniffPersonAssetBytes(cleanSvg, "image/svg+xml; charset=utf-8"), { ok: true, type: "image/svg+xml" })
  assert.deepEqual(sniffPersonAssetBytes(validPng, "image/*"), { ok: true, type: "image/png" })
  assert.deepEqual(sniffPersonAssetBytes(validWoff2, "font/*"), { ok: true, type: "font/woff2" })
  assert.deepEqual(sniffPersonAssetBytes(validPng, ""), { ok: true, type: "image/png" })
})

test("B3-10 refuses declared-type mismatches with clear reasons", () => {
  const cases: ReadonlyArray<readonly [label: string, data: Uint8Array, declared: string, pattern: RegExp]> = [
    ["JPEG declared as image/png", validJpeg, "image/png", /image\/jpeg.*image\/png/],
    ["WOFF2 declared as image/png", validWoff2, "image/png", /font\/woff2.*image\/png/],
    ["WOFF2 declared as image/*", validWoff2, "image/*", /font\/woff2.*image\/\*/],
    ["PNG declared as font/*", validPng, "font/*", /image\/png.*font\/\*/],
    ["WOFF declared as font/woff2", validWoff, "font/woff2", /font\/woff.*font\/woff2/],
    ["PNG declared as text/plain", validPng, "text/plain", /image\/png.*text\/plain/],
  ]
  for (const [label, data, declared, pattern] of cases) {
    const result = sniffPersonAssetBytes(data, declared)
    assert.equal(result.ok, false, `${label} must be refused`)
    assert.match(result.message, pattern, `${label}: ${result.message}`)
  }
})

test("B3-10 refuses disguised executables, archives, HTML, plain text and non-AVIF/non-WebP media", () => {
  const exe = bytes(0x4d, 0x5a, 0x90, 0x00, 0x03, 0x00, 0x00, 0x00)
  const elf = bytes(0x7f, 0x45, 0x4c, 0x46, 0x02, 0x01, 0x01, 0x00)
  const zip = asciiBytes("PK\x03\x04", [0x14, 0x00, 0x00, 0x00])
  const html = utf8("<!DOCTYPE html><html><body><p>hi</p></body></html>")
  const mp4 = Uint8Array.from([0x00, 0x00, 0x00, 0x14, ...asciiBytes("ftypmp42"), 0x00, 0x00, 0x00, 0x00, ...asciiBytes("isom")])
  const wav = Uint8Array.from([...asciiBytes("RIFF"), 0x24, 0x00, 0x00, 0x00, ...asciiBytes("WAVE")])

  const cases: ReadonlyArray<readonly [label: string, data: Uint8Array, declared: string | undefined, pattern: RegExp]> = [
    ["renamed .exe as image/png", exe, "image/png", /Windows executable.*image\/png/i],
    ["ELF binary as font/woff2", elf, "font/woff2", /ELF binary.*font\/woff2/i],
    ["ZIP archive", zip, "image/png", /ZIP archive/i],
    ["HTML as image/svg+xml", html, "image/svg+xml", /HTML document.*image\/svg\+xml/i],
    ["plain text", utf8("hello world"), "text/plain", /not a supported image or font/i],
    ["MP4 ISO BMFF as image/avif", mp4, "image/avif", /ISO media container.*image\/avif/i],
    ["WAV RIFF as image/webp", wav, "image/webp", /not a supported image or font/i],
    ["random bytes", bytes(0xde, 0xad, 0xbe, 0xef, 0x01, 0x02, 0x03, 0x04), undefined, /not a supported image or font/i],
  ]
  for (const [label, data, declared, pattern] of cases) {
    const result = sniffPersonAssetBytes(data, declared)
    assert.equal(result.ok, false, `${label} must be refused`)
    assert.match(result.message, pattern, `${label}: ${result.message}`)
  }
})

test("B3-10 refuses empty and truncated magic headers", () => {
  const cases: ReadonlyArray<readonly [label: string, data: Uint8Array]> = [
    ["empty", new Uint8Array(0)],
    ["truncated PNG (4 bytes)", bytes(0x89, 0x50, 0x4e, 0x47)],
    ["truncated JPEG (2 bytes)", bytes(0xff, 0xd8)],
    ["truncated WebP (11 bytes)", Uint8Array.from([...asciiBytes("RIFF"), 0, 0, 0, 0, ...asciiBytes("WEB")])],
    ["truncated AVIF (11 bytes)", Uint8Array.from([0, 0, 0, 12, ...asciiBytes("ftypavi")])],
    ["corrupt AVIF box size (< 12)", Uint8Array.from([0, 0, 0, 8, ...asciiBytes("ftypavif")])],
    ["truncated WOFF2 (3 bytes)", asciiBytes("wOF")],
    ["truncated SVG tag", utf8("<svg")],
  ]
  for (const [label, data] of cases) {
    const result = sniffPersonAssetBytes(data)
    assert.equal(result.ok, false, `${label} must be refused`)
    assert.ok(result.message.length > 0)
  }
})

test("B3-10 refuses unsafe SVGs: scripts, event handlers, obfuscated URIs, embedded objects, DTDs and external refs", () => {
  const cases: ReadonlyArray<readonly [label: string, svg: string, pattern: RegExp]> = [
    ["<script> element", `<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>`, /script/i],
    ["uppercase <SCRIPT>", `<svg xmlns="http://www.w3.org/2000/svg"><SCRIPT>alert(1)</SCRIPT></svg>`, /script/i],
    ["namespaced <svg:script>", `<svg xmlns="http://www.w3.org/2000/svg"><svg:script>alert(1)</svg:script></svg>`, /script/i],
    ["onload attribute", `<svg xmlns="http://www.w3.org/2000/svg" onload="alert(1)"></svg>`, /event handler|onload/i],
    ["slash-separated onload", `<svg/onload=alert(1)>`, /event handler|onload/i],
    ["uppercase ONCLICK on child", `<svg xmlns="http://www.w3.org/2000/svg"><rect ONCLICK="alert(1)"/></svg>`, /event handler|onclick/i],
    ["javascript: URI", `<svg xmlns="http://www.w3.org/2000/svg"><a href="javascript:alert(1)"><rect/></a></svg>`, /script|URI/i],
    ["entity-obfuscated javascript: URI", `<svg xmlns="http://www.w3.org/2000/svg"><a href="&#106;avascript:alert(1)"><rect/></a></svg>`, /script|URI/i],
    ["tab-entity obfuscated javascript: URI", `<svg xmlns="http://www.w3.org/2000/svg"><a xlink:href="java&#x09;script:alert(1)"><rect/></a></svg>`, /script|URI/i],
    ["leading whitespace javascript: URI", `<svg xmlns="http://www.w3.org/2000/svg"><a href="   javascript:alert(1)"><rect/></a></svg>`, /script|URI/i],
    ["vbscript: URI", `<svg xmlns="http://www.w3.org/2000/svg"><a href="vbscript:msgbox(1)"><rect/></a></svg>`, /script|URI/i],
    ["data:text/html URI", `<svg xmlns="http://www.w3.org/2000/svg"><a href="data:text/html,<script>alert(1)</script>"><rect/></a></svg>`, /HTML URI|script/i],
    ["entity-obfuscated data:text/html URI", `<svg xmlns="http://www.w3.org/2000/svg"><a href="data:&#x74;ext/html;base64,PHNjcmlwdD4="><rect/></a></svg>`, /HTML URI|script/i],
    ["<foreignObject>", `<svg xmlns="http://www.w3.org/2000/svg"><foreignObject><div>hi</div></foreignObject></svg>`, /foreignObject/i],
    ["<iframe>", `<svg xmlns="http://www.w3.org/2000/svg"><iframe src="https://example.com"/></svg>`, /iframe/i],
    ["<embed>", `<svg xmlns="http://www.w3.org/2000/svg"><embed src="x.swf"/></svg>`, /embed/i],
    ["<object>", `<svg xmlns="http://www.w3.org/2000/svg"><object data="x.pdf"/></svg>`, /object/i],
    ["<!ENTITY DTD", `<?xml version="1.0"?><!DOCTYPE svg [<!ENTITY xxe SYSTEM "file:///etc/passwd">]><svg>&xxe;</svg>`, /ENTITY/i],
    ["external DTD SYSTEM", `<!DOCTYPE svg SYSTEM "https://evil.example/a.dtd"><svg xmlns="http://www.w3.org/2000/svg"/>`, /DTD/i],
    ["external DTD PUBLIC", `<!DOCTYPE svg PUBLIC "-//W3C//DTD SVG 1.1//EN" "http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd"><svg/>`, /DTD/i],
    ["<?xml-stylesheet PI", `<?xml-stylesheet type="text/xsl" href="https://evil.example/x.xsl"?><svg xmlns="http://www.w3.org/2000/svg"/>`, /xml-stylesheet/i],
    ["external <use href=https://>", `<svg xmlns="http://www.w3.org/2000/svg"><use href="https://evil.example/sprite.svg#a"/></svg>`, /external URL/i],
    ["external <use xlink:href=http://>", `<svg xmlns="http://www.w3.org/2000/svg"><use xlink:href="http://evil.example/sprite.svg#a"/></svg>`, /external URL/i],
    ["protocol-relative <use href=//>", `<svg xmlns="http://www.w3.org/2000/svg"><use href="//evil.example/sprite.svg#a"/></svg>`, /external URL/i],
    ["entity-obfuscated external href", `<svg xmlns="http://www.w3.org/2000/svg"><use href="&#x68;ttps://evil.example/sprite.svg#a"/></svg>`, /external URL/i],
    ["<style> @import", `<svg xmlns="http://www.w3.org/2000/svg"><style>@import url("https://evil.example/a.css");</style></svg>`, /@import/i],
    ["<style> external url()", `<svg xmlns="http://www.w3.org/2000/svg"><style>.a{background:url(https://evil.example/a.png)}</style></svg>`, /external URL/i],
    ["CSS hex-escaped external url()", `<svg xmlns="http://www.w3.org/2000/svg"><rect style="fill:url(\\68 ttps://evil.example/a.png)"/></svg>`, /external URL/i],
    ["<set> animating href", `<svg xmlns="http://www.w3.org/2000/svg"><set attributeName="href" to="#x"/></svg>`, /animation|href/i],
    ["nested <script> inside <style>", `<svg xmlns="http://www.w3.org/2000/svg"><style><script>alert(1)</script></style></svg>`, /nested|script|style/i],
    ["nested <rect onload> inside <style>", `<svg xmlns="http://www.w3.org/2000/svg"><style><rect onload="alert(1)"/></style></svg>`, /nested|event handler|style/i],
    ["CDATA </style> breakout hiding @import", `<svg xmlns="http://www.w3.org/2000/svg"><style><![CDATA[</style>]]>@import url("https://evil.example/a.css");</style></svg>`, /@import/i],
    ["unclosed <style>", `<svg xmlns="http://www.w3.org/2000/svg"><style>.a{fill:red}`, /unclosed.*style/i],
    ["CDATA comment-differential hiding <script>", `<svg xmlns="http://www.w3.org/2000/svg"><desc><![CDATA[<!--]]></desc><script>alert(1)</script><desc><![CDATA[-->]]></desc></svg>`, /script/i],
    ["PI comment-differential hiding <script>", `<svg xmlns="http://www.w3.org/2000/svg"><?x <!-- ?><script>alert(1)</script><?x --> ?></svg>`, /script/i],
    ["presentation fill=url(https://...)", `<svg xmlns="http://www.w3.org/2000/svg"><rect fill="url(https://evil.example/a.svg#g)"/></svg>`, /external URL/i],
    ["presentation filter=url(//...)", `<svg xmlns="http://www.w3.org/2000/svg"><rect filter="url(//evil.example/f.svg#x)"/></svg>`, /external URL/i],
    ["data:image/svg+xml in href", `<svg xmlns="http://www.w3.org/2000/svg"><a href="data:image/svg+xml;base64,PHN2Zy8+"><rect/></a></svg>`, /URI|script/i],
    ["data:application/xml in use href", `<svg xmlns="http://www.w3.org/2000/svg"><use href="data:application/xml;base64,PHN2Zy8+#x"/></svg>`, /URI|script/i],
    ["data:text/xml in href", `<svg xmlns="http://www.w3.org/2000/svg"><a href="data:text/xml,<svg/>"><rect/></a></svg>`, /URI|script/i],
  ]
  for (const [label, svg, pattern] of cases) {
    const result = sniffPersonAssetBytes(utf8(svg), "image/svg+xml")
    assert.equal(result.ok, false, `${label} must be refused`)
    assert.match(result.message, pattern, `${label}: ${result.message}`)
  }

  // A clean SVG with literal "<!--" inside CDATA is valid XML and must not be falsely rejected as an unclosed comment.
  const cdataCommentSvg = utf8(`<svg xmlns="http://www.w3.org/2000/svg"><desc><![CDATA[<!-- not a comment]]></desc><rect width="4" height="4" fill="url(#g)"/></svg>`)
  assert.deepEqual(sniffPersonAssetBytes(cdataCommentSvg, "image/svg+xml"), { ok: true, type: "image/svg+xml" })
})
