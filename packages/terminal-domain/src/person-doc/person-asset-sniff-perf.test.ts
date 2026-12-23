// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { sniffPersonAssetBytes } from "./person-asset-sniff.js"

const utf8 = (text: string) => new TextEncoder().encode(text)

test("sniffPersonAssetBytes reuses a shared TextDecoder and avoids double decoding small SVGs", () => {
  const smallSvg = utf8(`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path d="M0 0h16v16H0z"/></svg>`)
  // SVG > 2048 bytes with a 4-byte UTF-8 emoji straddling byte 2048 to verify safe boundary handling.
  const prefix = `<svg xmlns="http://www.w3.org/2000/svg"><!-- `
  const padLen = 2046 - prefix.length
  const largeSvg = utf8(`${prefix}${"a".repeat(padLen)}🎉${"b".repeat(512)} --><rect width="8" height="8"/></svg>`)
  assert.ok(largeSvg.byteLength > 2048)

  // Warm up any lazy module-level decoder once before counting.
  assert.deepEqual(sniffPersonAssetBytes(smallSvg, "image/svg+xml"), { ok: true, type: "image/svg+xml" })

  const OriginalTextDecoder = globalThis.TextDecoder
  let constructions = 0
  let decodeCalls = 0
  class CountingTextDecoder extends OriginalTextDecoder {
    constructor(...args: ConstructorParameters<typeof OriginalTextDecoder>) {
      super(...args)
      constructions += 1
    }
  }
  const origDecode = OriginalTextDecoder.prototype.decode
  OriginalTextDecoder.prototype.decode = function decodeWrapper(
    this: InstanceType<typeof TextDecoder>,
    ...args: Parameters<InstanceType<typeof TextDecoder>["decode"]>
  ): string {
    decodeCalls += 1
    return origDecode.apply(this, args)
  }
  globalThis.TextDecoder = CountingTextDecoder as unknown as typeof TextDecoder
  try {
    for (let i = 0; i < 4; i += 1) {
      assert.deepEqual(sniffPersonAssetBytes(smallSvg, "image/svg+xml"), { ok: true, type: "image/svg+xml" })
    }
    assert.equal(constructions, 0, "steady-state SVG sniffs must reuse a shared TextDecoder")
    assert.equal(decodeCalls, 4, "small SVGs (<= 2048 bytes) must be decoded once, not twice")

    assert.deepEqual(sniffPersonAssetBytes(largeSvg, "image/svg+xml"), { ok: true, type: "image/svg+xml" })
    assert.equal(constructions, 0, "large SVGs (> 2048 bytes) with multibyte boundary must also reuse the shared TextDecoder")
  } finally {
    OriginalTextDecoder.prototype.decode = origDecode
    globalThis.TextDecoder = OriginalTextDecoder
  }
})

test("sniffPersonAssetBytes does not lowercase an entire large HTML document in looksLikeHtml", () => {
  const bigHtml = utf8(`  <!DOCTYPE html><html><body>${"<p>hello world</p>".repeat(500)}</body></html>`)
  const origToLowerCase = String.prototype.toLowerCase
  let maxLowerCaseLen = 0
  String.prototype.toLowerCase = function toLowerCaseWrapper(this: string): string {
    if (this.length > maxLowerCaseLen) maxLowerCaseLen = this.length
    return origToLowerCase.call(this)
  }
  try {
    const result = sniffPersonAssetBytes(bigHtml, "image/svg+xml")
    assert.equal(result.ok, false)
    assert.match(result.message, /HTML document/i)
  } finally {
    String.prototype.toLowerCase = origToLowerCase
  }
  assert.ok(
    maxLowerCaseLen <= 64,
    `looksLikeHtml should inspect only the leading prefix, not lowercase ${maxLowerCaseLen} chars`,
  )
})
