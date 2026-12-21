import assert from "node:assert/strict"
import test from "node:test"
import { TERMINAL_LINK_OPEN_HINT } from "./external-url.js"
import { formatWaitingRoomMenuRow as formatMenuRow } from "./waiting-room-menu-row.js"

import {
  waitingRoomRemoteKernelCanDelete as canDeleteRemoteKernel,
  waitingRoomRemoteKernelIsAttachable as isRemoteKernelAttachable,
  waitingRoomRemoteKernels as remoteKernels,
  waitingRoomRemoteMachineCanDelete as canDeleteRemoteMachine,
  waitingRoomRemoteRows as buildRemoteRows,
} from "./waiting-room-remote-rows.js"

test("room list remote rows render relay status and cloud notices", () => {
  const rows = buildRemoteRows(
    { focus: "relay", machineIndex: 0, remoteKernelIndex: 0 },
    {
      cloudNotice: "Opening Cloud.\nurl=https://cloud.example",
      relay: { configured: true, connected: false, relay_url: "wss://relay.example" },
    },
    24,
  )

  assert.equal(rows.find((row) => row.id === "relay-header")?.value, "connecting wss://relay.example")
  assert.equal(rows.find((row) => row.id === "relay-configure")?.focused, true)
  assert.equal(rows.find((row) => row.id === "cloud-notice:0")?.value, "Opening Cloud.")
  assert.equal(rows.find((row) => row.id === "cloud-notice:1")?.value, "url=https://cloud.example")
  assert.equal(rows.find((row) => row.id === "machines-none")?.value, "waiting for relay connection")
})

test("room list remote rows render machine and kernel inventory", () => {
  const remote = {
    relay: { configured: true, connected: true, relay_url: "wss://relay.example" },
    machines: [{
      machine_id: "machine-1",
      machine_alias: "builder",
      display_name: "Builder",
      trust_status: "approved" as const,
      online: true,
      pending: false,
      kernel_count: 1,
      available_providers: ["codex"],
    }, {
      machine_id: "machine-2",
      display_name: "Cold",
      trust_status: "pending" as const,
      online: true,
      pending: true,
      kernel_count: 0,
      available_providers: [],
    }],
    kernels: [{
      kernel_id: "kernel-1",
      machine_id: "machine-1",
      machine_alias: "builder",
      relay_alias: "builder-kernel",
      accepting_remote_leases: true,
      leased_agent_count: 0,
      local_session_count: 1,
      available_providers: ["codex", "opencode"],
    }, {
      kernel_id: "kernel-2",
      machine_id: "machine-2",
      machine_alias: "cold",
      relay_alias: "cold-kernel",
      accepting_remote_leases: false,
      leased_agent_count: 0,
      local_session_count: 0,
      available_providers: [],
    }],
  }

  const rows = buildRemoteRows(
    { focus: "remote-kernel", machineIndex: 0, remoteKernelIndex: 0 },
    remote,
    24,
  )

  assert.equal(rows.find((row) => row.id === "machines-header")?.value, "2 online (1 pending)")
  assert.equal(rows.find((row) => row.id === "machine:machine-1")?.title, "builder")
  assert.equal(rows.find((row) => row.id === "machine:machine-1")?.value, "1 kernel codex · ready=1/1 leased=0")
  assert.equal(rows.find((row) => row.id === "machine:machine-2")?.title, "Cold (pending)")
  assert.equal(rows.find((row) => row.id === "machine:machine-2")?.value, "0 kernels no providers · next: approve machine-2")
  assert.equal(rows.find((row) => row.id === "remote-kernel:kernel-1")?.title, "builder-kernel @ builder")
  assert.equal(rows.find((row) => row.id === "remote-kernel:kernel-1")?.value, "ready codex,opencode")
  assert.equal(rows.find((row) => row.id === "remote-kernel:kernel-1")?.focused, true)
  assert.equal(rows.find((row) => row.id === "remote-kernel:kernel-2")?.value, "blocked no providers · next: run /machine kernels machine-2; enable remote access on cold-kernel or choose another kernel")
})

test("room list remote rows warn when machine kernels reject leases", () => {
  const rows = buildRemoteRows(
    { focus: "machine", machineIndex: 0, remoteKernelIndex: 0 },
    {
      relay: { configured: true, connected: true },
      machines: [{
        machine_id: "machine-1",
        display_name: "Worker",
        trust_status: "approved" as const,
        online: true,
        pending: false,
        kernel_count: 1,
        available_providers: ["codex"],
      }],
      kernels: [{
        kernel_id: "kernel-1",
        machine_id: "machine-1",
        accepting_remote_leases: false,
        leased_agent_count: 0,
        local_session_count: 0,
        available_providers: ["codex"],
      }],
    },
    24,
  )

  assert.equal(rows.find((row) => row.id === "machine:machine-1")?.value, "1 kernel codex · ready=0/1 blocked=1 leased=0 · next: run /machine kernels machine-1; enable remote access on kernel-1 or choose another kernel")
})

