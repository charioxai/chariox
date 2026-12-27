// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { joinSessionInvite } from "./join-session-invite.js"

const kernelId = "kernel-1" as KernelId

test("joinSessionInvite sends JoinSessionInvite preserving navigator binding and returns alias", async () => {
  const calls: { self: unknown; kernel: KernelId; request: Record<string, unknown> }[] = []
  const navigator = {
    tag: "nav",
    async requestKernel(this: unknown, kernel: KernelId, request: Record<string, unknown>) {
      calls.push({ self: this, kernel, request })
      return { SessionInviteJoined: { session: { id: "room-42", alias: "Design review" } } }
    },
  } as unknown as Pick<Navigator, "requestKernel">

  const alias = await joinSessionInvite(navigator, kernelId, "room-42", { userId: "user-7", localToken: "tok-9" })
  assert.equal(alias, "Design review")
  assert.equal(calls.length, 1)
  assert.equal(calls[0]?.self, navigator)
  assert.equal(calls[0]?.kernel, kernelId)
  assert.deepEqual(calls[0]?.request, { JoinSessionInvite: { invite_token: "tok-9", user_id: "user-7" } })
})

test("joinSessionInvite returns null when alias is omitted", async () => {
  const navigator = {
    async requestKernel() {
      return { SessionInviteJoined: { session: { id: "room-42" } } }
    },
  } as unknown as Pick<Navigator, "requestKernel">

  const alias = await joinSessionInvite(navigator, kernelId, "room-42", { userId: "user-7", localToken: "tok-9" })
  assert.equal(alias, null)
})

test("joinSessionInvite rejects replies for another or missing Room", async () => {
  const mismatch = {
    async requestKernel() {
      return { SessionInviteJoined: { session: { id: "other-room", alias: "Wrong" } } }
    },
  } as unknown as Pick<Navigator, "requestKernel">
  await assert.rejects(
    joinSessionInvite(mismatch, kernelId, "room-42", { userId: "user-7", localToken: "tok-9" }),
    /The machine did not join this invite\./,
  )

  const empty = {
    async requestKernel() {
      return {}
    },
  } as unknown as Pick<Navigator, "requestKernel">
  await assert.rejects(
    joinSessionInvite(empty, kernelId, "room-42", { userId: "user-7", localToken: "tok-9" }),
    /The machine did not join this invite\./,
  )
})
