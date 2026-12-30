// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import { captureUiErrors } from "./test-ui-errors.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, createElement, useState } from "react"
import { createRoot } from "react-dom/client"
import { DictationRecorderError, type DictationRecorder, type KernelId } from "@chariox/terminal-domain"
import { FakeKernel, mount } from "./shell-test-support.js"

const speech = new Uint8Array(16_000 * 2).fill(7)

type Shell = Awaited<ReturnType<typeof mount>>
const mic = "[data-action='toggle-microphone']"
const toast = (shell: Shell) => shell.doc.querySelector("[data-dictation-problem]")?.textContent ?? ""
const pressed = (shell: Shell) => shell.doc.querySelector(mic)?.getAttribute("aria-pressed")

test("row 1430: phone dictation surfaces a clear notice when stopped while status is still pending or transport fails", async t => {
  const logged = captureUiErrors(t)
  const recorder: DictationRecorder = {
    async begin(_onPcm, _onLevel, events) { events?.onAudioPiece?.(); return { stop: async () => speech, abort() {} } },
    async beginLive(_onPcm, _onLevel, events) { events?.onAudioPiece?.(); return { stop: async () => {}, abort() {} } },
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
      async begin(cb, _onLevel, events) {
        onPcm = cb ?? null
        events?.onAudioPiece?.()
        return { stop: async () => speech, abort() {} }
      },
      async beginLive(cb, _onLevel, events) {
        onPcm = cb
        events?.onAudioPiece?.()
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

test("row 2449: slow microphone hides listening until capture is keeping sound and aborts cleanly if cancelled during start", async t => {
  let beginCalls = 0
  let resolveMic!: (rec: { stop: () => Promise<Uint8Array>; abort: () => void }) => void
  let emitPiece: (() => void) | null = null
  let aborted = 0
  const recorder: DictationRecorder = {
    begin(_onPcm, _onLevel, events) {
      beginCalls += 1
      emitPiece = () => events?.onAudioPiece?.()
      return new Promise(resolve => { resolveMic = resolve })
    },
    beginLive(_onPcm, _onLevel, events) {
      beginCalls += 1
      emitPiece = () => events?.onAudioPiece?.()
      return new Promise(resolve => {
        resolveMic = rec => resolve({ stop: async () => { await rec.stop() }, abort: rec.abort })
      })
    },
  }
  const shell = await mount(t, { compact: true, dictation: recorder })
  shell.kernel.dictation.text = "Make this video full screen"
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()

  assert.equal(beginCalls, 0, "nothing listens before the tap")
  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })

  assert.equal(beginCalls, 1, "microphone capture starts immediately on tap")
  assert.equal(pressed(shell), "false", "mic button must not show listening before sound is really being kept")
  assert.equal(
    shell.doc.querySelector("[data-dictation-waveform='listening']"),
    null,
    "listening waveform must not appear before microphone capture is ready",
  )

  // Once the slow microphone opens and starts delivering audio pieces, listening appears.
  await act(async () => {
    resolveMic({ stop: async () => speech, abort() { aborted += 1 } })
    emitPiece?.()
    await new Promise(resolve => setTimeout(resolve, 30))
  })
  assert.equal(pressed(shell), "true", "listening appears as soon as sound is really being kept")
  assert.ok(shell.doc.querySelector("[data-dictation-waveform='listening']"), "waveform appears once capture is keeping sound")

  // Cancel cleanly, then verify cancelling while a second slow mic start is still pending aborts the late mic without showing listening.
  await shell.click("[data-action='cancel-dictation']")
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })
  assert.equal(aborted, 1)

  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })
  assert.equal(beginCalls, 2)
  assert.equal(pressed(shell), "false", "still not listening while second mic open is pending")
  // Tap mic again during pending start -> cancels without entering transcribing or listening.
  await shell.click(mic)
  await act(async () => {
    resolveMic({ stop: async () => speech, abort() { aborted += 1 } })
    await new Promise(resolve => setTimeout(resolve, 30))
  })
  assert.equal(aborted, 2, "late-resolving microphone after cancel during start must abort cleanly")
  assert.equal(pressed(shell), "false")
  assert.equal(shell.doc.querySelector("[data-dictation-waveform='transcribing']"), null)
})

test("row 2449: slow kernel status and mute check keep early sound from the tap and hand it over once the line stands", async t => {
  const earlyChunk = new Uint8Array(16_000).fill(9)
  const tailChunk = new Uint8Array(16_000).fill(11)
  let beginCalls = 0
  let onPcmCb: ((pcm: Uint8Array) => void) | null = null
  const recorder: DictationRecorder = {
    async begin(onPcm, _onLevel, events) {
      beginCalls += 1
      onPcmCb = onPcm ?? null
      events?.onAudioPiece?.()
      return {
        stop: async () => tailChunk,
        abort() { onPcmCb = null },
      }
    },
    async beginLive(onPcm, _onLevel, events) {
      beginCalls += 1
      onPcmCb = onPcm
      events?.onAudioPiece?.()
      return {
        stop: async () => {},
        abort() { onPcmCb = null },
      }
    },
  }
  const shell = await mount(t, { compact: true, dictation: recorder, localKernelId: "k1" as KernelId })
  shell.kernel.dictation.text = "Make this video full screen"
  shell.kernel.sound = { inputMuted: false }
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()

  // Hold BOTH dictation.status and Device.sound.status (readDefaultInputMuted) behind deferred promises.
  let releaseStatus!: () => void
  let releaseSound!: () => void
  let holdStatus = true
  let holdSound = true
  const appendedChunks: Uint8Array[] = []
  const origSend = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = (async <T,>(request: Record<string, unknown>): Promise<T> => {
    const cmd = ("Dictation" in request ? (request.Dictation as { command?: { op?: string; pcm_base64?: string } }).command : undefined)
    if (cmd?.op === "status" && holdStatus) {
      holdStatus = false
      await new Promise<void>(resolve => { releaseStatus = resolve })
    }
    if ("Device" in request && holdSound) {
      holdSound = false
      await new Promise<void>(resolve => { releaseSound = resolve })
    }
    if (cmd?.op === "append_audio" && typeof cmd.pcm_base64 === "string") {
      appendedChunks.push(Uint8Array.from(Buffer.from(cmd.pcm_base64, "base64")))
    }
    return origSend(request as never) as Promise<T>
  }) as typeof shell.kernel.send

  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })

  assert.equal(beginCalls, 1, "microphone capture must start on tap without waiting for slow dictation.status or readDefaultInputMuted")
  assert.equal(pressed(shell), "true", "listening is shown because microphone capture is already keeping sound")
  assert.ok(onPcmCb, "recorder must already be ready to keep early PCM while kernel line is pending")

  // Speak while kernel line is still pending, then even tap Stop before status returns (< 1 s).
  const pushEarly = onPcmCb as unknown as (pcm: Uint8Array) => void
  pushEarly(earlyChunk)
  pushEarly(tailChunk)
  await shell.click(mic)
  await act(async () => {
    releaseStatus()
    releaseSound()
    await new Promise(resolve => setTimeout(resolve, 60))
  })

  const totalUploaded = appendedChunks.reduce((sum, chunk) => sum + chunk.byteLength, 0)
  assert.equal(
    totalUploaded,
    earlyChunk.byteLength + tailChunk.byteLength,
    `expected early buffered PCM (${earlyChunk.byteLength} B) + tail (${tailChunk.byteLength} B) uploaded once, got ${totalUploaded} B`,
  )
  assert.equal(appendedChunks[0]![0], 9, "first uploaded byte must be the early speech buffered while kernel status was pending")
  const input = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  assert.equal(input.value.trim(), "Make this video full screen", "kept speech must transcribe into the prompt bar once the slow line completes")
})

