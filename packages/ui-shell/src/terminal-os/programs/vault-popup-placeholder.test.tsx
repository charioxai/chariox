// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import {
  applyDirectory,
  applyLinkStatus,
  createStore,
  kernelAvailability,
  noKernels,
  whenKernelReady,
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

function mountLockedVault(t: test.TestContext, awaitingPassphrase: boolean) {
  const dom = new JSDOM("<!doctype html><html><body></body></html>", { url: "https://example.test/", pretendToBeVisual: true })
  const prev = {
    window: globalThis.window,
    document: globalThis.document,
    HTMLElement: globalThis.HTMLElement,
    Node: globalThis.Node,
    Element: globalThis.Element,
    HTMLFormElement: globalThis.HTMLFormElement,
    FormData: globalThis.FormData,
    MouseEvent: globalThis.MouseEvent,
  }
  Object.assign(globalThis, {
    IS_REACT_ACT_ENVIRONMENT: true,
    window: dom.window,
    document: dom.window.document,
    HTMLElement: dom.window.HTMLElement,
    Node: dom.window.Node,
    Element: dom.window.Element,
    HTMLFormElement: dom.window.HTMLFormElement,
    FormData: dom.window.FormData,
    MouseEvent: dom.window.MouseEvent,
  })
  const doc = dom.window.document
  const home = "home" as KernelId
  const kernels = createStore<KernelsState>(applyDirectory(noKernels, [{ kernelId: home, displayName: "home", issuer: "cloud" as const, presence: "online" as const }], 0))
  kernels.update(state => applyLinkStatus(state, home, { state: "ready", protocol: 1041 }, 1))
  const port: ProviderAccountPort = {
    kernelRef: home,
    currentKernelRef: () => home,
    protocolVersion: 1041,
    whenReady: options => whenKernelReady(kernels, home, options),
    send: async () => ({
      CredentialVaultStatus: {
        status: {
          unlocked: false,
          awaiting_passphrase: awaitingPassphrase,
          path: "/tmp/test-vault.db",
        },
        unlock: {
          durations: [{ kind: "once" }],
          default: { kind: "once" },
        },
      },
    }),
  }
  const vault = new KernelVaultModel(home, port)
  vault.show({
    locked: true,
    offered: false,
    expiresAt: null,
    singleUse: false,
    awaitingPassphrase,
    lockable: true,
    volatile: false,
    unlockAtStart: false,
    options: { durations: [{ kind: "once" }], default: { kind: "once" } },
    copyUnlockRequests: [],
  } as unknown as Parameters<KernelVaultModel["show"]>[0])
  const entries = new VaultEntriesModel(port)
  const vaults = {
    vaultForKernel: () => vault,
    entriesForKernel: () => entries,
    createVaultLike: async () => ({ ok: true }),
  } as unknown as ProviderAccountsRegistry
  const outline: OutlineKernel[] = [{
    id: home,
    name: "home",
    connectivity: kernels.get().byId[home]!.connectivity,
    availability: kernelAvailability(kernels.get().byId[home]!),
    projects: [],
  } as unknown as OutlineKernel]
  const host = doc.createElement("div")
  doc.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    dom.window.close()
    Object.assign(globalThis, prev)
  })
  return {
    doc,
    host,
    render: () => act(async () => {
      root.render(<VaultWindow vaults={vaults} kernel={outline[0]!} kernels={outline} deskActive={true} />)
    }),
  }
}

for (const awaitingPassphrase of [true, false]) {
  test(`Row 2638: Vault hides background ${awaitingPassphrase ? "Create Vault" : "Unlock"} placeholder while passphrase dialog is open, and restores it on Cancel`, async t => {
    const { doc, host, render } = mountLockedVault(t, awaitingPassphrase)
    await render()
    await settle()

    const dialog = doc.querySelector('[role="dialog"]')
    assert.ok(dialog, `passphrase dialog should open automatically (awaitingPassphrase=${awaitingPassphrase})`)
    assert.ok(host.querySelector("[data-vault-window]"), "Vault window marker stays mounted")
    assert.equal(
      host.querySelectorAll("[data-vault-window]:not([hidden]) .vault-unlock-button").length,
      0,
      `background .vault-unlock-button must not be visible behind the open passphrase dialog (awaitingPassphrase=${awaitingPassphrase})`,
    )

    const cancel = [...dialog.querySelectorAll("button")].find(b => b.textContent?.trim() === "Cancel")
    assert.ok(cancel, "dialog has a Cancel button")
    await act(async () => { cancel.click() })
    await settle()

    assert.equal(doc.querySelectorAll('[role="dialog"]').length, 0, "Cancel closes the passphrase dialog")
    const restored = host.querySelector<HTMLButtonElement>(".vault-unlock-button")
    assert.ok(restored, "background placeholder button reappears after dismissing the dialog")
    assert.equal(restored.textContent?.trim(), awaitingPassphrase ? "Create Vault" : "Unlock")

    for (const dismiss of ["Cancel", "Escape"]) {
      await act(async () => { restored.focus(); restored.click() })
      await settle()
      const reopened = doc.querySelector('[role="dialog"]')
      assert.ok(reopened)
      const input = reopened.querySelector<HTMLInputElement>("input")
      assert.ok(input)
      input.focus()
      await act(async () => {
        if (dismiss === "Escape") input.dispatchEvent(new doc.defaultView!.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))
        else {
          const button = [...reopened.querySelectorAll("button")].find(b => b.textContent?.trim() === "Cancel")
          assert.ok(button)
          button.focus()
          button.click()
        }
      })
      await settle()
      assert.equal(doc.querySelector('[role="dialog"]'), null)
      assert.ok(doc.activeElement === restored, `${dismiss} returns focus to the Vault opener`)
      assert.equal(restored.closest("[hidden]"), null)
    }
  })
}
