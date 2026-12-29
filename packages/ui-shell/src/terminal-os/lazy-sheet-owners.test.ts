// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A view that loads as its own chunk installs the late sheet that styles it; a sheet another chunk installs may not be there yet
// (review P2 @ 7dc9ef7590: the Apps launcher's `.shortcut-sheet` drew unstyled). Rules that views outside any one chunk draw
// with stay in the first sheets (review P2 @ 667e97f6d9: the Settings switch rows lost their layout).
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"

import { stylesheet } from "../styles.js"
import { mountShellSheets } from "./shell-sheets.js"

const styled = (selector: string) => [...document.head.querySelectorAll("style")].some(sheet => sheet.textContent?.includes(selector))

test("the Apps launcher brings the rules it draws with", async () => {
  const unmount = mountShellSheets(document)
  assert.equal(styled(".shortcut-sheet > header"), false)
  await import("./apps-launcher.js")
  assert.ok(styled(".shortcut-sheet > header"), "the Apps launcher's sheet header is styled once its chunk loads")
  unmount()
})

// Device Settings (Bluetooth, Sound, Mobile) and the prompt bar's Triggers heading draw with the notification rules but load
// none of the menus that use them, so those rules stay in the first sheets.
test("the notification rules the Settings switch rows and the prompt bar use are in the first sheets", () => {
  const unmount = mountShellSheets(document)
  assert.ok(styled(".notification-exit-switch label"), "Bluetooth, Sound and Mobile switch rows keep their layout")
  assert.ok(styled(".notification-menu-label"), "the prompt bar's Triggers heading is styled")
  assert.equal(styled(".notification-source-menu"), false, "notification source and trigger popover styles load lazily")
  unmount()
})

test("notification source and trigger popovers bring their own late sheet", async () => {
  const unmount = mountShellSheets(document)
  await import("./notification-source-menu.js")
  assert.ok(styled(".notification-source-menu"), "notification source menu rules install when its chunk loads")
  assert.ok(styled(".agent-trigger-menu"), "agent trigger menu rules install in the same late sheet")
  unmount()
})

test("the Browser's rules come with the code that draws a tab, before every rule of the shell", async () => {
  assert.doesNotMatch(stylesheet, /\.kernel-browser-/, "a page that shows no Browser does not load them")
  const unmount = mountShellSheets(document)
  assert.equal(styled(".kernel-browser-tab-title"), false)
  await import("../kernel-browser/tab-text.js")
  assert.ok(styled(".kernel-browser-tab-title"), "a Room terminal's tabs are styled once their chunk loads")
  assert.match([...document.head.querySelectorAll("style")].at(0)?.textContent ?? "", /\.kernel-browser-tab-title/)
  unmount()
})