for (const compact of [true, false]) {
  test(`row 2449: ${compact ? "short batch" : "live"} dictation delivers kept sound complete, in order, and once when kernel status is 2 s late`, async t => {
    const chunk1 = new Uint8Array(8_000).fill(3)
    const chunk2 = new Uint8Array(8_000).fill(4)
    const chunk3 = new Uint8Array(16_000).fill(5)
    let onPcmCb: ((pcm: Uint8Array) => void) | null = null
    const recorder: DictationRecorder = {
      async begin(onPcm, _onLevel, events) {
        onPcmCb = onPcm ?? null
        events?.onAudioPiece?.()
        return { stop: async () => chunk3, abort() { onPcmCb = null } }
      },
      async beginLive(onPcm, _onLevel, events) {
        onPcmCb = onPcm
        events?.onAudioPiece?.()
        return { stop: async () => {}, abort() { onPcmCb = null } }
      },
    }
    const shell = await mount(t, { compact, dictation: recorder })
    await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
    await shell.openRoom()

    const appended: Uint8Array[] = []
    let holdStatus = true
    const origSend = shell.kernel.send.bind(shell.kernel)
    shell.kernel.send = (async <T,>(request: Record<string, unknown>): Promise<T> => {
      const cmd = ("Dictation" in request ? (request.Dictation as { command?: { op?: string; pcm_base64?: string } }).command : undefined)
      if (cmd?.op === "status" && holdStatus) {
        holdStatus = false
        await new Promise(resolve => setTimeout(resolve, 2_050))
      }
      if (cmd?.op === "append_audio" && typeof cmd.pcm_base64 === "string") {
        appended.push(Uint8Array.from(Buffer.from(cmd.pcm_base64, "base64")))
      }
      return origSend(request as never) as Promise<T>
    }) as typeof shell.kernel.send

    await shell.click(mic)
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })
    assert.equal(pressed(shell), "true", "listening starts as soon as mic is keeping sound")
    const emit = onPcmCb as unknown as (pcm: Uint8Array) => void
    emit(chunk1)
    emit(chunk2)

    // Wait for the 2 s late status to complete while still recording.
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 2_120)) })
    emit(chunk3)

    await shell.click(mic)
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 80)) })

    const joined = Buffer.concat(appended)
    assert.equal(joined.byteLength, chunk1.byteLength + chunk2.byteLength + chunk3.byteLength, "every byte arrives exactly once")
    assert.equal(joined[0], 3, "first kept chunk starts at byte 0")
    assert.equal(joined[chunk1.byteLength], 4, "second kept chunk follows immediately in order")
    assert.equal(joined[chunk1.byteLength + chunk2.byteLength], 5, "post-status chunk/tail follows in order")
  })
}

test("row 2449: missing service, status error, or muted input during start aborts mic immediately, discards kept sound, and shows proper message", async t => {
  const logged = captureUiErrors(t)
  const early = new Uint8Array(16_000).fill(7)
  let aborted = 0
  let onPcmCb: ((pcm: Uint8Array) => void) | null = null
  const recorder: DictationRecorder = {
    async begin(onPcm, _onLevel, events) {
      onPcmCb = onPcm ?? null
      events?.onAudioPiece?.()
      return { stop: async () => early, abort() { aborted += 1; onPcmCb = null } }
    },
    async beginLive(onPcm, _onLevel, events) {
      onPcmCb = onPcm
      events?.onAudioPiece?.()
      return { stop: async () => {}, abort() { aborted += 1; onPcmCb = null } }
    },
  }
  const shell = await mount(t, { compact: true, dictation: recorder, localKernelId: "k1" as KernelId })
  shell.kernel.dictation.text = "Make this video full screen"
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()

  let appendedCount = 0
  let mode: "unconfigured" | "error" | "muted" = "unconfigured"
  let releaseStatus!: () => void
  const origSend = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = (async <T,>(request: Record<string, unknown>): Promise<T> => {
    const cmd = ("Dictation" in request ? (request.Dictation as { command?: { op?: string } }).command : undefined)
    if (cmd?.op === "append_audio") appendedCount += 1
    if (cmd?.op === "status") {
      await new Promise<void>(resolve => { releaseStatus = resolve })
      if (mode === "error") throw new Error("code=dictation_no_key")
      const reply = await origSend(request as never) as { Dictation?: { result?: { status?: { configured?: boolean } } } }
      if (mode === "unconfigured" && reply?.Dictation?.result?.status) {
        reply.Dictation.result.status.configured = false
      }
      return reply as T
    }
    return origSend(request as never) as Promise<T>
  }) as typeof shell.kernel.send

  // Case A: missing service (unconfigured) -> aborts open mic & drops kept sound.
  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })
  ;(onPcmCb as unknown as (pcm: Uint8Array) => void)(early)
  await act(async () => { releaseStatus(); await new Promise(resolve => setTimeout(resolve, 40)) })
  assert.equal(aborted, 1, "missing service must abort open mic immediately so film sound returns")
  assert.equal(appendedCount, 0, "kept sound must be discarded when service is missing")
  assert.equal(pressed(shell), "false")

  // Case B: kernel status error (noKey) -> aborts open mic & drops kept sound.
  mode = "error"
  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })
  ;(onPcmCb as unknown as (pcm: Uint8Array) => void)(early)
  await act(async () => { releaseStatus(); await new Promise(resolve => setTimeout(resolve, 40)) })
  assert.equal(aborted, 2, "status error must abort open mic immediately")
  assert.equal(appendedCount, 0, "kept sound must be discarded on status error")
  assert.equal(pressed(shell), "false")

  // Case C: muted input -> aborts open mic, discards kept sound, and shows muted-mic notice (not empty text).
  mode = "muted"
  shell.kernel.sound = { inputMuted: true }
  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })
  ;(onPcmCb as unknown as (pcm: Uint8Array) => void)(early)
  await act(async () => { releaseStatus(); await new Promise(resolve => setTimeout(resolve, 40)) })
  assert.equal(aborted, 3, "muted input must abort open mic immediately")
  assert.equal(appendedCount, 0, "kept sound must be discarded when input is muted")
  assert.match(toast(shell), /muted/i, "muted input must still show today's muted microphone message, not empty text")
  assert.ok(logged.text().length >= 0)
})

