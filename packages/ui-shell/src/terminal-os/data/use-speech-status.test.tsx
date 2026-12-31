// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { KernelId } from "@chariox/terminal-domain"
import { PanelVisibilityProvider } from "../panel-visibility.js"
import { useSpeechStatus } from "./use-speech-status.js"

const settle = (realSetTimeout: typeof setTimeout) => act(async () => { await new Promise(resolve => realSetTimeout(resolve, 30)) })
Object.defineProperty(globalThis, "IS_REACT_ACT_ENVIRONMENT", { value: true, configurable: true })

interface StubSpeechStatus {
  readonly configured: boolean
  readonly model?: { readonly state: string }
  readonly better?: { readonly model?: { readonly state: string } } | null
}

test("row 2670: useSpeechStatus keeps main 1s/500ms cadence while visible and stops polling when the panel is not seen", async t => {
  const realSetTimeout = globalThis.setTimeout
  const realClearTimeout = globalThis.clearTimeout
  const timers: { readonly delay: number; readonly fn: () => void }[] = []
  globalThis.setTimeout = ((fn: (...args: unknown[]) => void, delay?: number, ...args: unknown[]) => {
    const entry = { delay: Number(delay ?? 0), fn: () => fn(...args) }
    timers.push(entry)
    return entry as unknown as ReturnType<typeof setTimeout>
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
  function Harness({ visible }: { readonly visible: boolean }) {
    return (
      <PanelVisibilityProvider visible={visible}>
        <Probe />
      </PanelVisibilityProvider>
    )
  }
  function Probe() {
    controls = useSpeechStatus(source, "k-voice" as KernelId, "dictation.status")
    return <span data-configured={String(Boolean(controls.status?.configured))} />
  }

  // 1. Visible idle status keeps main's 1000ms cadence so external changes show within 1s.
  await act(async () => { root.render(<Harness visible={true} />) })
  await settle(realSetTimeout)
  assert.equal(calls, 1)
  assert.equal(controls.unreadable, false)
  assert.equal(timers.length, 1)
  assert.equal(timers[0]!.delay, 1_000, "visible idle speech status must keep main's 1000ms cadence")

  // 2. Downloading small model keeps 500ms progress polling.
  nextStatus = { configured: true, model: { state: "downloading" }, better: null }
  await act(async () => { controls.refresh() })
  await settle(realSetTimeout)
  assert.equal(calls, 2, "refresh triggers an immediate read")
  assert.equal(timers.length, 1)
  assert.equal(timers[0]!.delay, 500, "downloading small model keeps 500ms progress polling")

  // 3. Downloading better speech model also keeps 500ms progress polling.
  nextStatus = { configured: true, model: { state: "ready" }, better: { model: { state: "downloading" } } }
  await act(async () => { timers.shift()!.fn() })
  await settle(realSetTimeout)
  assert.equal(calls, 3)
  assert.equal(timers.length, 1)
  assert.equal(timers[0]!.delay, 500, "downloading better model keeps 500ms progress polling")

  // 4. Hiding the panel (minimized/put-away/inactive tab/desk) cancels polling completely.
  nextStatus = { configured: true, model: { state: "ready" }, better: null }
  await act(async () => { root.render(<Harness visible={false} />) })
  await settle(realSetTimeout)
  assert.equal(timers.length, 0, "hidden panel must cancel pending speech status timers")
  assert.equal(calls, 3, "hidden panel must issue no additional reads")

  // 5. Showing the panel again resumes polling and returns to 1000ms once idle.
  await act(async () => { root.render(<Harness visible={true} />) })
  await settle(realSetTimeout)
  assert.equal(timers.length, 1, "returning panel visible must schedule a resumed read")
  await act(async () => { timers.shift()!.fn() })
  await settle(realSetTimeout)
  assert.equal(calls, 4, "resumed read must fire after panel becomes visible again")
  assert.equal(timers.length, 1)
  assert.equal(timers[0]!.delay, 1_000, "idle speech status after return keeps 1000ms cadence")

  // 6. Transient read failure retries with backoff instead of tight-looping.
  nextStatus = "fail"
  await act(async () => { timers.shift()!.fn() })
  await settle(realSetTimeout)
  assert.equal(calls, 5)
  assert.equal(controls.unreadable, true)
  assert.equal(timers.length, 1)
  assert.ok(timers[0]!.delay >= 1_000 && timers[0]!.delay < 20_000, `failed retry should use backoff, got ${timers[0]!.delay}ms`)
})
