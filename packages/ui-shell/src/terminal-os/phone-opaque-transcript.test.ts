// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { materialStyles } from "./material-styles.js"
import { phoneMaterial } from "./phone-material.js"

// Row 2476: on phone width (<= 700px), .workspace-surface and .room-canvas paint opaque --body-glass
// (--paper) behind every Room/Assistant pane with no live blur. Leaving --pane-active-surface at 46%
// alpha and .agent-terminal.ap transparent forced Viz to alpha-blend every scrolling tile over stacked
// background layers.
test("row 2476: phoneMaterial pre-blends active pane surfaces against opaque --body-glass and paints scrolling transcripts opaque", () => {
  assert.match(
    phoneMaterial,
    /@media\s*\(max-width:\s*700px\)/,
    "phone opaque transcript rules must stay scoped to phone width",
  )

  const activeSurface = /--pane-active-surface:\s*([^;]+);/.exec(phoneMaterial)
  assert.ok(activeSurface, "phoneMaterial must override --pane-active-surface with an opaque mix")
  assert.doesNotMatch(activeSurface[1]!, /\btransparent\b/, "phone --pane-active-surface must not alpha-blend with transparent")
  assert.match(activeSurface[1]!, /color-mix\(in srgb,\s*var\(--panel\)\s*46%,\s*var\(--body-glass\)\)/)

  const activeHeader = /--pane-active-header-surface:\s*([^;]+);/.exec(phoneMaterial)
  assert.ok(activeHeader, "phoneMaterial must override --pane-active-header-surface with an opaque mix")
  assert.doesNotMatch(activeHeader[1]!, /\btransparent\b/, "phone --pane-active-header-surface must not alpha-blend with transparent")

  assert.match(
    phoneMaterial,
    /\.room-workspace\s+\.agent-pane\s*>\s*\.agent-terminal\.ap\s*\{\s*background:\s*var\(--pane-surface\);\s*\}/,
    "inactive Room transcript scrollers must paint opaque --pane-surface on phone",
  )
  assert.match(
    phoneMaterial,
    /\.room-workspace\s+\.agent-pane\.pane-active\s*>\s*\.agent-terminal\.ap\s*\{\s*background:\s*var\(--pane-active-surface\);\s*\}/,
    "active Room transcript scrollers must paint opaque --pane-active-surface on phone",
  )

  // Desktop translucent glass in materialStyles stays untouched.
  assert.match(materialStyles, /--pane-active-surface:\s*color-mix\(in srgb,\s*var\(--panel\)\s*46%,\s*transparent\);/)
})
