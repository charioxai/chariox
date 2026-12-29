import assert from "node:assert/strict"
import test from "node:test"
import type { RelayKernelPresence, RelayStatus } from "./kernel-types.js"
import { notificationKernelLabels } from "./notification-kernel-labels.js"
import { handoffReasonLabel, type HandoffReason } from "./owner-handoff.js"
import { formatRelayStatus, remoteKernelReadiness } from "./shell-remote-format.js"
import { executeWorkflowNotificationTrigger } from "./shell-workflow-notification-command.js"

test("formatRelayStatus guards out-of-range next_retry_at_ms and remoteKernelReadiness uses own provider_accounts", () => {
  const status = {
    configured: true,
    connected: false,
    relay_url: "wss://relay.example.test",
    relay_token_configured: true,
    daemon_id: "k1",
    machine_id: "m1",
    registration_refused: {
      reason: "token expired",
      next_step: "re-link",
      next_retry_at_ms: 1e16,
    },
  } as unknown as RelayStatus
  const formatted = formatRelayStatus(status)
  assert.match(formatted, /This machine could not connect to Chariox/)
  assert.doesNotMatch(formatted, /Next retry at/)

  const kernelWithProtoAccounts = Object.assign(
    Object.create({ provider_accounts: [] }),
    {
      kernel_id: "k1",
      machine_id: "m1",
      accepting_remote_leases: true,
      available_providers: ["codex"],
    },
  ) as RelayKernelPresence
  assert.equal(remoteKernelReadiness(kernelWithProtoAccounts), "ready")
})

test("notificationKernelLabels falls back on blank own alias and continues past a failing remote machine", async () => {
  const client = {
    async send(req: Record<string, unknown>) {
      if ("RelayStatus" in req) {
        return { RelayStatus: { status: { daemon_id: "k-own", machine_id: "m-own", machine_alias: "   " } } }
      }
      if ("ListRemoteMachines" in req) {
        return {
          RemoteMachinesListed: {
            machines: [
              { machine_id: "m-bad", display_name: "Bad", presence: "online", kernel_count: 1 },
              { machine_id: "m-ok", display_name: "GoodMac", presence: "online", kernel_count: 1 },
            ],
          },
        }
      }
      if ("ListRemoteMachineKernels" in req) {
        if (JSON.stringify(req).includes("m-bad")) throw new Error("timeout")
        return { RemoteMachineKernelsListed: { kernels: [{ kernel_id: "k-remote" }] } }
      }
      return {}
    },
  }
  const labels = await notificationKernelLabels(client, new Set(["k-own", "k-remote"]))
  assert.equal(labels.get("k-own"), "m-own")
  assert.equal(labels.get("k-remote"), "GoodMac")
})

test("executeWorkflowNotificationTrigger guards missing publication lists and handoffReasonLabel guards prototype keys", async () => {
  const result = await executeWorkflowNotificationTrigger(
    ["attach", "src-1"],
    { sessionId: "sess-1", workflowId: "wf-1" } as Parameters<typeof executeWorkflowNotificationTrigger>[1],
    {
      client: {
        async send(req: Record<string, unknown>) {
          if ("ListWorkflowNotifications" in req) {
            return {
              WorkflowNotifications: {
                sources: [{ source_id: "src-1", display_name: "Done", kernel_id: "k1", available: true }],
              },
            }
          }
          if ("ListWorkflowPublications" in req) return {}
          return {}
        },
      },
    },
  )
  assert.equal(result.ok, false)
  assert.match(result.message ?? "", /select a workflow/)

  assert.equal(handoffReasonLabel("toString" as HandoffReason), "Your authorization is required")
  assert.equal(handoffReasonLabel("human_verification"), "A human verification is required")
})
