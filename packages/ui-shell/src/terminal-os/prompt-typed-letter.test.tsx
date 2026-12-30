// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { mount } from "./shell-test-support.js"

// jsdom lays nothing out: ten letters make one 20px line.
const lineOfLetters = 10
const lineHeight = 20

test("row 2991: the phone's Prompt field grows with letters typed faster than the bar redraws", async t => {
  const shell = await mount(t, { compact: true })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })
  const view = shell.doc.defaultView!
  const field = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  const native = Object.getOwnPropertyDescriptor(view.HTMLTextAreaElement.prototype, "value")!
  const read = () => native.get!.call(field) as string
  Object.defineProperty(field, "scrollHeight", { configurable: true, get: () => Math.max(1, Math.ceil(read().length / lineOfLetters)) * lineHeight })
  // A key press as the browser does it: the field changes first, then the page hears of it.
  const press = (letter: string) => {
    native.set!.call(field, read() + letter)
    field.dispatchEvent(new view.Event("input", { bubbles: true }))
  }
  await act(async () => { field.focus() })
  await act(async () => { press("a") })
  assert.equal(field.style.height, `${lineHeight}px`)

  // Mid-word on a phone the bar redraws later. The next keys arrive before it has done so.
  await act(async () => { for (const letter of "bcdefghijklmnopqrstuvwxy") press(letter) })

  assert.equal(read(), "abcdefghijklmnopqrstuvwxy")
  assert.equal(field.style.height, `${3 * lineHeight}px`, "three lines of text in a field still sized for fewer")
})

test("row 2991: the phone's Prompt field has its new height before the bar redraws", async t => {
  const shell = await mount(t, { compact: true })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })
  const view = shell.doc.defaultView!
  const field = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  const native = Object.getOwnPropertyDescriptor(view.HTMLTextAreaElement.prototype, "value")!
  const read = () => native.get!.call(field) as string
  Object.defineProperty(field, "scrollHeight", { configurable: true, get: () => Math.max(1, Math.ceil(read().length / lineOfLetters)) * lineHeight })
  const put = (text: string) => {
    native.set!.call(field, text)
    field.dispatchEvent(new view.Event("input", { bubbles: true }))
  }
  await act(async () => { field.focus() })
  await act(async () => { put("a") })

  // Inside act the redraw cannot run, as in a browser whose picture is drawn before the deferred redraw.
  // The letter that wraps must not be drawn in a field still sized for one line fewer.
  await act(async () => {
    put("abcdefghijk")
    assert.equal(field.style.height, `${2 * lineHeight}px`, "the second line's first letter in a one-line field")
    put("abcdefghij")
    assert.equal(field.style.height, `${lineHeight}px`, "the letter deleted again, the field still two lines high")
  })
  assert.equal(field.style.height, `${lineHeight}px`)
})
