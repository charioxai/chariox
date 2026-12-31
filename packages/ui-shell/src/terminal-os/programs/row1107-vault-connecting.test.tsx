// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import {
  advanceConnectivity,
  applyDirectory,
  applyLinkStatus,
  createStore,
  kernelAvailability,
  noKernels,
  whenKernelReady,
  type KernelConnectivity,
  type KernelId,
  type KernelsState,
  type OutlineKernel,
  type ProviderAccountPort,
  type ProviderAccountsRegistry,
} from "@chariox/terminal-domain"
import { KernelVaultModel } from "@chariox/terminal-domain/provider-accounts"
import { VaultEntriesModel } from "@chariox/terminal-domain/vault"
import { VaultWindow } from "./vault-window.js"

const settle = () => act(async () => { for (let i = 0; i < 8; i += 1) await Promise.resolve() })

function mountVault(t: test.TestContext) {
  const dom = new JSDOM("<!doctype html><html><body></body></html>", { url: "https://example.test/", pretendToBeVisual: true })
  const prev = { window: globalThis.window, document: globalThis.document, HTMLElement: globalThis.HTMLElement, Node: globalThis.Node, Element: globalThis.Element, HTMLFormElement: globalThis.HTMLFormElement, FormData: globalThis.FormData }
  Object.assign(globalThis, {
    IS_REACT_ACT_ENVIRONMENT: true,
    window: dom.window,
    document: dom.window.document,
    HTMLElement: dom.window.HTMLElement,
    Node: dom.window.Node,
    Element: dom.window.Element,
    HTMLFormElement: dom.window.HTMLFormElement,
    FormData: dom.window.FormData,
  })
  const doc = dom.window.document
  const home = "home" as KernelId
  const kernels = createStore<KernelsState>(applyDirectory(noKernels, [{ kernelId: home, displayName: "home", issuer: "cloud" as const, presence: "online" as const }], 0))
  kernels.update(state => applyLinkStatus(state, home, { state: "ready", protocol: 1041 }, 1))
  const sent: unknown[] = []
  let unlockAtStart = false
  const port: ProviderAccountPort = {
    kernelRef: home,
    currentKernelRef: () => home,
    protocolVersion: 1041,
    whenReady: options => whenKernelReady(kernels, home, options),
    send: async request => {
      sent.push(request)
      const r = request as Record<string, unknown>
      if ("SetCredentialVaultUnlockAtStart" in r) {
        unlockAtStart = Boolean((r.SetCredentialVaultUnlockAtStart as { enabled?: boolean }).enabled)
        return { CredentialVaultStatus: { status: { unlocked: true, unlock_at_kernel_start: unlockAtStart } } }
      }
      if ("AnswerUserDomainInteraction" in r) {
        return { UserDomainInteractionAnswered: { interaction_id: (r.AnswerUserDomainInteraction as { interaction_id: string }).interaction_id } }
      }
      if ("OwnerVault" in r) {
        const op = r.OwnerVault as { action: string; id?: string }
        if (op.action === "delete") return { OwnerVault: { result: { action: "deleted", id: op.id } } }
        return { OwnerVault: { result: { action: "saved", id: op.id ?? "created-1" } } }
      }
      if ("ListCredentials" in r) {
        return { CredentialsListed: { credentials: [] } }
      }
      return { CredentialVaultStatus: { status: { unlocked: true, unlock_at_kernel_start: unlockAtStart } } }
    },
  }
  const vault = new KernelVaultModel(home, port)
  vault.show({
    locked: false,
    expiresAt: null,
    singleUse: false,
    awaitingPassphrase: false,
    lockable: true,
    volatile: false,
    unlockAtStart: false,
    options: { durations: [{ kind: "once" }, { kind: "unlock_at_kernel_start" }], default: { kind: "once" } },
    copyUnlockRequests: [{ interactionId: "copy-1", sourceKernelId: "other" as KernelId }],
  } as unknown as Parameters<KernelVaultModel["show"]>[0])
  const entries = new VaultEntriesModel(port)
  entries.show([{
    id: "e1",
    name: "API token",
    kind: "API key",
    usage: "api.example.test",
    hosts: ["api.example.test"],
    uses: ["env"],
    createdAt: 1000,
    updatedAt: 1000,
    creator: "owner",
    provider: null,
    roomId: null,
    ownerCreated: true,
    vaultKey: "e1",
    editableUse: null,
    paymentCard: null,
    wifiSsid: null,
  } as unknown as Parameters<VaultEntriesModel["show"]>[0][number]])
  const vaults = {
    vaultForKernel: () => vault,
    entriesForKernel: () => entries,
  } as unknown as ProviderAccountsRegistry
  const outline = (): OutlineKernel[] => [{
    id: home,
    name: "home",
    connectivity: kernels.get().byId[home]!.connectivity,
    availability: kernelAvailability(kernels.get().byId[home]!),
    projects: [],
  } as unknown as OutlineKernel]
  const host = doc.createElement("div")
  doc.body.append(host)
  const root = createRoot(host)
  const render = () => act(async () => {
    root.render(<VaultWindow vaults={vaults} kernel={outline()[0]!} kernels={outline()} deskActive={true} />)
  })
  const setConnectivity = (next: KernelConnectivity, ready = false) => act(async () => {
    kernels.update(state => ({
      ...state,
      byId: {
        ...state.byId,
        [home]: {
          ...state.byId[home]!,
          connectivity: next,
          link: ready ? { state: "ready", protocol: 1041 } : { state: "connecting" },
        },
      },
    }))
    await render()
  })
  const setOffline = () => act(async () => {
    kernels.update(state => advanceConnectivity(
      applyLinkStatus(applyLinkStatus(state, home, { state: "reconnecting", reason: "down", attemptFailed: true }, 1), home, { state: "reconnecting", reason: "down", attemptFailed: true }, 2),
      100_000,
    ))
    await render()
  })
  t.after(async () => {
    await act(async () => { root.unmount() })
    dom.window.close()
    Object.assign(globalThis, prev)
  })
  return { host, doc, entries, sent, render, setConnectivity, setOffline }
}

