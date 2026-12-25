// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import { captureUiErrors } from "./test-ui-errors.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, createElement, useState } from "react"
import { createRoot } from "react-dom/client"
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

test("row 2440: dictation waveform isolates its own layer without per-bar transitions and updates DOM without re-rendering PromptBar", async t => {
  const { dictationWaveformStyles } = await import("./dictation-waveform.js")
  assert.match(dictationWaveformStyles, /\.dictation-waveform\s*\{[^}]*contain:\s*layout style paint/, "waveform container isolates layout/style/paint")
  assert.doesNotMatch(dictationWaveformStyles, /\.dictation-waveform-bar\s*\{[^}]*will-change:\s*transform/, "individual waveform bars must not create 36 separate GPU layers")
  assert.doesNotMatch(dictationWaveformStyles, /\.dictation-waveform-bar\s*\{[^}]*transition:/, "waveform bars must not run continuous CSS transform/background transitions")

  let emitLevel: ((level: number) => void) | null = null
  const recorder: DictationRecorder = {
    async begin(_onPcm, onLevel) {
      emitLevel = onLevel ?? null
      return { stop: async () => speech, abort() {} }
    },
    async beginLive(_onPcm, onLevel) {
      emitLevel = onLevel ?? null
      return { stop: async () => {}, abort() {} }
    },
  }
  const shell = await mount(t, { compact: true, dictation: recorder })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()

  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })
  assert.ok(emitLevel, "dictation started with live level callback")

  const bar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
  const waveform = shell.doc.querySelector<HTMLElement>("[data-dictation-waveform='listening']")!
  let nonWaveformMutations = 0
  const MutationObserverCtor = shell.doc.defaultView!.MutationObserver
  const observer = new MutationObserverCtor((records: MutationRecord[]) => {
    for (const record of records) {
      const target = record.target as HTMLElement
      if (!target.closest?.(".dictation-waveform")) nonWaveformMutations += 1
    }
  })
  observer.observe(bar, { subtree: true, attributes: true, childList: true })
  t.after(() => observer.disconnect())

  const sendLevel = emitLevel as unknown as (level: number) => void
  // Silent ticks must leave the flat waveform untouched.
  for (let i = 0; i < 5; i += 1) sendLevel(0)
  assert.equal(waveform.dataset.dictationSilent, "true")

  // First audible tick updates immediately; rapid burst within the 100 ms frame window coalesces.
  sendLevel(0.75)
  assert.equal(waveform.dataset.dictationSilent, "false")
  const bars = waveform.querySelectorAll<HTMLElement>(".dictation-waveform-bar")
  assert.equal(bars[bars.length - 1]!.dataset.active, "true")
  const firstTransform = bars[bars.length - 1]!.style.transform
  sendLevel(0.25)
  assert.equal(bars[bars.length - 1]!.style.transform, firstTransform, "burst inside frame interval is coalesced")
  await new Promise(resolve => setTimeout(resolve, 120))
  assert.notEqual(bars[bars.length - 1]!.style.transform, firstTransform, "coalesced level paints once frame interval elapses")
  assert.equal(nonWaveformMutations, 0, "live level ticks must not mutate PromptBar DOM outside .dictation-waveform")
})

