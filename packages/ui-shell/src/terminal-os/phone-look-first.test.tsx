// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { prepareTerminalOs } from "./index.js"
import { mount } from "./shell-test-support.js"

// First in this file: the phone's rules enter the page with their code, which a process loads once.
test("a phone's own rules come after the shell's, also when they load before the shell starts", async t => {
  const real = window.matchMedia
  Object.assign(window, { matchMedia: () => ({ matches: true, addEventListener: () => {}, removeEventListener: () => {} }) })
  t.after(() => { Object.assign(window, { matchMedia: real }); for (const sheet of document.head.querySelectorAll("style")) sheet.remove() })
  await prepareTerminalOs(document)
  // The shell's own sheets carry no name; the last of them has to come before the phone's.
  const sheets = [...document.head.querySelectorAll("style")], phone = sheets.findIndex(sheet => sheet.dataset.charioxSheet === "phone-shell"), shell = sheets.map(sheet => sheet.dataset.charioxSheet).lastIndexOf(undefined)
  assert.ok(phone >= 0 && shell >= 0, `phone ${phone}, shell ${shell}`)
  assert.ok(shell < phone, `shell ${shell}, phone ${phone}`)
  const count = sheets.length
  await prepareTerminalOs(document)
  assert.equal(document.head.querySelectorAll("style").length, count, "asked again, nothing comes twice")
})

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

test("the shell takes over the rules a prepared page has, and takes them out when it ends", async t => {
  const own = (doc: Document) => doc.head.querySelectorAll("style:not([data-chariox-sheet])").length
  const unprepared = await mount(t, { compact: true }), prepared = await mount(t, { compact: true, beforeStart: ({ doc }) => { void prepareTerminalOs(doc) } })
  assert.ok(own(unprepared.doc) > 0)
  assert.equal(own(prepared.doc), own(unprepared.doc))
})
