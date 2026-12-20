// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import {
  accessModeChoices,
  accessModeConfig,
  accessModeLabel,
  accessModeOf,
  catalogModelOptions,
  formatServiceTierLabel,
  kernelEntrySupportsServiceTier,
  kernelSupportsServiceTier,
  launchCatalogScopeKey,
  profileChoices,
  providerModelChoices,
  readNewRoomPicks,
  rememberCreatedRoom,
  rememberPromptPicks,
  resolveNewRoom,
  serviceTierChoices,
  serviceTierMinimumProtocolVersion,
  updateAgentProfileRequest,
  type KernelId,
  type KernelLaunch,
  type ProviderCatalog,
} from "../index.js"
import { createRoom } from "../launch/create-room.js"
import type { ClientStorage } from "../platform/client-storage.js"
import type { KernelLink, KernelRequest } from "../platform/kernel-link.js"
import { registerRecordedKernelProviders } from "../kernel-wire/recorded-kernel-wire.fixture.js"

registerRecordedKernelProviders()

function memoryStorage(): ClientStorage {
  const map = new Map<string, string>()
  return {
    read: key => { const raw = map.get(key.name); return raw === undefined ? undefined : key.parse(raw) },
    write: (key, value) => { map.set(key.name, key.serialize(value)); return { saved: true } },
  }
}

const multiCatalog: ProviderCatalog = {
  connected: ["codex", "claude-p"],
  default: { codex: "gpt-0.2-example", "claude-p": "claude-opus-5-5" },
  all: [
    {
      id: "codex",
      name: "Codex",
      models: {
        "gpt-0.2-example": {
          id: "gpt-0.2-example",
          name: "GPT-0.2 Example",
          status: "active",
          variants: { low: {}, medium: {}, high: {}, xhigh: {} },
          service_tiers: [
            { id: "priority", name: "Fast", description: "2x speed, increased usage" },
            { id: "ultrafast", name: "Ultrafast", description: "Fastest available responses" },
          ],
          default_service_tier: "priority",
        },
        "gpt-0-demo": { id: "gpt-0-demo", name: "GPT-0 Demo", status: "active", variants: { low: {}, high: {} } },
      },
    },
    {
      id: "claude-p",
      name: "Claude -p",
      models: {
        "claude-opus-5-5": {
          id: "claude-opus-5-5",
          name: "Opus 5.5",
          status: "active",
          variants: { low: {}, high: {}, max: {} },
          service_tiers: [{ id: "fast", name: "Fast", description: "Faster responses" }],
        },
      },
    },
  ],
}

const launch: KernelLaunch = {
  catalog: { catalog: multiCatalog, accounts: null, revisions: null },
  defaults: { provider: "codex", model: "gpt-0.2-example", effort: "high" },
  projects: [],
  target: { workspace_id: "/repo", worktree_id: "/repo", directory: "/repo", repository_state: "ready" },
  worktrees: { workspaceId: "/repo", list: [{ path: "/repo", branch: "main", label: null, current: true }], empty: false },
}

test("providerModelChoices lists models across all connected providers with searchable metadata", () => {
  const choices = providerModelChoices(launch, { provider: "codex", accountProfile: "default", model: "gpt-0.2-example" })
  assert.deepEqual(
    choices.map(item => [item.provider, item.model, item.label]),
    [
      ["claude-p", "claude-opus-5-5", "Opus 5.5"],
      ["codex", "gpt-0-demo", "GPT-0 Demo"],
      ["codex", "gpt-0.2-example", "GPT-0.2 Example"],
    ],
  )
  assert.ok(choices[0]!.searchText.includes("claude") && choices[0]!.searchText.includes("opus"))
})