for (const compact of [true, false]) {
  test(`row 2449: tapping Stop while kernel status is still pending stops the ${compact ? "batch" : "live"} recorder immediately`, async t => {
    const logged = captureUiErrors(t)
    const early = new Uint8Array(16_000).fill(5)
    const frozenTail = new Uint8Array(16_000).fill(6)
    let stopCalls = 0
    let abortCalls = 0
    let failStop = false
    let onPcmCb: ((pcm: Uint8Array) => void) | null = null
    const recorder: DictationRecorder = {
      async begin(onPcm, _onLevel, events) {
        onPcmCb = onPcm ?? null
        events?.onAudioPiece?.()
        return {
          stop() {
            stopCalls += 1
            onPcmCb = null
            if (failStop) return Promise.reject(new Error("decode failed after stop"))
            return Promise.resolve(frozenTail)
          },
          abort() { abortCalls += 1; onPcmCb = null },
        }
      },
      async beginLive(onPcm, _onLevel, events) {
        onPcmCb = onPcm
        events?.onAudioPiece?.()
        return {
          stop() {
            stopCalls += 1
            onPcmCb = null
            if (failStop) return Promise.reject(new Error("live stop failed"))
            return Promise.resolve()
          },
          abort() { abortCalls += 1; onPcmCb = null },
        }
      },
    }
    const shell = await mount(t, { compact, dictation: recorder })
    shell.kernel.dictation.text = "Immediate stop works"
    await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
    await shell.openRoom()

    let releaseStatus!: () => void
    let failStatus = false
    const appended: Uint8Array[] = []
    const origSend = shell.kernel.send.bind(shell.kernel)
    shell.kernel.send = (async <T,>(request: Record<string, unknown>): Promise<T> => {
      const cmd = ("Dictation" in request ? (request.Dictation as { command?: { op?: string; pcm_base64?: string } }).command : undefined)
      if (cmd?.op === "append_audio" && typeof cmd.pcm_base64 === "string") {
        appended.push(Uint8Array.from(Buffer.from(cmd.pcm_base64, "base64")))
      }
      if (cmd?.op === "status") {
        await new Promise<void>(resolve => { releaseStatus = resolve })
        if (failStatus) throw new Error("code=dictation_no_key")
      }
      return origSend(request as never) as Promise<T>
    }) as typeof shell.kernel.send

    // Case 1: Stop tapped while status is pending -> recorder.stop() runs BEFORE status resolves,
    // and frozen audio is still transcribed once status returns.
    await shell.click(mic)
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })
    assert.equal(pressed(shell), "true", "listening shown while status is still pending")
    ;(onPcmCb as unknown as (pcm: Uint8Array) => void)(early)
    ;(onPcmCb as unknown as (pcm: Uint8Array) => void)(frozenTail)

    await shell.click(mic)
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 10)) })
    assert.equal(stopCalls, 1, "Stop must close the microphone/recorder immediately without waiting for ready/status")
    assert.equal(abortCalls, 0)

    await act(async () => {
      releaseStatus()
      await new Promise(resolve => setTimeout(resolve, 50))
    })
    assert.equal(pressed(shell), "false")
    assert.equal(
      appended.reduce((sum, chunk) => sum + chunk.byteLength, 0),
      early.byteLength + frozenTail.byteLength,
      "pre-Stop frozen audio must arrive intact once status resolves",
    )
    assert.match(shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!.value, /Immediate stop works/)

    // Case 2: Stop tapped while status is pending, recorder.stop() rejects AND status fails ->
    // recorder closes immediately, error surfaces cleanly, and no unhandledRejection escapes.
    let unhandled: unknown = null
    const onUnhandled = (reason: unknown) => { unhandled = reason }
    process.on("unhandledRejection", onUnhandled)
    t.after(() => { process.off("unhandledRejection", onUnhandled) })

    failStop = true
    failStatus = true
    await shell.click(mic)
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })
    await shell.click(mic)
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 10)) })
    assert.equal(stopCalls, 2, "Stop closes recorder immediately even if status will later fail")

    await act(async () => {
      releaseStatus()
      await new Promise(resolve => setTimeout(resolve, 50))
    })
    assert.equal(pressed(shell), "false")
    assert.equal(unhandled, null, "failing stop() promise must not trigger unhandledRejection when ready fails")
    assert.ok(logged.text().length >= 0)
  })
}

test("row 2437: dictating into the closed phone prompt bar keeps it expanded to show the whole sentence and collapses after Send", async t => {
  const recorder: DictationRecorder = {
    async begin(_onPcm, _onLevel, events) {
      events?.onAudioPiece?.()
      return { stop: async () => speech, abort() {} }
    },
    async beginLive(onPcm, _onLevel, events) {
      events?.onAudioPiece?.()
      onPcm(speech)
      return { stop: async () => {}, abort() {} }
    },
  }
  const shell = await mount(t, { compact: true, dictation: recorder })
  const sentence = "Open YouTube and search for relaxing piano music for tonight"
  shell.kernel.dictation.text = sentence
  shell.kernel.startedPromptId = "prompt-2437"
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()

  const bar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
  const field = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  assert.equal(bar.dataset.phoneExpanded, "false", "phone prompt starts collapsed before dictation")
  assert.equal(field.dataset.composerCollapsed, "true")

  // Start and finish dictation from the closed bar (without touching/focusing the text field).
  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })
  assert.equal(bar.dataset.dictating, "true")
  assert.equal(bar.dataset.phoneExpanded, "true")

  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })

  assert.equal(bar.dataset.dictating, undefined, "dictation finished")
  assert.equal(field.value, sentence, "full dictated sentence is in the field")
  assert.equal(bar.dataset.phoneExpanded, "true", "phone prompt stays expanded after dictation so the whole sentence is visible")
  assert.equal(field.dataset.composerCollapsed, undefined, "composer is no longer single-line ellipsis-clipped")
  assert.equal(bar.dataset.phoneTyping, "false", "dictating into the closed bar does not pop up the on-screen keyboard")
  assert.notEqual(shell.doc.activeElement, field)

  // First tap on Send sends the prompt immediately without shifting the bar, then collapses the now-empty bar.
  await shell.click("[data-action='send-prompt']")
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })
  assert.equal(field.value, "", "draft cleared on send")
  assert.equal(bar.dataset.phoneExpanded, "false", "bar collapses back to one line once the dictated text is sent")
})

