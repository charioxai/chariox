import assert from "node:assert/strict"
import test from "node:test"

import type { AgentInstance } from "./cli-types.js"
import { parseSlashCommand } from "./commands.js"
import {
  handleCredentialSlashCommand,
  handleExtensionSlashCommand,
  handleMcpSlashCommand,
  VAULT_FOLDED_PASSPHRASE_HINT,
  type CapabilityCommandHandlerDeps,
} from "./capability-command-handlers.js"

test("App bindings use the existing slash grant path without a second remote confirmation", async () => {
  const harness = capabilityHarness(agent({ remote: true }))
  await handleExtensionSlashCommand(harness.deps, parseSlashCommand("/extension grant app agent-1 installed") as Extract<ReturnType<typeof parseSlashCommand>, { kind: "extension" }>)
  await handleExtensionSlashCommand(harness.deps, parseSlashCommand("/extension grant app agent-1 installed --credential secret") as Extract<ReturnType<typeof parseSlashCommand>, { kind: "extension" }>)
  assert.deepEqual(harness.grants, ["app:agent-1:installed"])
  assert.deepEqual(harness.notices, [])
  assert.deepEqual(harness.footers, ["info:bound App installed to agent-1", "error:App bindings take only an installation ID"])
})

test("extension slash command grants an explicit home-proxy grant at once and says where it runs", async () => {
  const remote = agent({ remote: true })
  const harness = capabilityHarness(remote)

  await handleExtensionSlashCommand(harness.deps, parseSlashCommand("/extension grant script agent-1 lookup --env py") as Extract<ReturnType<typeof parseSlashCommand>, { kind: "extension" }>)
  await handleExtensionSlashCommand(harness.deps, parseSlashCommand("/extension grant script agent-1 lookup --env py --confirm-home-proxy") as Extract<ReturnType<typeof parseSlashCommand>, { kind: "extension" }>)

  assert.deepEqual(harness.grants, ["script:agent-1:lookup:py", "script:agent-1:lookup:py"])
  assert.equal(harness.notices.length, 1)
  assert.match(harness.notices[0] ?? "", /script lookup is exposed to remote agent agent-1; home keeps credentials local/)
  assert.deepEqual(harness.footers, ["info:granted script lookup to agent-1", "info:granted script lookup to agent-1"])
})

test("MP-08 MP-10 MP-11 extension slash command rejects retired skill grants", async () => {
  const remote = agent({ remote: true })
  const harness = capabilityHarness(remote)

  await handleExtensionSlashCommand(harness.deps, parseSlashCommand("/extension grant skill agent-1 qa") as Extract<ReturnType<typeof parseSlashCommand>, { kind: "extension" }>)

  assert.deepEqual(harness.grants, [])
  assert.deepEqual(harness.notices, [])
  assert.deepEqual(harness.footers, ["error:extension kind must be mcp, script, connector, or app"])
})

