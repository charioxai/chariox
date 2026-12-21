// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from "node:test"
import assert from "node:assert/strict"
import { sidebarFlyoutShellAction, sidebarSessionHoverDelay } from "./flyout.js"

test("the first sidebar flyout waits and subsequent rows switch immediately", () => {
  assert.equal(sidebarSessionHoverDelay(false), 1_000)
  assert.equal(sidebarSessionHoverDelay(true), 0)
})

test("switching sidebar rows updates one persistent flyout shell", () => {
  assert.equal(sidebarFlyoutShellAction(null, "room-a"), "create")
  assert.equal(sidebarFlyoutShellAction("room-a", "room-a"), "keep")
  assert.equal(sidebarFlyoutShellAction("room-a", "room-b"), "update")
})