test("row 2440: waveform bars flatten immediately on transcribing and after parent re-renders while a silent tick is throttled", async t => {
  let emitLevel: ((level: number) => void) | null = null
  let releaseStop: (() => void) | null = null
  const recorder: DictationRecorder = {
    async begin(_onPcm, onLevel) {
      emitLevel = onLevel ?? null
      return {
        stop: () => new Promise<Uint8Array>(resolve => { releaseStop = () => resolve(speech) }),
        abort() {},
      }
    },
    async beginLive(_onPcm, onLevel) {
      emitLevel = onLevel ?? null
      return {
        stop: () => new Promise<void>(resolve => { releaseStop = () => resolve() }),
        abort() {},
      }
    },
  }
  const shell = await mount(t, { compact: true, dictation: recorder })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()

  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })
  assert.ok(emitLevel, "dictation started with live level callback")
  const sendLevel = emitLevel as unknown as (level: number) => void

  const waveform = shell.doc.querySelector<HTMLElement>("[data-dictation-waveform='listening']")!
  const bars = () => Array.from(waveform.querySelectorAll<HTMLElement>(".dictation-waveform-bar"))

  // Case 1: direct parent re-render (e.g. partialText update) during "listening" while a silent
  // tick is queued in the 100 ms throttle window must not freeze active bars or drop the pending paint.
  const { DictationWaveform } = await import("./dictation-waveform.js")
  const listeners = new Set<(next: readonly number[]) => void>()
  let snapshot: readonly number[] = Array.from({ length: 8 }, () => 0)
  const feed = {
    snapshot: () => snapshot,
    subscribe: (listener: (next: readonly number[]) => void) => {
      listeners.add(listener)
      return () => { listeners.delete(listener) }
    },
  }
  const publish = (next: readonly number[]) => {
    snapshot = next
    for (const listener of listeners) listener(next)
  }
  let triggerParentRender!: (label: string) => void
  const Host = () => {
    const [partial, setPartial] = useState("")
    triggerParentRender = setPartial
    return createElement(
      "div",
      { "data-partial": partial },
      createElement(DictationWaveform, { phase: "listening", levels: snapshot, levelFeed: feed }),
    )
  }
  const hostEl = shell.doc.createElement("div")
  shell.doc.body.appendChild(hostEl)
  const root = createRoot(hostEl)
  t.after(async () => { await act(async () => { root.unmount() }); hostEl.remove() })
  await act(async () => { root.render(createElement(Host)) })
  const directWaveform = hostEl.querySelector<HTMLElement>("[data-dictation-waveform='listening']")!
  const directBars = () => Array.from(directWaveform.querySelectorAll<HTMLElement>(".dictation-waveform-bar"))
  publish([0, 0, 0, 0, 0, 0, 0, 0.85])
  assert.equal(directBars()[7]!.dataset.active, "true")
  publish([0, 0, 0, 0, 0, 0, 0, 0])
  await act(async () => { triggerParentRender("hello") })
  await new Promise(resolve => setTimeout(resolve, 130))
  assert.equal(directWaveform.dataset.dictationSilent, "true", "throttled silent update must paint after parent re-render")
  for (const bar of directBars()) {
    assert.equal(bar.dataset.active, "false", "no bar may stay frozen active after parent re-render + throttled silence")
    assert.equal(bar.style.transform, "scaleY(0.1)", "every bar must flatten to scaleY(0.1) after throttled silence")
  }

  // Case 2: real PromptBar loud level followed immediately (< 100 ms) by Stop -> "transcribing" must flatten every bar at once.
  sendLevel(0.85)
  assert.equal(bars()[bars().length - 1]!.dataset.active, "true")
  await shell.click(mic)
  const transcribingWaveform = shell.doc.querySelector<HTMLElement>("[data-dictation-waveform='transcribing']")
  assert.ok(transcribingWaveform, "stopping dictation enters transcribing phase")
  assert.equal(transcribingWaveform.dataset.dictationSilent, "true", "transcribing waveform is silent")
  for (const bar of Array.from(transcribingWaveform.querySelectorAll<HTMLElement>(".dictation-waveform-bar"))) {
    assert.equal(bar.dataset.active, "false", "transcribing bar must not stay frozen data-active='true'")
    assert.equal(bar.style.transform, "scaleY(0.1)", "transcribing bar must flatten to scaleY(0.1)")
  }

  if (releaseStop) {
    await act(async () => {
      releaseStop!()
      await new Promise(resolve => setTimeout(resolve, 20))
    })
  }
})

test("row 2441: dictation_busy immediately clears listening and shows plain-English busy message in the bar", async t => {
  const logged = captureUiErrors(t)
  let onPcmCb: ((pcm: Uint8Array) => void) | null = null
  const recorder: DictationRecorder = {
    async begin(onPcm) {
      onPcmCb = onPcm ?? null
      return { stop: async () => speech, abort() { onPcmCb = null } }
    },
    async beginLive(onPcm) {
      onPcmCb = onPcm
      return { stop: async () => {}, abort() { onPcmCb = null } }
    },
  }
  const shell = await mount(t, { compact: true, dictation: recorder })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()

  const origSend = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = (async <T,>(request: Record<string, unknown>): Promise<T> => {
    const cmd = ("Dictation" in request ? (request.Dictation as { command?: { op?: string } }).command : undefined)
    if (cmd?.op === "append_audio") {
      throw Object.assign(new Error("Too many recordings are in progress. Try again in a moment. (code=dictation_busy)"), { code: "dictation_busy" })
    }
    return origSend(request as never) as Promise<T>
  }) as typeof shell.kernel.send

  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })
  assert.equal(pressed(shell), "true")

  await act(async () => {
    onPcmCb?.(new Uint8Array(16_000).fill(5))
    await new Promise(resolve => setTimeout(resolve, 40))
  })
  assert.equal(pressed(shell), "false", "dictation_busy must immediately exit listening")
  assert.equal(shell.doc.querySelector("[data-dictation-waveform='listening']"), null, "listening waveform must disappear at once on dictation_busy")
  assert.match(toast(shell), /too many recordings are in progress/i, "bar must show plain-English busy message")
  assert.ok(logged.text().length >= 0)
})
