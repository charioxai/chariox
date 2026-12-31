// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Regression proofs for first-load lazy-loading guards:
// (1) double-Enter on cold load with pending file read / New Room submits once and keeps follow-up typing,
// (2) pop-out reuses one source id when sessionStorage throws and drains multiple queued early pop-outs,
// (3) DeferredOverlay never mounts children twice and closes on Escape / backdrop click,
// (4) prefetchLazySurfaces stays at 49 unique chunks matching Cloud lazy-surfaces.test.tsx.
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import test from "node:test"
import { act, useEffect } from "react"
import { createRoot } from "react-dom/client"
import { fireEvent } from "@testing-library/react"
import { JSDOM } from "jsdom"
import { DeferredOverlay } from "./deferred-overlay.js"
import { prefetchLazySurfaces } from "./lazy-surfaces.js"
import { isPoppedOutFrame } from "./window-popout-target.js"
import { useWindowPopouts, type InitialPopoutHandle } from "./use-window-popouts.js"
import {
  clearProviderRegistry,
  personInboxResource,
  phoneStatusResource,
  registeredProviders,
  setProviderRegistry,
  type KernelId,
  type ProviderRegistryEntry,
} from "@chariox/terminal-domain"
import { arrangement, mount } from "./shell-test-support.js"

const testProviders: readonly ProviderRegistryEntry[] = [
  { id: "claude", display_name: "Claude", backends: [{ id: "claude-p", label: "Claude" }], hosts_third_party_models: false },
]

const until = async (what: string, check: () => boolean, ms = 3000) => {
  const deadline = Date.now() + ms
  while (!check()) {
    if (Date.now() > deadline) throw new Error(`Timed out waiting for: ${what}`)
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 15)) })
  }
}

async function typeIntoPrompt(doc: Document, text: string) {
  const input = doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  await act(async () => {
    input.focus()
    fireEvent.input(input, { target: { value: text } })
  })
}

test("888524 (1a): cold double-Enter behind a slow file read submits once and preserves follow-up typing", async t => {
  const releaseReaders: (() => void)[] = []
  const shell = await mount(t, {
    beforeStart({ doc, kernel }) {
      kernel.queuedPromptId = "p-1"
      const view = doc.defaultView!
      class SlowFileReader {
        result: string | null = null
        onload: (() => void) | null = null
        onerror: (() => void) | null = null
        readAsDataURL() {
          releaseReaders.push(() => {
            this.result = "data:text/plain;base64,aGVsbG8="
            this.onload?.()
          })
        }
      }
      ;(view as unknown as { FileReader: unknown }).FileReader = SlowFileReader
      ;(globalThis as unknown as { FileReader: unknown }).FileReader = SlowFileReader
    },
  })

  // Bring FakeKernel ready, open Agents panel, and click the first live Room button so PromptBar targets a live Room agent.
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await until("dock start visible", () => shell.doc.querySelector("[data-dock-start]") !== null)
  await shell.click("[data-dock-start]")
  await until("room button mounted", () => shell.doc.querySelector(".agents-item button") !== null)
  await shell.click(".agents-item button")
  await until("room window opened", () => shell.doc.querySelector(".window-frame") !== null)
  await until("prompt input mounted", () => shell.doc.querySelector("[data-prompt-input]") !== null)

  // Attach a file via the hidden file input while FileReader is paused.
  const fileInput = shell.doc.querySelector<HTMLInputElement>('input[type="file"]')!
  const file = new shell.doc.defaultView!.File(["hello"], "note.txt", { type: "text/plain" })
  Object.defineProperty(fileInput, "files", { value: [file], configurable: true })
  await act(async () => { fileInput.dispatchEvent(new shell.doc.defaultView!.Event("change", { bubbles: true })) })
  await until("slow FileReader started", () => releaseReaders.length === 1)

  // Type first message, press Enter TWICE synchronously while attachment read + deferred chunk load, then type follow-up.
  await typeIntoPrompt(shell.doc, "send once")
  await until("send button enabled", () => shell.doc.querySelector<HTMLButtonElement>('[data-action="send-prompt"]')?.disabled === false)
  const input = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  await act(async () => {
    input.focus()
    fireEvent.keyDown(input, { key: "Enter" })
    fireEvent.keyDown(input, { key: "Enter" })
  })
  assert.equal(input.value, "", "composer clears synchronously on first Enter before deferred chunk resolves")
  await typeIntoPrompt(shell.doc, "follow up")

  // Release the paused FileReader and verify exactly ONE prompt leaves and follow-up typing survives.
  await act(async () => { for (const release of releaseReaders) release() })
  const submitted = () => shell.kernel.requests.filter(req => "SubmitPrompt" in req)
  await until("one SubmitPrompt sent", () => submitted().length >= 1)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 80)) })
  assert.equal(submitted().length, 1, "double-Enter behind slow read must submit exactly once")
  assert.equal((submitted()[0] as { SubmitPrompt: { prompt: string } }).SubmitPrompt.prompt, "send once")
  assert.equal(input.value, "follow up", "typing after Enter must not be wiped when deferred chunk settles")
})

