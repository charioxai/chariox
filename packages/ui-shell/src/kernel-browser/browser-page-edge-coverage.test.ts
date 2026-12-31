// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2778: odd-sized Browser panes stay covered end-to-end with even layout sizes and shell shadows stay off the page.
import assert from "node:assert/strict"
import test from "node:test"

import { browserPageFill, browserPageWantedSize } from "./BrowserPageSurface.js"
import { nativeWindowBox } from "./modal.js"
import { dockStyles } from "../terminal-os/dock-styles.js"
import { materialStyles } from "../terminal-os/material-styles.js"

test("browserPageWantedSize rounds odd panes up to even CSS pixels within kernel bounds so the full pane stays covered at 1:1 scale", () => {
  const desktop = browserPageWantedSize({ width: 1306, height: 635 })
  assert.deepEqual(desktop, { width: 1306, height: 636 })
  assert.equal(browserPageFill({ width: 1306, height: 635 }, desktop), 1)

  const phone = browserPageWantedSize({ width: 391, height: 715 })
  assert.deepEqual(phone, { width: 392, height: 716 })
  assert.equal(browserPageFill({ width: 391, height: 715 }, phone), 1)

  assert.deepEqual(browserPageWantedSize({ width: 1280, height: 800 }), { width: 1280, height: 800 })
  assert.deepEqual(browserPageWantedSize({ width: 200, height: 150 }), { width: 320, height: 200 })

  const huge = browserPageWantedSize({ width: 4000, height: 2500 })
  assert.equal(huge.width % 2, 0)
  assert.equal(huge.height % 2, 0)
  assert.ok(huge.width <= 3840 && huge.height <= 3840 && huge.width * huge.height <= 3840 * 2400)
})

test("nativeWindowBox covers the full odd live-resize parent area without leaving a 1 px --paper strip", () => {
  const odd = nativeWindowBox({ width: 1305, height: 722 }, { width: 1305, height: 87 }, { width: 1306, height: 636 }, true)
  assert.deepEqual(odd, { box: { left: 0, top: 0, width: 1305, height: 722 }, band: 87 })
})

test("shell CSS keeps pinned agents-panel behind active desktop and prompt-bar shadow below its top edge", () => {
  assert.match(dockStyles, /@media \(min-width: 961px\) \{\s*\.terminal-os \.shell\.agents-panel-beside \.agents-panel\.pinned:not\(\[data-width="expanded"\]\) \{\s*z-index: 0;\s*\}\s*\}/)
  assert.match(materialStyles, /\.terminal-os \.shell \.prompt-bar \.prompt-box \{\s*box-shadow: var\(--prompt-lift\) !important;\s*\}/)
})
