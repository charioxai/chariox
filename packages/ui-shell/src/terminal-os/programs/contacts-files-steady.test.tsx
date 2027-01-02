// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import React from "react"
import { renderToStaticMarkup } from "react-dom/server"
import { contactsProgramStyles } from "./contacts/contacts-styles.js"
import { FilesToolbar } from "./files/files-toolbar.js"

test("Contacts search field reserves space and height for the clear button so typing does not shift the input or list", () => {
  assert.match(
    contactsProgramStyles,
    /\.terminal-os \.contacts-search-field\s*\{[^}]*position:\s*relative;[^}]*padding:\s*0 calc\(var\(--px\) \* 36\) 0 calc\(var\(--px\) \* 12\);/,
    "desktop .contacts-search-field must be positioned and reserve right padding for .contacts-search-clear",
  )
  assert.match(
    contactsProgramStyles,
    /\.terminal-os \.contacts-search-input::-webkit-search-cancel-button\s*\{[^}]*(?:appearance:\s*none|display:\s*none)/,
    ".contacts-search-input must hide the browser native cancel button so only one clear button renders",
  )
  assert.match(
    contactsProgramStyles,
    /\.terminal-os \.contacts-search-clear\s*\{[^}]*position:\s*absolute;[^}]*top:\s*50%;/,
    ".contacts-search-clear must overlay its reserved slot without shrinking .contacts-search-input",
  )
  const phoneBlock = contactsProgramStyles.match(/@media \(max-width: 700px\) \{([\s\S]*)/)?.[1] ?? ""
  assert.match(
    phoneBlock,
    /\.terminal-os \.contacts-search-field\s*\{[^}]*min-height:\s*calc\(var\(--touch-target\)\s*\+\s*var\(--px\) \* 2\);[^}]*padding-right:\s*var\(--touch-target\);/,
    "phone .contacts-search-field must reserve border + --touch-target height and --touch-target right padding so typing does not grow the bar by 2px",
  )
})

test("FilesToolbar places Transfers beside the flexible spacer before Copy..Upload so transfer toggles do not shift action buttons", () => {
  const noop = () => {}
  const html = renderToStaticMarkup(
    React.createElement(FilesToolbar, {
      picker: null,
      view: "finder",
      mode: "columns",
      setView: noop,
      setMode: noop,
      canCopy: true,
      canPaste: true,
      canDownload: true,
      copy: noop,
      cut: noop,
      paste: noop,
      download: noop,
      upload: noop,
      hasTransfers: true,
      progress: { percent: 42 },
      transfersOpen: false,
      toggleTransfers: noop,
      pasteRef: noop,
    }),
  )
  const spacerIdx = html.indexOf("files-toolbar-spacer")
  const transfersIdx = html.indexOf("data-files-transfers-toggle")
  const copyIdx = html.indexOf("data-files-copy")
  assert.ok(spacerIdx > -1 && transfersIdx > -1 && copyIdx > -1, "spacer, transfers, and copy must render")
  assert.ok(
    spacerIdx < transfersIdx && transfersIdx < copyIdx,
    "Transfers toggle must sit between .files-toolbar-spacer and Copy..Upload so spacer absorbs width changes without shifting action buttons",
  )
})
