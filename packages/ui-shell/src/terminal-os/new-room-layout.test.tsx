// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2997 (#1943): New Room wraps all row values cleanly on narrow phones and keeps
// the Create Room button in its own bottom footer while the rows scroll behind it.
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import test from "node:test"
import { phoneWorkSheetStyles } from "./phone-work-sheet-styles.js"
import { prototypeStyles } from "./prototype-styles.js"

test("row 2997: New Room wraps every value row and stacks values under labels on a phone when needed", () => {
  const rules = prototypeStyles.split("\n")
  assert.ok(
    rules.some(rule => /\.new-room-popup \.room-setup-row strong \{[^}]*white-space: normal;[^}]*overflow-wrap: anywhere;/.test(rule)),
    "all New Room value rows (Project, Room name, Workspace, Worktree, Machine, Model, etc.) wrap instead of truncating",
  )
  const phoneBlock = /@media \(max-width: 680px\) \{\n([\s\S]*?)\n\}/.exec(prototypeStyles)?.[1] ?? ""
  assert.match(
    phoneBlock,
    /\.new-room-popup \.room-setup-row:not\(\[data-row="publish"\]\):not\(:has\(> input\)\) \{[^}]*display: flex; flex-wrap: wrap;/,
    "phone rows lay out with flex-wrap so values that do not fit drop onto their own full-width line",
  )
})

test("row 2997: Create Room button sits in a dedicated bottom footer while setup rows scroll above it on desktop and phone", () => {
  const newRoomSrc = readFileSync(new URL("../../src/terminal-os/new-room.tsx", import.meta.url), "utf8")
  assert.match(newRoomSrc, /<div className="new-room-scroll">[\s\S]*<div className="room-setup-list">/, "setup rows live in .new-room-scroll")
  assert.match(newRoomSrc, /<div className="new-room-actions">[\s\S]*className="create-room-button"/, "Create Room button lives in its own .new-room-actions footer")

  // Desktop popup: flex column with scrolling .new-room-scroll and fixed .new-room-actions footer.
  assert.match(prototypeStyles, /\.new-room-popup \{[^}]*display: flex; flex-direction: column; overflow: hidden;/)
  assert.match(prototypeStyles, /\.new-room-popup > \[data-new-room\] \{[^}]*display: flex; flex-direction: column; flex: 1 1 auto; min-height: 0;/)
  assert.match(prototypeStyles, /\.new-room-popup \.new-room-scroll \{[^}]*flex: 1 1 auto; min-height: 0; overflow: auto;/)
  assert.match(prototypeStyles, /\.new-room-popup \.new-room-actions \{[^}]*flex: 0 0 auto;/)

  // Phone sheet (<= 700px): overrides [data-phone-sheet] block/overflow so .new-room-scroll scrolls above .new-room-actions.
  assert.match(phoneWorkSheetStyles, /\.new-room-popup\[data-phone-sheet\] \{[^}]*display: flex; flex-direction: column; overflow: hidden;/)
  assert.match(phoneWorkSheetStyles, /\.new-room-popup\[data-phone-sheet\] > \[data-new-room\] \{[^}]*display: flex; flex-direction: column; flex: 1 1 auto; min-height: 0; overflow: hidden;/)
  assert.match(phoneWorkSheetStyles, /\.new-room-popup\[data-phone-sheet\] \.new-room-scroll \{[^}]*flex: 1 1 auto; min-height: 0; overflow: auto;/)
  assert.match(phoneWorkSheetStyles, /\.new-room-popup\[data-phone-sheet\] \.new-room-actions \{[^}]*flex: 0 0 auto;/)
})
