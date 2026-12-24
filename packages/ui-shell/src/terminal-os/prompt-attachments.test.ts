// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { readPromptFiles } from "./prompt-attachments.js"

test("readPromptFiles strips host folder paths from attachment filename and URL", async t => {
  const previousFileReader = globalThis.FileReader
  globalThis.FileReader = window.FileReader
  t.after(() => { globalThis.FileReader = previousFileReader })
  const file = new window.File(["hello"], "/Users/owner/private/notes.md", { type: "text/markdown" })
  Object.defineProperty(file, "name", { value: "/Users/owner/private/notes.md" })
  const [attachment] = await readPromptFiles([file])
  assert.ok(attachment)
  assert.equal(attachment.filename, "notes.md")
  assert.ok(!attachment.url.includes("Users") && !attachment.url.includes("private"), attachment.url)
  assert.ok(attachment.url.endsWith("/notes.md"), attachment.url)
  // Two dots in a row are part of a name; ".." alone and a path's "../" are not.
  const named = async (name: string) => {
    const odd = new window.File(["hello"], "x")
    Object.defineProperty(odd, "name", { value: name })
    return (await readPromptFiles([odd]))[0]!.filename
  }
  assert.equal(await named("Invoice..pdf"), "Invoice..pdf")
  assert.equal(await named("../private/notes.md"), "notes.md")
  for (const name of ["..", ".", "private/.."]) assert.equal(await named(name), "attachment", name)
})
