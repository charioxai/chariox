// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { act } from "react"
import { createRoot } from "react-dom/client"

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

import type { LocatedAudibleSource } from "./browser-audio.js"
import { BrowserAudioPill } from "./browser-audio-indicator.js"
import { prototypeStyles } from "./prototype-styles.js"

const sampleSource: LocatedAudibleSource = {
  entry: {
    key: "k1\0r1\0t1",
    kernelId: "k1" as LocatedAudibleSource["entry"]["kernelId"],
    roomId: "r1",
    tabId: "t1",
    title: "Music Tab",
    url: "https://example.test/music",
    muted: false,
    mute: async () => {},
    selectTab: () => {},
  },
  deskId: "desk-1",
  deskLabel: "Desk 1",
  hiddenDesk: false,
  windowId: "win-1",
  windowTabId: "wtab-1",
  windowTitle: "Browser",
  windowMinimized: false,
}

test("browser-audio-indicator styles stay out of cold prototypeStyles and inject into head on first appearance", async () => {
  assert.doesNotMatch(prototypeStyles, /\.browser-audio-pill\b/, "pill styles stay out of cold prototypeStyles")
  assert.doesNotMatch(prototypeStyles, /\.browser-audio-menu-list\b/, "menu list styles stay out of cold prototypeStyles")
  assert.doesNotMatch(prototypeStyles, /\.browser-audio-menu-mute-all\b/, "mute-all styles stay out of cold prototypeStyles")
  assert.match(prototypeStyles, /\.terminal-os \.browser-audio-menu \{/, "menu container stays in prototypeStyles")
  assert.match(prototypeStyles, /\.terminal-os \.window-tab-audio\b/, "tab audio marker stays in prototypeStyles")

  const host = document.createElement("div")
  host.className = "shell terminal-os"
  document.body.append(host)
  const root = createRoot(host)
  try {
    // Mount idle first (no audible sources), then transition to audible so first appearance installs styles.
    await act(async () => {
      root.render(<BrowserAudioPill sources={[]} onReveal={() => {}} onMuteAll={() => {}} />)
    })
    assert.ok(!host.querySelector("[data-browser-audio-indicator]"))

    await act(async () => {
      root.render(<BrowserAudioPill sources={[sampleSource]} onReveal={() => {}} onMuteAll={() => {}} />)
    })

    const sheet = document.head.querySelector('style[data-chariox-sheet="browser-audio-indicator"]')
    assert.ok(sheet, "browser-audio-indicator stylesheet is installed in document.head on first appearance")
    const css = sheet.textContent ?? ""
    assert.match(css, /\.terminal-os \.browser-audio-pill \{/)
    assert.match(css, /\.terminal-os \.browser-audio-pill\.compact \{[^}]*height: calc\(var\(--px\) \* 28\);/)
    assert.match(css, /\.terminal-os \.browser-audio-menu-mute-all \{[^}]*height: calc\(var\(--px\) \* 28\);/)
    assert.ok(host.querySelector('[data-browser-audio-indicator="playing"]'), "audio pill renders")
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
  }
})

test("browser-audio-indicator installs its stylesheet into a fresh ownerDocument when transitioning from silent to audible", async () => {
  const secondary = new JSDOM("<!doctype html><body></body>")
  const host = secondary.window.document.createElement("div")
  host.className = "shell terminal-os"
  secondary.window.document.body.append(host)
  const root = createRoot(host)
  try {
    await act(async () => {
      root.render(<BrowserAudioPill sources={[]} onReveal={() => {}} onMuteAll={() => {}} />)
    })
    assert.ok(!secondary.window.document.head.querySelector('style[data-chariox-sheet="browser-audio-indicator"]'))

    await act(async () => {
      root.render(<BrowserAudioPill sources={[sampleSource]} onReveal={() => {}} onMuteAll={() => {}} />)
    })

    const sheet = secondary.window.document.head.querySelector('style[data-chariox-sheet="browser-audio-indicator"]')
    assert.ok(sheet, "secondary document receives browser-audio-indicator stylesheet on first audible render")
    assert.match(sheet.textContent ?? "", /\.terminal-os \.browser-audio-pill \{/)
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
  }
})
