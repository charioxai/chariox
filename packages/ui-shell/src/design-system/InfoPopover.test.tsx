// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../terminal-os/test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { InfoPopover } from "./InfoPopover.js"

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })

test("InfoPopover opens on click/focus, keeps link reachable by Tab, and closes on Escape or outside pointerdown", async t => {
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => { await act(async () => { root.unmount() }); host.remove() })

  await act(async () => {
    root.render(
      <div>
        <InfoPopover label="About Standard mode">
          Chariox talks to Claude directly (claude -p). <a href="https://support.claude.com/en/articles/15036540">Anthropic&apos;s terms</a>.
        </InfoPopover>
        <button type="button" data-outside>Outside</button>
      </div>,
    )
  })
  await settle()

  const trigger = host.querySelector<HTMLButtonElement>("button.ds-info-trigger")!
  assert.equal(trigger.getAttribute("aria-label"), "About Standard mode")
  assert.equal(trigger.getAttribute("aria-expanded"), "false")
  assert.equal(host.querySelector("[data-info-popover]"), null)

  // Click opens popover portaled into document.body (outside contained ancestor) with interactive link inside.
  await act(async () => { trigger.click() })
  await settle()
  assert.equal(trigger.getAttribute("aria-expanded"), "true")
  const panel = document.querySelector<HTMLElement>("[data-info-popover]")
  assert.ok(panel, "popover renders when opened")
  assert.ok(!host.contains(panel), "popover is portaled out of its inline host")
  const link = panel.querySelector<HTMLAnchorElement>("a")
  assert.equal(link?.getAttribute("href"), "https://support.claude.com/en/articles/15036540")

  // Moving focus from trigger into link inside portaled popover keeps it open.
  await act(async () => {
    link!.focus()
    trigger.dispatchEvent(new window.FocusEvent("blur", { bubbles: true, relatedTarget: link }))
  })
  await settle()
  assert.ok(document.querySelector("[data-info-popover]"), "popover stays open when Tab moves focus to link")

  // Escape closes popover and returns focus to trigger.
  await act(async () => {
    document.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true }))
  })
  await settle()
  assert.ok(document.querySelector("[data-info-popover]") === null, "Escape closes popover")
  assert.ok(document.activeElement === trigger, "Escape restores focus to trigger")

  // Reopen, then outside pointerdown closes it (phone tap-outside behavior).
  await act(async () => { trigger.click() })
  await settle()
  assert.ok(document.querySelector("[data-info-popover]"))
  const outside = host.querySelector<HTMLButtonElement>("[data-outside]")!
  await act(async () => {
    outside.dispatchEvent(new window.Event("pointerdown", { bubbles: true }))
  })
  await settle()
  assert.ok(document.querySelector("[data-info-popover]") === null, "outside pointerdown closes popover")

  // Forward Tab from the last focusable element inside the portaled panel closes the popover
  // and returns focus to trigger without preventing default so native Tab advances to the next control.
  await act(async () => { trigger.click() })
  await settle()
  const linkAgain = document.querySelector<HTMLAnchorElement>("[data-info-popover] a")!
  let tabEvent!: KeyboardEvent
  await act(async () => {
    linkAgain.focus()
    tabEvent = new window.KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true })
    linkAgain.dispatchEvent(tabEvent)
  })
  await settle()
  assert.equal(tabEvent.defaultPrevented, false, "forward Tab is not prevented so focus continues from trigger")
  assert.ok(document.querySelector("[data-info-popover]") === null, "forward Tab from last focusable closes popover")
  assert.ok(document.activeElement === trigger, "forward Tab returns focus to trigger for native DOM-order continuation")

  // Escape while trigger is already focused closes without disarming the next focus open.
  await act(async () => {
    outside.focus()
    trigger.focus()
  })
  await settle()
  assert.ok(document.querySelector("[data-info-popover]"), "focusing trigger opens popover")
  await act(async () => {
    document.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true }))
  })
  await settle()
  assert.ok(document.querySelector("[data-info-popover]") === null, "Escape while trigger focused closes popover")
  await act(async () => {
    outside.focus()
    trigger.focus()
  })
  await settle()
  assert.ok(document.querySelector("[data-info-popover]"), "next focus after Escape still opens popover")
})