test("Row 1107 Gap 2: Vault actions stay enabled while connecting and queue through whenKernelReady", async t => {
  const v = mountVault(t)
  await v.render()
  await v.setConnectivity({ state: "reconnecting", reason: "reconnecting" }, false)

  const unlockAtStart = v.host.querySelector<HTMLButtonElement>("[data-vault-unlock-at-start]")
  assert.ok(unlockAtStart !== null, "Unlock at start button is rendered")
  assert.equal(unlockAtStart.disabled, false, "Unlock at start is not disabled while reconnecting")

  const copyButtons = [...v.host.querySelectorAll<HTMLButtonElement>("[data-vault-copy-unlock] button")]
  assert.equal(copyButtons.length, 2, "copy-unlock Unlock and Cancel buttons render")
  assert.equal(copyButtons[0]!.disabled, false, "copy-unlock Unlock is not disabled while reconnecting")
  assert.equal(copyButtons[1]!.disabled, false, "copy-unlock Cancel is not disabled while reconnecting")

  const newBtn = v.host.querySelector<HTMLButtonElement>("[data-vault-new]")
  assert.ok(newBtn !== null, "New secret button is rendered")
  assert.equal(newBtn.disabled, false, "New secret is not disabled while reconnecting")

  // Queue Unlock at start + Cancel copy-unlock while reconnecting; neither sends until connected.
  await act(async () => { unlockAtStart.click(); copyButtons[1]!.click() })
  await settle()
  assert.equal(v.sent.length, 0, "queued Vault actions do not send before the link is ready")

  await v.setConnectivity({ state: "connected", protocol: 1041 }, true)
  await settle()
  assert.ok(v.sent.some(r => "SetCredentialVaultUnlockAtStart" in (r as object)), "Unlock at start sent once connected")
  assert.ok(v.sent.some(r => "AnswerUserDomainInteraction" in (r as object)), "Cancel copy-unlock sent once connected")
})

test("Row 1107 Gap 2: Vault entry mutations queue while reconnecting and fail cleanly when offline", async t => {
  const v = mountVault(t)
  await v.render()
  await v.setConnectivity({ state: "reconnecting", reason: "reconnecting" }, false)

  const entryRow = v.host.querySelector<HTMLButtonElement>("[data-vault-entry='e1']")
  assert.ok(entryRow !== null, "entry row renders")
  await act(async () => { entryRow.click() })
  await settle()

  const delBtn = v.host.querySelector<HTMLButtonElement>("[data-vault-delete]")
  assert.ok(delBtn !== null, "Delete button renders in detail")
  assert.equal(delBtn.disabled, false, "Delete is not disabled while reconnecting")
  await act(async () => { delBtn.click() })
  await settle()

  const confirm = v.host.querySelector<HTMLButtonElement>("[data-vault-delete-confirm]")
  assert.ok(confirm !== null, "Delete confirmation button renders")
  assert.equal(confirm.disabled, false, "Delete confirm is not disabled while reconnecting")

  await v.setOffline()
  await act(async () => { confirm.click() })
  await settle()
  assert.equal(v.sent.length, 0, "offline Delete is never sent")
  assert.match(v.host.querySelector("[role=alert]")?.textContent ?? "", /Could not reach home\. Try again when it is back\./)
})

test("Row 3274: Replace of an entry the machine cannot read stays open in the window, and Delete acts at once", async t => {
  const v = mountVault(t)
  const [readable] = v.entries.state.get().entries
  v.entries.show([readable!, { ...readable!, id: "damaged", name: "Mail password", unreadable: "One sentence." }])
  await v.render()
  const press = (selector: string) => act(async () => { v.doc.querySelector<HTMLElement>(selector)!.click() })
  await press("[data-vault-menu=damaged]")
  await press("[data-vault-entry-action=replace]")
  await settle()
  assert.equal(v.host.querySelector<HTMLInputElement>("[data-vault-new-form] input[name=name]")?.value, "Mail password")

  const deletes = () => v.sent.filter(request => "OwnerVault" in (request as object))
  assert.deepEqual(deletes(), [])
  await press("[data-vault-menu=damaged]")
  await press("[data-vault-entry-action=delete]")
  await settle()
  assert.deepEqual(deletes(), [{ OwnerVault: { action: "delete", id: "damaged" } }])
  assert.equal(v.host.querySelectorAll("[data-vault-unreadable], [data-vault-detail]").length, 0)
  assert.equal(v.host.querySelectorAll("[data-vault-entry]").length, 1)
})

test("Row 3274: a Delete that cannot be done says why and keeps the entry the machine cannot read", async t => {
  const v = mountVault(t)
  const [readable] = v.entries.state.get().entries
  v.entries.show([{ ...readable!, id: "damaged", name: "Mail password", unreadable: "One sentence." }])
  await v.render()
  await v.setOffline()
  const press = (selector: string) => act(async () => { v.doc.querySelector<HTMLElement>(selector)!.click() })
  await press("[data-vault-menu=damaged]")
  await press("[data-vault-entry-action=delete]")
  await settle()
  assert.ok(v.host.querySelector("[role=alert]")?.textContent)
  assert.equal(v.host.querySelectorAll("[data-vault-unreadable=damaged]").length, 1)
})
