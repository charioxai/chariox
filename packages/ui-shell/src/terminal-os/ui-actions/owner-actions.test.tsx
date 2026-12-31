// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row #456: agents may sign a device in and out of Cloud, delete a Room, and remove a machine through the page's UI actions.
import "../test-dom.js"
import { createDataStore, createStore, type KernelId, type OutlineKernel, type OutlineRoom } from "@chariox/terminal-domain"
import { initialShellState } from "@chariox/terminal-os-model"
import { localUiAccount } from "@chariox/ui-web-platform/local-ui-account"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"

import { DataProvider } from "../data/data-context.js"
import { CloudAccount } from "../settings-cloud-account.js"
import { SettingsKernelInventory } from "../settings-kernel-inventory.js"
import { sendSettingsCommand } from "./settings-commands.js"
import type { ShellUiContext } from "./shell-ui-actions.js"
import { createShellUiHost } from "./shell-ui-host.js"
import type { UiPresence } from "./ui-presence.js"

const emptyPresence: UiPresence = { pointer: null, ring: null, using: [] }

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })

const agent = { id: "agent-1", name: "Ada", colour: "violet" } as const
const noWait = async () => {}
let callSeq = 0
const call = (action: string, input: Readonly<Record<string, unknown>>) => ({
  kernelId: "kernel-1" as KernelId,
  callId: `c-${++callSeq}`,
  action,
  input,
  agent,
})

function makeHost(root: ParentNode, context: ShellUiContext) {
  return createShellUiHost({
    context: () => context,
    root: () => root,
    presence: createStore(emptyPresence),
    wait: noWait,
    schedule: () => () => {},
  })
}

test("#456 agent starts and cancels Cloud sign-in and signs out on the page without a second prompt", async t => {
  const answers: unknown[] = [
    new Error("not linked"),
    { CloudRelayLoginStarted: { login: { device_code: "dev-1", user_code: "WXYZ-1234", verification_url: "https://cloud.example.test/activate?user_code=WXYZ-1234", expires_at: "2099-01-01T00:00:00Z", interval_seconds: 5 } } },
  ]
  const account = localUiAccount({
    cloudOrigin: "https://cloud.example.test",
    changed: () => {},
    wait: () => new Promise(() => {}),
    linkUp: async () => {},
    ready: async () => {},
    async request(request) {
      if ("AccountJoin" in request) throw new Error("no other account")
      const next = answers.shift(); if (next instanceof Error) throw next; return next
    },
  })
  const hostEl = document.body.appendChild(document.createElement("div"))
  const root = createRoot(hostEl)
  await act(async () => { root.render(<CloudAccount account={account} />) })
  await settle()
  t.after(async () => { await act(async () => { root.unmount() }); hostEl.remove() })

  const openedSections: string[] = []
  const context = {
    state: initialShellState(),
    outline: [],
    openSettings: (section?: string) => { openedSections.push(section ?? "") },
    settingsCommand: (selector: string, command: Parameters<typeof sendSettingsCommand>[2]) => sendSettingsCommand(hostEl, selector, command),
    root: () => hostEl,
  } as unknown as ShellUiContext
  const uiHost = makeHost(hostEl, context)

  const started = await act(async () => uiHost.run(call("account.sign_in", {}), new AbortController().signal)) as Record<string, unknown>
  assert.equal(started.phase, "waiting")
  assert.equal(started.code, "WXYZ-1234")
  assert.equal(started.url, "https://cloud.example.test/activate?user_code=WXYZ-1234")

  const cancelled = await act(async () => uiHost.run(call("account.cancel_sign_in", {}), new AbortController().signal)) as Record<string, unknown>
  assert.equal(cancelled.phase, "signed-out")
  assert.equal(cancelled.cancelled, true)

  // Signed-in device: agent signs out directly without an extra confirmation dialog.
  const outChanges: string[] = []
  const signedInAnswers: unknown[] = [
    { CloudRelayStatus: { profile: { email: "owner@example.test", token_expires_at_ms: 1 } } },
    "CloudRelayLoggedOut",
  ]
  const signedInAccount = localUiAccount({
    cloudOrigin: "https://cloud.example.test",
    changed: what => { outChanges.push(what) },
    wait: () => new Promise(() => {}),
    linkUp: async () => {},
    ready: async () => {},
    async request(request) {
      if ("AccountJoin" in request) throw new Error("no other account")
      const next = signedInAnswers.shift(); if (next instanceof Error) throw next; return next
    },
  })
  await act(async () => { root.render(<CloudAccount account={signedInAccount} />) })
  await settle()

  const signedOut = await act(async () => uiHost.run(call("account.sign_out", {}), new AbortController().signal)) as Record<string, unknown>
  assert.equal(signedOut.signed_out, true)
  assert.equal(signedOut.email, "owner@example.test")
  assert.deepEqual(outChanges, ["signed-out"])
})

