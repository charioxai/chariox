// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { AgentRef, KernelId, Navigator, NotificationSource } from "@chariox/terminal-domain"
import {
  askAgentTrigger,
  createAgentNotificationTrigger,
  createAgentTrigger,
  loadAgentNotificationSources,
} from "./agent-trigger-actions.js"

const agent: AgentRef = {
  kernelId: "kernel-1" as KernelId,
  sessionId: "room-1",
  agentId: "agent-1",
}

test("agent trigger actions preserve navigator binding and validate trigger creation replies", async () => {
  const seen: { self: unknown; kernel: KernelId; request: Record<string, unknown> }[] = []
  const navigator = {
    tag: "nav",
    async requestKernel(this: unknown, kernel: KernelId, request: Record<string, unknown>) {
      seen.push({ self: this, kernel, request })
      if ("ListWorkflowNotifications" in request) {
        return {
          WorkflowNotifications: {
            sources: [{
              source_id: "wf-1",
              kind: "workflow",
              display_name: "Daily brief",
              kernel_id: "kernel-1",
              session_id: "room-1",
              available: true,
            }],
          },
        }
      }
      if ("ListAppInstallations" in request) return { AppInstallationsListed: { installations: [], next_cursor: null } }
      if ("CreateAgentTrigger" in request) return { AgentTriggerCreated: { trigger: { id: "t1" } } }
      return { AgentVisitorAccessRead: { refused: null } }
    },
  } as unknown as Pick<Navigator, "requestKernel">

  const sources = await loadAgentNotificationSources(navigator, agent)
  assert.equal(sources.length, 1)
  assert.equal(sources[0]?.name, "Daily brief")

  await createAgentNotificationTrigger(navigator, agent, sources[0] as NotificationSource)
  const access = await askAgentTrigger(navigator, agent, { ReadAgentVisitorAccess: { session_id: "room-1", agent_id: "agent-1" } })
  assert.deepEqual(access, { AgentVisitorAccessRead: { refused: null } })
  await createAgentTrigger(navigator, agent, { CreateAgentTrigger: { session_id: "room-1", agent_id: "agent-1" } })

  assert.ok(seen.length >= 4)
  for (const call of seen) {
    assert.equal(call.self, navigator)
    assert.equal(call.kernel, agent.kernelId)
  }
})

test("agent trigger creation rejects unconfirmed machine replies", async () => {
  const navigator = {
    async requestKernel() {
      return {}
    },
  } as unknown as Pick<Navigator, "requestKernel">
  const source: NotificationSource = {
    id: "wf-1",
    source: { workflow: { source_id: "wf-1" } },
    kind: "workflow_exit",
    group: "Workflows",
    name: "Daily brief",
    kernelId: "kernel-1",
    roomId: "room-1",
    available: true,
  }

  await assert.rejects(
    createAgentNotificationTrigger(navigator, agent, source),
    /The machine did not create the notification trigger/,
  )
  await assert.rejects(
    createAgentTrigger(navigator, agent, { CreateAgentTrigger: { session_id: "room-1", agent_id: "agent-1" } }),
    /The machine did not create the trigger/,
  )
})
