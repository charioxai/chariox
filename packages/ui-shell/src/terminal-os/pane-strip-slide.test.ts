// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// From one agent to the next everything in a Room moves in one time, over within 200 ms of the press.
import assert from "node:assert/strict"
import test from "node:test"
import { paneStripStyles } from "./pane-strip-styles.js"

test("the strip, its panes, their frames in the Overview and the small overview arrive together and in time", () => {
  const times = new Set<string>()
  for (const part of ["strip-inner", "strip-pane", "mm-col", "mm-view", "ov-tile", "ov-focus", "ov-label"]) {
    const rule = paneStripStyles.match(new RegExp(`^\\.terminal-os \\.${part} \\{.*?transition: ([^;]+);`, "m"))?.[1]
    assert.ok(rule, part)
    // A frame that rises under the pointer does that in its own time.
    const moving = part === "ov-tile" ? rule.replace(/, transform .*$/, "") : rule
    for (const [, time] of moving.matchAll(/\b(?:left|top|width|height|transform) (\S+\(.*?\)\)|\S+\(.*?\)) (?:ease|cubic)/g)) times.add(time!)
  }
  assert.equal(times.size, 1, [...times].join(" | "))
  const longest = Number([...times][0]!.match(/^min\(.*calc\(var\(--ms\) \* (\d+)\)\)$/)?.[1])
  assert.ok(longest <= 150, `${[...times][0]} has no upper limit that leaves room for the first picture`)
})