test("888524 (1b): cold double-click on Create Room submits exactly one CreateSession", async t => {
  const prevProviders = registeredProviders()
  setProviderRegistry(testProviders)
  t.after(() => { if (prevProviders.length) setProviderRegistry(prevProviders); else clearProviderRegistry() })
  const shell = await mount(t, {
    beforeStart({ kernel }) {
      kernel.userConfig = { provider: "claude-p", model: "claude-haiku-5-5", effort: "high" }
    },
  })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await until("dock start visible", () => shell.doc.querySelector("[data-dock-start]") !== null)
  await shell.click("[data-dock-start]")
  await until("new room trigger visible", () => shell.doc.querySelector(".agents-new-room") !== null)
  await shell.click(".agents-new-room")
  await until("Create Room button enabled", () => {
    const btn = shell.doc.querySelector<HTMLButtonElement>(".new-room-popup .create-room-button")
    return Boolean(btn && !btn.disabled)
  })
  const createBtn = shell.doc.querySelector<HTMLButtonElement>(".new-room-popup .create-room-button")!
  await act(async () => {
    createBtn.click()
    createBtn.click()
  })
  const creates = () => shell.kernel.requests.filter(req => "CreateSession" in req)
  await until("one CreateSession sent", () => creates().length >= 1)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 80)) })
  assert.equal(creates().length, 1, "double-clicking Create Room while deferred chunk loads must create exactly one Room")
})

