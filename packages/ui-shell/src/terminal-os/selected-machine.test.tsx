// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { readSelectedMachine, type ClientStorage, type KernelId, type OutlineKernel } from "@chariox/terminal-domain"
import { SelectedMachineContext, useSelectedMachine, useSelectedMachineState, type SelectedMachine } from "./selected-machine.js"

const id = (name: string) => name as KernelId
const machine = (name: string, state: "connected" | "reconnecting" | "connecting" | "unreachable" = "connected") => (
  { id: id(name), name, connectivity: { state }, availability: { shown: true, listed: true } }
) as unknown as OutlineKernel

function memoryStorage(): ClientStorage & { writes: number } {
  const values = new Map<string, string>()
  const storage = {
    writes: 0,
    read: (key: { name: string; parse(value: string): unknown }) => {
      const raw = values.get(key.name)
      return raw === undefined ? undefined : key.parse(raw)
    },
    write: (key: { name: string; serialize(value: unknown): string }, value: unknown) => {
      storage.writes++
      values.set(key.name, key.serialize(value))
      return { saved: true }
    },
  }
  return storage as unknown as ClientStorage & { writes: number }
}

function Harness({
  storage,
  principal,
  outline,
  own = null,
  seen,
}: {
  readonly storage: ClientStorage
  readonly principal: string | null
  readonly outline: readonly OutlineKernel[]
  readonly own?: KernelId | null
  readonly seen: { current: SelectedMachine | null }
}) {
  const selected = useSelectedMachineState(storage, principal, outline, own)
  return <SelectedMachineContext.Provider value={selected}><Reader seen={seen} /></SelectedMachineContext.Provider>
}

function Reader({ seen }: { readonly seen: { current: SelectedMachine | null } }) {
  seen.current = useSelectedMachine()
  return <span data-selected>{seen.current.kernel?.name ?? "none"}</span>
}

test("a default-selected machine is saved at once and stays selected across reconnect and unreachable until removed", async t => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  const storage = memoryStorage()
  const seen: { current: SelectedMachine | null } = { current: null }
  const render = (outline: readonly OutlineKernel[], principal: string | null = "ada") => act(async () => {
    root.render(<Harness storage={storage} principal={principal} outline={outline} seen={seen} />)
  })

  await render([machine("phone", "connected"), machine("studio", "connected")])
  assert.equal(seen.current?.kernel?.id, "phone")
  assert.equal(readSelectedMachine(storage, "ada"), "phone", "row 3107: shown machine is saved at once")

  // Transient link loss (e.g. Wi-Fi switch) immediately enters reconnecting; selection must not flip to studio.
  await render([machine("phone", "reconnecting"), machine("studio", "connected")])
  assert.equal(seen.current?.kernel?.id, "phone", "reconnecting machine keeps its place instead of flipping to another connected machine")

  // Reconnecting back to connected stays on phone.
  await render([machine("phone", "connected"), machine("studio", "connected")])
  assert.equal(seen.current?.kernel?.id, "phone")

  // Falling to unreachable still keeps phone (row 3107: waits for it, does not silently switch to studio).
  await render([machine("phone", "unreachable"), machine("studio", "connected")])
  assert.equal(seen.current?.kernel?.id, "phone")

  // Only when removed from the account does it yield to studio.
  await render([machine("studio", "connected")])
  assert.equal(seen.current?.kernel?.id, "studio")

  // Explicit user selection still overrides immediately.
  await render([machine("phone", "connected"), machine("studio", "connected")])
  await act(async () => { seen.current!.select(id("phone")) })
  assert.equal(seen.current?.kernel?.id, "phone")
})
