// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1600: verify next 5 open design-tokens exceptions stay burned down across first-screen, mobile,
// agents-panel-more, tokens/part-001, and browser-mirror2-navigation.
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import test from "node:test"

import { mobileStyles } from "./mobile.js"
import { terminalFirstScreenStyles } from "./terminal-first-screen.js"
import { tokenStylesPart001 } from "./tokens/part-001.js"
import { agentsPanelMoreStyles } from "../terminal-os/agents-panel/agents-panel-more-styles.js"

test("row 1600: terminal-first-screen, mobile, agents-panel-more, tokens/part-001, and browser-mirror2-navigation use registry tokens", () => {
  assert.doesNotMatch(terminalFirstScreenStyles, /var\(--font-body\)/)
  assert.doesNotMatch(terminalFirstScreenStyles, /font-family:\s*system-ui/)
  assert.doesNotMatch(terminalFirstScreenStyles, /animation:terminal-boot-(?:show|hide)\s+0s/)
  assert.match(terminalFirstScreenStyles, /animation:terminal-boot-show calc\(var\(--ms\) \* 0\) calc\(var\(--ms\) \* 8000\) forwards/)
  assert.doesNotMatch(terminalFirstScreenStyles, /box-shadow:/)
  assert.match(terminalFirstScreenStyles, /--ui-font:/)
  assert.doesNotMatch(mobileStyles, /--terminal-mobile-nav-height/)
  assert.match(agentsPanelMoreStyles, /\.agents-filter-menu\s*\{[^}]*z-index:\s*calc\(var\(--z-toast\)\s*\*\s*4\);/)
  assert.doesNotMatch(tokenStylesPart001, /cursor:\s*pointer;/)
  assert.doesNotMatch(tokenStylesPart001, /animation:\s*terminal-loading-appear\s+0s\s+linear\s+700ms/)

  const navSrc = readFileSync(new URL("../kernel/browser-mirror2-navigation.js", import.meta.url), "utf8")
  assert.doesNotMatch(navSrc, /800px|z-index:\s*1\b/)
  assert.match(navSrc, /z-index:var\(--z-raised\)/)
})
