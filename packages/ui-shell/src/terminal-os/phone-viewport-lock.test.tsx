// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { floatWindow } from "@chariox/terminal-os-model"

import { dictationBannerStyles } from "./dictation-banner.js"
import { dictationWaveformStyles } from "./dictation-waveform.js"
import { dockStyles } from "./dock-styles.js"
import { lockScreenStyles } from "./lock-screen-styles.js"
import { fieldDictationStyles } from "./phone-field-dictation.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { phoneTerminalStyles } from "./phone-terminal-styles.js"
import { phoneProgramStyles } from "./programs/phone/phone-styles.js"
import { arrangement, mount } from "./shell-test-support.js"

// The page's viewport meta, which locks the scale, is checked in apps/ui/browser.test.mjs.
test("Row 1432: phone shell disables pinch-zoom touch-action, and hides desktop resizers", () => {
  assert.match(
    phoneShellStyles,
    /html,\s*body,\s*\.terminal-os,\s*\.terminal-os \.shell\s*\{\s*touch-action:\s*pan-x pan-y;\s*overscroll-behavior:\s*none;\s*\}/,
    "phone shell root must set touch-action: pan-x pan-y and overscroll-behavior: none",
  )
  for (const [name, styles] of [
    ["phoneShellStyles", phoneShellStyles],
    ["phoneTerminalStyles", phoneTerminalStyles],
    ["dockStyles", dockStyles],
    ["lockScreenStyles", lockScreenStyles],
    ["fieldDictationStyles", fieldDictationStyles],
    ["dictationWaveformStyles", dictationWaveformStyles],
    ["dictationBannerStyles", dictationBannerStyles],
    ["phoneProgramStyles", phoneProgramStyles],
  ] as const) {
    assert.doesNotMatch(
      styles,
      /touch-action:\s*(?:manipulation|[^;]*pinch-zoom)/,
      `${name} must never opt into manipulation or pinch-zoom`,
    )
  }
  assert.match(
    phoneShellStyles,
    /\.terminal-os \.screenshot-kernel-browser-surface\s*\{\s*touch-action:\s*none;\s*\}/,
    "a page shown as video zooms in its own surface (page-zoom), never with the whole screen",
  )
  assert.match(
    phoneShellStyles,
    /\.inner-panel-width-splitter/,
    "phone shell must hide desktop inner-panel splitters",
  )
  assert.match(
    phoneShellStyles,
    /\.desktop-tile-separator/,
    "phone shell must hide desktop tile splitters",
  )
  assert.match(
    phoneShellStyles,
    /\.terminal-os textarea:is\(textarea,\s*\.ui-textarea\.ui-textarea\)\s*\{\s*resize:\s*none;\s*\}/,
    "phone shell must beat .ui-textarea.ui-textarea and disable drag-resize handles on all textareas",
  )
})

test("Row 1879: the lock screen's veil leaves the phone's status bar uncovered", () => {
  const veils = [...lockScreenStyles.matchAll(/([^{}]*\.device-lock-screen[^{}]*::before[^{}]*)\{([^{}]*)\}/g)]
  const places = veils.flatMap(([, , rules]) => rules!.match(/(?:inset|top|margin|height|transform)[a-z-]*:[^;]*;/g) ?? [])
  assert.deepEqual(places, ["inset: var(--phone-status-height, 0px) 0 0;"])
  assert.match(lockScreenStyles, /\.device-lock-screen:focus-visible \{\s*outline: 0;/, "no focus ring of the whole lock screen along the status bar")
})

test("Row 1432: floating windows mount zero resize handles on phone", async t => {
  const floated = floatWindow(arrangement([1]), "window-1")
  const phoneShell = await mount(t, { compact: true, shell: floated })
  const phoneFrame = phoneShell.doc.querySelector<HTMLElement>("[data-window-id='window-1']")
  assert.ok(phoneFrame, "phone window frame is mounted")
  assert.equal(phoneFrame.querySelectorAll("[data-window-resize]").length, 0, "phone window must not mount floating resize handles")
})

test("Row 1432: floating windows keep all 8 resize handles on desktop", async t => {
  const floated = floatWindow(arrangement([1]), "window-1")
  const desktopShell = await mount(t, { compact: false, shell: floated })
  const desktopFrame = desktopShell.doc.querySelector<HTMLElement>("[data-window-id='window-1']")
  assert.ok(desktopFrame, "desktop window frame is mounted")
  assert.equal(desktopFrame.querySelectorAll("[data-window-resize]").length, 8, "desktop floating window keeps all 8 resize handles")
})
