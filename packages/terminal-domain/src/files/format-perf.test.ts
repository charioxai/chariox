// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { detectFormat } from "./format.js"

test("files/format avoids per-signature string-spread and Array.prototype.every allocations", () => {
  const unknownBinary = new Uint8Array([0x01, 0x02, 0x03, 0x04, 0x00, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d])
  const pngHead = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00])
  const pdfHead = new TextEncoder().encode("%PDF-1.7\n\0")
  const svgHead = new TextEncoder().encode("<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>")

  let everyCalls = 0
  const origEvery = Array.prototype.every
  Array.prototype.every = function (this: unknown[], ...args: Parameters<Array<unknown>["every"]>) {
    everyCalls += 1
    return origEvery.apply(this, args)
  } as typeof Array.prototype.every

  try {
    assert.deepEqual(detectFormat("mystery.dat", unknownBinary), { kind: "binary", type: "Binary data" })
    assert.deepEqual(detectFormat("pic.bin", pngHead), { kind: "image", mime: "image/png" })
    assert.deepEqual(detectFormat("doc.bin", pdfHead), { kind: "pdf" })
    assert.deepEqual(detectFormat("icon.svg", svgHead), { kind: "image", mime: "image/svg+xml" })
  } finally {
    Array.prototype.every = origEvery
  }

  assert.equal(everyCalls, 0, "bySignature must avoid [...text].every and bytesAt.every allocations")
})
