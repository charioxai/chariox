// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { machinesStyles } from "./machines/machines-styles.js"
import { notificationCenterStyles } from "./notification-center/notification-center-styles.js"
import { roomViewStyles } from "./room-view-styles.js"
import { terminalOsStyles } from "./styles.js"

test("machines-tabs keeps constant height across tabs with and without right-side actions on desktop and phone", () => {
  assert.match(
    machinesStyles,
    /\.terminal-os \.machines-tablist\s*\{[^}]*min-height:\s*calc\(var\(--density-row-compact\)\s*\+\s*var\(--density-pad-block\)\s*\/\s*2\)/,
    "desktop .machines-tablist must reserve the full height of .machines-action so tab switches do not resize or shift the tablist",
  )
  assert.match(
    notificationCenterStyles,
    /\.terminal-os \.center-view \.machines-tabs \.window-action\s*\{[^}]*margin-bottom:\s*0;/,
    "Notification Center tab action must not add extra bottom margin over padding-block",
  )
  const phoneBlock = notificationCenterStyles.match(/@media \(max-width: 700px\) \{([\s\S]*)/)?.[1] ?? ""
  assert.match(
    phoneBlock,
    /\.terminal-os \.center-view \.machines-tablist\s*\{\s*min-height:\s*var\(--touch-target\);\s*\}/,
    "phone Notification Center .machines-tablist must reserve --touch-target height",
  )
})

test("empty-state Terminal status notice overlays .room-terminal-screens without resizing it during slow loads", () => {
  assert.match(
    roomViewStyles,
    /\.terminal-os \.room-terminal-screens > \.agent-work-stack\[data-terminal-status-overlay\]\s*\{[^}]*position:\s*absolute;[^}]*bottom:\s*0;/,
    "empty-state terminal status overlay must be absolutely positioned inside .room-terminal-screens",
  )
})

test("device slider percentage value reserves fixed character width so 0%-100% changes do not shift adjacent labels", () => {
  assert.match(
    terminalOsStyles,
    /\.terminal-os \.device-slider-value\s*\{[^}]*min-width:\s*4ch;[^}]*text-align:\s*right;/,
    ".device-slider-value must reserve 4ch right-aligned width",
  )
})
