// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { bannerContent } from "./notification-banner-state.js"
import type { InboxEntry } from "./data/use-person-inbox.js"

test("row 1079: machine card on kernel-access board names Chariox and not an external agent", () => {
  const entry = {
    key: "k1:bluetooth-pair-1",
    kernel: { id: "k1", name: "ns3042610" },
    card: {
      kind: "needs_you",
      id: "bluetooth-pair-1",
      roomId: "kernel-access",
      origin: { kind: "chariox", label: "Chariox", appId: null, appName: null, agentId: null, agentName: null, roomTitle: null, itemTarget: null },
      interaction: {
        id: "bluetooth-pair-1",
        kind: "decision",
        cardType: "card_action",
        title: "Pair Drill Phone?",
        message: "Check that Drill Phone shows 004321.",
        askerName: "",
        requestedAtMs: 1_700_000_000_000,
        choices: [],
      },
    },
  } as unknown as InboxEntry

  const content = bannerContent(entry)
  assert.equal(content.senderLabel, "Chariox")
  assert.equal(content.originLabel, "Chariox · ns3042610")
  assert.equal(content.title, "Pair Drill Phone?")
  assert.equal(content.preview, "Check that Drill Phone shows 004321.")
})
