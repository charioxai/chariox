// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { compactLocalDateTime } from "../clock-time.js"
import { providerAccountCapacity, providerAccountCapacityResetLabel } from "./account-options.js"
import { readCatalogReply } from "./launch-data.js"
import {
  formatBackendProviderLabel,
  isBackendProviderId,
  modelIdForBackend,
  providerCatalogBackendOptions,
  providerCatalogItemBelongsToBackend,
  providerCatalogModelOptions,
  providerFamilyId,
  providerFamilyName,
  providerRank,
  registeredProviders,
  type ProviderCatalog,
} from "./provider-catalog.js"
import { recordedKernelReply, registerRecordedKernelProviders } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import { kernelAccessRequester, kernelAccessRequesterHarnessLabel, kernelAccessRequesterLabels } from "../passkeys/kernel-access-requester.js"
import { providerAccountProviders } from "../provider-accounts/accounts.js"
import { providerLoginMethodOptions, providerLoginVaultOrigin } from "../provider-accounts/enrollment.js"
import { providerName } from "../provider-accounts/copy-wording.js"
import { providerFamily, providerLabel } from "../skills/skills-references.js"
import { providerUsageView, type NamedUsageAccount } from "../usage-view.js"
import type { KernelId } from "../platform/kernel-link.js"

const strippedModelPrefixes = (): string[] =>
  registeredProviders()
    .filter((provider) => !provider.hosts_third_party_models)
    .flatMap((provider) => [provider.id, ...provider.backends.map((backend) => backend.id)].map((id) => `${id}/`))

const fifthCatalog = (): ProviderCatalog => ({
  connected: ["codex", "fifth", "fifth-batch", "opencode"],
  default: { fifth: "fifth-1" },
  all: [
    {
      id: "codex",
      name: "Codex",
      models: { "gpt-0-demo": { id: "gpt-0-demo", name: "GPT-0 Demo", status: "ready", variants: { high: {} } } },
    },
    {
      id: "fifth",
      name: "Fifth",
      models: { "fifth-1": { id: "fifth-1", name: "Fifth 1", status: "ready", variants: { high: {} } } },
    },
    {
      id: "fifth-batch",
      name: "Fifth Batch",
      models: { "fifth-1": { id: "fifth-1", name: "Fifth 1", status: "ready", variants: { high: {} } } },
    },
    {
      id: "opencode",
      name: "OpenCode",
      models: { "deepseek-v4": { id: "deepseek-v4", name: "DeepSeek V4", status: "ready", variants: { high: {} } } },
    },
  ],
})

const usageAccount = (provider: string): NamedUsageAccount => ({
  kernelId: "k1" as KernelId,
  kernelName: "Main",
  provider,
  profile_id: "default",
  account_id: `${provider}-default`,
  auth_state: "authenticated",
  services: [],
  label: "Default",
  usage: { availability: "ok", meters: [], observed_at_ms: 1_700_000_000_000 },
})

