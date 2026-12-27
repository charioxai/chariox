// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../terminal-os/test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { TerminalPromptAttachmentController } from "./prompt-attachment-controller.js"
import { createTerminalPromptState } from "./prompt-state.js"

function fakeFile(name: string, type = "text/plain", body = "hello"): File {
  const file = new window.File([body], "x", { type })
  Object.defineProperty(file, "name", { value: name })
  return file
}

test("row 2245: TerminalPromptAttachmentController strips host folder paths, control chars, and >255 UTF-8 byte names", async () => {
  const state = createTerminalPromptState()
  let nextId = 0
  const controller = new TerminalPromptAttachmentController({
    state: () => state,
    createId: () => `att-${++nextId}`,
    createObjectUrl: () => `blob:${nextId}`,
    revokeObjectUrl: () => {},
    sync: () => {},
    setStatus: () => {},
    readDataUrl: async () => "data:text/plain;base64,aGVsbG8=",
  })

  const cjk = "日本語".repeat(40) + ".txt"
  await controller.attachFiles([
    fakeFile("/Users/owner/private/notes.md", "text/markdown"),
    fakeFile("C:\\Users\\owner\\secret\\report\u0085.txt"),
    fakeFile("../private/.."),
    fakeFile(`/Users/owner/docs/${cjk}`),
  ])

  const views = controller.renderViews()
  assert.equal(views.length, 4)
  assert.equal(views[0]!.filename, "notes.md")
  assert.equal(views[1]!.filename, "report.txt")
  assert.equal(views[2]!.filename, "attachment")
  assert.ok(Buffer.byteLength(views[3]!.filename, "utf8") <= 255)
  assert.ok(!views[3]!.filename.includes("Users"))

  for (const att of state.attachments) {
    assert.ok(!att.sourceUrl.includes("Users") && !att.sourceUrl.includes("private") && !att.sourceUrl.includes("secret"), att.sourceUrl)
    assert.ok(!att.filename.includes("/") && !att.filename.includes("\\"), att.filename)
  }
})
