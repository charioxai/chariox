// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { VaultUnlockOptions } from "@chariox/terminal-domain"
import { VaultUnlockForm } from "./vault-unlock-form.js"
import { VaultUnlockPopup } from "./vault-unlock-popup.js"

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const unlockOptions: VaultUnlockOptions = {
  default: { kind: "until_kernel_stops" },
  durations: [{ kind: "until_kernel_stops" }],
}

test("Row 1636: VaultUnlockPopup offers a Cancel button in both creation and unlock modes", async t => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  // 1) Creation mode
  let closedCreate = 0
  let created = 0
  await act(async () => {
    root.render(
      <VaultUnlockPopup
        machine="studio"
        options={unlockOptions}
        submit={async () => ({ ok: true, current: true })}
        onClose={() => { closedCreate += 1 }}
        creation={{
          create: async () => { created += 1; return { ok: true, current: true } },
          sources: [],
        }}
      />,
    )
  })
  const createDialog = document.querySelector("[role='dialog']")
  assert.ok(createDialog, "creation popup renders dialog")
  const createCancel = createDialog.querySelector<HTMLButtonElement>("button[data-vault-cancel]")
  assert.ok(createCancel, "creation popup renders a Cancel button")
  assert.equal(createCancel.textContent, "Cancel")
  await act(async () => { createCancel.click() })
  assert.equal(closedCreate, 1, "clicking Cancel closes creation popup")
  assert.equal(created, 0, "clicking Cancel does not submit creation")

  // 2) Unlock mode
  let closedUnlock = 0
  let unlocked = 0
  await act(async () => {
    root.render(
      <VaultUnlockPopup
        machine="studio"
        options={unlockOptions}
        submit={async () => { unlocked += 1; return { ok: true, current: true } }}
        onClose={() => { closedUnlock += 1 }}
      />,
    )
  })
  const unlockDialog = document.querySelector("[role='dialog']")
  assert.ok(unlockDialog, "unlock popup renders dialog")
  const unlockCancel = unlockDialog.querySelector<HTMLButtonElement>("button[data-vault-cancel]")
  assert.ok(unlockCancel, "unlock popup renders a Cancel button")
  assert.equal(unlockCancel.textContent, "Cancel")
  await act(async () => { unlockCancel.click() })
  assert.equal(closedUnlock, 1, "clicking Cancel closes unlock popup")
  assert.equal(unlocked, 0, "clicking Cancel does not submit unlock")
})

test("Row 1636: submitting VaultUnlockForm with an empty passphrase shows an alert, focuses the field, and clears on input", async t => {
  const container = document.createElement("div")
  document.body.append(container)
  const root = createRoot(container)
  t.after(async () => { await act(async () => root.unmount()); container.remove() })

  let creates = 0
  let unlocks = 0

  // 1) Create form empty submit
  await act(async () => {
    root.render(
      <VaultUnlockForm
        key="create"
        label="New Vault passphrase for studio"
        action="Create Vault"
        busy={false}
        notice={null}
        focus={false}
        create={{ confirm: "Repeat the passphrase", mismatch: "The passphrases are not the same.", onCreate: () => { creates += 1 } }}
      />,
    )
  })
  const createForm = container.querySelector<HTMLFormElement>("form.vault-unlock-form")!
  const createInput = createForm.querySelector<HTMLInputElement>("input[type='password']")!
  assert.equal(createForm.getAttribute("data-has-alert"), null, "clean form starts without alert")

  await act(async () => {
    createForm.querySelector<HTMLButtonElement>("button[type='submit']")!.click()
  })
  assert.equal(creates, 0, "empty submit must not call onCreate")
  assert.equal(createForm.getAttribute("data-has-alert"), "true", "empty submit marks form with alert")
  const createAlert = createForm.querySelector("[role='alert']")
  assert.ok(createAlert && createAlert.textContent?.trim().length, "empty submit shows a visible validation message")
  assert.equal(document.activeElement, createInput, "empty submit focuses the passphrase input")

  // Typing clears the alert.
  await act(async () => {
    const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")!.set!
    setter.call(createInput, "a")
    createInput.dispatchEvent(new window.Event("input", { bubbles: true }))
  })
  assert.equal(createForm.getAttribute("data-has-alert"), null, "typing clears empty-passphrase alert")

  // 2) Unlock form empty submit
  await act(async () => {
    root.render(
      <VaultUnlockForm
        key="unlock"
        options={unlockOptions}
        label="Vault passphrase of studio"
        action="Unlock"
        busy={false}
        notice={null}
        focus={false}
        onUnlock={() => { unlocks += 1 }}
      />,
    )
  })
  const unlockForm = container.querySelector<HTMLFormElement>("form.vault-unlock-form")!
  const unlockInput = unlockForm.querySelector<HTMLInputElement>("input[type='password']")!
  await act(async () => {
    unlockForm.querySelector<HTMLButtonElement>("button[type='submit']")!.click()
  })
  assert.equal(unlocks, 0, "empty submit must not call onUnlock")
  assert.equal(unlockForm.getAttribute("data-has-alert"), "true", "unlock empty submit marks form with alert")
  const unlockAlert = unlockForm.querySelector("[role='alert']")
  assert.ok(unlockAlert && unlockAlert.textContent?.trim().length, "unlock empty submit shows a visible validation message")
  assert.equal(document.activeElement, unlockInput, "unlock empty submit focuses the passphrase input")
})