test("a fifth provider sent in a kernel catalog snapshot reaches every web consumer with no other edit", (t) => {
  registerRecordedKernelProviders()
  t.after(registerRecordedKernelProviders)

  const catalog = fifthCatalog()

  // Before the kernel advertises `fifth`, no consumer knows it.
  assert.equal(providerAccountProviders().some((entry) => entry.id === "fifth"), false)
  assert.equal(providerFamilyName("fifth"), "fifth")
  assert.equal(providerFamilyName("fifth-cli"), "fifth-cli")
  assert.equal(providerFamilyId("fifth-cli"), null)
  assert.equal(providerRank("fifth"), Number.MAX_SAFE_INTEGER)
  assert.equal(strippedModelPrefixes().includes("fifth/"), false)
  assert.equal(strippedModelPrefixes().includes("fifth-cli/"), false)
  assert.equal(providerCatalogBackendOptions(catalog).includes("fifth-cli"), false)
  assert.equal(isBackendProviderId("fifth-cli"), false)

  // A kernel catalog snapshot adds `fifth` in `provider_commands`.
  const snapshotReply = recordedKernelReply("client-catalog-snapshot")
  Object.assign(snapshotReply.ClientCatalogSnapshot.snapshot, {
    revisions: {
      provider_accounts: "rev-1",
      provider_catalog: "rev-1",
      provider_commands: "rev-2",
      terminal_commands: "rev-1",
    },
    provider_commands: {
      ...recordedKernelReply("provider-command-catalogs").ProviderCommandCatalogs.catalogs,
      fifth: {
        provider: "fifth",
        display_name: "Fifth",
        backends: [
          { id: "fifth-cli", label: "Fifth CLI" },
          { id: "fifth-batch", label: "Fifth Batch" },
        ],
        hosts_third_party_models: false,
        login_methods: [
          { value: "fifth_api_key", label: "Fifth API key", vault_origin: "https://fifth.example" },
          { value: "fifth_token", label: "Fifth token", only_when_preferred: true },
        ],
        reports_usage_meters: false,
        source: "shipped",
        discovery: "none",
        commands: [],
      },
    },
    provider_catalog: catalog,
    provider_accounts: [],
  })
  const reply = readCatalogReply(snapshotReply, null)
  assert.ok(reply, "snapshot reply parses")

  // 1. Accounts editor provider list.
  assert.deepEqual(
    providerAccountProviders(),
    [
      { id: "antigravity", label: "Antigravity" },
      { id: "claude", label: "Claude" },
      { id: "codex", label: "Codex" },
      { id: "fifth", label: "Fifth" },
      { id: "opencode", label: "OpenCode" },
    ],
  )

  // 2. Provider labels (shared across accounts, copy wording, skills, and usage views).
  assert.equal(providerFamilyName("fifth"), "Fifth")
  assert.equal(providerFamilyName("fifth-cli"), "Fifth")
  assert.equal(providerFamilyName("fifth-batch"), "Fifth")
  assert.equal(providerName("fifth"), "Fifth")
  assert.equal(providerLabel("fifth"), "Fifth")
  assert.equal(formatBackendProviderLabel("fifth"), "Fifth CLI")
  assert.equal(formatBackendProviderLabel("fifth-cli"), "Fifth CLI")
  assert.equal(formatBackendProviderLabel("fifth-batch"), "Fifth Batch")

  // 3. Usage legend rank and usage view grouping.
  assert.ok(providerRank("codex") < providerRank("fifth"))
  assert.ok(providerRank("fifth") < providerRank("opencode"))
  assert.ok(providerRank("opencode") < providerRank("unregistered"))
  const rankedUsage = [...providerUsageView([
    usageAccount("opencode"),
    usageAccount("unregistered"),
    usageAccount("fifth"),
    usageAccount("codex"),
  ])].sort((left, right) => providerRank(left.provider) - providerRank(right.provider))
  assert.deepEqual(
    rankedUsage.map((group) => ({ provider: group.provider, label: group.label })),
    [
      { provider: "codex", label: "Codex" },
      { provider: "fifth", label: "Fifth" },
      { provider: "opencode", label: "OpenCode" },
      { provider: "unregistered", label: "unregistered" },
    ],
  )
  assert.equal(rankedUsage.find((group) => group.provider === "fifth")!.accounts[0]!.status, "Login saved")
  assert.deepEqual(providerLoginMethodOptions("fifth"), [{ value: "fifth_api_key", label: "Fifth API key" }])
  assert.deepEqual(providerLoginMethodOptions("fifth", "fifth_token").map((option) => option.value), ["fifth_token", "fifth_api_key"])
  assert.equal(providerLoginVaultOrigin("fifth", "fifth_api_key"), "https://fifth.example")
  assert.equal(providerLoginVaultOrigin("fifth", "fifth_token"), null)

  // 4. Room flyout provider name (reads providerFamilyName on the agent's backend id) and family mapping.
  assert.equal(providerFamilyName("fifth-cli"), "Fifth")
  assert.equal(providerFamilyId("fifth-cli"), "fifth")
  assert.equal(providerFamily("fifth-cli"), "fifth")

  // 5. Model-display prefixes (apps/web/src/ui/model-display.ts strips prefixes for !hosts_third_party_models entries)
  // and backend model normalization.
  const prefixes = strippedModelPrefixes()
  assert.equal(prefixes.includes("fifth/"), true)
  assert.equal(prefixes.includes("fifth-cli/"), true)
  assert.equal(prefixes.includes("fifth-batch/"), true)
  assert.equal(prefixes.includes("opencode/"), false)
  assert.equal(modelIdForBackend("fifth-cli/fifth-1", "fifth"), "fifth-1")
  assert.equal(modelIdForBackend("fifth-cli/fifth-1", "fifth-cli"), "fifth-1")
  assert.equal(modelIdForBackend("fifth-batch/fifth-1", "fifth-batch"), "fifth-1")
  assert.equal(modelIdForBackend("opencode/deepseek-v4", "opencode"), "opencode/deepseek-v4")

  // 6. Launch catalog pickers and isolation from OpenCode's third-party model host.
  assert.deepEqual(providerCatalogBackendOptions(reply.catalog), ["codex", "fifth-cli", "fifth-batch", "opencode"])
  assert.equal(isBackendProviderId("fifth-cli"), true)
  assert.equal(isBackendProviderId("fifth-batch"), true)
  assert.equal(providerCatalogItemBelongsToBackend("fifth", "fifth-cli"), true)
  assert.equal(providerCatalogItemBelongsToBackend("fifth", "opencode"), false)
  assert.deepEqual(
    providerCatalogModelOptions(reply.catalog, "fifth-cli").map((option) => option.id),
    ["fifth/fifth-1"],
  )

  // 7. Kernel access requester validation and labels use the kernel provider registry for a 5th provider.
  const fifthRequester = kernelAccessRequester({
    executable: "/usr/local/bin/fifth",
    pid: 91,
    process_start_id: "303",
    process_exec_version: 1,
    provider_harness: "fifth",
  })
  assert.ok(fifthRequester, "kernelAccessRequester accepts a 5th provider harness id")
  assert.equal(fifthRequester.provider_harness, "fifth")
  assert.equal(kernelAccessRequesterLabels(fifthRequester)[0], "Requester: Fifth · PID 91")
  assert.equal(kernelAccessRequesterHarnessLabel("fifth", "External process"), "Fifth")
  assert.equal(kernelAccessRequesterHarnessLabel(null, "External process"), "External process")
  assert.equal(
    kernelAccessRequester({
      executable: "/usr/local/bin/fifth",
      pid: 91,
      process_start_id: "303",
      process_exec_version: 1,
      provider_harness: "bad harness!\n",
    }),
    undefined,
    "kernelAccessRequester rejects malformed provider_harness values",
  )

  // 8. Account capacity and recovery apply first-party credit fallback to a 5th provider.
  const nowMs = 1_700_000_000_000
  const fifthAccount = {
    owner_user_id: "owner",
    provider: "fifth",
    profile_id: "default",
    label: "Fifth Default",
    origin: "default" as const,
    is_default: true,
    auth_state: "authenticated" as const,
    materializations: [],
    usage: {
      availability: "available" as const,
      source: "test",
      meters: [
        {
          meter_id: "weekly",
          label: "Weekly",
          kind: "rolling_limit" as const,
          scope: "plan" as const,
          state: "exhausted" as const,
          resets_at_ms: nowMs + 3_600_000,
          observed_at_ms: nowMs,
        },
        {
          meter_id: "credits",
          label: "Credits",
          kind: "credit_balance" as const,
          scope: "account" as const,
          state: "healthy" as const,
          observed_at_ms: nowMs,
        },
      ],
    },
  }
  assert.deepEqual(providerAccountCapacity(fifthAccount, nowMs), {
    state: "warning",
    detail: "usage allowance exhausted · credits available",
  })
  const fifthAllExhausted = {
    ...fifthAccount,
    usage: {
      ...fifthAccount.usage,
      meters: [
        fifthAccount.usage.meters[0]!,
        { ...fifthAccount.usage.meters[1]!, state: "exhausted" as const, resets_at_ms: nowMs + 600_000 },
      ],
    },
  }
  assert.deepEqual(providerAccountCapacity(fifthAllExhausted, nowMs), {
    state: "exhausted",
    detail: "usage allowance and credits exhausted",
  })
  assert.equal(
    providerAccountCapacityResetLabel(fifthAllExhausted, nowMs),
    `resets ${compactLocalDateTime(nowMs + 600_000)}`,
  )
})