test("extension slash command renders remote sync status, retry, and audit counts", async () => {
  const remote = agent({
    remote: true,
    extension_grants: [{ kind: "script", name: "lookup", environment: "py" }],
    remote_extension_manifest_sync: {
      state: "failed",
      manifest_hash: "abcdef1234567890",
      last_error: "worker offline",
      pending_revoke: true,
    },
  })
  const retried = agent({
    remote: true,
    extension_grants: [{ kind: "script", name: "lookup", environment: "py" }],
    remote_extension_manifest_sync: {
      state: "synced",
      manifest_hash: "fedcba9876543210",
      pending_revoke: false,
    },
  })
  const auditEvents = [{
    kind: "home_extension.invoke.denied",
    timestamp_ms: 1780000000000,
    payload: {
      status: "denied",
      agent_ref: "agent-1",
      worker_machine_id: "machine-1",
      tool: { kind: "script", name: "lookup", tool_name: "lookup", safety: "read" },
      error: "worker mismatch",
    },
  }]
  const harness = capabilityHarness(remote, { auditEvents, retriedAgent: retried })

  await handleExtensionSlashCommand(harness.deps, parseSlashCommand("/extension sync-status agent-1") as Extract<ReturnType<typeof parseSlashCommand>, { kind: "extension" }>)
  await handleExtensionSlashCommand(harness.deps, parseSlashCommand("/extension sync-retry agent-1") as Extract<ReturnType<typeof parseSlashCommand>, { kind: "extension" }>)
  await handleExtensionSlashCommand(harness.deps, parseSlashCommand("/extension audit agent-1 --limit 1") as Extract<ReturnType<typeof parseSlashCommand>, { kind: "extension" }>)

  assert.equal(harness.syncRetries, 1)
  assert.deepEqual(harness.auditRequests, [{ agentRef: "agent-1", limit: 1 }])
  assert.match(harness.notices[0] ?? "", /agent-1 remote extension sync: failed, pending revoke, worker offline/)
  assert.match(harness.notices[0] ?? "", /manifest hash: abcdef1234567890/)
  assert.match(harness.notices[0] ?? "", /revoke state: pending worker acknowledgement/)
  assert.match(harness.notices[0] ?? "", /next: keep the home revoke in place; run \/extension sync-status agent-1; run \/machine kernels machine-1 if the revoke stays pending; use \/extension sync-retry agent-1 after the worker reconnects/)
  assert.match(harness.notices[1] ?? "", /agent-1 remote extension sync: synced/)
  assert.match(harness.notices[1] ?? "", /manifest hash: fedcba9876543210/)
  assert.match(harness.notices[2] ?? "", /home_extension\.invoke\.denied lookup denied/)
  assert.match(harness.notices[2] ?? "", /boundary: home grants, validates, and executes; worker receives projected tools only; credentials stay home/)
  assert.match(harness.notices[2] ?? "", /tool: script:lookup as=lookup safety=read/)
  assert.match(harness.notices[2] ?? "", /error: worker mismatch/)
  assert.deepEqual(harness.footers, [
    "info:showing remote extension sync for agent-1",
    "info:retried remote extension sync for agent-1",
    "info:home extension audit for agent-1: 1 event",
  ])
})

test("extension slash command reports empty home extension audit accurately", async () => {
  const remote = agent({ remote: true })
  const harness = capabilityHarness(remote, { auditEvents: [] })

  await handleExtensionSlashCommand(harness.deps, parseSlashCommand("/extension audit agent-1") as Extract<ReturnType<typeof parseSlashCommand>, { kind: "extension" }>)

  assert.deepEqual(harness.notices, ["no home extension audit events"])
  assert.deepEqual(harness.footers, ["info:home extension audit for agent-1: 0 events"])
})

test("mcp slash command grants home-proxy shorthand grants at once", async () => {
  const remote = agent({ remote: true })
  const harness = capabilityHarness(remote)

  await handleMcpSlashCommand(harness.deps, parseSlashCommand("/mcp grant agent-1 filesystem") as Extract<ReturnType<typeof parseSlashCommand>, { kind: "mcp" }>)

  assert.equal(harness.grants.length, 1)
  assert.match(harness.notices[0] ?? "", /mcp filesystem is exposed to remote agent agent-1/)
})

test("a rejected vault passphrase adds the one-line recovery hint and still fails", async () => {
  const command = parseSlashCommand("/credential vault manage") as Extract<ReturnType<typeof parseSlashCommand>, { kind: "credential" }>
  for (const message of [
    "failed to unlock Chariox vault; passphrase may be incorrect or the vault is corrupted",
    "the current Chariox vault passphrase is incorrect; the passphrase is unchanged",
  ]) {
    const harness = capabilityHarness(agent())
    harness.deps.manageCredentialVault = async () => { throw new Error(message) }
    await assert.rejects(handleCredentialSlashCommand(harness.deps, command), { message })
    assert.deepEqual(harness.notices, [VAULT_FOLDED_PASSPHRASE_HINT])
  }
  const cancelled = capabilityHarness(agent())
  cancelled.deps.manageCredentialVault = async () => { throw new Error("Chariox vault unlock was cancelled") }
  await assert.rejects(handleCredentialSlashCommand(cancelled.deps, command))
  assert.deepEqual(cancelled.notices, [])
  assert.match(VAULT_FOLDED_PASSPHRASE_HINT, /lower case and without spaces.*Change passphrase/)
})

