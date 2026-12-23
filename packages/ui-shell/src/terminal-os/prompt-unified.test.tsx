// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { mount } from "./shell-test-support.js"

test("918 review-fix #5: useComposerSize accounts for measured card chrome so tall drafts never clip .prompt-controls", async t => {
  const chromeHeight = 64
  const shell = await mount(t, {
    beforeStart: ({ doc }) => {
      Object.defineProperty(doc.defaultView!.HTMLTextAreaElement.prototype, "scrollHeight", {
        configurable: true,
        get() { return (this as HTMLTextAreaElement).value.split("\n").length * 18 },
      })
      doc.defaultView!.HTMLElement.prototype.getBoundingClientRect = function (this: HTMLElement) {
        if (this.classList.contains("system-bar")) {
          return { x: 0, y: 0, left: 0, top: 0, right: 0, bottom: 34, width: 400, height: 34, toJSON: () => ({}) }
        }
        if (this.classList.contains("prompt-box")) {
          const textH = Number.parseFloat(this.querySelector<HTMLTextAreaElement>("[data-prompt-input]")?.style.height || "18") || 18
          const totalH = textH + chromeHeight
          return { x: 0, y: 400 - totalH, left: 0, top: 400 - totalH, right: 400, bottom: 400, width: 400, height: totalH, toJSON: () => ({}) }
        }
        if (this.matches("[data-prompt-input]")) {
          const h = Number.parseFloat(this.style.height || "18") || 18
          return { x: 0, y: 0, left: 0, top: 0, right: 380, bottom: h, width: 380, height: h, toJSON: () => ({}) }
        }
        return { x: 0, y: 0, left: 0, top: 0, right: 0, bottom: 400, width: 0, height: 0, toJSON: () => ({}) }
      }
    },
  })
  const input = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  const box = shell.doc.querySelector<HTMLElement>(".prompt-box")!
  // Auto-grow caps at 10 lines (180px), and dragging to max still fits inside available height = 400 - 34 - 8 = 358px
  // with chrome = 64px -> max drag text height = floor((358 - 64) / 18) * 18 = 16 * 18 = 288px.
  await act(async () => {
    const setter = Object.getOwnPropertyDescriptor(shell.doc.defaultView!.HTMLTextAreaElement.prototype, "value")!.set!
    setter.call(input, Array.from({ length: 60 }, (_, i) => `line ${i}`).join("\n"))
    input.dispatchEvent(new shell.doc.defaultView!.Event("input", { bubbles: true }))
  })
  assert.equal(box.dataset.visibleRows, "10")
  assert.equal(Number.parseFloat(input.style.height), 180)
  const handle = shell.doc.querySelector<HTMLElement>("[data-prompt-resize-handle]")!
  await act(async () => {
    handle.dispatchEvent(new shell.doc.defaultView!.KeyboardEvent("keydown", { bubbles: true, key: "End" }))
  })
  const textHeight = Number.parseFloat(input.style.height)
  assert.equal(box.dataset.visibleRows, "16")
  assert.equal(textHeight, 288)
  assert.ok(textHeight + chromeHeight <= 358, `total card height (${textHeight + chromeHeight}) must fit inside available height (358)`)
  assert.ok(input.classList.contains("scrollable"))
})
