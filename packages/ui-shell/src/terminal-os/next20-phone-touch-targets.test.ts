// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { overviewStyles } from "./overview-styles.js"
import { notificationCenterStyles } from "./notification-center/notification-center-styles.js"
import { phoneProgramStyles } from "./programs/phone/phone-styles.js"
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
    /\.new-room-popup\[data-phone-sheet\] \.new-room-retry \{[^}]*min-height: var\(--touch-target\);[^}]*min-width: var\(--touch-target\)/,
    "Phone New Room Accounts/Retry action uses var(--touch-target)",
  )
  assert.match(
    phoneWorkSheetStyles,
    /\.terminal-os \.nav-row-trailing-action \{[^}]*min-width: var\(--touch-target\);[^}]*min-height: var\(--touch-target\)/,
    "Phone trailing icon actions (Settings -> Accounts options, Machine Chooser Edit name) use var(--touch-target) across <=700px",
  )
})

test("Settings device-settings chunk caches at module level so About/Wi-Fi/Mobile/Location render without a blank frame on entry or reopen", async () => {
  await deviceSettingsChunk.load()
  const loaded = deviceSettingsChunk.state()
  assert.equal(typeof loaded, "object", "deviceSettingsChunk must stay synchronously available as a module once preloaded")
  assert.ok(loaded && typeof loaded === "object" && "DeviceSettingsPage" in loaded, "cached deviceSettingsChunk must expose DeviceSettingsPage")
})

test("Settings preloads settings-pages and lazy sub-pages (Notifications, Lock screen, Slices) so phone & desktop taps have zero blank pane", async () => {
  const { readFileSync } = await import("node:fs")
  const winSrc = readFileSync(new URL("../../src/terminal-os/settings-window.tsx", import.meta.url), "utf8")
  const pagesSrc = readFileSync(new URL("../../src/terminal-os/settings-pages.tsx", import.meta.url), "utf8")
  const accountsSrc = readFileSync(new URL("../../src/terminal-os/settings-accounts.tsx", import.meta.url), "utf8")
  const lazySrc = readFileSync(new URL("../../src/terminal-os/lazy-surfaces.tsx", import.meta.url), "utf8")
  assert.match(winSrc, /loadSettingsPages\(\)/, "SettingsWindow preloads settings-pages on mount")
  assert.match(pagesSrc, /export function preloadSettingsSubPages/, "settings-pages exposes preloadSettingsSubPages")
  assert.match(pagesSrc, /lockSettingsSurface\.load\(\)/, "preloadSettingsSubPages warms Lock screen chunk")
  assert.match(pagesSrc, /notificationsSettingsSurface\.load\(\)/, "preloadSettingsSubPages warms Notifications chunk")
  assert.match(pagesSrc, /import\("\.\/programs\/slices-window\.js"\)/, "preloadSettingsSubPages warms Slices chunk lazily")
  assert.doesNotMatch(lazySrc, /loadSlicesWindow/, "lazy-surfaces does not add loadSlicesWindow to the first package")
  assert.match(accountsSrc, /waiting \? <div className="settings-account settings-account-placeholder"/, "Settings Accounts keeps provider headings and placeholder rows while waiting (WT-12)")
  assert.doesNotMatch(accountsSrc, /if \(waiting\) return <DelayedLoadingMark/, "Settings Accounts does not replace provider headings with DelayedLoadingMark")
})

test("Notification Center interaction cards use var(--touch-target) across <=700px", () => {
  assert.match(
    notificationCenterStyles,
    /@media \(max-width: 700px\) \{[\s\S]*\.center-card-grid > \.center-card > button\.center-card-title \{[^}]*min-height:var\(--touch-target\)/,
    "Phone interaction card title button uses var(--touch-target)",
  )
  assert.match(
    notificationCenterStyles,
    /@media \(max-width: 700px\) \{[\s\S]*\.center-view \.center-card :is\(\.work-icon-action\.work-choice, \.button-danger\),\s*\.terminal-os \.center-card-reply input \{[^}]*min-height:var\(--touch-target\)/,
    "Phone interaction card action buttons (Approve/Refuse) and reply input use var(--touch-target) across <=700px",
  )
})

test("PhoneWindow bottom dock and body padding lift above multi-line --phone-prompt-reserve across <=700px", () => {
  assert.match(
    phoneProgramStyles,
    /@media \(max-width: 700px\) \{[\s\S]*\.phone-bottom-dock \{ bottom: calc\(var\(--px\) \* 12 \+ max\(var\(--phone-prompt-reserve, var\(--prompt-h\)\), var\(--prompt-h\)\)\); \}/,
    "PhoneWindow floating bottom dock lifts above a multi-line --phone-prompt-reserve",
  )
  assert.match(
    phoneProgramStyles,
    /@media \(max-width: 700px\) \{[\s\S]*\.phone-body \{ padding: calc\(var\(--px\) \* 12\) calc\(var\(--density-gap\) \* 2\) calc\(var\(--px\) \* 116 \+ max\(var\(--phone-prompt-reserve, var\(--prompt-h\)\), var\(--prompt-h\)\)\);/,
    "PhoneWindow body bottom padding reserves space for a multi-line --phone-prompt-reserve",
  )
})