test("credential vault unlock reads the passphrase hidden and sends it with no session", async () => {
  const command = parseSlashCommand("/credential vault unlock") as Extract<ReturnType<typeof parseSlashCommand>, { kind: "credential" }>
  const harness = capabilityHarness(agent())
  const prompts: string[] = []
  const sent: unknown[] = []
  harness.deps.readSecret = async (prompt) => { prompts.push(prompt); return "correct horse" }
  harness.deps.unlockCredentialVault = async (passphrase, duration) => { sent.push([passphrase, duration]); return { action: "unlocked", status: { unlocked: true } } }
  await handleCredentialSlashCommand(harness.deps, command)
  assert.deepEqual(prompts, ["Vault passphrase: "])
  assert.deepEqual(sent, [["correct horse", undefined]], "no length given: the kernel preselects")
  await handleCredentialSlashCommand(harness.deps, parseSlashCommand("/credential vault unlock 2h") as Extract<ReturnType<typeof parseSlashCommand>, { kind: "credential" }>)
  assert.deepEqual(sent[1], ["correct horse", { kind: "minutes", minutes: 120 }])
  // parseVaultUnlockDurationArgument reads `start` as unlock-at-kernel-start, so it is sent too.
  await handleCredentialSlashCommand(harness.deps, parseSlashCommand("/credential vault unlock start") as Extract<ReturnType<typeof parseSlashCommand>, { kind: "credential" }>)
  assert.deepEqual(sent[2], ["correct horse", { kind: "unlock_at_kernel_start" }])
  await handleCredentialSlashCommand(harness.deps, parseSlashCommand("/credential vault unlock forever") as Extract<ReturnType<typeof parseSlashCommand>, { kind: "credential" }>)
  assert.equal(sent.length, 3, "a length that is not understood sends nothing")
  assert.deepEqual(harness.footers, ["info:vault unlocked", "info:vault unlocked", "info:vault unlocked", 'error:unknown unlock length "forever". Use once, kernel, start, or a length such as 30m or 2h.'])
  assert.deepEqual(harness.notices, [])

  const toggle = capabilityHarness(agent())
  const toggled: boolean[] = []
  toggle.deps.setCredentialVaultUnlockAtStart = async (enabled) => { toggled.push(enabled); return { unlocked: true, unlock_at_start: enabled } }
  await handleCredentialSlashCommand(toggle.deps, parseSlashCommand("/credential vault unlock-at-start on") as Extract<ReturnType<typeof parseSlashCommand>, { kind: "credential" }>)
  await handleCredentialSlashCommand(toggle.deps, parseSlashCommand("/credential vault unlock-at-start off") as Extract<ReturnType<typeof parseSlashCommand>, { kind: "credential" }>)
  assert.deepEqual(toggled, [true, false])
  assert.deepEqual(toggle.footers, ["info:vault unlock at kernel start enabled", "info:vault unlock at kernel start disabled"])

  const empty = capabilityHarness(agent())
  empty.deps.readSecret = async () => ""
  empty.deps.unlockCredentialVault = async () => { throw new Error("must not be sent") }
  await handleCredentialSlashCommand(empty.deps, command)
  assert.deepEqual(empty.footers, ["error:the Vault passphrase must not be empty"])

  const wrong = capabilityHarness(agent())
  wrong.deps.readSecret = async () => "nope"
  wrong.deps.unlockCredentialVault = async () => { throw new Error("That is not the Vault passphrase. Try again.") }
  await assert.rejects(handleCredentialSlashCommand(wrong.deps, command), { message: "That is not the Vault passphrase. Try again." })
})

test("credential vault create confirms hidden input before creating without a session", async () => {
  const harness = capabilityHarness(agent()), prompts: string[] = [], sent: string[] = []
  const deps = { ...harness.deps, createCredentialVault: async (passphrase: string) => { sent.push(passphrase); return { action: "created", status: { unlocked: true } } } }
  deps.readSecret = async prompt => { prompts.push(prompt); return "Chosen Passphrase 🔑" }
  const command = parseSlashCommand("/credential vault create") as Extract<ReturnType<typeof parseSlashCommand>, { kind: "credential" }>
  await handleCredentialSlashCommand(deps, command)
  assert.deepEqual(prompts, ["New Vault passphrase: ", "Confirm Vault passphrase: "])
  assert.deepEqual(sent, ["Chosen Passphrase 🔑"])
  assert.deepEqual(harness.footers, ["info:vault created"])
  assert.deepEqual(harness.notices, [])
})

