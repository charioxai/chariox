// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import type { OutlineKernel, VaultEntriesModel, VaultEntry } from "@chariox/terminal-domain"
import { VaultEntryDetail } from "./vault-entry-detail.js"
import { VaultNewSecret } from "./vault-new-secret.js"

test("Row 1697: pressing Replace on a Vault entry offers Cancel beside Save and exits replace mode cleanly", async t => {
  const dom = new JSDOM("<!doctype html><html><body><div id='app'></div></body></html>", { url: "https://chariox.test/", pretendToBeVisual: true })
  const win = dom.window, doc = win.document
  const names = ["window", "document", "HTMLElement", "Node", "Element", "IS_REACT_ACT_ENVIRONMENT"] as const
  const prev = names.map(name => (globalThis as Record<string, unknown>)[name])
  Object.assign(globalThis, { window: win, document: doc, HTMLElement: win.HTMLElement, Node: win.Node, Element: win.Element, IS_REACT_ACT_ENVIRONMENT: true })
  const root = createRoot(doc.querySelector("#app")!)
  t.after(async () => {
    await act(async () => root.unmount())
    Object.assign(globalThis, Object.fromEntries(names.map((name, i) => [name, prev[i]])))
    win.close()
  })

  let replaceCalls = 0
  const model = {
    replace: async () => { replaceCalls += 1; return { ok: true } },
    update: async () => ({ ok: true }),
    delete: async () => ({ ok: true }),
    refresh: async () => {},
    activity: async () => [],
    reveal: async () => ({ ok: false, message: "unused" }),
  } as unknown as VaultEntriesModel

  const entry: VaultEntry = {
    id: "vault-entry-1",
    name: "API token",
    kind: "API key",
    usage: "CI",
    hosts: [],
    uses: [],
    creator: null,
    provider: null,
    roomId: null,
    createdAt: null,
    updatedAt: null,
    vaultKey: "k1",
    ownerCreated: true,
    commandVariable: null,
    editableUse: null,
    paymentCard: null,
  }
  const kernel = { projects: [] } as unknown as OutlineKernel

  await act(async () => root.render(<VaultEntryDetail entry={entry} model={model} kernel={kernel} busy={false} onLocked={() => {}} />))

  const replaceBtn = doc.querySelector<HTMLButtonElement>("[data-vault-replace]")
  assert.ok(replaceBtn, "Replace button is visible before editing")
  await act(async () => replaceBtn.click())

  const input = doc.querySelector<HTMLInputElement>("[data-vault-replacement]")
  assert.ok(input, "replacement input opens after clicking Replace")
  const saveBtn = doc.querySelector<HTMLButtonElement>("[data-vault-replace-form] button[type='submit']")
  const cancelBtn = doc.querySelector<HTMLButtonElement>("[data-vault-replace-cancel]")
  assert.equal(saveBtn?.textContent?.trim(), "Save")
  assert.ok(cancelBtn, "Cancel button must appear beside Save during Replace")
  assert.equal(cancelBtn.textContent?.trim(), "Cancel")
  assert.equal(doc.querySelector<HTMLButtonElement>("[data-vault-copy]")?.disabled, true)

  input.value = "draft-secret"
  await act(async () => cancelBtn.click())

  assert.equal(doc.querySelector("[data-vault-replacement]"), null, "Cancel leaves replace mode")
  assert.ok(doc.querySelector("[data-vault-replace]"), "Replace button returns after Cancel")
  assert.equal(doc.querySelector<HTMLButtonElement>("[data-vault-copy]")?.disabled, false, "Copy button is re-enabled after Cancel")
  assert.equal(replaceCalls, 0, "Cancel never saves the draft value")
})

