// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../terminal-os/test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { Mirror2Navigation } from "./browser-mirror2-navigation.js"

test("1394 Wave 111: the mirror's busy cursor follows a visible inert page that is not parked in history", () => {
  // syncBusyCursor() matches the former :has(> iframe[inert][data-mirror-visible]:not([data-mirror-history-parked])) semantics.
  const container = document.createElement("div")
  container.className = "kernel-browser-mirror"
  document.body.appendChild(container)
  const nav = new Mirror2Navigation(container)
  try {
    assert.equal(container.hasAttribute("data-mirror-busy"), false)

    // Visible interactive iframe -> not busy.
    nav.frame.setAttribute("data-mirror-visible", "")
    nav.frame.inert = false
    nav.syncBusyCursor()
    assert.equal(container.hasAttribute("data-mirror-busy"), false)

    // Visible inert non-parked iframe -> busy.
    nav.frame.inert = true
    nav.syncBusyCursor()
    assert.equal(container.hasAttribute("data-mirror-busy"), true)

    // Parked history iframe -> not busy.
    nav.frame.setAttribute("data-mirror-history-parked", "1")
    nav.syncBusyCursor()
    assert.equal(container.hasAttribute("data-mirror-busy"), false)

    // Unparked again -> busy, then close() clears busy.
    nav.frame.removeAttribute("data-mirror-history-parked")
    nav.syncBusyCursor()
    assert.equal(container.hasAttribute("data-mirror-busy"), true)
    nav.close()
    assert.equal(container.hasAttribute("data-mirror-busy"), false)
  } finally {
    nav.close()
    container.remove()
  }
})
