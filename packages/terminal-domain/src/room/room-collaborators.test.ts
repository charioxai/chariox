// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { recordedSessionStateReply } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import type { KernelLink } from "../platform/kernel-link.js"
import { readRoomCollaborators } from "./room-collaborators.js"

test("Room collaborators come from the scoped kernel session and exclude its owner", async () => {
  const link = { send: async (request: unknown) => {
    assert.deepEqual(request, { GetSessionState: { session_id: "room" } })
    return recordedSessionStateReply({ session: { id: "room", owner_user_id: "owner", members: [{ user_id: "owner" }, { user_id: "teammate", display_name: "Teammate" }] } })
  } } as unknown as KernelLink
  assert.deepEqual(await readRoomCollaborators(link, "room"), ["Teammate"])
})

test("a different Room cannot supply the flyout's collaborators", async () => {
  const link = { send: async () => recordedSessionStateReply({ session: { id: "other", members: [{ user_id: "stranger" }] } }) } as unknown as KernelLink
  await assert.rejects(readRoomCollaborators(link, "room"), /did not return this Room/)
})
