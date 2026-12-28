// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { promptBarStyles } from "./prompt-bar-styles.js"
import { prototypeStyles } from "./prototype-styles.js"
import { terminalOsStyles } from "./styles.js"

test("row 2916: ReloadNotice claims its own in-flow grid-area: notice row at 1440px and 390px instead of floating over conversation text", () => {
  // Dedicated in-flow notice bar style (never position:absolute .toast over .desktop).
  assert.match(
    terminalOsStyles,
    /\.terminal-os\s+\.reload-notice\s*\{[^}]*grid-area:\s*notice;/,
    ".reload-notice must sit in grid-area: notice",
  )
  // Desktop 1440px grid opens the notice row above desktop.
  assert.match(
    prototypeStyles,
    /\.variant-a\[data-reload-notice="true"\][^}]*grid-template:[^}]*"dock notice"\s+auto\s+"dock desktop"/,
    "desktop 1440px shell must reserve a dedicated notice grid row above desktop for [data-reload-notice='true']",
  )
  assert.match(
    promptBarStyles,
    /\.variant-a:not\(\.browser-popout-shell\)\[data-reload-notice="true"\][^}]*grid-template-rows:\s*var\(--system-row-h\)\s+auto\s+minmax\(0,\s*1fr\)\s+auto/,
    "prompt-bar grid rows must include the auto notice row for [data-reload-notice='true']",
  )
  // Phone 390px grid opens the notice row below the floating phone controls and above desktop.
  assert.match(
    phoneShellStyles,
    /\.shell\.variant-a\[data-reload-notice="true"\][^}]*grid-template:\s*"system"\s+0px\s+"notice"\s+auto\s+"desktop"\s+minmax\(0,\s*1fr\)\s+"prompt"\s+auto/,
    "phone 390px shell must reserve a dedicated notice grid row above desktop for [data-reload-notice='true']",
  )
  assert.match(
    phoneShellStyles,
    /\.shell\[data-phone-window="true"\]\[data-reload-notice="true"\]\s*>\s*\.reload-notice\s*\{[^}]*margin-top:\s*calc\(60\s*\*\s*var\(--px\)\s*\+\s*env\(safe-area-inset-top\)\)/,
    "phone 390px reload notice must clear the floating phone controls bar",
  )
  assert.match(
    phoneShellStyles,
    /\.shell\[data-reload-notice="true"\]\s+\.window-body\s*\{\s*padding-top:\s*var\(--density-gap\);/,
    "phone 390px window-body must drop redundant top padding when reload notice sits above it",
  )
  // Row 1671 invariant preserved: .toast still never claims grid-area: notice.
  assert.doesNotMatch(
    prototypeStyles + terminalOsStyles,
    /\.toast[^{]*\{[^}]*grid-area:\s*notice/,
    ".toast must still never claim grid-area: notice (Row 1671)",
  )
})

test("row 2572: phone 390px reload notice stays a single row no taller than desktop and truncates long names with ellipsis", () => {
  // Phone 390px reload-notice must stay single-row (nowrap) and truncate message/name with ellipsis.
  assert.match(
    phoneShellStyles,
    /\.reload-notice\s*\{[^}]*flex-wrap:\s*nowrap;/,
    "phone 390px .reload-notice must enforce flex-wrap: nowrap so it never wraps onto a second row",
  )
  assert.match(
    terminalOsStyles,
    /\.reload-notice-name\s*\{[^}]*text-overflow:\s*ellipsis;/,
    "long machine names in .reload-notice must truncate with ellipsis",
  )
  // Phone 390px .reload-notice buttons must NOT inflate row height to --touch-target (44px).
  assert.doesNotMatch(
    phoneShellStyles,
    /\.reload-notice\s+\.window-tab-action\s*\{[^}]*height:\s*var\(--touch-target\)/,
    "phone 390px .reload-notice buttons must not inflate the notice height to --touch-target (44px)",
  )
})
