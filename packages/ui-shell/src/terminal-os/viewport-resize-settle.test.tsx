// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import test from "node:test"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { terminalOsStyles } from "./styles.js"

test("shared Cause #4: viewport resize suspends all descendant transitions and never replays phone-window-enter when crossing 700px", () => {
  // 1. Live viewport resize disables all transitions inside .terminal-os so crossing 700px settles immediately (including room sidebar, phone bars, files columns).
  assert.match(
    terminalOsStyles,
    /\.terminal-os\[data-viewport-resizing="true"\]\s*\*\s*\{[^}]*transition:\s*none\s*!important/,
    "terminalOsStyles suspends descendant transitions while data-viewport-resizing is active",
  )

  // 2. phone-window-enter does not replay on an already-open window that crossed into phone width via resize.
  assert.match(
    phoneShellStyles,
    /\.shell\[data-phone-window="true"\]:not\(\[data-phone-resized="true"\]\)[\s\S]*animation:\s*phone-window-enter\s+var\(--move-duration\)/,
    "phone-window-enter is gated off when a window crossed 700px via resize",
  )
})

test("desktop Settings chunk resolves settings-pages atomically and idle warmup covers settings + roomBrowser", () => {
  const source = readFileSync(new URL("../../src/terminal-os/programs/program-windows-chunk.tsx", import.meta.url), "utf8")
  assert.match(source, /entry\.loadSettingsPages\(\)/, "settings chunk loads settings-pages before resolving on desktop so Settings paints sidebar + active page in one step")
  assert.match(source, /void settings\.load\(\)/, "useIdleWindowsLoad warms settings chunk after first paint")
  assert.match(source, /void loadRoomBrowser\(\)/, "useIdleWindowsLoad warms room-browser chunk after first paint")
})
