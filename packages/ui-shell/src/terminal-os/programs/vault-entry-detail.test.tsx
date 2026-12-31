// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import type { OutlineKernel, VaultEntriesModel, VaultEntry } from "@chariox/terminal-domain"
import { VaultEntryDetail } from "./vault-entry-detail.js"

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
