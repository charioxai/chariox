// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { grantAppFiles, sanitizeExternalFileName } from "./app-offers.js"

test("grantAppFiles strips host folder prefixes before sending GrantAppFile and rejects invalid names", async () => {
  const sent: Record<string, unknown>[] = []
  const send = async (request: Record<string, unknown>) => {
    sent.push(request)
    return { AppFileGranted: { operation_id: "op-1", files: 2 } }
  }
  await grantAppFiles(send, "room-1", "op-1", [
    { name: "/Users/owner/secret/explicit-pick.md", contentsBase64: "aGk=" },
    { name: "C:\\Users\\owner\\docs\\report.txt", contentsBase64: "b2s=" },
  ])
  assert.deepEqual(sent, [{
    GrantAppFile: {
      session_id: "room-1",
      operation_id: "op-1",
      files: [
        { name: "explicit-pick.md", contents_base64: "aGk=" },
        { name: "report.txt", contents_base64: "b2s=" },
      ],
    },
  }])
  for (const name of ["..", ".", "", "notes/..", "..\\..", "../"]) {
    await assert.rejects(() => grantAppFiles(send, "room-1", "op-1", [{ name, contentsBase64: "aGk=" }]), /invalid name/, name)
  }
  assert.equal(sent.length, 1)
})

test("a file name with two dots in a row is a name; a path with ../ never reaches the machine", async () => {
  const sent: Record<string, any>[] = []
  await grantAppFiles(async request => { sent.push(request); return { AppFileGranted: { operation_id: "op-1", files: 1 } } }, "room-1", "op-1", [{ name: "Invoice..pdf", contentsBase64: "aGk=" }])
  assert.deepEqual(sent[0]!.GrantAppFile.files, [{ name: "Invoice..pdf", contents_base64: "aGk=" }])
  assert.equal(sanitizeExternalFileName("../../etc/passwd"), "passwd")
  assert.equal(sanitizeExternalFileName("..\\secret\\a...b.txt"), "a...b.txt")
})

test("row 2245: sanitizeExternalFileName matches kernel valid_name on C1 controls and 255 UTF-8 byte cap", async () => {
  assert.equal(sanitizeExternalFileName("/Users/owner/report\u0085.txt"), "report.txt")
  assert.equal(sanitizeExternalFileName(".\u0085."), null)
  assert.equal(sanitizeExternalFileName("\u0080\u009f"), null)

  const cjk = "日本語".repeat(40) + ".txt"
  const safeCjk = sanitizeExternalFileName(`/Users/owner/docs/${cjk}`)
  assert.ok(safeCjk)
  assert.ok(Buffer.byteLength(safeCjk, "utf8") <= 255, `UTF-8 bytes must be <= 255, got ${Buffer.byteLength(safeCjk, "utf8")}`)
  assert.ok(!/[\uD800-\uDFFF]/.test(safeCjk), "must not leave lone UTF-16 surrogates")

  const emoji = "a".repeat(253) + "😀"
  const safeEmoji = sanitizeExternalFileName(emoji)
  assert.ok(safeEmoji)
  assert.ok(Buffer.byteLength(safeEmoji, "utf8") <= 255, `UTF-8 bytes must be <= 255, got ${Buffer.byteLength(safeEmoji, "utf8")}`)
  assert.equal(safeEmoji, "a".repeat(253), "must not split 4-byte emoji surrogate pair across 255-byte limit")

  const sent: Record<string, any>[] = []
  await grantAppFiles(async request => { sent.push(request); return { AppFileGranted: { operation_id: "op-2", files: 1 } } }, "room-1", "op-2", [
    { name: `/Users/owner/${cjk}`, contentsBase64: "aGk=" },
  ])
  assert.ok(Buffer.byteLength(sent[0]!.GrantAppFile.files[0].name, "utf8") <= 255)
})
