// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelLaunch } from "../navigator/launch-store.js"
import type { PromptAgentConfiguration } from "./prompt-service.js"
import { recordedKernelReply, registerRecordedKernelProviders, type RecordedKernelReply } from "../kernel-wire/recorded-kernel-wire.fixture.js"

registerRecordedKernelProviders()
const configuration = { accountProfile: "default", worktree: "", provider: "codex", model: "gpt-0-demo", effort: "low", mode: "build", permission: "yolo" } as const
const launch = (catalog: unknown): KernelLaunch => ({ target: null, defaults: null, projects: null, worktrees: null, catalog: { catalog: catalog as NonNullable<KernelLaunch["catalog"]>["catalog"], accounts: null, revisions: null } })
import { profileChoices } from "./profile-choices.js"
import { launchCatalogScopeKey, readCatalogReply } from "../launch/launch-data.js"

test("provider choices use the same connected backends as New Room", async () => {
  const data = launch({
    all: [{ id: "codex", name: "Codex", models: {} }, { id: "opencode-go", name: "OpenCode Go", models: {} }, { id: "anthropic", name: "Anthropic", models: {} }, { id: "claude", name: "Claude", models: {} }],
    connected: ["codex", "opencode-go", "claude"], default: {},
  })
  assert.deepEqual(await profileChoices(data, configuration, "provider"), [
    { value: "claude-p", label: "Claude" }, { value: "codex", label: "Codex" }, { value: "opencode", label: "OpenCode" },
  ])
})

test("model choices retain the kernel model id", async () => {
  const data = launch({ all: [{ id: "codex", models: { "gpt-0-demo": { id: "gpt-0-demo", name: "GPT-0 Demo" } } }], connected: ["codex"], default: {} })
  assert.deepEqual(await profileChoices(data, configuration, "model"), [{ value: "gpt-0-demo", label: "GPT-0 Demo" }])
})

test("OpenCode model and variant choices retain their catalog provider lane", async () => {
  const data = launch({
    all: [{ id: "opencode-go", models: { "glm-5.3-flash": { id: "glm-5.3-flash", name: "GLM 5.3 Flash", variants: { low: {}, high: {} } } } }],
    connected: ["opencode-go"], default: {},
  })
  const agent: PromptAgentConfiguration = { ...configuration, provider: "opencode", model: "opencode-go/glm-5.3-flash" }
  assert.deepEqual(await profileChoices(data, agent, "model"), [{ value: "opencode-go/glm-5.3-flash", label: "GLM 5.3 Flash" }])
  assert.deepEqual(await profileChoices(data, agent, "effort"), [{ value: "low", label: "low" }, { value: "high", label: "high" }])
})

test("worktrees are isolated by workspace and all choices are synchronous", () => {
  const data = { ...launch({ all: [], connected: [], default: {} }), workspaceWorktrees: {
    first: { workspaceId: "first", list: [{ path: "/first", label: "First branch", branch: "main", current: true }], empty: false },
    second: { workspaceId: "second", list: [{ path: "/second", label: "Second branch", branch: "main", current: true }], empty: false },
  } }
  assert.deepEqual(profileChoices(data, { ...configuration, workspaceId: "second" }, "worktree"), [{ value: "/second", label: "Second branch" }, { value: "create-new-worktree", label: "Create new worktree" }])
  const plain = { ...data, workspaceWorktrees: { notes: { workspaceId: "notes", list: [], empty: false } } }
  assert.deepEqual(profileChoices(plain, { ...configuration, workspaceId: "notes" }, "worktree"), [], "a directory that is not a repository has no worktrees to offer")
  assert.deepEqual(profileChoices(data, configuration, "permissions"), [{ value: "required", label: "Ask first" }, { value: "yolo", label: "Full access" }])
})

test("a provider menu uses the full catalog while models use the selected account and execution kernel", () => {
  const data = launch({ all: [{ id: "codex", models: {} }, { id: "claude", models: {} }], connected: ["codex", "claude"], default: {} })
  const account = { catalog: { all: [{ id: "codex", name: "Codex", models: { personal: { id: "personal", name: "Personal", status: "active" } } }], connected: ["codex"], default: {} }, accounts: [], revisions: null }
  const worker = { ...account, catalog: { ...account.catalog, all: [{ id: "codex", name: "Codex", models: { remote: { id: "remote", name: "Remote", status: "active" } } }] } }
  const catalogs = { ...data, accountCatalogs: { '["codex","default"]': account, '["codex","default","worker"]': worker } }
  assert.deepEqual(profileChoices(catalogs, configuration, "provider").map(choice => choice.value), ["claude-p", "codex"])
  assert.deepEqual(profileChoices(catalogs, configuration, "model").map(choice => choice.value), ["personal"])
  assert.deepEqual(profileChoices(catalogs, { ...configuration, workerKernelId: "worker" }, "model").map(choice => choice.value), ["remote"])
})

