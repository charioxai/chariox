// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { mount } from "./shell-test-support.js"

/** What stood on the page at the moment it was shown for the first time. */
async function firstPicture(t: { after(run: () => Promise<void>): void }, compact: boolean) {
  let seen: { readonly bar: boolean; readonly rules: boolean; readonly prompt: boolean } | null = null
  const shell = await mount(t, { compact, beforeStart: ({ doc }) => {
    const look = new doc.defaultView!.MutationObserver(() => {
      if (seen || doc.documentElement.dataset.terminalBoot !== "ready") return
      seen = { bar: doc.querySelector(".phone-bar, .phone-controls") !== null, rules: doc.querySelector("style[data-chariox-sheet='phone-shell']") !== null, prompt: doc.querySelector("style[data-chariox-sheet='phone-prompt']") !== null }
    })
    look.observe(doc.documentElement, { attributeFilter: ["data-terminal-boot"] })
  } })
  for (let n = 0; n < 100 && !seen; n++) await act(async () => { await new Promise(done => setTimeout(done, 20)) })
  assert.equal(shell.doc.documentElement.dataset.terminalBoot, "ready")
  return seen
}

// The phone comes first: once its bar is loaded, every later page of this process has it at once.
test("the phone's first picture has its bar and its own rules", async t => {
  assert.deepEqual(await firstPicture(t, true), { bar: true, rules: true, prompt: true })
})

test("a desktop waits for nothing of the phone", async t => {
  assert.deepEqual(await firstPicture(t, false), { bar: false, rules: false, prompt: false })
})