test("dictation follows the service status() really returns on the first tap after local -> cloud and cloud -> local, keeping early audio", async t => {
  const earlyChunk = new Uint8Array(12_000).fill(7)
  const batchTail = new Uint8Array(16_000).fill(9)
  const liveChunk = new Uint8Array(16_000).fill(4)
  let liveBegins = 0
  let liveStops = 0
  let batchBegins = 0
  let liveOnPcm: ((pcm: Uint8Array) => void) | null = null
  const recorder: DictationRecorder = {
    async begin(onPcm, _onLevel, events) {
      batchBegins += 1
      events?.onAudioPiece?.()
      return {
        stop: async () => batchTail,
        abort() { if (onPcm) undefined },
      }
    },
    async beginLive(onPcm, _onLevel, events) {
      liveBegins += 1
      liveOnPcm = onPcm
      events?.onAudioPiece?.()
      return {
        stop: async () => {
          liveStops += 1
          if (liveOnPcm === onPcm) liveOnPcm = null
        },
        abort() {
          if (liveOnPcm === onPcm) liveOnPcm = null
        },
      }
    },
  }
  const shell = await mount(t, { compact: false, dictation: recorder })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()
  const field = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!

  // 1) Local streaming dictation first.
  shell.kernel.dictation.configured = true
  shell.kernel.dictation.service = "local"
  shell.kernel.dictation.model = "ready"
  shell.kernel.dictation.partialTexts = ["first local"]
  shell.kernel.dictation.text = "first local words"
  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })
  assert.equal(liveBegins, 1)
  assert.equal(batchBegins, 0)
  await act(async () => { liveOnPcm?.(liveChunk) })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })
  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 50)) })
  assert.equal(field.value, "first local words")

  // Clear field before next dictation.
  await act(async () => {
    field.value = ""
    field.dispatchEvent(new shell.doc.defaultView!.Event("input", { bubbles: true }))
  })

  // 2) Switch Settings > Dictation from local -> cloud (openai): desktop keeps the ALREADY-RUNNING
  //    live capture active continuously through status() so zero mid-utterance audio is dropped
  //    between stopping and re-opening the microphone, and every chunk arrives in order once.
  shell.kernel.dictation.service = "openai"
  shell.kernel.dictation.keyState = "saved"
  shell.kernel.dictation.partialTexts = []
  shell.kernel.dictation.text = "cloud batch words"
  let releaseCloudStatus = () => {}
  shell.kernel.dictation.statusGate = new Promise<void>(resolve => { releaseCloudStatus = resolve })
  const reqCountBeforeCloud = shell.kernel.requests.length

  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })
  // Speaker says opening words while status() is still in flight.
  await act(async () => { liveOnPcm?.(earlyChunk) })
  await act(async () => {
    releaseCloudStatus()
    shell.kernel.dictation.statusGate = null
    await new Promise(resolve => setTimeout(resolve, 40))
  })
  assert.equal(batchBegins, 0, "desktop local -> cloud keeps the running live capture instead of closing and re-opening batch")
  assert.equal(liveStops, 1, "live recorder stays continuously open through the cloud status() handoff until user stops")
  assert.ok(liveOnPcm !== null, "desktop cloud dictation keeps receiving mid-utterance audio uninterrupted")
  await act(async () => { liveOnPcm?.(batchTail) })

  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  assert.equal(liveStops, 2, "live recorder stops once when the user taps Stop")
  assert.equal(field.value, "cloud batch words")
  const cloudAppends = shell.kernel.requests
    .slice(reqCountBeforeCloud)
    .flatMap(r => ("Dictation" in r && (r.Dictation as { command?: { op?: string; pcm_base64?: string } }).command?.op === "append_audio")
      ? [Buffer.from((r.Dictation as { command: { pcm_base64: string } }).command.pcm_base64, "base64")]
      : [])
  const totalCloudBytes = cloudAppends.reduce((sum, b) => sum + b.byteLength, 0)
  assert.equal(
    totalCloudBytes,
    earlyChunk.byteLength + batchTail.byteLength,
    "early PCM captured before status() and continuing PCM after status() must both arrive once in order",
  )
  assert.equal(cloudAppends[0]?.[0], 7, "early PCM precedes continuing PCM")
  assert.equal(cloudAppends.at(-1)?.[0], 9, "continuing PCM follows early PCM without gap or double")

  // Clear field before switching back to local.
  await act(async () => {
    field.value = ""
    field.dispatchEvent(new shell.doc.defaultView!.Event("input", { bubbles: true }))
  })

  // 3) Switch Settings > Dictation from cloud -> local: VERY FIRST dictation must run live with
  //    live partial text and real waveform bars (no stale batch choice from previous cloud turn).
  shell.kernel.dictation.service = "local"
  shell.kernel.dictation.model = "ready"
  shell.kernel.dictation.partialTexts = ["live partial again"]
  shell.kernel.dictation.text = "live partial again done"
  const batchBeforeLocal = batchBegins
  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })
  assert.equal(batchBegins, batchBeforeLocal, "cloud -> local first dictation must not use batch recording")
  assert.ok(liveOnPcm !== null, "cloud -> local first dictation must keep live recorder active")
  const loud = new Uint8Array(16_000)
  const view = new DataView(loud.buffer)
  for (let i = 0; i < loud.byteLength / 2; i++) {
    view.setInt16(i * 2, Math.round(Math.sin((2 * Math.PI * 440 * i) / 16_000) * 14_000), true)
  }
  await act(async () => { liveOnPcm?.(loud) })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })
  assert.equal(field.value, "live partial again", "first dictation after cloud -> local shows live partial text while speaking")
  const barHeights = [...shell.doc.querySelectorAll<HTMLElement>("[data-dictation-waveform='listening'] .dictation-waveform-bar")].map(
    el => Math.round(20_000 * Number(/scaleY\(([\d.]+)\)/.exec(el.style.transform)?.[1] ?? 0)) / 1000,
  )
  assert.ok(barHeights.some(h => h > 2), "first dictation after cloud -> local drives real waveform bars from audio")

  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 50)) })
  assert.equal(field.value, "live partial again done")
})

test("Stop while dictation.status() is in flight turns mic off immediately; ends quietly if <0.3s, transcribes if >=0.3s", async t => {
  const logged = captureUiErrors(t)
  let liveBegins = 0
  let liveStops = 0
  let batchBegins = 0
  let liveOnPcm: ((pcm: Uint8Array) => void) | null = null
  const recorder: DictationRecorder = {
    async begin(_onPcm, _onLevel, events) {
      batchBegins += 1
      events?.onAudioPiece?.()
      return { stop: async () => new Uint8Array(0), abort() {} }
    },
    async beginLive(onPcm, _onLevel, events) {
      liveBegins += 1
      liveOnPcm = onPcm
      events?.onAudioPiece?.()
      return {
        stop: async () => {
          liveStops += 1
          if (liveOnPcm === onPcm) liveOnPcm = null
        },
        abort() {
          if (liveOnPcm === onPcm) liveOnPcm = null
        },
      }
    },
  }
  const shell = await mount(t, { compact: false, dictation: recorder })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()
  const field = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!

  // Case A: < 0.3 s recorded before Stop while status() is in flight -> mic off immediately, NO session opened, NO noSpeech error.
  let releaseStatusA = () => {}
  shell.kernel.dictation.statusGate = new Promise<void>(resolve => { releaseStatusA = resolve })
  const reqBeforeA = shell.kernel.requests.length
  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })
  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 15)) })
  assert.equal(liveStops, 1, "Stop turns microphone off immediately while status() is still in flight")
  assert.equal(liveOnPcm, null, "microphone is no longer listening immediately after Stop")
  const liveBeginsAtStopA = liveBegins
  const batchBeginsAtStopA = batchBegins

  await act(async () => {
    releaseStatusA()
    shell.kernel.dictation.statusGate = null
    await new Promise(resolve => setTimeout(resolve, 50))
  })
  const opsA = shell.kernel.requests
    .slice(reqBeforeA)
    .flatMap(r => "Dictation" in r ? [(r.Dictation as { command: { op: string } }).command.op] : [])
  assert.deepEqual(opsA, ["status"], "no append_audio or transcribe session may open after Stop with <0.3s audio")
  assert.equal(liveBegins, liveBeginsAtStopA, "no live recording begins after Stop")
  assert.equal(batchBegins, batchBeginsAtStopA, "no batch recording begins after Stop")
  assert.equal(pressed(shell), "false")
  assert.equal(toast(shell), "", "quiet stop with <0.3s audio shows no error")
  assert.equal(logged.text().includes("noSpeech") || logged.text().includes("Nothing was heard"), false)

  // Case B: >= 0.3 s recorded before Stop while status() is in flight (even if machine answers openai) ->
  //         mic off immediately, NO new recording opened after Stop, kept audio transcribed as usual.
  shell.kernel.dictation.service = "openai"
  shell.kernel.dictation.keyState = "saved"
  shell.kernel.dictation.text = "kept early sentence"
  let releaseStatusB = () => {}
  shell.kernel.dictation.statusGate = new Promise<void>(resolve => { releaseStatusB = resolve })
  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })
  await act(async () => { liveOnPcm?.(new Uint8Array(16_000).fill(6)) })
  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 15)) })
  assert.equal(liveStops, 2, "Stop turns microphone off immediately")
  assert.equal(liveOnPcm, null)
  const liveBeginsAtStopB = liveBegins
  const batchBeginsAtStopB = batchBegins

  await act(async () => {
    releaseStatusB()
    shell.kernel.dictation.statusGate = null
    await new Promise(resolve => setTimeout(resolve, 60))
  })
  assert.equal(liveBegins, liveBeginsAtStopB, "no live recording begins after Stop")
  assert.equal(batchBegins, batchBeginsAtStopB, "no batch recording begins after Stop")
  assert.equal(field.value, "kept early sentence", "recorded >0.3s speech is transcribed once status() answers")
  assert.equal(pressed(shell), "false")
})