test("room list remote rows distinguish provider and unknown readiness", () => {
  const rows = buildRemoteRows(
    { focus: "remote-kernel", machineIndex: 0, remoteKernelIndex: 0 },
    {
      relay: { configured: true, connected: true },
      machines: [{
        machine_id: "machine-1",
        display_name: "Worker",
        trust_status: "approved" as const,
        online: true,
        pending: false,
        kernel_count: 2,
        available_providers: [],
      }],
      kernels: [{
        kernel_id: "kernel-provider",
        machine_id: "machine-1",
        relay_alias: "provider-kernel",
        accepting_remote_leases: true,
        available_providers: [],
      }, {
        kernel_id: "kernel-unknown",
        machine_id: "machine-1",
        relay_alias: "unknown-kernel",
        available_providers: [],
      }],
    },
    24,
  )

  assert.equal(rows.find((row) => row.id === "machine:machine-1")?.value, "2 kernels no providers · ready=0/2 needs-provider=1 unknown=1 leased=0 · next: fix listed kernel readiness issues on Worker or choose another kernel")
  assert.equal(rows.find((row) => row.id === "remote-kernel:kernel-provider")?.value, "needs-provider no providers · next: run /machine kernels machine-1; configure provider CLIs on provider-kernel")
  assert.equal(rows.find((row) => row.id === "remote-kernel:kernel-unknown")?.value, "unknown no providers · next: run /machine kernels machine-1; refresh unknown-kernel readiness or reconnect that kernel before launching agents")
})

test("room list remote rows flag kernels with missing provider accounts", () => {
  const rows = buildRemoteRows(
    { focus: "remote-kernel", machineIndex: 0, remoteKernelIndex: 0 },
    {
      relay: { configured: true, connected: true },
      machines: [{
        machine_id: "machine-1",
        display_name: "Worker",
        trust_status: "approved" as const,
        online: true,
        pending: false,
        kernel_count: 1,
        available_providers: ["codex"],
      }],
      kernels: [{
        kernel_id: "kernel-account",
        machine_id: "machine-1",
        relay_alias: "account-kernel",
        accepting_remote_leases: true,
        available_providers: ["codex"],
        provider_accounts: [{ provider: "codex", state: "not_configured", alias: "daily" }],
      }],
    },
    24,
  )

  assert.equal(rows.find((row) => row.id === "machine:machine-1")?.value, "1 kernel codex · ready=0/1 needs-account=1 leased=0 · next: run /machine kernels machine-1; configure/import or refresh provider accounts on Worker")
  assert.equal(rows.find((row) => row.id === "remote-kernel:kernel-account")?.value, "needs-account codex · next: run /machine kernels machine-1; configure/import or refresh provider accounts on account-kernel")
})

test("room list remote helpers classify deletable and attachable inventory", () => {
  assert.deepEqual(remoteKernels({}), [])
  assert.equal(canDeleteRemoteMachine({
    machine_id: "machine-1",
    online: false,
    kernel_count: 1,
  }), true)
  assert.equal(isRemoteKernelAttachable({
    kernel_id: "kernel-1",
    machine_id: "machine-1",
    accepting_remote_leases: false,
  }), false)
  assert.equal(isRemoteKernelAttachable({
    kernel_id: "kernel-1",
    machine_id: "machine-1",
    accepting_remote_leases: true,
    available_providers: ["codex"],
    provider_accounts: [{ provider: "codex", state: "not_configured" }],
  }), false)
  assert.equal(isRemoteKernelAttachable({
    kernel_id: "kernel-1",
    machine_id: "machine-1",
    accepting_remote_leases: true,
    available_providers: ["codex"],
    provider_accounts: [{ provider: "codex", state: "authenticated" }],
  }), true)
  assert.equal(canDeleteRemoteKernel({
    kernel_id: "kernel-1",
    machine_id: "machine-1",
    accepting_remote_leases: false,
    leased_agent_count: 0,
    local_session_count: 0,
  }), true)
})

// MP-08 / MP-11: The real notice was clipped before its copy instruction.
test("Cloud link gestures remain visible in narrow room list rows", () => {
  const rows = buildRemoteRows({ focus: "relay", machineIndex: 0, remoteKernelIndex: 0 }, { cloudNotice: TERMINAL_LINK_OPEN_HINT }, 24)
  const visible = rows.filter(row => row.id.startsWith("cloud-notice:")).map(row => formatMenuRow(row, 80)).join("\n")
  assert.match(visible, /Cmd-click/)
  assert.match(visible, /Terminal\.app: Cmd-double-click/)
  assert.match(visible, /Cmd-C/)
  assert.doesNotMatch(visible, /\.\.\./)
})