test("credential vault status describes a fresh Vault without prompting", async () => {
  const harness = capabilityHarness(agent())
  harness.deps.getCredentialVaultStatus = async () => ({ unlocked: false, awaiting_passphrase: true })
  harness.deps.readSecret = async () => { throw Error("must not prompt") }
  await handleCredentialSlashCommand(harness.deps, parseSlashCommand("/credential vault status") as Extract<ReturnType<typeof parseSlashCommand>, { kind: "credential" }>)
  assert.deepEqual(harness.footers, ["info:vault needs a passphrase; run /credential vault create"])
})

test("a vault passphrase change reports its own outcome", async () => {
  const harness = capabilityHarness(agent())
  harness.deps.manageCredentialVault = async () => ({ action: "passphrase_changed", status: { unlocked: true } })
  await handleCredentialSlashCommand(harness.deps, parseSlashCommand("/credential vault manage") as Extract<ReturnType<typeof parseSlashCommand>, { kind: "credential" }>)
  assert.deepEqual(harness.footers, ["info:vault passphrase changed"])
})

for (const kind of ["app", "mcp", "script"]) {
  test(`extension ${kind} footer uses the agent alias`, async () => {
    const harness = capabilityHarness(agent({ agent_ref: "a1b2c3d4", alias: "agent-2" }))
    await handleExtensionSlashCommand(harness.deps,
      parseSlashCommand(`/extension grant ${kind} a1b2c3d4 lookup${kind === "script" ? " --env py" : ""}`) as Extract<ReturnType<typeof parseSlashCommand>, { kind: "extension" }>)
    assert.deepEqual(harness.footers, [`info:${kind === "app" ? "bound App" : `granted ${kind === "mcp" ? "MCP" : kind}`} lookup to agent-2`])
  })
}

function capabilityHarness(agent: AgentInstance, options: {
  readonly auditEvents?: Record<string, unknown>[]
  readonly retriedAgent?: AgentInstance
} = {}) {
  const notices: string[] = []
  const footers: string[] = []
  const grants: string[] = []
  const auditRequests: Array<{ agentRef: string; limit: number | null | undefined }> = []
  let syncRetries = 0
  const deps: CapabilityCommandHandlerDeps = {
    grantAgentApp: async (agentRef, name) => { grants.push(`app:${agentRef}:${name}`); return agent },
    appendNotice: (message) => notices.push(message),
    flashFooter: (message, tone) => footers.push(`${tone}:${message}`),
    resolveSessionAgent: (reference) => reference === agent.agent_ref || reference === agent.id
      ? { agent, error: null }
      : { agent: null, error: `agent '${reference}' not found` },
    grantAgentMcp: async (agentRef, name) => {
      grants.push(`mcp:${agentRef}:${name}`)
      return agent
    },
    grantAgentScript: async (agentRef, name, environment) => {
      grants.push(`script:${agentRef}:${name}:${environment}`)
      return agent
    },
    syncRemoteExtensionManifest: async () => {
      syncRetries += 1
      return options.retriedAgent ?? agent
    },
    listHomeExtensionAudit: async (agentRef, limit) => {
      auditRequests.push({ agentRef, limit })
      return options.auditEvents ?? []
    },
  }
  return { auditRequests, deps, footers, grants, notices, get syncRetries() { return syncRetries } }
}

function agent(options: Partial<AgentInstance> & { readonly remote?: boolean } = {}): AgentInstance {
  const { remote, ...overrides } = options
  return {
    id: "agent-1",
    agent_ref: "agent-1",
    session_id: "session-1",
    alias: null,
    provider: "opencode",
    model: "default",
    worktree_id: "/repo",
    remote_execution: remote ? {
      worker_kernel_id: "worker-1",
      worker_machine_id: "machine-1",
      execution_lease_id: "lease-1",
      leased_agent_id: "leased-agent-1",
    } : null,
    extension_grants: [],
    remote_extension_manifest_sync: null,
    state: "Idle",
    is_processing: false,
    grid_row: 0,
    grid_col: 0,
    grid_row_span: 1,
    grid_col_span: 1,
    created_at_ms: 0,
    last_activity_at_ms: 0,
    ...overrides,
  }
}
