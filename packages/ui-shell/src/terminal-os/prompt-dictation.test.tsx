// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import { captureUiErrors } from "./test-ui-errors.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import type { DictationRecorder } from "@chariox/terminal-domain"
import { mount } from "./shell-test-support.js"

const speech = new Uint8Array(16_000 * 2).fill(7)

type Shell = Awaited<ReturnType<typeof mount>>
const mic = "[data-action='toggle-microphone']"
const toast = (shell: Shell) => shell.doc.querySelector("[data-dictation-problem]")?.textContent ?? ""
const pressed = (shell: Shell) => shell.doc.querySelector(mic)?.getAttribute("aria-pressed")

test("row 1430: phone dictation surfaces a clear notice when stopped while status is still pending or transport fails", async t => {
  const logged = captureUiErrors(t)
  const recorder: DictationRecorder = {
    async begin() { return { stop: async () => speech, abort() {} } },
    async beginLive() { return { stop: async () => {}, abort() {} } },
  }
  const shell = await mount(t, { compact: true, dictation: recorder })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
  await shell.openRoom()

  // Simulate slow relay status check: user taps mic, speaks, and taps stop before status returns.
  let releaseStatus!: () => void
  const origSend = shell.kernel.send.bind(shell.kernel)
  let statusHeld = true
  shell.kernel.send = (async <T,>(request: Record<string, unknown>): Promise<T> => {
    if ("Dictation" in request && (request.Dictation as { command?: { op?: string } }).command?.op === "status" && statusHeld) {
      statusHeld = false
      await new Promise<void>(resolve => { releaseStatus = resolve })
    }
    return origSend(request as never) as Promise<T>
  }) as typeof shell.kernel.send

  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 1050)) })
  assert.equal(pressed(shell), "true")

  // User taps Stop after status has stalled >1s on the relay -> must surface kernelUnreachable instead of silently dropping!
  await shell.click(mic)
  await act(async () => {
    releaseStatus()
    await new Promise(resolve => setTimeout(resolve, 30))
  })
  assert.equal(pressed(shell), "false")
  assert.match(toast(shell), /could not reach your machine/i, "stopping after dictation status stalled must show kernelUnreachable instead of silently dropping")
  assert.ok(logged.text().length > 0)
})

for (const compact of [false, true]) {
  test(`row 1819: ${compact ? "phone" : "desktop"} dictation uses neutral glass, omits prompt placeholder and top bar, and shows two compact rows with waves and X cancel`, async t => {
    const { promptBarStyles } = await import("./prompt-bar-styles.js")
    const { dictationWaveformStyles } = await import("./dictation-waveform.js")
    const { materialSurfaces } = await import("./material-surface-styles.js")
    const { dictationBannerStyles } = await import("./dictation-banner.js")

    const materialRules = (materialSurfaces.match(/[^{}]+\{[^{}]*\}/g) ?? []).filter(rule => rule.includes("dictat"))
    assert.ok(materialRules.some(rule => rule.includes("box-shadow")), "whole rules are checked, not only their selectors")
    const dictationCss = [
      promptBarStyles.split("\n").filter(line => line.includes("dictat")).join("\n"),
      dictationWaveformStyles,
      dictationBannerStyles,
      materialRules.join("\n"),
    ].join("\n")
    assert.doesNotMatch(dictationCss, /--danger|\bred\b|rgb\(\s*2\d\d\s*,\s*[0-6]\d/i, "dictation CSS must use neutral glass with no red tint")

    let onPcm: ((pcm: Uint8Array) => void) | null = null
    const recorder: DictationRecorder = {
      // A phone records in one piece, a desktop streams; both hear the sound through this callback.
      async begin(cb) {
        onPcm = cb ?? null
        return { stop: async () => speech, abort() {} }
      },
      async beginLive(cb) {
        onPcm = cb
        return { stop: async () => {}, abort() {} }
      },
    }
    const shell = await mount(t, { compact, dictation: recorder })
    await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
    await shell.openRoom()

    const textareaBefore = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
    assert.ok(textareaBefore.placeholder.length > 0, "idle prompt shows placeholder text")

    await shell.click(mic)
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })

    const bar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
    assert.equal(bar.dataset.dictating, "true", "prompt bar enters dictating state")
    if (compact) {
      assert.equal(bar.dataset.phoneExpanded, "true", "phone dictation expands to two compact rows")
    }
    assert.equal(shell.doc.querySelector("[data-dictation-problem]"), null, "no extra top status bar during normal dictation")
    assert.equal(shell.doc.querySelector("[data-prompt-resize-handle]"), null, "no top resize handle clutter during dictation")

    const textareaActive = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
    assert.equal(textareaActive.placeholder, "", "prompt placeholder text is omitted during dictation")

    const cancelButton = shell.doc.querySelector<HTMLButtonElement>("[data-action='cancel-dictation']")
    assert.ok(cancelButton, "X cancel button replaces the plus button during dictation")
    assert.equal(shell.doc.querySelector("[data-action='prompt-plus']"), null, "plus button is hidden while X cancel is shown")

    const waveform = shell.doc.querySelector<HTMLElement>("[data-dictation-waveform='listening']")
    assert.ok(waveform, "audio-reactive waveform renders in the lower row")
    assert.equal(waveform.dataset.dictationSilent, "true", "silent waveform starts flat")

    assert.ok(onPcm, "live dictation started and listens for sound")
    const loud = new Uint8Array(640)
    const view = new DataView(loud.buffer)
    for (let i = 0; i < 320; i += 1) view.setInt16(i * 2, i % 2 === 0 ? 18000 : -18000, true)
    await act(async () => {
      onPcm!(loud)
      await new Promise(resolve => setTimeout(resolve, 20))
    })
    assert.equal(waveform.dataset.dictationSilent, "false", "waveform reacts to live audio input")
    assert.ok(waveform.querySelector(".dictation-waveform-bar[data-active='true']"), "at least one waveform bar activates on speech")

    await shell.click("[data-action='cancel-dictation']")
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })
    assert.equal(bar.dataset.dictating, undefined, "X cancel exits dictation cleanly")
    assert.ok(shell.doc.querySelector("[data-action='prompt-plus']"), "plus button returns after cancel")
  })
}
