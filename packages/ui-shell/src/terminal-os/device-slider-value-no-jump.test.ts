// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { terminalOsStyles } from "./styles.js"

test("Device slider percentage readout reserves fixed width so value changes do not shift it", () => {
  assert.match(
    terminalOsStyles,
    /\.terminal-os \.device-slider-value\s*\{[^}]*font-variant-numeric:\s*tabular-nums;[^}]*min-width:\s*4ch;[^}]*text-align:\s*right;/,
    "Slider value readout must reserve 4ch width (for 100%) and align right so changing percentage never jumps",
  )
})
