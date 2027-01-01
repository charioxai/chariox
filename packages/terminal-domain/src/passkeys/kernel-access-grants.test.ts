// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { kernelAccessGrantsResource, parseKernelAccessGrants } from "./kernel-access-grants.js"

const grant = (holderPid: number) => ({
  grant_id: "laptop:access-1",
  owner_user_id: "local",
  holder_pid: holderPid,
  holder_executable: "codex on laptop",
  term: "until_holder_exits",
})
const listed = (holderPid: number) =>
  parseKernelAccessGrants({ KernelAccessGrantsListed: { grants: [grant(holderPid)], sudo_turns: [] } })

test("an agent that the owner accepted on another machine is listed, so that it can be taken back here", () => {
  const grants = listed(0)
  assert.deepEqual(grants.map(entry => [entry.grantId, entry.holderPid]), [["laptop:access-1", 0]])
  assert.deepEqual(kernelAccessGrantsResource.sanitize(grants), grants)
})

test("a program with an impossible process id is not listed", () => {
  assert.deepEqual(listed(-1), [])
})
