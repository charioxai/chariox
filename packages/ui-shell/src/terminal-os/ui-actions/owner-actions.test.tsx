// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row #456: agents may sign a device in and out of Cloud, delete a Room, and remove a machine through the page's UI actions.
import "../test-dom.js"
import { createStore, type KernelId, type OutlineKernel, type OutlineRoom } from "@chariox/terminal-domain"
import { initialShellState } from "@chariox/terminal-os-model"
import { localUiAccount } from "@chariox/ui-web-platform/local-ui-account"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"

import { CloudAccount } from "../settings-cloud-account.js"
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
    async request() { const next = answers.shift(); if (next instanceof Error) throw next; return next },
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
    async request() { const next = signedInAnswers.shift(); if (next instanceof Error) throw next; return next },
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