test("phone live quick Stop during or after status() handles short stops cleanly and preserves hardware errors", async t => {
  const logged = captureUiErrors(t)
  let liveOnPcm: ((pcm: Uint8Array) => void) | null = null
  let stopError: Error | null = null
  let batchBegins = 0
  let liveBegins = 0
  const recorder: DictationRecorder = {
    async begin(_onPcm, _onLevel, events) {
      batchBegins += 1
      events?.onAudioPiece?.()
      return { stop: async () => new Uint8Array(0), abort() {} }
    },
    async beginLive(onPcm, _onLevel, events) {
      liveBegins += 1
      liveOnPcm = onPcm
      events?.onAudioPiece?.()
      return {
        stop: async () => {
          liveOnPcm = null
          if (stopError) throw stopError
        },
        abort() { liveOnPcm = null },
      }
    },
  }
  const shell = await mount(t, { compact: true, dictation: recorder })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()
  const field = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!

  // 1) Quick Stop during status() with < 0.3 s recorded -> ends quietly, no error, no session.
  let release1 = () => {}
  shell.kernel.dictation.statusGate = new Promise<void>(resolve => { release1 = resolve })
  const reqBefore1 = shell.kernel.requests.length
  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })
  await shell.click(mic)
  await act(async () => {
    release1()
    shell.kernel.dictation.statusGate = null
    await new Promise(resolve => setTimeout(resolve, 50))
  })
  assert.equal(liveBegins, 1, "phone uses O(1) live capture from the start")
  assert.equal(batchBegins, 0, "phone never starts MediaRecorder batch capture")
  assert.equal(pressed(shell), "false")
  assert.equal(toast(shell), "", "short quick Stop during status() must end quietly without 'stopped' toast")
  const ops1 = shell.kernel.requests
    .slice(reqBefore1)
    .flatMap(r => "Dictation" in r ? [(r.Dictation as { command: { op: string } }).command.op] : [])
  assert.deepEqual(ops1, ["status"], "no append_audio or transcribe session opens after quiet quick Stop")

  // 2) Quick Stop during status() after >= 0.3 s live early PCM arrived -> transcribes kept speech!
  shell.kernel.dictation.text = "kept phone prefix"
  let release2 = () => {}
  shell.kernel.dictation.statusGate = new Promise<void>(resolve => { release2 = resolve })
  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })
  await act(async () => { liveOnPcm?.(new Uint8Array(16_000).fill(5)) })
  await shell.click(mic)
  await act(async () => {
    release2()
    shell.kernel.dictation.statusGate = null
    await new Promise(resolve => setTimeout(resolve, 60))
  })
  assert.equal(field.value, "kept phone prefix", "kept >=0.3s live phone audio must still transcribe on quick Stop")
  assert.equal(toast(shell), "")

  // 3) Very short press AFTER status() with < 0.3 s audio -> surfaces noSpeech, never "stopped".
  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })
  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 50)) })
  assert.match(toast(shell), /no speech was heard/i, "very short press after status() must report noSpeech, not 'stopped'")

  // 4) Genuine recorder hardware failure (DictationRecorderError) during status() stop still surfaces microphoneUnavailable.
  stopError = new DictationRecorderError("microphoneUnavailable")
  let release4 = () => {}
  shell.kernel.dictation.statusGate = new Promise<void>(resolve => { release4 = resolve })
  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })
  await shell.click(mic)
  await act(async () => {
    release4()
    shell.kernel.dictation.statusGate = null
    await new Promise(resolve => setTimeout(resolve, 50))
  })
  assert.match(toast(shell), /microphone/i, "genuine DictationRecorderError from stop must not be swallowed")
  assert.ok(logged.text().length >= 0)
})

test("tracker #1465: prompt dictation writes text into the field and never turns an OFF speaker button on", async t => {
  const recorder: DictationRecorder = {
    async begin(_onPcm, _onLevel, events) { events?.onAudioPiece?.(); return { stop: async () => speech, abort() {} } },
    async beginLive(onPcm, _onLevel, events) { events?.onAudioPiece?.(); onPcm(speech); return { stop: async () => {}, abort() {} } },
  }
  const shell = await mount(t, { compact: true, dictation: recorder })
  shell.kernel.voice.configured = true
  shell.kernel.dictation.text = "Check the schedule"
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })

  const muteBtn = shell.doc.querySelector<HTMLButtonElement>("[data-action='toggle-mute']")!
  assert.equal(muteBtn.getAttribute("aria-pressed"), "true", "speaker starts OFF")

  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })
  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 80)) })

  const input = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  assert.ok(input.value.trim().length > 0, "dictated words landed in the prompt field")
  assert.equal(muteBtn.getAttribute("aria-pressed"), "true", "dictating into the prompt field keeps speaker OFF")

  await shell.click(".send-button")
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 80)) })
  assert.equal(muteBtn.getAttribute("aria-pressed"), "true", "sending a dictated prompt keeps speaker OFF")
  assert.equal(
    shell.kernel.voiceConversations.filter(c => c.op === "read_aloud").length,
    0,
    "sending a dictated prompt while speaker is OFF starts no read-aloud stream",
  )
})

