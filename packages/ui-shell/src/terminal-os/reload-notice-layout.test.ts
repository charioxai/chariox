// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { promptBarStyles } from "./prompt-bar-styles.js"
import { prototypeStyles } from "./prototype-styles.js"
import { terminalOsStyles } from "./styles.js"

test("row 2916 & row 2572: ReloadNotice sits inside the header bar (top bar on desktop, phone header on phone) so windows never move and conversation is never covered", () => {
  // Windows must NEVER shift: [data-reload-notice="true"] must NOT add a grid-area: notice row to .shell!
  assert.doesNotMatch(
    prototypeStyles,
    /\.variant-a\[data-reload-notice="true"\][^}]*"dock notice"/,
    "desktop 1440px shell must NOT add a notice grid row that pushes windows down",
  )
  assert.doesNotMatch(
    promptBarStyles,
    /\.variant-a:not\(\.browser-popout-shell\)\[data-reload-notice="true"\]/,
    "prompt-bar grid rows must NOT add a notice row for reload-notice",
  )
  assert.doesNotMatch(
    phoneShellStyles,
    /\.shell\.variant-a\[data-reload-notice="true"\][^}]*"notice"/,
    "phone 390px shell must NOT add a notice grid row that pushes windows down",
  )
  assert.doesNotMatch(
    terminalOsStyles,
    /\.terminal-os\s+\.reload-notice\s*\{[^}]*grid-area:\s*notice;/,
    ".reload-notice must sit inside the header bar instead of claiming grid-area: notice",
  )
  // Desktop top-bar slot sits in the free middle between open window tabs and the machine chip.
  assert.match(
    terminalOsStyles,
    /\.system-bar-notice-slot\s*\{[^}]*flex:\s*1\s+1\s+0;/,
    "desktop .system-bar-notice-slot must take the free middle space without moving tabs",
  )
  assert.match(
    terminalOsStyles,
    /\.system-bar\[data-reload-notice="true"\]\s*>\s*\.system-window-area:not\(\.collapsed\)\s*\{[^}]*flex:\s*0\s+1\s+auto;/,
    "desktop .system-window-area must keep tabs at their natural width when notice is shown",
  )
  // Long machine names truncate first with ellipsis; notice never wraps.
  assert.match(
    terminalOsStyles,
    /\.reload-notice\s*\{[^}]*flex-wrap:\s*nowrap;/,
    ".reload-notice must stay on a single row",
  )
  assert.match(
    terminalOsStyles,
    /\.reload-notice-name\s*\{[^}]*flex:\s*0\s+100\s+auto;[^}]*text-overflow:\s*ellipsis;/,
    "long machine names in .reload-notice must shorten first with ellipsis",
  )
  // Phone header overlay sits inside .phone-controls / .phone-bar over the middle only, keeping header height unchanged.
  assert.match(
    phoneShellStyles,
    /\.phone-controls\s*>\s*\.reload-notice\s*\{[^}]*position:\s*absolute;/,
    "phone .reload-notice must sit inside .phone-controls over the middle part",
  )
  assert.match(
    phoneShellStyles,
    /\.phone-controls\[data-reload-notice="true"\]\s*>\s*\.phone-window-title\s*\{[^}]*visibility:\s*hidden;/,
    "phone .phone-controls hides the title behind the notice without shifting layout",
  )
  // No :has() on .phone-controls (Row 1394).
  assert.doesNotMatch(phoneShellStyles, /\.phone-controls:has\(/)
  // Row 1671 invariant preserved: .toast still never claims grid-area: notice.
  assert.doesNotMatch(
    prototypeStyles + terminalOsStyles,
    /\.toast[^{]*\{[^}]*grid-area:\s*notice/,
    ".toast must still never claim grid-area: notice (Row 1671)",
  )
})
