// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { ClientStorage } from "../platform/client-storage.js"
import type { KernelId } from "../platform/kernel-link.js"
import type { NewRoomOptions } from "./new-room-form.js"
import { newRoomPicksStoragePrefix, readNewRoomPicks, rememberCreatedRoom, rememberPromptPicks } from "./new-room-picks.js"

const id = (name: string) => name as KernelId
function memoryStorage(): ClientStorage {
  const values = new Map<string, string>()
  return { read: key => { const raw = values.get(key.name); return raw === undefined ? undefined : key.parse(raw) }, write: (key, value) => { values.set(key.name, key.serialize(value)); return { saved: true } } }
}

for (const display of ["headed", "headless"] as const) test(`New Room remembers a new ${display} slice and never re-invites collaborators`, () => {
  const storage = memoryStorage()
  const options = { alias: "one", provider: "codex", accountProfile: "account", model: "gpt-0-demo", effort: "low", mode: "build", permission: "required", workspaceId: "/work", project: { kind: "default" }, worktree: { kind: "new" }, slice: { kind: "new", display }, collaborators: [{ id: "someone" }] } as unknown as NewRoomOptions
  rememberCreatedRoom(storage, "person", id("kernel"), options)
  const picks = readNewRoomPicks(storage, "person").picks
  assert.equal(picks?.slice, `new-${display}`)
  assert.equal(picks?.worktree, "create-new-worktree")
  assert.equal(picks?.collaborators, undefined)
})

test("settings picked in the Prompt bar keep the placement of the same kernel and drop that of the kernel they replace", () => {
  const storage = memoryStorage()
  rememberCreatedRoom(storage, "person", id("a"), { provider: "codex", accountProfile: "one", model: "gpt-0-example", mode: "plan", permission: "required", workspaceId: "/a", project: { kind: "existing", project_id: "p" }, worktree: { kind: "existing", path: "/a" } } as unknown as NewRoomOptions)
  rememberPromptPicks(storage, "person", id("a"), { provider: "codex", account: "two" })
  const same = readNewRoomPicks(storage, "person").picks
  assert.equal(same?.project, "existing:p", "the same kernel keeps what the line does not set")
  assert.equal(same?.account, "two")
  rememberPromptPicks(storage, "person", id("b"), { provider: "claude-p", account: "three" })
  const saved = readNewRoomPicks(storage, "person")
  assert.equal(saved.on, "b", "the picks belong to the machine they were made on")
  assert.deepEqual(saved.picks, { provider: "claude-p", account: "three" }, "another kernel starts without the first one's Project, workspace, worktree and slice")
})

test("the picks are kept per person and name the machine they were made on, never the one a New Room starts on", () => {
  const storage = memoryStorage()
  rememberPromptPicks(storage, "person", id("a"), { provider: "codex" })
  assert.deepEqual(readNewRoomPicks(storage, "person"), { on: "a", picks: { provider: "codex" } })
  assert.deepEqual(readNewRoomPicks(storage, "other"), { on: null })
  assert.ok(newRoomPicksStoragePrefix.startsWith("chariox.os.v1.new-room-picks."), "its own key: the retired launch cache keys are deleted at startup")
})