test("serviceTierChoices reads provider-advertised speed tiers for Codex and Claude models", () => {
  const codexTiers = serviceTierChoices(launch, { provider: "codex", model: "gpt-0.2-example" })
  assert.deepEqual(codexTiers.map(tier => [tier.id, tier.name]), [["priority", "Fast"], ["ultrafast", "Ultrafast"]])
  assert.equal(formatServiceTierLabel(codexTiers, "priority"), "Fast")
  assert.equal(formatServiceTierLabel(codexTiers, "ultrafast"), "Ultrafast")
  assert.equal(formatServiceTierLabel(codexTiers, ""), "Standard")

  const claudeTiers = serviceTierChoices(launch, { provider: "claude-p", model: "claude-opus-5-5" })
  assert.deepEqual(claudeTiers.map(tier => [tier.id, tier.name]), [["fast", "Fast"]])
  assert.equal(catalogModelOptions(multiCatalog, "codex").find(model => model.id === "codex/gpt-0.2-example")?.defaultServiceTier, "priority")
})

test("accessMode maps Plan / Ask / Full cleanly onto (mode, permission)", () => {
  assert.deepEqual(accessModeChoices.map(choice => [choice.value, choice.label]), [["plan", "Plan"], ["ask", "Ask"], ["yolo", "Full"]])
  assert.equal(accessModeOf("plan", "required"), "plan")
  assert.equal(accessModeOf("plan", "yolo"), "plan")
  assert.equal(accessModeOf("build", "required"), "ask")
  assert.equal(accessModeOf("build", "yolo"), "yolo")
  assert.deepEqual(accessModeConfig("plan"), { mode: "plan", permission: "required" })
  assert.deepEqual(accessModeConfig("ask"), { mode: "build", permission: "required" })
  assert.deepEqual(accessModeConfig("yolo"), { mode: "build", permission: "yolo" })
  assert.equal(accessModeLabel("yolo"), "Full")
})

test("service_tier wire fields are gated on kernel protocol >= 1017", async () => {
  assert.equal(kernelSupportsServiceTier(serviceTierMinimumProtocolVersion - 1), false)
  assert.equal(kernelSupportsServiceTier(serviceTierMinimumProtocolVersion), true)
  assert.deepEqual(
    updateAgentProfileRequest({ sessionId: "r", agentId: "a", serviceTier: "priority" }),
    { UpdateAgentProfile: { session_id: "r", agent_id: "a", provider: null, model: null, effort: null, clear_effort: false, service_tier: "priority" } },
  )
  assert.deepEqual(
    updateAgentProfileRequest({ sessionId: "r", agentId: "a", serviceTier: null, clearServiceTier: true }),
    { UpdateAgentProfile: { session_id: "r", agent_id: "a", provider: null, model: null, effort: null, clear_effort: false, service_tier: null, clear_service_tier: true } },
  )

  const form = resolveNewRoom({ kernelId: "k1" as KernelId, kernelName: "studio", launch, alias: "", picks: { serviceTier: "ultrafast" }, now: 0 })
  assert.equal(form.create.ready, true)
  if (!form.create.ready) return
  const options = form.create.options
  assert.equal(options.serviceTier, "ultrafast")

  const sent = async (protocol: number) => {
    const requests: KernelRequest[] = []
    const link = {
      kernelId: "k1" as KernelId,
      status: () => ({ state: "ready" as const, protocol }),
      send: async (request: KernelRequest) => {
        requests.push(request)
        return { SessionCreated: { session: { id: "r1" }, agent: { id: "a1" } } }
      },
    } as unknown as KernelLink
    await createRoom(link, options)
    return (requests[0] as { CreateSession: { agent_defaults?: Record<string, unknown> } }).CreateSession.agent_defaults
  }
  await assert.rejects(
    () => sent(1016),
    /needs an update before creating a Room with a speed tier/,
    "1016 kernels must reject an explicit New Room service_tier instead of silently dropping it",
  )
  assert.equal((await sent(1017))?.service_tier, "ultrafast", "1017+ kernels receive service_tier")
})