test("#456 agent deletes a Room, undoes delete, and removes a machine through shell UI actions while person-only stays refused", async () => {
  const roomChanges: unknown[] = []
  const forgotten: string[] = []
  const undoneRooms: string[] = []
  const roomEntry = { room: { id: "room-2", title: "Scratch" }, agents: [] } as unknown as OutlineRoom
  const kernel = {
    id: "kernel-2" as KernelId,
    name: "Studio",
    projects: [{ id: "p-1", name: "App", rooms: [roomEntry] }],
  } as unknown as OutlineKernel
  const context = {
    state: initialShellState(),
    outline: [kernel],
    currentKernel: kernel,
    changeRoom: async (_k: OutlineKernel, _e: OutlineRoom, change: unknown) => { roomChanges.push(change); return { changed: true } },
    navigator: {
      forgetKernel: async (id: KernelId) => { forgotten.push(id); return { changed: true } },
      pendingRoomDeletes: createStore([{ kernelId: "kernel-2" as KernelId, roomId: "room-2", title: "Scratch" }]),
      undoRoomDelete: (_k: KernelId, roomId: string) => { undoneRooms.push(roomId) },
    },
    settingsCommand: async () => ({ ok: false, code: "surface_not_open", message: "closed" }),
  } as unknown as ShellUiContext
  const uiHost = makeHost(document.body, context)

  const deleted = await uiHost.run(call("room.delete", { room: "Scratch" }), new AbortController().signal)
  assert.deepEqual(deleted, { deleted: "Scratch", machine: "Studio", undo: true })
  assert.deepEqual(roomChanges, [{ kind: "delete" }])

  const undone = await uiHost.run(call("room.undo_delete", { room: "Scratch" }), new AbortController().signal)
  assert.deepEqual(undone, { undone: "Scratch", room: "room-2" })
  assert.deepEqual(undoneRooms, ["room-2"])

  const removed = await uiHost.run(call("kernel.remove", { machine: "Studio" }), new AbortController().signal)
  assert.deepEqual(removed, { removed: "Studio", machine: "kernel-2", undo: true })
  assert.deepEqual(forgotten, ["kernel-2"])

  const settingsRemoved = await uiHost.run(call("settings.kernel", { action: "remove", machine: "Studio", confirm: true }), new AbortController().signal)
  assert.deepEqual(settingsRemoved, { action: "remove", machine: "Studio", removed: true })
  assert.deepEqual(forgotten, ["kernel-2", "kernel-2"])

  // Negative controls: payments, passkeys, and Vault unlock stay refused.
  for (const blocked of ["vault.unlock", "vault.reveal", "payment.approve", "passkey.approve"]) {
    await assert.rejects(
      uiHost.run(call(blocked, {}), new AbortController().signal),
      /not an action agents may run/,
      `${blocked} must stay refused`,
    )
  }
})

