// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { readFileSync } from "node:fs"
import { fileURLToPath } from "node:url"

const readSrc = (rel: string) => readFileSync(fileURLToPath(new URL(`../../src/terminal-os/${rel}`, import.meta.url)), "utf8")

test("Settings -> Apps and Settings -> Dictation/Voice do not flash immediate Checking sentences on cold open", () => {
  const apps = readSrc("settings-apps.tsx")
  assert.doesNotMatch(apps, /Checking signed-in sites…/, "Settings -> Apps must not flash 'Checking signed-in sites…' immediately")
  assert.doesNotMatch(apps, /if \(sitesStatus === "loading"\) return "Checking…"/, "Settings -> Apps must not flash 'Checking…' while loading")

  const dictation = readSrc("dictation-settings.tsx")
  assert.doesNotMatch(dictation, /Checking dictation…/, "Settings -> Voice must not flash 'Checking dictation…'")
  assert.doesNotMatch(dictation, /Checking speech output…/, "Settings -> Voice must not flash 'Checking speech output…'")
})

test("Skills, Archived Rooms, and Addresses use DelayedLoadingMark instead of immediate LoadingMark", () => {
  for (const rel of ["programs/skills-window.tsx", "settings-archived-rooms.tsx", "settings-addresses.tsx"]) {
    const src = readSrc(rel)
    assert.match(src, /DelayedLoadingMark/, `${rel} should use DelayedLoadingMark so fast loads never blink`)
    assert.doesNotMatch(src, /<LoadingMark\b/, `${rel} should not render immediate <LoadingMark />`)
  }
})
