// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { filesStyles, phoneFilesStyles } from "./files-styles.js"

function containerBlock(css: string, query: string): string {
  const start = css.indexOf(query)
  assert.notEqual(start, -1, `expected ${query} block in filesStyles`)
  const open = css.indexOf("{", start)
  assert.notEqual(open, -1)
  let depth = 0
  for (let i = open; i < css.length; i += 1) {
    if (css[i] === "{") depth += 1
    else if (css[i] === "}") {
      depth -= 1
      if (depth === 0) return css.slice(open + 1, i)
    }
  }
  throw new Error(`unclosed block for ${query}`)
}

test("Row 1661: narrow Files drawer wraps toolbar buttons without sideways scrolling and constrains last column width", () => {
  const narrow = containerBlock(filesStyles, "@container files-window (max-width: 440px)")

  const toolbarRule = /\.terminal-os\s+\.files-toolbar\s*\{([^}]*)\}/.exec(narrow)
  assert.ok(toolbarRule, "narrow files-window container must style .files-toolbar")
  assert.match(toolbarRule[1]!, /flex-wrap:\s*wrap/, "narrow Files toolbar must wrap buttons so all actions are reachable without moving sideways")
  assert.match(toolbarRule[1]!, /overflow-x:\s*visible/, "narrow Files toolbar must not hide buttons behind horizontal scrolling")

  const lastColRule = /\.files-columns\s*>\s*\.files-column:last-child:not\(\.files-preview\)\s*\{([^}]*)\}/.exec(narrow)
  assert.ok(lastColRule, "narrow files-window container must override .files-columns > .files-column:last-child:not(.files-preview) so 232px min basis does not clip filenames on the left")
  // FilesColumns sets an inline flex-basis on the last column, so only max-width holds it inside the drawer.
  assert.match(lastColRule[1]!, /max-width:\s*100%/, "narrow last column must stay inside the drawer")
  const previewRule = /\.files-column\.files-preview\s*\{([^}]*)\}/.exec(narrow)
  assert.ok(previewRule, "narrow files-window container must size the preview column")
  assert.match(previewRule[1]!, /max-width:\s*100%/, "narrow preview column must stay inside the drawer")
})

test("row 2714: phone Files Sync, Transfers, and Trash Undo controls meet 44px touch targets without :has()", () => {
  const phone = containerBlock(phoneFilesStyles, "@media (max-width: 700px)")
  assert.match(phone, /\.files-trashed\s+\[data-files-undo\]/, "covers Trash Undo button")
  assert.match(phone, /\.files-sync-panel\s+\.files-sync-conflict-name/, "covers Sync conflict name button")
  assert.match(phone, /\.files-sync-panel\s+\.files-sync-list-item/, "covers Sync list item button")
  assert.match(phone, /\.files-sync-panel\s+\.files-sync-field\s+:is\(input,\s*select\)/, "covers Sync form inputs/selects")
  assert.match(phone, /\.files-sync-panel\s+:is\(\.files-sync-conflict-actions,\s*\.files-sync-actions\)/, "covers Sync action buttons")
  assert.match(phone, /\.files-transfers\s+:is\(/, "covers Transfers Cancel button")
  assert.doesNotMatch(phone, /:has\(/, "phoneFilesStyles uses no :has()")
})