test("Row 1814: Vault API key Replace and New secret show the computer-entry hint on phone and hide it for Passwords or desktop", async t => {
  const dom = new JSDOM("<!doctype html><html><body><div id='app'></div></body></html>", { url: "https://chariox.test/", pretendToBeVisual: true })
  const win = dom.window, doc = win.document
  let isPhone = true
  win.matchMedia = ((query: string) => ({
    matches: isPhone && query.includes("700px"),
    media: query,
    onchange: null,
    addListener: () => {},
    removeListener: () => {},
    addEventListener: () => {},
    removeEventListener: () => {},
    dispatchEvent: () => false,
  })) as typeof win.matchMedia
  const names = ["window", "document", "HTMLElement", "Node", "Element", "IS_REACT_ACT_ENVIRONMENT"] as const
  const prev = names.map(name => (globalThis as Record<string, unknown>)[name])
  Object.assign(globalThis, { window: win, document: doc, HTMLElement: win.HTMLElement, Node: win.Node, Element: win.Element, IS_REACT_ACT_ENVIRONMENT: true })
  const root = createRoot(doc.querySelector("#app")!)
  t.after(async () => {
    await act(async () => root.unmount())
    Object.assign(globalThis, Object.fromEntries(names.map((name, i) => [name, prev[i]])))
    win.close()
  })

  const model = {
    replace: async () => ({ ok: true }),
    update: async () => ({ ok: true }),
    delete: async () => ({ ok: true }),
    refresh: async () => {},
    activity: async () => [],
    reveal: async () => ({ ok: false, message: "unused" }),
  } as unknown as VaultEntriesModel

  const baseEntry: VaultEntry = {
    id: "vault-entry-1",
    name: "OpenAI key",
    kind: "API key",
    usage: "Voice",
    hosts: [],
    uses: [],
    creator: null,
    provider: null,
    roomId: null,
    createdAt: null,
    updatedAt: null,
    vaultKey: "k1",
    ownerCreated: true,
    commandVariable: null,
    editableUse: null,
    paymentCard: null,
  }
  const kernel = { name: "OnePlus", projects: [] } as unknown as OutlineKernel

  // 1) Replace API key on phone -> shows computer-entry hint naming OnePlus and Vault.
  await act(async () => root.render(<VaultEntryDetail entry={baseEntry} model={model} kernel={kernel} initialAction="replace" busy={false} onLocked={() => {}} />))
  const replaceHint = doc.querySelector<HTMLElement>("[data-secret-key-remote-hint]")
  assert.ok(replaceHint, "shows computer-entry hint when replacing an API key on phone")
  const replaceText = replaceHint.textContent?.trim() ?? ""
  assert.ok(replaceText.length <= 60, `replace hint must be at most 60 chars, got ${replaceText.length}: ${replaceText}`)
  assert.match(replaceText, /OnePlus/)
  assert.match(replaceText, /Vault/)
  assert.doesNotMatch(replaceText, /\bkernel\b/i)

  // 2) Replace Password on phone -> hides hint.
  await act(async () => root.render(<VaultEntryDetail key="pw" entry={{ ...baseEntry, id: "vault-entry-2", kind: "Password" }} model={model} kernel={kernel} initialAction="replace" busy={false} onLocked={() => {}} />))
  assert.equal(doc.querySelector("[data-secret-key-remote-hint]"), null, "does not show computer-entry hint when replacing a Password")

  // 3) New secret on phone -> hidden for Password, appears when switching Kind to API key.
  await act(async () => root.render(<VaultNewSecret busy={false} machineName="OnePlus" save={async () => ({ ok: true })} cancel={() => {}} />))
  assert.equal(doc.querySelector("[data-secret-key-remote-hint]"), null, "New secret starts as Password with no API key hint")
  const kindSelect = doc.querySelector<HTMLSelectElement>("select[aria-label='Kind']")
  assert.ok(kindSelect, "Kind selector renders")
  await act(async () => {
    const setter = Object.getOwnPropertyDescriptor(win.HTMLSelectElement.prototype, "value")?.set
    setter?.call(kindSelect, "API key")
    kindSelect.dispatchEvent(new win.Event("change", { bubbles: true }))
  })
  const newHint = doc.querySelector<HTMLElement>("[data-secret-key-remote-hint]")
  assert.ok(newHint, "switching New secret Kind to API key shows the one-line computer-entry hint on phone")
  const newText = newHint.textContent?.trim() ?? ""
  assert.ok(newText.length <= 60, `new secret hint must be at most 60 chars, got ${newText.length}: ${newText}`)
  assert.match(newText, /OnePlus/)
  assert.match(newText, /Vault/)

  // 4) Desktop -> hides hint even for API key.
  isPhone = false
  await act(async () => root.render(<VaultEntryDetail key="desk" entry={baseEntry} model={model} kernel={kernel} initialAction="replace" busy={false} onLocked={() => {}} />))
  assert.equal(doc.querySelector("[data-secret-key-remote-hint]"), null, "hides computer-entry hint on desktop")
})