test("new-room-picks persists serviceTier across reloads before and after room creation", () => {
  const storage = memoryStorage()
  const kernel = "k1" as KernelId
  rememberPromptPicks(storage, "person-1", kernel, { provider: "codex", model: "codex/gpt-0.2-example", variant: "high", serviceTier: "priority" })
  assert.equal(readNewRoomPicks(storage, "person-1").picks?.serviceTier, "priority")

  const form = resolveNewRoom({ kernelId: kernel, kernelName: "studio", launch, alias: "", picks: { provider: "codex", model: "codex/gpt-0.2-example", variant: "high", serviceTier: "ultrafast" }, now: 0 })
  assert.equal(form.create.ready, true)
  if (!form.create.ready) return
  rememberCreatedRoom(storage, "person-1", kernel, form.create.options)
  assert.equal(readNewRoomPicks(storage, "person-1").picks?.serviceTier, "ultrafast")

  // Explicit "standard" survives form resolution and reload so New Room can override a provider profile's Fast default.
  rememberPromptPicks(storage, "person-1", kernel, { provider: "codex", model: "codex/gpt-0.2-example", variant: "high", serviceTier: "standard" })
  const restored = readNewRoomPicks(storage, "person-1").picks
  assert.equal(restored?.serviceTier, "standard")
  const standardForm = resolveNewRoom({ kernelId: kernel, kernelName: "studio", launch, alias: "", picks: restored ?? {}, now: 0 })
  assert.equal(standardForm.create.ready, true)
  if (!standardForm.create.ready) return
  assert.equal(standardForm.create.options.serviceTier, "standard")
  assert.equal(standardForm.create.options.followsKernelDefault, undefined)
})

test("providerModelChoices preserves a claude agent's account-scoped catalog when it differs from the base catalog", () => {
  const claudeWorkCatalog: ProviderCatalog = {
    connected: ["claude-p"],
    default: { "claude-p": "claude-account-only" },
    all: [{
      id: "claude-p",
      name: "Claude -p",
      models: {
        "claude-account-only": {
          id: "claude-account-only",
          name: "Claude Account Only",
          status: "active",
          variants: { high: {} },
          service_tiers: [{ id: "fast", name: "Fast", description: "Faster responses" }],
        },
      },
    }],
  }
  const scopedLaunch: KernelLaunch = {
    ...launch,
    accountCatalogs: {
      [launchCatalogScopeKey({ provider: "claude", account: "claude-work" })]: {
        catalog: claudeWorkCatalog,
        accounts: null,
        revisions: null,
      },
    },
  }
  const choices = providerModelChoices(scopedLaunch, { provider: "claude", accountProfile: "claude-work", model: "claude-account-only" })
  const claudeModels = choices.filter(item => item.provider === "claude-p").map(item => item.model)
  assert.deepEqual(claudeModels, ["claude-account-only"])
  const tiers = serviceTierChoices(scopedLaunch, { provider: "claude", accountProfile: "claude-work", model: "claude-account-only" })
  assert.deepEqual(tiers.map(t => t.id), ["fast"])
})