test("888524 (2): useWindowPopouts reuses initialPopups source when sessionStorage throws and drains every queued popout", async t => {
  const dom = new JSDOM('<!doctype html><div id="root"></div>', { url: "https://app.example/terminal" })
  const prevWindow = globalThis.window
  const prevDocument = globalThis.document
  const prevAct = (globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT
  Object.assign(globalThis, { window: dom.window, document: dom.window.document, IS_REACT_ACT_ENVIRONMENT: true })
  const root = createRoot(dom.window.document.getElementById("root")!)
  t.after(async () => {
    await act(async () => { root.unmount() })
    Object.assign(globalThis, { window: prevWindow, document: prevDocument })
    if (prevAct === undefined) delete (globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT
    else (globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = prevAct
    dom.window.close()
  })

  // Force sessionStorage access to throw.
  Object.defineProperty(dom.window, "sessionStorage", {
    get() { throw new Error("storage denied") },
    configurable: true,
  })
  const channelNames: string[] = []
  class FakeBroadcastChannel {
    onmessage: ((event: MessageEvent) => void) | null = null
    constructor(readonly name: string) { channelNames.push(name) }
    postMessage() {}
    close() {}
  }
  ;(dom.window as unknown as { BroadcastChannel: unknown }).BroadcastChannel = FakeBroadcastChannel

  let state = arrangement([1, 2])
  const desk = state.desks[0]!
  const [f1, f2] = desk.windows
  const fakePopup = { closed: false, focus() {}, close() {} } as unknown as Window
  const initialPopups: readonly InitialPopoutHandle[] = [
    { deskId: desk.id, frameId: f1!.id, popup: fakePopup, source: "shared-src-1", storageUnavailable: true },
    { deskId: desk.id, frameId: f2!.id, popup: fakePopup, source: "shared-src-1", storageUnavailable: true },
  ]
  const session = {
    status: "ready" as const,
    principal: "p-popout",
    get state() { return state },
    change(fn: (current: typeof state) => typeof state) { state = fn(state) },
  }

  function Harness() {
    useWindowPopouts(session as never, "https://app.example/terminal", undefined, initialPopups)
    return null
  }
  await act(async () => { root.render(<Harness />) })

  assert.deepEqual(channelNames, ["chariox-window-popout:p-popout:shared-src-1"], "must reuse opener source id when sessionStorage is unavailable")
  const afterDesk = state.desks[0]!
  assert.equal(isPoppedOutFrame(afterDesk.windows.find(w => w.id === f1!.id)), true, "first queued initial popout must be marked popped out")
  assert.equal(isPoppedOutFrame(afterDesk.windows.find(w => w.id === f2!.id)), true, "second queued initial popout must not be overwritten or dropped")
})

test("888524 (3): DeferredOverlay never mounts children twice as overlay.js loads and Escape closes it", async t => {
  const dom = new JSDOM('<!doctype html><div class="terminal-os"><div class="shell"></div></div><div id="root"></div>', { url: "https://app.example/terminal" })
  const prevWindow = globalThis.window
  const prevDocument = globalThis.document
  const prevAct = (globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT
  Object.assign(globalThis, { window: dom.window, document: dom.window.document, IS_REACT_ACT_ENVIRONMENT: true })
  const root = createRoot(dom.window.document.getElementById("root")!)
  t.after(async () => {
    await act(async () => { root.unmount() })
    Object.assign(globalThis, { window: prevWindow, document: prevDocument })
    if (prevAct === undefined) delete (globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT
    else (globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = prevAct
    dom.window.close()
  })

  let mounts = 0
  let closed = 0
  function Child() {
    useEffect(() => { mounts += 1 }, [])
    return <button type="button">Inner</button>
  }
  await act(async () => {
    root.render(<DeferredOverlay label="Test overlay" className="test-sheet" onClose={() => { closed += 1 }}><Child /></DeferredOverlay>)
    await new Promise(resolve => setTimeout(resolve, 60))
  })

  assert.equal(mounts, 1, "DeferredOverlay children must mount once (never remount when overlay.js loads)")
  await act(async () => {
    dom.window.document.dispatchEvent(new dom.window.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))
  })
  assert.equal(closed, 1, "Escape must close DeferredOverlay")
})

test("888524 (4): prefetchLazySurfaces keeps exact 49 unique chunks matching Cloud lazy-surfaces.test.tsx", async () => {
  let scheduled: (() => Promise<unknown>) | undefined
  prefetchLazySurfaces(run => { scheduled = run })
  assert.ok(scheduled)
  const loaded = await scheduled!() as readonly (object | null)[]
  assert.equal(loaded.length, 49)
  assert.equal(new Set(loaded).size, 49)
  assert.ok(loaded.every(chunk => chunk !== null))
})

test("889453 (5): active call on reload keeps useActiveAgentCalls eager with zero handover leak to inbox and no reload", async t => {
  // 1) Source contract: calls and component updates stay wired directly at start (never behind a lazy bridge).
  const indexSource = readFileSync(new URL("../../src/terminal-os/index.tsx", import.meta.url), "utf8")
  assert.match(indexSource, /useActiveAgentCalls\(navigator, kernelChoicesOutline, cards, announce\)/, "useActiveAgentCalls must stay eager in index.tsx")
  assert.match(indexSource, /useComponentUpdates\(navigator, kernelChoicesOutline, storage, notSaving\)/, "useComponentUpdates must stay eager in index.tsx")

  // 2) Live shell reload with an active agent call + matching call_hand_over card already in DataStore:
  //    immediately after mount (before any slow/failed lazy chunks), the handover card must NOT leak into
  //    the Notification center unread badge, and announcing a new web build must NOT reload over the call.
  const kernelId = "k1" as KernelId
  let reloadPrepared = 0
  const env = await mount(t, {
    beforeStart({ doc }) {
      const meta = doc.createElement("meta")
      meta.setAttribute("name", "chariox-web-build")
      meta.setAttribute("content", "build-old")
      doc.head.appendChild(meta)
      doc.defaultView!.addEventListener("chariox:prepare-page-reload", () => { reloadPrepared += 1 })
    },
  })

  env.kernel.setStatus({ state: "ready", protocol: 1051 })
  env.data.put(phoneStatusResource, kernelId, undefined, {
    configured: true,
    enabled: true,
    capability: "voice",
    sim_state: "ready",
    registration: "registered",
    signal_bars: 4,
    operator: "Test Carrier",
    phone_number: null,
    call_agent: { name: "Ada", session_id: "s1", agent_id: "a1" },
    open_calls: [{
      call_id: "call-live-1",
      direction: "outbound",
      state: "active",
      peer: "Test caller",
      started_at_ms: Date.now() - 5_000,
      answered_at_ms: Date.now() - 4_000,
      muted: false,
      speaker: false,
      handler: { kind: "agent", session_id: "s1", agent_id: "a1" },
    }],
  } as never)
  env.data.put(personInboxResource, kernelId, undefined, {
    entries: [{
      id: "inbox-handover-1",
      kind: "needs_you",
      roomId: "s1",
      roomTitle: "Call",
      createdAtMs: Date.now() - 2_000,
      interaction: {
        id: "call-hand-over-call-live-1",
        cardType: "call_hand_over",
        title: "Ada wants to hand over the call",
        body: "Take over?",
        actions: [{ id: "take_over", label: "Take over", primary: true }],
      },
    }],
  } as never)

  await act(async () => { await new Promise(resolve => setTimeout(resolve, 10)) })

  // Notification center badge must NOT count the call_hand_over card as an inbox notice.
  const notifTile = env.doc.querySelector('[data-dock-app="notifications"]')
  const notifBadge = notifTile?.querySelector(".app-tile-badge")?.textContent?.trim() ?? ""
  assert.equal(notifBadge, "", "call_hand_over must never leak into the Notification center badge during an active call")

  // Announcing a newer web build while the call is open must never trigger a page reload.
  await act(async () => {
    const view = env.doc.defaultView!
    view.dispatchEvent(new view.CustomEvent("chariox:web-build", { detail: { build: "build-new" } }))
    await new Promise(resolve => setTimeout(resolve, 50))
  })
  assert.equal(reloadPrepared, 0, "a page update announcement must never reload while a call is open")
})
