// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { test } from "node:test"
import { createAppChromeBridge } from "./app-view-chrome-bridge.js"
import { appClipboardText, writeAppClipboard } from "./app-view-clipboard.js"

const pageWith = (isActive: boolean) => {
  const copied: string[] = []
  const page = {
    defaultView: {
      navigator: {
        userActivation: { isActive },
        clipboard: { writeText: async (text: string) => { copied.push(text) } },
      },
    },
  } as unknown as Document
  return { page, copied }
}

test("clipboard text is validated and bounded", () => {
  assert.equal(appClipboardText({ text: "hello" }), "hello")
  assert.equal(appClipboardText({ text: "" }), "")
  assert.equal(appClipboardText({ text: "a".repeat(256 * 1024 + 1) }), null)
  assert.equal(appClipboardText({ text: 42 }), null)
  assert.equal(appClipboardText(null), null)
})

test("the person's click copies text directly without raising a card", async () => {
  const { page, copied } = pageWith(true)
  assert.deepEqual(await writeAppClipboard({ text: "copied words" }, page), { state: "copied" })
  assert.deepEqual(copied, ["copied words"])
})

test("without a click nothing is copied and an error is returned", async () => {
  const { page, copied } = pageWith(false)
  await assert.rejects(writeAppClipboard({ text: "unsolicited" }, page), { code: "CLIPBOARD_NEEDS_CLICK" })
  assert.deepEqual(copied, [])
})

test("browser clipboard write failure maps to CLIPBOARD_UNAVAILABLE", async () => {
  const page = {
    defaultView: {
      navigator: {
        userActivation: { isActive: true },
        clipboard: { writeText: async () => { throw new Error("NotAllowedError") } },
      },
    },
  } as unknown as Document
  await assert.rejects(writeAppClipboard({ text: "hello" }, page), { code: "CLIPBOARD_UNAVAILABLE" })
})

test("chrome bridge routes host.clipboard_write locally when onClipboardWrite is wired", async () => {
  const machine: string[] = [], copied: unknown[] = []
  const call = async (method: string) => { machine.push(method); return { state: "accepted" } }
  const chrome = { onSetFooter: () => {}, onSetAgentPane: () => {} }
  const wired = createAppChromeBridge({
    ...chrome,
    onClipboardWrite: async input => { copied.push(input); return { state: "copied" } },
  }).wrapCall(call)
  assert.deepEqual(await wired("host.clipboard_write", { text: "ok" }), { state: "copied" })
  assert.deepEqual([machine, copied], [[], [{ text: "ok" }]])
})