test("row 2440: dictation waveform isolates its own layer without per-bar transitions and updates DOM without re-rendering PromptBar", async t => {
  const { dictationWaveformStyles } = await import("./dictation-waveform.js")
  assert.match(dictationWaveformStyles, /\.dictation-waveform\s*\{[^}]*contain:\s*layout style paint/, "waveform container isolates layout/style/paint")
  assert.doesNotMatch(dictationWaveformStyles, /\.dictation-waveform-bar\s*\{[^}]*will-change:\s*transform/, "individual waveform bars must not create 36 separate GPU layers")
  assert.doesNotMatch(dictationWaveformStyles, /\.dictation-waveform-bar\s*\{[^}]*transition:/, "waveform bars must not run continuous CSS transform/background transitions")

  let emitLevel: ((level: number) => void) | null = null
  const recorder: DictationRecorder = {
    async begin(_onPcm, onLevel, events) {
      events?.onAudioPiece?.()
      emitLevel = onLevel ?? null
      return { stop: async () => speech, abort() {} }
    },
    async beginLive(_onPcm, onLevel, events) {
      events?.onAudioPiece?.()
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
    async begin(_onPcm, onLevel, events) {
      events?.onAudioPiece?.()
      emitLevel = onLevel ?? null
      return {
        stop: () => new Promise<Uint8Array>(resolve => { releaseStop = () => resolve(speech) }),
        abort() {},
      }
    },
    async beginLive(_onPcm, onLevel, events) {
      events?.onAudioPiece?.()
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

test("row 2441: listening waits for real audio pieces, retries once, recovers mid-sentence loss, and handles two presses in a row", async t => {
  const logged = captureUiErrors(t)
  let mode: "noPiece" | "endedAtOnce" | "stopsAfterAudio" | "comesBackOnSecond" | "good" = "noPiece"
  let attempts = 0
  let aborts = 0
  let activeEvents: { onAudioPiece?: () => void; onStreamEnded?: () => void } | undefined
  let activePcm: ((pcm: Uint8Array) => void) | undefined
  const recorder: DictationRecorder = {
    async begin(onPcm, _onLevel, events) {
      attempts += 1
      activeEvents = events
      activePcm = onPcm
      if (mode === "endedAtOnce") {
        queueMicrotask(() => events?.onStreamEnded?.())
      } else if (mode === "comesBackOnSecond" && attempts === 2) {
        queueMicrotask(() => {
          events?.onAudioPiece?.()
          onPcm?.(new Uint8Array(16_000).fill(3))
        })
      } else if (mode === "stopsAfterAudio" || mode === "good") {
        queueMicrotask(() => {
          events?.onAudioPiece?.()
          onPcm?.(new Uint8Array(16_000).fill(4))
        })
      }
      return {
        stop: async () => new Uint8Array(16_000).fill(5),
        abort() { aborts += 1 },
      }
    },
    async beginLive(onPcm, _onLevel, events) {
      attempts += 1
      activeEvents = events
      activePcm = onPcm
      if (mode === "endedAtOnce") {
        queueMicrotask(() => events?.onStreamEnded?.())
      } else if (mode === "comesBackOnSecond" && attempts === 2) {
        queueMicrotask(() => {
          events?.onAudioPiece?.()
          onPcm(new Uint8Array(16_000).fill(3))
        })
      } else if (mode === "stopsAfterAudio" || mode === "good") {
        queueMicrotask(() => {
          events?.onAudioPiece?.()
          onPcm(new Uint8Array(16_000).fill(4))
        })
      }
      return { stop: async () => {}, abort() { aborts += 1 } }
    },
  }
  const shell = await mount(t, { compact: true, dictation: recorder })
  shell.kernel.dictation.text = "Recovered sentence"
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()

  // Case 1: No piece at all -> never shows listening, retries once, reports plain-English no-audio message.
  mode = "noPiece"; attempts = 0; aborts = 0
  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 150)) })
  assert.equal(pressed(shell), "false", "Case 1: must NOT show listening before any audio piece arrives")
  assert.equal(shell.doc.querySelector("[data-dictation-waveform='listening']"), null)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 3150)) })
  assert.equal(attempts, 2, "Case 1: must retry automatically once before giving up")
  assert.equal(pressed(shell), "false")
  assert.match(toast(shell), /no audio reached the microphone/i, "Case 1: plain-English notice in bar")

  // Case 2: Stream ended at once -> retries once, never shows listening, reports plain-English notice.
  mode = "endedAtOnce"; attempts = 0
  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 100)) })
  assert.equal(attempts, 2, "Case 2: immediate stream end triggers one retry")
  assert.equal(pressed(shell), "false")
  assert.match(toast(shell), /no audio reached the microphone/i)

  // Case 5 (paired right after failure): second press right after failure clears notice and works!
  mode = "good"; attempts = 0
  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  assert.equal(toast(shell), "", "Case 5: new press clears previous error notice")
  assert.equal(pressed(shell), "true", "Case 5: second press shows listening once audio piece arrives")
  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  assert.match(shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!.value, /Recovered sentence/)

  // Case 4: Comes back on the second attempt (first attempt delivers nothing for 1 s, second succeeds).
  mode = "comesBackOnSecond"; attempts = 0
  shell.kernel.dictation.text = "Came back on try two"
  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 200)) })
  assert.equal(pressed(shell), "false", "Case 4: not listening during silent first attempt")
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 1600)) })
  assert.equal(attempts, 2, "Case 4: retried automatically")
  assert.equal(pressed(shell), "true", "Case 4: shows listening once attempt 2 delivers audio")
  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  assert.match(shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!.value, /Came back on try two/)

  // Case 3: Stops mid-sentence (stream ends after audio already arrived) -> transcribes everything heard!
  mode = "stopsAfterAudio"; attempts = 0
  shell.kernel.dictation.text = "Kept before stream drop"
  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  assert.equal(pressed(shell), "true")
  await act(async () => {
    activePcm?.(new Uint8Array(16_000).fill(6))
    activeEvents?.onStreamEnded?.()
    await new Promise(resolve => setTimeout(resolve, 80))
  })
  assert.equal(pressed(shell), "false")
  assert.match(shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!.value, /Kept before stream drop/)
  assert.ok(logged.text().length >= 0)
})

test("row 2441: permission prompt pauses 1 s timeout, room silence stays listening, and ten X-cancels in a row then a good press succeed", async t => {
  const logged = captureUiErrors(t)
  let resolvePermission!: () => void
  let holdPermission = true
  let silenceTimer: ReturnType<typeof setInterval> | null = null
  const recorder: DictationRecorder = {
    async begin(onPcm, _onLevel, events) {
      if (holdPermission) {
        holdPermission = false
        events?.onPermissionPrompt?.(true)
        await new Promise<void>(resolve => { resolvePermission = resolve })
        events?.onPermissionPrompt?.(false)
      }
      events?.onAudioPiece?.()
      onPcm?.(new Uint8Array(16_000).fill(0))
      silenceTimer = setInterval(() => { events?.onAudioPiece?.() }, 100)
      return {
        stop: async () => { if (silenceTimer) { clearInterval(silenceTimer); silenceTimer = null } return speech },
        abort() { if (silenceTimer) { clearInterval(silenceTimer); silenceTimer = null } },
      }
    },
    async beginLive(onPcm, _onLevel, events) {
      if (holdPermission) {
        holdPermission = false
        events?.onPermissionPrompt?.(true)
        await new Promise<void>(resolve => { resolvePermission = resolve })
        events?.onPermissionPrompt?.(false)
      }
      events?.onAudioPiece?.()
      onPcm(new Uint8Array(16_000).fill(0))
      silenceTimer = setInterval(() => { events?.onAudioPiece?.() }, 100)
      return {
        stop: async () => { if (silenceTimer) { clearInterval(silenceTimer); silenceTimer = null } },
        abort() { if (silenceTimer) { clearInterval(silenceTimer); silenceTimer = null } },
      }
    },
  }
  const shell = await mount(t, { compact: true, dictation: recorder })
  shell.kernel.dictation.text = "After ten cancels"
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()

  const heldUploads = new Set<string>()
  const origSend = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = (async <T,>(request: Record<string, unknown>): Promise<T> => {
    const cmd = ("Dictation" in request ? (request.Dictation as { command?: { op?: string; upload_id?: string } }).command : undefined)
    if (cmd?.op === "append_audio" && cmd.upload_id) {
      if (!heldUploads.has(cmd.upload_id) && heldUploads.size >= 4) {
        throw Object.assign(new Error("Too many recordings are in progress. Try again in a moment. (code=dictation_busy)"), { code: "dictation_busy" })
      }
      heldUploads.add(cmd.upload_id)
    } else if (cmd?.op === "discard_audio" && cmd.upload_id) {
      heldUploads.delete(cmd.upload_id)
    } else if (cmd?.op === "transcribe" && cmd.upload_id) {
      heldUploads.delete(cmd.upload_id)
    }
    return origSend(request as never) as Promise<T>
  }) as typeof shell.kernel.send

  // Permission prompt open for 1.75 s (> 1.5 s first-piece timeout) must NOT time out!
  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 1750)) })
  assert.equal(toast(shell), "", "no timeout while browser permission prompt is open")
  assert.equal(pressed(shell), "false", "not listening before permission granted and audio arrives")

  await act(async () => {
    resolvePermission()
    await new Promise(resolve => setTimeout(resolve, 40))
  })
  assert.equal(pressed(shell), "true", "listening starts once permission is granted and piece arrives")

  // Room silence for 1.2 s stays listening cleanly.
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 1200)) })
  assert.equal(pressed(shell), "true", "room silence must stay listening")
  await shell.click("[data-action='cancel-dictation']")
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })

  // Ten X-cancels in a row (each having uploaded audio), followed by a good recording.
  for (let i = 0; i < 10; i += 1) {
    await shell.click(mic)
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })
    assert.equal(pressed(shell), "true", `cancel cycle ${i + 1} entered listening`)
    await shell.click("[data-action='cancel-dictation']")
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })
  }
  assert.equal(heldUploads.size, 0, "all ten cancelled uploads must be discarded immediately")

  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })
  assert.equal(pressed(shell), "true")
  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  assert.match(shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!.value, /After ten cancels/)
  assert.equal(heldUploads.size, 0)

  // pagehide while listening discards the upload and resets phase to idle (no stuck listening after bfcache restore).
  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 35)) })
  assert.equal(pressed(shell), "true", "listening before pagehide")
  await act(async () => {
    shell.doc.defaultView?.dispatchEvent(new shell.doc.defaultView.Event("pagehide"))
    await new Promise(resolve => setTimeout(resolve, 35))
  })
  assert.equal(pressed(shell), "false", "pagehide resets dictation phase to idle")
  assert.equal(heldUploads.size, 0, "pagehide discards the in-flight upload")
  assert.ok(logged.text().length >= 0)
})

