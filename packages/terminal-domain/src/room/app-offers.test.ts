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