test("row 1149: OpenCode Room account choices keep service labels consistent with New Room", () => {
  const dual = {
    owner_user_id: "owner",
    provider: "opencode",
    profile_id: "opencode-1",
    label: "opencode-1",
    origin: "chariox_created" as const,
    is_default: true,
    auth_state: "authenticated" as const,
    services: [
      { service_id: "opencode", label: "OpenCode Zen", auth_state: "authenticated" as const, credential_type: "api_key" as const },
      { service_id: "opencode-go", label: "OpenCode Go", auth_state: "authenticated" as const, credential_type: "api_key" as const },
    ],
  }
  const zenOnly = {
    owner_user_id: "owner",
    provider: "opencode",
    profile_id: "zen-only",
    label: "zen-only",
    origin: "chariox_created" as const,
    is_default: false,
    auth_state: "authenticated" as const,
    services: [
      { service_id: "opencode", label: "OpenCode Zen", auth_state: "authenticated" as const, credential_type: "api_key" as const },
    ],
  }
  const data: KernelLaunch = {
    target: null,
    defaults: null,
    projects: null,
    worktrees: null,
    catalog: {
      catalog: {
        all: [
          { id: "opencode", name: "OpenCode", models: { "gpt-5.4": { id: "gpt-5.4", name: "GPT-5.4", status: "active" } } },
          { id: "opencode-go", name: "OpenCode Go", models: { "glm-5.3-flash": { id: "glm-5.3-flash", name: "GLM 5.3 Flash", status: "active" } } },
        ],
        connected: ["opencode", "opencode-go"],
        default: { opencode: "gpt-5.4", "opencode-go": "glm-5.3-flash" },
      },
      accounts: [dual, zenOnly],
      revisions: null,
    },
  }
  const zenAgent: PromptAgentConfiguration = { ...configuration, provider: "opencode", accountProfile: "opencode-1", model: "opencode/gpt-5.4" }
  assert.deepEqual(profileChoices(data, zenAgent, "account"), [
    { value: "opencode-1", label: "opencode-1 · OpenCode Zen" },
    { value: "zen-only", label: "zen-only · OpenCode Zen" },
  ])
  const goAgent: PromptAgentConfiguration = { ...configuration, provider: "opencode", accountProfile: "opencode-1", model: "opencode-go/glm-5.3-flash" }
  assert.deepEqual(profileChoices(data, goAgent, "account"), [
    { value: "opencode-1", label: "opencode-1 · OpenCode Go" },
    { value: "zen-only", label: "zen-only · OpenCode Go · sign in" },
  ])
})

test("each profile offers only its models and the selected model's variants, with no default item", () => {
  const catalog = (id: string, variants: string[]) => launch({
    all: [{ id: "codex", models: { [id]: { id, name: id, status: "active", variants: Object.fromEntries(variants.map(key => [key, {}])) } } }],
    connected: ["codex"], default: {},
  }).catalog!
  const data = {
    ...launch(null),
    catalog: catalog("base", []),
    accountCatalogs: {
      '["codex","first"]': catalog("primary", ["low", "high"]),
      '["codex","second"]': catalog("secondary", ["medium"]),
    },
  }
  for (const [accountProfile, model, efforts] of [["first", "primary", ["low", "high"]], ["second", "secondary", ["medium"]]] as const) {
    const agent = { ...configuration, accountProfile, model }
    assert.deepEqual(profileChoices(data, agent, "model").map(choice => choice.value), [model])
    assert.deepEqual(profileChoices(data, { ...agent, model: "" }, "model").map(choice => choice.value), [model])
    assert.deepEqual(profileChoices(data, agent, "effort").map(choice => choice.value), efforts)
    for (const field of ["provider", "account", "model", "effort"] as const) {
      assert.ok(profileChoices(data, agent, field).every(choice => !/\bdefault\b/i.test(choice.label)))
    }
  }
})

// The owner's Room, as a kernel with two Codex accounts that offer different models sends it (recorded by chariox
// apps/kernel/tests/client_wire.rs in o#2949): both agents are bound explicitly to a Codex profile and the kernel
// stores a concrete model for each.
const defaultAccount = "<codex-profile-id>", linkedAccount = "<codex-secondary-profile-id>"
const accountsLaunch = (): KernelLaunch => {
  const read = (name: RecordedKernelReply) => readCatalogReply(recordedKernelReply(name), null)
  const scope = (account: string) => launchCatalogScopeKey({ provider: "codex", account })
  return { ...launch(null), catalog: read("client-catalog-snapshot-two-codex-accounts"), accountCatalogs: { [scope(defaultAccount)]: read("client-catalog-snapshot-codex-default-account")!, [scope(linkedAccount)]: read("client-catalog-snapshot-codex-linked-account")! } }
}
const accountAgent = (extra: Partial<PromptAgentConfiguration>): PromptAgentConfiguration => ({ ...configuration, accountProfile: defaultAccount, model: "", effort: "", ...extra })

test("a Variant menu offers only the model's own variants, never a default entry", () => {
  const data = accountsLaunch()
  assert.deepEqual(profileChoices(data, accountAgent({ model: "gpt-6.1-sol", effort: "high" }), "effort").map(choice => choice.value), ["low", "medium", "high", "xhigh", "max", "ultra"])
  assert.deepEqual(profileChoices(data, accountAgent({ model: "gpt-6-luna", effort: "low" }), "effort").map(choice => choice.value), ["low", "medium", "high", "xhigh", "max"])
})

test("no picker lists a default entry", () => {
  const data = accountsLaunch()
  for (const field of ["provider", "account", "model", "effort"] as const) {
    const labels = profileChoices(data, accountAgent({ model: "gpt-6-luna", effort: "low" }), field).map(choice => `${choice.value} ${choice.label}`.toLowerCase())
    assert.ok(!labels.some(label => /(^|\s)default(\s|$)/.test(label)), `${field} lists a default entry: ${labels.join(", ")}`)
  }
})

test("each account offers the models its own catalog lists, for an agent with or without a model", () => {
  const data = accountsLaunch()
  for (const model of ["gpt-6.1-sol", "gpt-6-luna"]) {
    assert.equal(profileChoices(data, accountAgent({ model }), "model").length, 8, "the default account lists all of its Codex models")
    assert.deepEqual(profileChoices(data, accountAgent({ model, accountProfile: linkedAccount }), "model").map(choice => choice.value), ["gpt-5.6-luna", "gpt-5.6-terra", "gpt-6-luna"])
  }
})