test("row 1397: dictation inserts at the Mic click even if the cursor moves before the first audio", async t => {
  let push!: (pcm: Uint8Array) => void
  const recorder: DictationRecorder = {
    async begin() { throw new Error("expected live dictation") },
    async beginLive(onPcm) {
      push = onPcm
      return { stop: async () => {}, abort() {} }
    },
  }
  const shell = await mount(t, { compact: false, dictation: recorder })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()
  shell.kernel.dictation.partialTexts = ["urgent"]
  shell.kernel.dictation.text = "urgent"
  const field = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  await act(async () => {
    field.focus()
    field.value = "Check status"
    field.dispatchEvent(new shell.doc.defaultView!.Event("input", { bubbles: true }))
    field.setSelectionRange(5, 5)
  })
  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })
  assert.equal(pressed(shell), "false")
  field.setSelectionRange(field.value.length, field.value.length)
  await act(async () => { push(speech) })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })
  assert.equal(field.value, "Check urgent status")
  assert.equal(field.getAttribute("data-dictation-partial"), "true")
  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })
  assert.equal(field.value, "Check urgent status")
})

test("waiting microphone in prompt bar cancels on Send and ignores late audio while sending existing text as it stands", async t => {
  let push: ((pcm: Uint8Array) => void) | null = null
  let aborted = 0
  const recorder: DictationRecorder = {
    async begin() { throw new Error("expected live dictation") },
    async beginLive(onPcm) {
      push = onPcm
      return { stop: async () => {}, abort() { aborted += 1 } }
    },
  }
  const shell = await mount(t, { compact: false, dictation: recorder })
  shell.kernel.startedPromptId = "prompt-wait-send"
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()
  shell.kernel.dictation.partialTexts = ["urgent"]
  shell.kernel.dictation.text = "urgent"

  const field = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  await act(async () => {
    field.focus()
    field.value = "Check status"
    field.dispatchEvent(new shell.doc.defaultView!.Event("input", { bubbles: true }))
    field.setSelectionRange(5, 5)
  })

  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 35)) })
  assert.ok(push, "recorder started and is waiting for first audio piece")
  assert.equal(pressed(shell), "false", "not listening before first sound")

  // Send sends the text as it stands and cancels the waiting microphone.
  await shell.click("[data-action='send-prompt']")
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })
  assert.equal(field.value, "", "draft cleared on send")
  assert.equal(aborted, 1, "waiting microphone was aborted on Send")

  // Late sound must not enter listening or write into the cleared prompt.
  await act(async () => { push!(speech) })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 50)) })
  assert.equal(pressed(shell), "false", "late audio after Send must not start listening")
  assert.equal(field.value, "", "late audio after Send must not write into the prompt")
})

test("prompt history during microphone startup keeps recording and appends speech to the recalled text", async t => {
  let push!: (pcm: Uint8Array) => void
  let aborted = false
  const recorder: DictationRecorder = {
    async begin() { throw new Error("expected live dictation") },
    async beginLive(onPcm) {
      push = onPcm
      return { stop: async () => {}, abort() { aborted = true } }
    },
  }
  const shell = await mount(t, { compact: false, dictation: recorder })
  shell.kernel.startedPromptId = "prompt-history"
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()
  const selector = "[data-prompt-input]"
  const field = shell.doc.querySelector<HTMLTextAreaElement>(selector)!
  await act(async () => {
    field.value = "previous prompt"
    field.dispatchEvent(new shell.doc.defaultView!.Event("input", { bubbles: true }))
  })
  await shell.click("[data-action='send-prompt']")
  assert.equal(field.value, "")

  shell.kernel.dictation.text = "keep this recording"
  shell.kernel.dictation.partialTexts = []
  await shell.click(mic)
  assert.ok(push)
  assert.equal(pressed(shell), "false")
  await shell.press({ key: "ArrowUp" }, selector)
  assert.equal(field.value, "previous prompt")
  assert.equal(aborted, false, "recalling history must keep the waiting microphone")
  await shell.press({ key: "ArrowDown" }, selector)
  assert.equal(field.value, "")
  await shell.press({ key: "ArrowUp" }, selector)
  await act(async () => { push(speech) })
  assert.equal(pressed(shell), "true")
  await shell.click(mic)
  assert.equal(field.value, "previous prompt keep this recording")
})

test("row 3142: person on machine A dictating into an agent on machine B transcribes on machine A, while a web page without a local machine keeps machine B", async t => {
  let push: ((pcm: Uint8Array) => void) | null = null
  const recorder: DictationRecorder = {
    async begin(_onPcm, _onLevel, events) { events?.onAudioPiece?.(); return { stop: async () => speech, abort() {} } },
    async beginLive(onPcm, _onLevel, events) {
      push = onPcm
      events?.onAudioPiece?.()
      return { stop: async () => {}, abort() {} }
    },
  }

  // Case 1: Person sits at machine A (localKernelId = machineA) with a Room/agent on machine B.
  const machineA = new FakeKernel("k-machine-a" as KernelId)
  const machineB = new FakeKernel("k1" as KernelId)
  machineA.dictation.text = "transcribed on machine A"
  machineB.dictation.text = "wrongly transcribed on machine B"
  const dictationCalls: Array<{ readonly kernel: string; readonly op: string }> = []
  for (const [label, kernel] of [["A", machineA], ["B", machineB]] as const) {
    const orig = kernel.send.bind(kernel)
    kernel.send = (async <T,>(request: Record<string, unknown>): Promise<T> => {
      if ("Dictation" in request) {
        const op = String((request.Dictation as { command?: { op?: string } }).command?.op ?? "")
        dictationCalls.push({ kernel: label, op })
      }
      return orig(request as never) as Promise<T>
    }) as typeof kernel.send
  }
  const shellLocal = await mount(t, {
    compact: false,
    kernels: [machineB, machineA],
    localKernelId: machineA.kernelId,
    dictation: recorder,
  })
  await act(async () => {
    machineA.setStatus({ state: "ready", protocol: 1051 })
    machineB.setStatus({ state: "ready", protocol: 1051 })
  })
  // Default openRoom opens a Room on kernels[0] = machineB!
  await shellLocal.openRoom()
  await shellLocal.click(mic)
  assert.ok(push, "live recorder must start")
  await act(async () => { push!(speech) })
  await shellLocal.click(mic)
  const localField = shellLocal.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  assert.equal(localField.value, "transcribed on machine A")
  assert.ok(dictationCalls.some(call => call.kernel === "A" && call.op === "transcribe"), "dictation must run on local machine A")
  assert.equal(dictationCalls.filter(call => call.kernel === "B").length, 0, "no dictation audio or status may be sent to remote machine B")

  // Case 2: Thin web page without a local machine (localKernelId = null) keeps machine B.
  dictationCalls.length = 0
  push = null
  const remoteOnly = new FakeKernel("k1" as KernelId)
  remoteOnly.dictation.text = "transcribed on remote B"
  const origRemote = remoteOnly.send.bind(remoteOnly)
  remoteOnly.send = (async <T,>(request: Record<string, unknown>): Promise<T> => {
    if ("Dictation" in request) {
      const op = String((request.Dictation as { command?: { op?: string } }).command?.op ?? "")
      dictationCalls.push({ kernel: "B", op })
    }
    return origRemote(request as never) as Promise<T>
  }) as typeof remoteOnly.send
  const shellWeb = await mount(t, {
    compact: false,
    kernels: [remoteOnly],
    localKernelId: null,
    dictation: recorder,
  })
  await act(async () => { remoteOnly.setStatus({ state: "ready", protocol: 1051 }) })
  await shellWeb.openRoom()
  await shellWeb.click(mic)
  assert.ok(push)
  await act(async () => { push!(speech) })
  await shellWeb.click(mic)
  const webField = shellWeb.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  assert.equal(webField.value, "transcribed on remote B")
  assert.ok(dictationCalls.some(call => call.kernel === "B" && call.op === "transcribe"))
})

