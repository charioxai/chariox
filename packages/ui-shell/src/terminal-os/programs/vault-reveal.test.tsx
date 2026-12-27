// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { VaultEntriesModel } from "@chariox/terminal-domain"
import { setPageScreenBlanked } from "../page-screen-blank.js"
import { useVaultReveal } from "./vault-reveal.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

async function flushMicrotasks(): Promise<void> {
  for (let i = 0; i < 8; i++) await Promise.resolve()
}

test("row 2710: useVaultReveal clears and hides a revealed secret immediately when phone screen blanks", async t => {
  const prevVis = Object.getOwnPropertyDescriptor(document, "visibilityState")
  Object.defineProperty(document, "visibilityState", { value: "visible", configurable: true })
  setPageScreenBlanked(false)

  let deferredResolve: ((value: { ok: true; value: string }) => void) | null = null
  let callIndex = 0
  const model = {
    reveal: async () => {
      callIndex += 1
      if (callIndex === 1) return { ok: true as const, value: "synthetic-secret-value-1" }
      return await new Promise<{ ok: true; value: string }>(resolve => { deferredResolve = resolve })
    },
  } as unknown as VaultEntriesModel

  function Probe() {
    const reveal = useVaultReveal(model, "entry-1", true, () => {}, () => {})
    return (
      <div>
        <input ref={reveal.field} type={reveal.visible ? "text" : "password"} readOnly data-testid="secret-field" />
        <button type="button" data-testid="toggle" onClick={reveal.toggle} aria-pressed={reveal.visible}>Toggle</button>
      </div>
    )
  }

  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    setPageScreenBlanked(false)
    if (prevVis) Object.defineProperty(document, "visibilityState", prevVis)
    else delete (document as { visibilityState?: string }).visibilityState
  })

  await act(async () => { root.render(<Probe />) })
  const input = host.querySelector<HTMLInputElement>("[data-testid='secret-field']")!
  const toggle = host.querySelector<HTMLButtonElement>("[data-testid='toggle']")!

  // 1. Reveal while visible: value appears in input.
  await act(async () => { toggle.click(); await flushMicrotasks() })
  assert.equal(input.value, "synthetic-secret-value-1")
  assert.equal(input.type, "text")
  assert.equal(toggle.getAttribute("aria-pressed"), "true")

  // 2. Blank the phone screen while document.visibilityState stays "visible": secret must clear and re-mask immediately.
  await act(async () => { setPageScreenBlanked(true); await flushMicrotasks() })
  assert.equal(input.value, "", "blanked screen must clear revealed Vault secret from DOM input")
  assert.equal(input.type, "password", "blanked screen must re-mask revealed Vault input")
  assert.equal(toggle.getAttribute("aria-pressed"), "false", "blanked screen must reset reveal state")

  // 3. Unblank, start a reveal, then blank before reveal resolves: late response must never populate the input.
  await act(async () => { setPageScreenBlanked(false); await flushMicrotasks() })
  await act(async () => { toggle.click(); await flushMicrotasks() })
  assert.ok(deferredResolve !== null, "second reveal is in flight")
  await act(async () => { setPageScreenBlanked(true); await flushMicrotasks() })
  await act(async () => {
    deferredResolve!({ ok: true, value: "synthetic-secret-value-2" })
    await flushMicrotasks()
  })
  assert.equal(input.value, "", "in-flight reveal resolving after screen blank must stay cleared")
  assert.equal(toggle.getAttribute("aria-pressed"), "false")
})
