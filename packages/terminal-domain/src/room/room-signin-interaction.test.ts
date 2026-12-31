// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { readRoomInteraction } from "./room-state.js"

test("row 2989: readRoomInteraction parses protocol 1128 username metadata and explicit action strictly", () => {
  const baseWire = {
    surface: "card",
    card_type: "vault_secret_request",
    id: "secret-wire-1",
    agent_id: "agent-1",
    kind: "choice",
    level: "critical",
    title: "Sign in to GitHub",
    message: "Enter credentials.",
    requested_at_ms: 1000,
    choices: [{ id: "cancel", label: "Cancel", style: "danger" }],
    custom_choice: {
      id: "secret",
      label: "Password",
      input_kind: "secret",
      min_length: 1,
      username: {
        label: "Username",
        placeholder: "Username or email",
        value: "alex-demo",
        site_origin: "https://github.com",
        action: "sign_in",
      },
    },
  }

  const parsedSignIn = readRoomInteraction(baseWire)
  assert.deepEqual(parsedSignIn?.customChoice?.username, {
    label: "Username",
    placeholder: "Username or email",
    value: "alex-demo",
    siteOrigin: "https://github.com",
    action: "sign_in",
  })

  const parsedSave = readRoomInteraction({
    ...baseWire,
    custom_choice: {
      ...baseWire.custom_choice,
      username: { label: "Username", site_origin: "https://github.com", action: "save" },
    },
  })
  assert.equal(parsedSave?.customChoice?.username?.action, "save")

  const parsedOmitted = readRoomInteraction({
    ...baseWire,
    custom_choice: {
      ...baseWire.custom_choice,
      username: { label: "Username", site_origin: "https://github.com" },
    },
  })
  assert.equal(parsedOmitted?.customChoice?.username?.action, undefined)

  const parsedUnknown = readRoomInteraction({
    ...baseWire,
    custom_choice: {
      ...baseWire.custom_choice,
      username: { label: "Username", site_origin: "https://github.com", action: "other" },
    },
  })
  assert.equal(parsedUnknown?.customChoice?.username?.action, undefined)
})
