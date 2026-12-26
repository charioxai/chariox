// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { terminalOsStyles } from "./styles.js"

test("Settings > Machines status dot centers vertically with the machine row instead of floating to the top", () => {
  assert.doesNotMatch(
    terminalOsStyles,
    /\.settings-kernel-management-row\s+\.kernel-status-dot\s*\{[^}]*align-self:\s*flex-start/,
    "align-self: flex-start lifts the machine status dot above single-line machine names on 390px and 1440px rows",
  )
  assert.match(
    terminalOsStyles,
    /:is\(\.settings-kernel-management-row,\s*\.settings-terminal-management-row\)\s*\{[^}]*align-items:\s*center/,
    "management rows center their items vertically so the status dot sits beside the machine name",
  )
})
