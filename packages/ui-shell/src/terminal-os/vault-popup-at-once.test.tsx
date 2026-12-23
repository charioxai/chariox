// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { KernelId } from "@chariox/terminal-domain"
import { KernelVaultModel } from "@chariox/terminal-domain/provider-accounts"

import { useKernelVaultUnlock } from "./use-kernel-vault-unlock.js"

const machine = { id: "k1" as KernelId, name: "studio" }
const status = (locked: boolean) => ({ locked, options: { durations: [{ kind: "until_kernel_stops" }], default: { kind: "until_kernel_stops" } }, expiresAt: null, singleUse: false, awaitingPassphrase: false, lockable: true }) as unknown as Parameters<KernelVaultModel["show"]>[0]

for (const undone of [false, true]) test(`the unlock popup is there before the machine answers${undone ? ", and goes when the Vault turns out to be open" : ""}`, async t => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })
  const model = new KernelVaultModel(machine.id, {} as never)
  model.show(status(true))
  let answer = () => {}
  model.refresh = () => new Promise<void>(resolve => { answer = () => { model.show(status(!undone)); resolve() } })
  let ask = async () => {}, unlocked = 0
  const Surface = () => { const vault = useKernelVaultUnlock({ vaultForKernel: () => model, createVaultLike: async () => { throw new Error("not asked for") } } as never, machine, "vault_window", () => { unlocked += 1 }); ask = vault.ask; return <>{vault.popup}</> }
  const host = document.body.appendChild(document.createElement("div")), root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  await act(async () => { root.render(<div className="terminal-os"><Surface /></div>) })
  const open = () => document.querySelector("input[type='password']") !== null
  assert.equal(open(), false)
  await act(async () => { void ask() })
  assert.equal(open(), true, "no answer has come yet")
  await act(async () => { answer(); await Promise.resolve() })
  assert.equal(open(), !undone)
  assert.equal(unlocked, undone ? 1 : 0)
  if (undone) { await act(async () => { model.show(status(true)) }); assert.equal(open(), false, "it does not come back by itself when the Vault locks again") }
})
