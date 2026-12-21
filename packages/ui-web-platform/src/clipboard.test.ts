// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { browserClipboard } from "./clipboard.js"

test("browserClipboard rejects cleanly when clipboard or writeText is missing", async () => {
  await assert.rejects(() => browserClipboard(null).writeText("hello"), /unavailable/)
  await assert.rejects(() => browserClipboard({ clipboard: {} as Clipboard }).writeText("hello"), /unavailable/)
})

test("browserClipboard converts synchronous getter or writeText throws into rejected promises", async () => {
  const throwingGetter = {
    get clipboard(): Clipboard { throw new Error("clipboard permission blocked") },
  }
  const p1 = browserClipboard(throwingGetter).writeText("a")
  assert.ok(p1 instanceof Promise)
  await assert.rejects(() => p1, /clipboard permission blocked/)

  const throwingWrite = {
    clipboard: {
      writeText() { throw new Error("sync security error") },
    } as unknown as Clipboard,
  }
  const p2 = browserClipboard(throwingWrite).writeText("b")
  assert.ok(p2 instanceof Promise)
  await assert.rejects(() => p2, /sync security error/)
})

test("browserClipboard resolves when writeText succeeds", async () => {
  let written = ""
  const port = browserClipboard({
    clipboard: {
      async writeText(text: string) { written = text },
    } as unknown as Clipboard,
  })
  await port.writeText("copied-text")
  assert.equal(written, "copied-text")
})