test("#456 with Settings open, an agent hears that a removal failed and never that it was done", async t => {
  const kernel = {
    id: "kernel-2" as KernelId,
    name: "Studio",
    connectivity: { state: "offline" },
    heartbeatAt: null,
    roomList: { state: "ready" },
    projects: [],
  } as unknown as OutlineKernel
  let refuse = true
  let started = 0
  let behind = 0
  let release = () => {}
  const remove = async () => {
    started += 1
    if (refuse) throw new Error("Cloud could not be reached")
    await new Promise<void>(resolve => { release = resolve })
  }
  const hostEl = document.body.appendChild(document.createElement("div"))
  const root = createRoot(hostEl)
  t.after(async () => { await act(async () => { root.unmount() }); hostEl.remove() })
  await act(async () => {
    root.render(
      <DataProvider store={createDataStore({ principal: "person-1", persistence: null })}>
        <SettingsKernelInventory kernels={[kernel]} remove={remove} />
      </DataProvider>,
    )
  })
  await settle()
  const context = {
    state: initialShellState(),
    outline: [kernel],
    currentKernel: kernel,
    navigator: { forgetKernel: async () => { behind += 1; return { changed: true } } },
    settingsCommand: (selector: string, command: Parameters<typeof sendSettingsCommand>[2]) => sendSettingsCommand(hostEl, selector, command),
  } as unknown as ShellUiContext
  const uiHost = makeHost(hostEl, context)
  const removeNow = () => uiHost.run(call("settings.kernel", { action: "remove", machine: "Studio", confirm: true }), new AbortController().signal)

  await act(async () => { await assert.rejects(removeNow(), /Could not remove Studio/, "a refused removal is reported as failed") })
  assert.equal(started, 1)
  await act(async () => {
    await assert.rejects(
      uiHost.run(call("settings.kernel", { action: "retry" }), new AbortController().signal),
      /Could not remove Studio/,
      "a second refusal is reported too",
    )
  })
  assert.equal(started, 2)

  refuse = false
  await act(async () => {
    const first = removeNow()
    await new Promise(resolve => setTimeout(resolve, 0))
    await assert.rejects(removeNow(), /Could not remove Studio/, "the same removal under way is not answered as done")
    release()
    assert.deepEqual(await first, { action: "remove", machine: "Studio", removed: true })
  })
  assert.equal(started, 3)
  assert.equal(behind, 0, "a removal the open list refused is not started again behind it")
})

test("row 3046: agent.wait_cancel accepts all:true through shell-ui-host and refuses empty input", async () => {
  const kernel = {
    id: "kernel-1" as KernelId,
    name: "Studio",
    connectivity: { state: "connected" },
    heartbeatAt: null,
    roomList: { state: "ready" },
    projects: [{
      id: "proj-1",
      name: "Work",
      rooms: [{
        room: { id: "room-1", title: "Alpha" },
        agents: [{ id: "agent-1", name: "Main" }],
      }],
    }],
  } as unknown as OutlineKernel
  const seen: unknown[] = []
  const state = initialShellState()
  const roomWin = {
    id: "win-1",
    kind: "room",
    kernel: "kernel-1",
    roomId: "room-1",
    title: "Alpha",
    tabs: [{ id: "tab-1", kind: "room", kernel: "kernel-1", roomId: "room-1", title: "Alpha" }],
    activeTabId: "tab-1",
  }
  const context = {
    state: {
      ...state,
      desks: [{ ...state.desks[0]!, windows: [roomWin] }],
    },
    outline: [kernel],
    currentKernel: kernel,
    change: () => {},
    agentPane: async (command: unknown) => {
      seen.push(command)
      return { ok: true, detail: { stopped: 3, skipped: 1 } }
    },
    root: () => document.body,
  } as unknown as ShellUiContext
  const uiHost = makeHost(document.body, context)

  const out = await uiHost.run(call("agent.wait_cancel", { room: "Alpha", all: true }), new AbortController().signal)
  assert.deepEqual(out, { window: "win-1", stopped: 3, skipped: 1 })
  assert.deepEqual(seen, [{ kind: "cancelWait", all: true }])

  await assert.rejects(
    uiHost.run(call("agent.wait_cancel", { room: "Alpha" }), new AbortController().signal),
    /Provide all: true, wake_id, or both task_id and started_at_ms/,
  )
})