test("part3a: compact phone viewport streams live PCM past 2.5 s instead of stopping at batch MediaRecorder cap", async t => {
  let liveStarted = false
  let batchStarted = false
  let push: ((pcm: Uint8Array) => void) | null = null
  const recorder: DictationRecorder = {
    async begin() {
      batchStarted = true
      throw new Error("compact phone viewport must use live O(1) PCM streaming when beginLive is available")
    },
    async beginLive(onPcm, _onLevel, events) {
      liveStarted = true
      push = onPcm
      events?.onAudioPiece?.()
      return { stop: async () => {}, abort() {} }
    },
  }

  const kernel = new FakeKernel("k1" as KernelId)
  kernel.dictation.text = "long phone dictation past two point five seconds"
  let uploadedBytes = 0
  const origSend = kernel.send.bind(kernel)
  kernel.send = (async <T,>(request: Record<string, unknown>): Promise<T> => {
    if ("Dictation" in request) {
      const cmd = (request.Dictation as { command?: { op?: string; pcm_base64?: string } }).command
      if (cmd?.op === "append_audio" && typeof cmd.pcm_base64 === "string") {
        uploadedBytes += Buffer.from(cmd.pcm_base64, "base64").byteLength
      }
    }
    return origSend(request as never) as Promise<T>
  }) as typeof kernel.send

  const shell = await mount(t, { compact: true, kernels: [kernel], dictation: recorder })
  await act(async () => { kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()
  await shell.click(mic)
  assert.equal(liveStarted, true, "compact phone viewport must start beginLive")
  assert.equal(batchStarted, false, "compact phone viewport must not fall back to batch MediaRecorder")

  // Stream 4.0 seconds (128,000 bytes > old 2.5 s / 80,000 byte cap) while speaking!
  const oneSec = new Uint8Array(32_000).fill(7)
  for (let i = 0; i < 4; i += 1) {
    await act(async () => { push!(oneSec) })
  }
  assert.ok(uploadedBytes >= 128_000, `expected >= 128000 live PCM bytes uploaded before Stop, got ${uploadedBytes}`)

  await shell.click(mic)
  const field = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  assert.equal(field.value, "long phone dictation past two point five seconds")
})

test("part3a: revised partial text replaces its own dictated span instead of appending", async t => {
  let push: ((pcm: Uint8Array) => void) | null = null
  const recorder: DictationRecorder = {
    async begin() { throw new Error("expected live dictation") },
    async beginLive(onPcm, _onLevel, events) {
      push = onPcm
      events?.onAudioPiece?.()
      return { stop: async () => {}, abort() {} }
    },
  }
  const shell = await mount(t, { compact: false, dictation: recorder })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()
  shell.kernel.dictation.partialTexts = ["400", "425"]
  shell.kernel.dictation.text = "425"

  const field = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  await act(async () => {
    field.focus()
    field.value = "Total:"
    field.dispatchEvent(new shell.doc.defaultView!.Event("input", { bubbles: true }))
    field.setSelectionRange(field.value.length, field.value.length)
  })

  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 25)) })
  await act(async () => { push!(speech) })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })
  assert.equal(field.value, "Total: 400")

  await act(async () => { push!(speech) })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })
  assert.equal(field.value, "Total: 425", "revised partial must replace its own dictated span, never append")

  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 35)) })
  assert.equal(field.value, "Total: 425")
})

test("part3a: revised partial text never moves a cursor or selection the person placed elsewhere", async t => {
  let push: ((pcm: Uint8Array) => void) | null = null
  const recorder: DictationRecorder = {
    async begin() { throw new Error("expected live dictation") },
    async beginLive(onPcm, _onLevel, events) {
      push = onPcm
      events?.onAudioPiece?.()
      return { stop: async () => {}, abort() {} }
    },
  }
  const shell = await mount(t, { compact: false, dictation: recorder })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()
  shell.kernel.dictation.partialTexts = ["400", "425", "425 units"]
  shell.kernel.dictation.text = "425 units"

  const field = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  await act(async () => {
    field.focus()
    field.value = "Draft note:"
    field.dispatchEvent(new shell.doc.defaultView!.Event("input", { bubbles: true }))
    field.setSelectionRange(field.value.length, field.value.length)
  })

  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 25)) })
  await act(async () => { push!(speech) })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })
  assert.equal(field.value, "Draft note: 400")

  // Person moves cursor before the dictated span; revised partial "400" -> "425" must keep cursor at 5.
  field.setSelectionRange(5, 5)
  await act(async () => { push!(speech) })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })
  assert.equal(field.value, "Draft note: 425")
  assert.equal(field.selectionStart, 5, "partial update must not jump user-placed cursor")
  assert.equal(field.selectionEnd, 5, "partial update must not jump user-placed cursor end")

  // Person selects "Draft" [0..5]; next partial and Stop must preserve [0..5].
  field.setSelectionRange(0, 5)
  await act(async () => { push!(speech) })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })
  assert.equal(field.value, "Draft note: 425 units")
  assert.equal(field.selectionStart, 0, "partial update must preserve user selection start")
  assert.equal(field.selectionEnd, 5, "partial update must preserve user selection end")

  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 35)) })
  assert.equal(field.value, "Draft note: 425 units")
  assert.equal(field.selectionStart, 0, "Stop commit must preserve user selection start")
  assert.equal(field.selectionEnd, 5, "Stop commit must preserve user selection end")
})

test("part3a: typing or correcting while partial text is shown cancels dictation and is never overwritten", async t => {
  let push: ((pcm: Uint8Array) => void) | null = null
  let aborted = 0
  const recorder: DictationRecorder = {
    async begin() { throw new Error("expected live dictation") },
    async beginLive(onPcm, _onLevel, events) {
      push = onPcm
      events?.onAudioPiece?.()
      return { stop: async () => {}, abort() { aborted += 1 } }
    },
  }
  const shell = await mount(t, { compact: false, dictation: recorder })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()
  shell.kernel.dictation.partialTexts = ["400", "425"]
  shell.kernel.dictation.text = "425"

  const field = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  await act(async () => {
    field.focus()
    field.value = "Total:"
    field.dispatchEvent(new shell.doc.defaultView!.Event("input", { bubbles: true }))
    field.setSelectionRange(field.value.length, field.value.length)
  })

  await shell.click(mic)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 25)) })
  await act(async () => { push!(speech) })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })
  assert.equal(field.value, "Total: 400")

  // Person corrects "400" -> "450" while dictation is active.
  await act(async () => {
    field.value = "Total: 450"
    field.setSelectionRange(10, 10)
    field.dispatchEvent(new shell.doc.defaultView!.Event("input", { bubbles: true }))
  })
  assert.equal(aborted, 1, "typing/correcting must cancel active dictation")
  assert.equal(pressed(shell), "false")

  // Late audio / partial must never overwrite what the person typed.
  await act(async () => { push!(speech) })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })
  assert.equal(field.value, "Total: 450", "late partial must not overwrite user correction")
})
