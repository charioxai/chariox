// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { roomSudoBanners } from "./room-sudo.js"
import type { RoomAgent } from "./room-state.js"

test("MP-08 sudo stripes carry only the kernel's finite window and exact revoke handle for this agent and Room", () => {
  const agents = [{ id: "a", banners: [] }] as unknown as readonly RoomAgent[]
  const row = { entry_id: "window", agent_id: "a", session_id: "r", expires_at_ms: 10000 }
  const result = roomSudoBanners(agents, { KernelAccessGrantsListed: { grants: [{ grant_id: "whole-kernel", expires_at_ms: 90000 }], sudo_turns: [row, { ...row, entry_id: "other-room", session_id: "other" }, { ...row, entry_id: "other-agent", agent_id: "b" }, { ...row, entry_id: "pending", expires_at_ms: null }] } }, "r")
  assert.deepEqual(result[0]?.banners, [{ id: "sudo:window", label: "/sudo", text: "Machine access for this task", revokeId: "window", expiresAtMs: 10000 }])
})
