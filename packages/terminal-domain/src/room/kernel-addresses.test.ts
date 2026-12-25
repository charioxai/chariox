// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import {
  addressAudienceLabel,
  fetchKernelAddresses,
  kernelAddressesResource,
  readKernelAddressesFromSessions,
  setKernelAddressEnabled,
} from "./kernel-addresses.js"
import type { Navigator } from "../navigator/navigator.js"

const k1 = "k1" as Parameters<Navigator["requestKernel"]>[0]

test("row 1998: extracts HTTP addresses across all Rooms, classifies audience, excludes workflow triggers and strips keys", () => {
  const sessions = [
    {
      id: "room-b",
      alias: "Ops",
      agents: [{ id: "a2", alias: "triage" }],
      agent_triggers: [
        {
          id: "t-public",
          agent_id: "a2",
          enabled: true,
          open_to_everybody: true,
          public_url: "https://chariox.example/agent-triggers/dep-1/",
          source: {
            kind: "http",
            route: "/hook",
            methods: ["POST"],
            port: 32001,
            ingress_id: "SECRET-KEY-PUBLIC",
          },
        },
        {
          id: "t-sched",
          agent_id: "a2",
          enabled: true,
          source: { kind: "schedule", trigger: { kind: "cron", expression: "* * * * *" } },
        },
        {
          id: "t-wf",
          agent_id: "a2",
          enabled: true,
          responsible_for: "wf-1",
          source: { kind: "http", route: "/wf", methods: ["POST"], port: 32002, ingress_id: "SECRET-WF" },
        },
      ],
    },
    {
      id: "room-a",
      alias: "Build",
      agents: [{ id: "a1", alias: "builder" }],
      agent_triggers: [
        {
          id: "t-local",
          agent_id: "a1",
          enabled: false,
          source: { kind: "http", route: "/", methods: ["GET", "POST"], port: 32003, ingress_id: "SECRET-LOCAL" },
        },
        {
          id: "t-closed-public",
          agent_id: "a1",
          enabled: true,
          open_to_everybody: false,
          public_url: "https://chariox.example/agent-triggers/dep-2/",
          source: {
            kind: "http",
            route: "/ci",
            methods: ["POST"],
            port: 32004,
            ingress_id: "SECRET-HOSTED-KEY",
          },
        },
      ],
    },
  ]

  const list = readKernelAddressesFromSessions(sessions)
  assert.deepEqual(list, [
    {
      id: "t-local",
      sessionId: "room-a",
      roomName: "Build",
      agentId: "a1",
      agentName: "builder",
      route: "/",
      methods: ["GET", "POST"],
      enabled: false,
      audience: "local",
    },
    {
      id: "t-closed-public",
      sessionId: "room-a",
      roomName: "Build",
      agentId: "a1",
      agentName: "builder",
      route: "/ci",
      methods: ["POST"],
      enabled: true,
      audience: "local",
    },
    {
      id: "t-public",
      sessionId: "room-b",
      roomName: "Ops",
      agentId: "a2",
      agentName: "triage",
      route: "/hook",
      methods: ["POST"],
      enabled: true,
      audience: "everybody",
    },
  ])
  assert.equal(addressAudienceLabel("local"), "This computer only")
  assert.equal(addressAudienceLabel("everybody"), "Everybody")
  assert.ok(!JSON.stringify(list).includes("SECRET-"), "secret keys must never enter address rows")
  assert.deepEqual(kernelAddressesResource.sanitize(list), list)
})

test("row 1998: fetchKernelAddresses sends ListSessions: null and setKernelAddressEnabled returns confirmed enabled state", async () => {
  const sent: unknown[] = []
  const navigator = {
    async requestKernel(_kernelId: Parameters<Navigator["requestKernel"]>[0], request: Record<string, unknown>) {
      sent.push(request)
      if ("ListSessions" in request) {
        assert.equal(request.ListSessions, null, "ListSessions unit struct must serialize as null")
        return {
          SessionsListed: {
            sessions: [{
              id: "r1",
              alias: "Desk",
              agents: [{ id: "a1", alias: "helper" }],
              agent_triggers: [{ id: "t1", agent_id: "a1", enabled: true, source: { kind: "http", route: "/", methods: ["POST"], port: 32010, ingress_id: "k" } }],
            }],
          },
        }
      }
      if ("UpdateAgentTrigger" in request) {
        const enabled = (request.UpdateAgentTrigger as { enabled: boolean }).enabled
        return enabled ? { AgentTriggerUpdated: { trigger: { id: "t1", enabled: true } } } : { Error: "refused" }
      }
      throw new Error("unexpected")
    },
  }
  const rows = await fetchKernelAddresses(navigator, k1)
  assert.equal(rows.length, 1)
  assert.equal(rows[0]!.agentName, "helper")
  assert.deepEqual(await setKernelAddressEnabled(navigator, k1, "r1", "t1", true), { changed: true, enabled: true })
  const refused = await setKernelAddressEnabled(navigator, k1, "r1", "t1", false)
  assert.equal(refused.changed, false)
  assert.deepEqual(sent[0], { ListSessions: null })
  assert.deepEqual(sent[1], { UpdateAgentTrigger: { session_id: "r1", trigger_id: "t1", enabled: true } })
})
