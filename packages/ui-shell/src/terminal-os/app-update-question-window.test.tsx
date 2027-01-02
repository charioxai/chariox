// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 3229: an update the kernel began by itself asks once, in the Inbox and in the App's own places; no window opens over the page for it.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, type KernelEventRecord, type PasskeyPopupState, type PasskeyPromptClient } from "@chariox/terminal-domain"
import { PasskeyPromptRegistry } from "@chariox/terminal-domain/passkeys/passkey-prompt-registry"
import { DataProvider } from "./data/data-context.js"
import { cardOnScreen } from "./passkey-card-on-screen.js"
import { ChunkedPasskeyPopup } from "./passkey-popup-chunk.js"

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const prompt = (id: string, requestId: string, operation: string) => ({
  kind: "app_install", session_id: "", interaction_id: id, title: "Update App", message: "Update Notes?",
  approve_choice_id: "approve", refuse_choice_id: "decline", requested_at_ms: 10, expires_at_ms: 9_999_999_999_999,
  app_install: { request_id: requestId, operation, review: { appId: "com.example.notes", version: "2.0.0", publisherId: "com.example", packageDigest: "sha256:abc", capabilities: { clipboardWrite: true } } },
})

async function page(t: { after(run: () => unknown): void }) {
  let handler: (event: KernelEventRecord) => void = () => undefined
  const client: PasskeyPromptClient = {
    localDaemonProtocolVersion: 1155,
    onKernelEvent: next => { handler = next as typeof handler; return () => undefined },
    onClose: () => () => undefined,
    send: async <T,>(request: Record<string, unknown>) => ("GetDaemonHealth" in request ? { DaemonHealth: { now_ms: 10 } } : {}) as T,
  }
  let state: PasskeyPopupState = { entries: [], focus: null }
  const root = createRoot(document.body.appendChild(document.createElement("div")))
  const store = createDataStore({ principal: "person-1", persistence: null })
  const settle = () => act(async () => {
    root.render(<DataProvider store={store}><ChunkedPasskeyPopup state={state} /></DataProvider>)
    await new Promise(resolve => setTimeout(resolve, 60))
  })
  const registry = new PasskeyPromptRegistry(next => { state = next })
  const release = registry.bind(client, "k1")
  t.after(async () => { release(); await act(async () => root.unmount()) })
  return {
    registry, settle,
    ask: async (...prompts: unknown[]) => { handler({ event: "passkey_prompts_changed", kernel_now_ms: 10, prompts } as KernelEventRecord); await settle() },
    shown: () => [...document.querySelectorAll("[data-passkey-prompt]")].map(node => node.getAttribute("data-passkey-prompt")),
  }
}

for (const requestId of ["store-auto-update-7", "store-auto-update-retry-7", "store-contract-update-7", "builtin-7"]) test(`row 3229: the question of ${requestId} stays in the Inbox until the person opens it there`, async t => {
  const { registry, ask, shown, settle } = await page(t)
  await ask(prompt("ask-1", requestId, "update"))
  assert.deepEqual(shown(), [], "no window opens by itself")
  assert.equal(cardOnScreen.get(), null, "and none is said to be opening, so the Inbox announces the question")
  assert.equal(registry.show("", "ask-1", "k1"), true)
  await settle()
  await settle()
  assert.deepEqual(shown(), ["ask-1"], "Review in the Inbox opens it")
  await act(async () => { document.querySelector("[data-passkey-prompt]")!.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true })) })
  await settle()
  assert.deepEqual(shown(), [], "looking away is no answer: the question goes on in the Inbox")
  assert.equal(registry.show("", "ask-1", "k1"), true)
  await settle()
  assert.deepEqual(shown(), ["ask-1"], "and opens again from there")
})

test("row 3229: an update waiting in the Inbox does not hold back an install the person began", async t => {
  const { ask, shown, settle } = await page(t)
  await ask(prompt("ask-1", "store-auto-update-7", "update"), prompt("ask-2", "store-window-9", "install"))
  await settle()
  assert.deepEqual(shown(), ["ask-2"])
})
