// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { phoneTerminalStyles } from "./phone-terminal-styles.js"

test("on a phone the Terminal's own list button stays away from the first frame, so the screen does not move up once the bar has the menu", () => {
  const rules = phoneTerminalStyles.split("\n").filter(line => /\[data-terminal-window\]/.test(line))
  assert.ok(rules.some(rule => /\.phone-terminal-chooser \{ display: none; \}/.test(rule)))
  assert.ok(rules.some(rule => /\.room-terminal-screens \{ grid-row: 1; \}/.test(rule)))
  for (const rule of rules) assert.match(rule, /\.phone-bar-host ~ \.desktop/, "waits for nothing the bar only finds out later")
})