test("row 1055: providerModelChoices, profileChoices and New Room distinguish OpenCode services (OpenAI vs Zen vs Go)", () => {
  const m = (id: string, name: string) => ({ id, name, status: "active" as const, variants: { high: {} } })
  const openCodeCatalog: ProviderCatalog = {
    connected: ["codex", "openai", "opencode", "opencode-go"],
    default: { codex: "gpt-0.2-example", opencode: "gpt-5.4" },
    all: [
      { id: "codex", name: "Codex", models: { "gpt-0.2-example": m("gpt-0.2-example", "GPT-0.2 Example") } },
      { id: "openai", name: "OpenAI", models: { "gpt-5.4": m("gpt-5.4", "GPT-5.4") } },
      { id: "opencode", name: "OpenCode Zen", models: { "gpt-5.4": m("gpt-5.4", "GPT-5.4"), "claude-haiku-5-5": m("claude-haiku-5-5", "Claude Haiku 5.5") } },
      { id: "opencode-go", name: "OpenCode Go", models: { "gpt-5.4": m("gpt-5.4", "GPT-5.4"), "claude-haiku-5-5": m("claude-haiku-5-5", "Claude Haiku 5.5") } },
    ],
  }
  const openCodeLaunch: KernelLaunch = {
    ...launch,
    catalog: { catalog: openCodeCatalog, accounts: null, revisions: null },
  }
  const choices = providerModelChoices(openCodeLaunch, { provider: "opencode", accountProfile: "opencode-1", model: "opencode/gpt-5.4" })
  const gpt54 = choices.filter(item => item.label === "GPT-5.4")
  assert.deepEqual(
    gpt54.map(item => ({ model: item.model, serviceId: item.serviceId, serviceLabel: item.serviceLabel, groupKey: item.groupKey, groupLabel: item.groupLabel })),
    [
      { model: "openai/gpt-5.4", serviceId: "openai", serviceLabel: "OpenAI", groupKey: "opencode:openai", groupLabel: "OpenCode · OpenAI" },
      { model: "opencode-go/gpt-5.4", serviceId: "opencode-go", serviceLabel: "OpenCode Go", groupKey: "opencode:opencode-go", groupLabel: "OpenCode Go" },
      { model: "opencode/gpt-5.4", serviceId: "opencode", serviceLabel: "OpenCode Zen", groupKey: "opencode:opencode", groupLabel: "OpenCode Zen" },
    ],
  )
  assert.equal(gpt54.find(item => item.serviceId === "opencode")?.searchText.includes("openCode zen".toLowerCase()), true)
  assert.equal(gpt54.find(item => item.serviceId === "openai")?.searchText.includes("openai"), true)
  assert.equal(gpt54.find(item => item.serviceId === "opencode-go")?.searchText.includes("opencode go"), true)

  const codex = choices.find(item => item.provider === "codex")!
  assert.equal(codex.serviceId, undefined)
  assert.equal(codex.serviceLabel, undefined)
  assert.equal(codex.groupKey, "codex")
  assert.equal(codex.groupLabel, "Codex")

  // Flat dropdowns (profileChoices and New Room form) also disambiguate repeated names across services.
  const flatProfile = profileChoices(openCodeLaunch, { provider: "opencode", accountProfile: "opencode-1", worktree: "/repo", model: "opencode/gpt-5.4", effort: "high", mode: "build", permission: "required" }, "model")
  assert.deepEqual(
    flatProfile.filter(option => option.value.endsWith("/gpt-5.4")),
    [
      { value: "openai/gpt-5.4", label: "GPT-5.4 · OpenAI" },
      { value: "opencode-go/gpt-5.4", label: "GPT-5.4 · OpenCode Go" },
      { value: "opencode/gpt-5.4", label: "GPT-5.4 · OpenCode Zen" },
    ],
  )
  const form = resolveNewRoom({ kernelId: "k1" as KernelId, kernelName: "mac", launch: openCodeLaunch, alias: "", picks: { provider: "opencode" }, now: 0 })
  const modelRow = form.rows.find(row => row.key === "model")!
  assert.deepEqual(
    modelRow.options.filter(option => option.value.endsWith("/gpt-5.4")),
    [
      { value: "openai/gpt-5.4", label: "GPT-5.4 · OpenAI" },
      { value: "opencode-go/gpt-5.4", label: "GPT-5.4 · OpenCode Go" },
      { value: "opencode/gpt-5.4", label: "GPT-5.4 · OpenCode Zen" },
    ],
  )
})

test("kernelEntrySupportsServiceTier keeps Speed stable before connection while rejecting needs-update and connected pre-1017 kernels", () => {
  assert.equal(kernelEntrySupportsServiceTier(null), false)
  assert.equal(kernelEntrySupportsServiceTier(undefined), false)
  assert.equal(kernelEntrySupportsServiceTier({ connectivity: { state: "connected", protocol: 1016 } }), false)
  assert.equal(kernelEntrySupportsServiceTier({ connectivity: { state: "connected", protocol: 1017 } }), true)
  assert.equal(kernelEntrySupportsServiceTier({ connectivity: { state: "connected", protocol: null } }), false)
  assert.equal(kernelEntrySupportsServiceTier({ connectivity: { state: "needs-update", protocol: 1016 } }), false)
  for (const state of ["unknown", "connecting", "reconnecting", "offline", "unreachable", "access-expired"]) {
    assert.equal(kernelEntrySupportsServiceTier({ connectivity: { state } }), true, `state ${state} keeps Speed visible until protocol says otherwise`)
  }
})