test("Row 1636: a refused request of another button shows its reason after an empty submit", async t => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  let refuse!: (outcome: { ok: false; message: string }) => void
  await act(async () => {
    root.render(
      <VaultUnlockPopup
        machine="studio"
        options={unlockOptions}
        submit={async () => ({ ok: true, current: true })}
        onClose={() => {}}
        creation={{
          create: async () => ({ ok: true, current: true }),
          sources: [{ machine: "laptop", use: () => new Promise(resolve => { refuse = resolve as typeof refuse }) }],
        }}
      />,
    )
  })
  const dialog = document.querySelector("[role='dialog']")!
  const said = () => dialog.querySelector("[role='alert']")?.textContent ?? null
  await act(async () => { dialog.querySelector<HTMLButtonElement>("button[type='submit']")!.click() })
  assert.equal(said(), "Enter a passphrase.")
  await act(async () => { dialog.querySelector<HTMLButtonElement>("[data-vault-same-passphrase]")!.click() })
  assert.equal(said(), null, "the message about the field ends when the request starts")
  await act(async () => { refuse({ ok: false, message: "The Vault could not be created. Try again." }) })
  assert.equal(said(), "The Vault could not be created. Try again.")
  await act(async () => { dialog.querySelector<HTMLButtonElement>("button[type='submit']")!.click() })
  assert.equal(said(), "Enter a passphrase.", "a new empty submit speaks about the field again")
})

test("Row 3109: a 64 character machine name shortens inside its line and never widens the New Vault window", async t => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  const machine = "kernel-hetzner-fsn1-dedicated-ccx33-build-machine-eu-central-007"
  assert.equal(machine.length, 64)

  await act(async () => {
    root.render(
      <VaultUnlockPopup
        machine={machine}
        options={unlockOptions}
        submit={async () => ({ ok: true, current: true })}
        onClose={() => {}}
        creation={{ create: async () => ({ ok: true, current: true }), sources: [{ machine, use: async () => ({ ok: true, current: true }) }] }}
      />,
    )
  })
  const offer = document.querySelector<HTMLButtonElement>("button[data-vault-same-passphrase]")
  assert.ok(offer)
  assert.equal(offer.title, `Use the same passphrase as ${machine}`, "the whole name stays readable on hover")
  assert.equal(offer.firstElementChild?.tagName, "SPAN", "the words sit in a box that can shorten")
  assert.equal(offer.textContent, `Use the same passphrase as ${machine}`)
  const css = document.head.querySelector("style[data-chariox-sheet='vault-unlock-popup']")?.textContent ?? ""
  assert.match(css, /\[data-vault-same-passphrase\] > span \{[^}]*text-overflow: ellipsis;/)
  assert.match(css, /\.vault-unlock-form > footer[^{]*\{[^}]*min-width: 0;/, "the form and its buttons take the window's width, not the name's")
})
