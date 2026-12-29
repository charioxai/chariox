// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { overviewStyles } from "./overview-styles.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { phoneWorkSheetStyles } from "./phone-work-sheet-styles.js"
import { deviceSettingsChunk } from "./settings-window.js"

test("phone Start drawer, Apps search, Desk Overview, New Room, and Machine Chooser actions use var(--touch-target) across <=700px", () => {
  assert.match(
    phoneShellStyles,
    /\.agents-panel\[data-phone-start-panel\] \[data-start-back\] \{[^}]*min-width: var\(--touch-target\);[^}]*min-height: var\(--touch-target\)/,
    "Phone Start drawer Back button uses var(--touch-target)",
  )
  assert.match(
    phoneShellStyles,
    /\.agents-panel\[data-phone-start-panel\] \.agents-search input \{[^}]*min-height: var\(--touch-target\)/,
    "Phone Start drawer Search input fills var(--touch-target)",
  )
  assert.match(
    phoneShellStyles,
    /\.agents-panel\[data-phone-start-panel\] :is\(\.agents-filter, \.agents-new-room, \.assistants-machine-chip\) \{[^}]*min-height: var\(--touch-target\)/,
    "Phone Start drawer Filter, New Room, and Assistants machine chip use var(--touch-target)",
  )
  assert.match(
    phoneShellStyles,
    /\.apps-launcher-sheet\[data-phone-sheet\] > \.command-search input \{[^}]*min-height: var\(--touch-target\)/,
    "Phone Apps launcher search input fills var(--touch-target)",
  )
  assert.match(
    overviewStyles,
    /@media \(max-width: 700px\) \{[\s\S]*\.desk-delete-button \{[^}]*width: var\(--touch-target\); height: var\(--touch-target\)/,
    "Narrow Desk Overview delete button uses var(--touch-target) up to full 700px phone breakpoint",
  )
  assert.match(
    phoneWorkSheetStyles,
    /\.new-room-popup\[data-phone-sheet\] \.room-setup-row \{[^}]*min-height: var\(--touch-target\)/,
    "Phone New Room setup rows stay >= var(--touch-target) across <=700px (including 681..700px)",
  )
  assert.match(
    phoneWorkSheetStyles,
    /\.new-room-popup\[data-phone-sheet\] \.create-room-button \{[^}]*min-height: var\(--touch-target\)/,
    "Phone New Room Create Room submit button uses var(--touch-target)",
  )
  assert.match(
    phoneWorkSheetStyles,
    /\[data-phone-sheet\] \.nav-row-trailing-action \{[^}]*min-width: var\(--touch-target\);[^}]*min-height: var\(--touch-target\)/,
    "Phone sheet trailing icon actions (e.g. Edit machine name) use var(--touch-target)",
  )
})

test("Settings device-settings chunk caches at module level so About/Wi-Fi/Mobile/Location render without a blank frame on entry or reopen", async () => {
  await deviceSettingsChunk.load()
  const loaded = deviceSettingsChunk.state()
  assert.equal(typeof loaded, "object", "deviceSettingsChunk must stay synchronously available as a module once preloaded")
  assert.ok(loaded && typeof loaded === "object" && "DeviceSettingsPage" in loaded, "cached deviceSettingsChunk must expose DeviceSettingsPage")
})
