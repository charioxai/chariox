// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { dictationMessage } from "@chariox/terminal-domain"
import { createBrowserLiveAudioDriver } from "./browser-live-audio.js"

test("row 2441: microphone wording uses phone no-sound sentence on phones and no-microphone sentence only on machines without one", () => {
  assert.equal(dictationMessage("noAudio"), "The microphone gives no sound. Press again to retry.")
  assert.equal(dictationMessage("microphoneUnavailable", { phone: true }), "The microphone gives no sound. Press again to retry.")
  assert.equal(dictationMessage("microphoneUnavailable", { phone: false }), "No microphone found. Connect one and try again.")
  assert.equal(dictationMessage("microphoneUnavailable"), "No microphone found. Connect one and try again.")
})

test("row 2441: startUplink surfaces plain-English dictation messages instead of raw DictationRecorderError tokens", async t => {
  const originalNavigator = Object.getOwnPropertyDescriptor(globalThis, "navigator")
  const originalWindow = Object.getOwnPropertyDescriptor(globalThis, "window")
  t.after(() => {
    if (originalNavigator) Object.defineProperty(globalThis, "navigator", originalNavigator)
    else delete (globalThis as Record<string, unknown>).navigator
    if (originalWindow) Object.defineProperty(globalThis, "window", originalWindow)
    else delete (globalThis as Record<string, unknown>).window
  })

  // Machine without a microphone (non-phone) -> "No microphone found. Connect one and try again.", never "microphoneUnavailable".
  Object.defineProperty(globalThis, "navigator", {
    configurable: true,
    value: {
      mediaDevices: {
        enumerateDevices: async () => [{ kind: "audiooutput", deviceId: "spk-1", label: "Speaker" }],
        getUserMedia: async () => { throw new Error("must not be called") },
      },
    },
  })
  const driver = createBrowserLiveAudioDriver()
  await assert.rejects(
    driver.startUplink(() => {}),
    (err: Error) => err.message === "No microphone found. Connect one and try again.",
  )

  // Phone viewport (always has a built-in microphone) -> "The microphone gives no sound. Press again to retry."
  Object.defineProperty(globalThis, "window", {
    configurable: true,
    value: { matchMedia: () => ({ matches: true }) },
  })
  await assert.rejects(
    driver.startUplink(() => {}),
    (err: Error) => err.message === "The microphone gives no sound. Press again to retry.",
  )

  // Permission denied -> plain-English settings hint, never raw "denied".
  Object.defineProperty(globalThis, "navigator", {
    configurable: true,
    value: {
      mediaDevices: {
        enumerateDevices: async () => [{ kind: "audioinput", deviceId: "hw-1", label: "Mic" }],
        getUserMedia: async () => { throw Object.assign(new Error("denied"), { name: "NotAllowedError" }) },
      },
    },
  })
  await assert.rejects(
    driver.startUplink(() => {}),
    (err: Error) => /microphone is blocked/i.test(err.message) && err.message !== "denied",
  )
})
