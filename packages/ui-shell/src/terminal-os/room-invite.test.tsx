// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { cleanup, render, screen } from "@testing-library/react"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { RoomInvite } from "./room-invite.js"

test.afterEach(cleanup)

test("Full guest right explains that guests use the owner's accounts", () => {
  const navigator = { prompts: { inviteLink: async () => "https://chariox.test/invite" } } as unknown as Navigator
  render(<RoomInvite navigator={navigator} kernelId={"k1" as KernelId} roomId="room-1" title="Work" close={() => {}} />)
  const radios = screen.getAllByRole("radio")
  assert.deepEqual(
    radios.map(radio => radio.querySelector("span")?.textContent),
    ["Private", "Transparent", "Full"],
  )
  assert.deepEqual(
    radios.map(radio => radio.querySelector("span:nth-child(2)")?.textContent),
    [
      "They get their own agents here and cannot see yours.",
      "They can watch your agents work; only you send prompts.",
      "They can watch and prompt your agents using your accounts, like you.",
    ],
  )
})
