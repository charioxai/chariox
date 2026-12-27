// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { KernelId } from "@chariox/terminal-domain"
import { useSpeechStatus } from "./use-speech-status.js"

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })

interface StubSpeechStatus {
  readonly configured: boolean
  readonly model?: { readonly state: string }
  readonly better?: { readonly model?: { readonly state: string } } | null
}

test("row 2670: useSpeechStatus calms idle polling to 60s, keeps 500ms while model or better model downloads, and retries failures quickly", async t => {
  const realSetTimeout = globalThis.setTimeout
  const realClearTimeout = globalThis.clearTimeout
  const timers: { readonly delay: number; readonly fn: () => void }[] = []
  globalThis.setTimeout = ((fn: (...args: unknown[]) => void, delay?: number, ...args: unknown[]) => {
    if (typeof delay === "number" && delay >= 400) {
      const entry = { delay, fn: () => fn(...args) }
      timers.push(entry)
      return entry as unknown as ReturnType<typeof setTimeout>
    }
    return realSetTimeout(fn, delay, ...args)
  }) as typeof setTimeout
  globalThis.clearTimeout = ((handle: ReturnType<typeof setTimeout>) => {
    const idx = timers.indexOf(handle as unknown as { readonly delay: number; readonly fn: () => void })
    if (idx >= 0) { timers.splice(idx, 1); return }
    return realClearTimeout(handle)
  }) as typeof clearTimeout
  t.after(() => {
    globalThis.setTimeout = realSetTimeout
    globalThis.clearTimeout = realClearTimeout
  })

  let nextStatus: StubSpeechStatus | "fail" = { configured: true, model: { state: "ready" }, better: null }
  let calls = 0
  const source = {
    status: async () => {
      calls += 1
      if (nextStatus === "fail") throw new Error("Transient speech status error")
      return nextStatus
    },
  }

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  let controls!: ReturnType<typeof useSpeechStatus<StubSpeechStatus>>
  function Harness() {
    controls = useSpeechStatus(source, "k-voice" as KernelId, "dictation.status")
    return <span data-configured={String(Boolean(controls.status?.configured))} />
  }

  // 1. Idle status (not downloading) calms down to 60,000 ms (no 1-second polling storm).
  await act(async () => { root.render(<Harness />) })
  await settle()
  assert.equal(calls, 1)
  assert.equal(controls.unreadable, false)
  assert.equal(timers.length, 1)
  assert.equal(timers[0]!.delay, 60_000, "idle speech status must poll every 60s, not every 1s")

  // 2. User-triggered refresh reads immediately and keeps 500ms polling while model downloads.
  nextStatus = { configured: true, model: { state: "downloading" }, better: null }
  await act(async () => { controls.refresh() })
  await settle()
  assert.equal(calls, 2, "refresh triggers an immediate read")
  assert.equal(timers.length, 1)
  assert.equal(timers[0]!.delay, 500, "downloading small model keeps 500ms progress polling")

  // 3. Downloading the better speech model also keeps 500ms progress polling.
  nextStatus = { configured: true, model: { state: "ready" }, better: { model: { state: "downloading" } } }
  await act(async () => { timers.shift()!.fn() })
  await settle()
  assert.equal(calls, 3)
  assert.equal(timers.length, 1)
  assert.equal(timers[0]!.delay, 500, "downloading better model keeps 500ms progress polling")

  // 4. Once both models finish downloading (or when model is absent, as in CallVoiceRow), polling returns to 60s.
  nextStatus = { configured: true }
  await act(async () => { timers.shift()!.fn() })
  await settle()
  assert.equal(calls, 4)
  assert.equal(timers.length, 1)
  assert.equal(timers[0]!.delay, 60_000, "idle status without model returns to 60s polling")

  // 5. A transient read failure retries with short backoff (not stuck waiting 60s).
  nextStatus = "fail"
  await act(async () => { timers.shift()!.fn() })
  await settle()
  assert.equal(calls, 5)
  assert.equal(controls.unreadable, true)
  assert.equal(timers.length, 1)
  assert.ok(timers[0]!.delay >= 4_000 && timers[0]!.delay < 20_000, `failed retry should use short backoff, got ${timers[0]!.delay}ms`)
})
