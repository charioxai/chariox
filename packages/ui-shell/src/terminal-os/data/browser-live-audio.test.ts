// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { createBrowserLiveAudioDriver } from "./browser-live-audio.js"

test("row 2441: startUplink surfaces plain-English dictation messages instead of raw DictationRecorderError tokens", async t => {
  const originalNavigator = Object.getOwnPropertyDescriptor(globalThis, "navigator")
  t.after(() => {
    if (originalNavigator) Object.defineProperty(globalThis, "navigator", originalNavigator)
    else delete (globalThis as Record<string, unknown>).navigator
  })

  // Zero real microphones -> plain-English "No microphone found." message, never "microphoneUnavailable".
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
