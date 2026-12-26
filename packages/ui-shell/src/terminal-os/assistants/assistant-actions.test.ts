// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { clearProviderRegistry, createStore, registeredProviders, setProviderRegistry, type KernelId, type KernelLaunch, type LaunchState, type PersonAssistantRow, type ProviderAccountProfile } from "@chariox/terminal-domain"
import type { EnsureDefaultAssistantInput } from "../prompt-bar.js"
import { NO_MODEL_AVAILABLE_MESSAGE, resolveAndEnsureDefaultAssistant, waitForAssistantLaunch } from "./assistant-actions.js"

const previousRegistry = registeredProviders()
test.before(() => {
  clearProviderRegistry()
  setProviderRegistry([
    { id: "claude", display_name: "Claude", backends: [{ id: "claude-p", label: "Claude" }], hosts_third_party_models: false },
    { id: "antigravity", display_name: "Antigravity", backends: [{ id: "antigravity", label: "Antigravity" }], hosts_third_party_models: false },
    { id: "opencode", display_name: "OpenCode", backends: [{ id: "opencode", label: "OpenCode" }], hosts_third_party_models: true },
  ])
})
test.after(() => {
  clearProviderRegistry()
  setProviderRegistry(previousRegistry)
})

const account = (provider: string, profile_id: string, auth_state: ProviderAccountProfile["auth_state"]) =>
  ({ owner_user_id: "u", provider, profile_id, label: profile_id, origin: "default", is_default: true, auth_state }) as ProviderAccountProfile
const accounts = [account("claude", "claude-1", "not_configured"), account("antigravity", "copy-8f89775e", "authenticated")]
// The catalog reply that left out the signed-in Antigravity: the phone's New Room rows fell back to Claude and its signed-out claude-1.
const launch = { defaults: { provider: null, model: null, effort: null }, catalog: { catalog: { all: [], default: {}, connected: ["claude-p"] }, accounts, revisions: null } } as unknown as KernelLaunch
const fallbackRows = [{ key: "provider", value: "claude-p" }, { key: "account", value: "claude-1" }, { key: "model", value: "claude-haiku-5-5" }]

const ensureWith = (picks: { readonly provider?: string; readonly account?: string }) => {
  const ensured: EnsureDefaultAssistantInput[] = [], refused: string[] = []
  const done = resolveAndEnsureDefaultAssistant({
    machineId: "k1" as KernelId, launch, formRows: fallbackRows, picks,
    ensure: async draft => { ensured.push(draft); return { kernel_id: "k1" } as PersonAssistantRow },
    refuse: reason => { refused.push(reason) },
  })
  return { done, ensured, refused }
}

test("tracker#387 the default Assistant never starts on a signed-out account nobody chose, and says why", async () => {
  const { done, ensured, refused } = ensureWith({})
  assert.equal(await done, null)
  assert.deepEqual(ensured, [], "no Assistant Room is created on claude-1")
  assert.deepEqual(refused, ["Claude needs sign-in. Sign in through Settings > Accounts."])
})

test("tracker#387 a person who picked the signed-out provider still gets their Assistant", async () => {
  const { done, ensured, refused } = ensureWith({ provider: "claude-p" })
  assert.ok(await done)
  assert.deepEqual(ensured.map(draft => [draft.provider, draft.accountProfile]), [["claude-p", "claude-1"]])
  assert.deepEqual(refused, [])
})

test("Row 2580: first prompt with free OpenCode models available starts on OpenCode without failing on claude-1", async () => {
  const openCodeLaunch = {
    defaults: { provider: null, model: null, effort: null },
    catalog: {
      catalog: {
        all: [
          { id: "claude-p", name: "Claude", models: { "claude-haiku-5-5": { id: "claude-haiku-5-5", name: "Claude Haiku 5.5", status: "active", variants: {} } } },
          { id: "opencode", name: "OpenCode", models: { "deepseek-v4.1-flash-free": { id: "deepseek-v4.1-flash-free", name: "DeepSeek V4.1 Flash Free", status: "active", variants: {} } } },
        ],
        default: { "claude-p": "claude-haiku-5-5", opencode: "deepseek-v4.1-flash-free" },
        connected: ["claude-p", "opencode"],
      },
      accounts: [account("claude", "claude-1", "not_configured"), account("opencode", "opencode-1", "not_configured")],
      revisions: null,
    },
  } as unknown as KernelLaunch
  const ensured: EnsureDefaultAssistantInput[] = [], refused: string[] = []
  const row = await resolveAndEnsureDefaultAssistant({
    machineId: "k1" as KernelId,
    launch: openCodeLaunch,
    formRows: [{ key: "provider", value: "" }, { key: "account", value: "" }, { key: "model", value: "" }],
    picks: {},
    ensure: async draft => { ensured.push(draft); return { kernel_id: "k1" } as PersonAssistantRow },
    refuse: reason => { refused.push(reason) },
  })
  assert.ok(row)
  assert.deepEqual(refused, [])
  assert.deepEqual(ensured, [{ kernelId: "k1", provider: "opencode", model: "opencode/deepseek-v4.1-flash-free", accountProfile: "opencode-1" }])
})

test("Row 2580: when no provider has models, refusing points to Settings > Accounts without leaking claude-1", async () => {
  const emptyLaunch = {
    defaults: { provider: null, model: null, effort: null },
    catalog: {
      catalog: { all: [], default: {}, connected: [] },
      accounts: [account("claude", "claude-1", "not_configured")],
      revisions: null,
    },
  } as unknown as KernelLaunch
  const ensured: EnsureDefaultAssistantInput[] = [], refused: string[] = []
  const row = await resolveAndEnsureDefaultAssistant({
    machineId: "k1" as KernelId,
    launch: emptyLaunch,
    formRows: [{ key: "provider", value: "" }, { key: "account", value: "" }, { key: "model", value: "" }],
    picks: {},
    ensure: async draft => { ensured.push(draft); return { kernel_id: "k1" } as PersonAssistantRow },
    refuse: reason => { refused.push(reason) },
  })
  assert.equal(row, null)
  assert.deepEqual(ensured, [])
  assert.deepEqual(refused, [NO_MODEL_AVAILABLE_MESSAGE])
  assert.doesNotMatch(refused[0]!, /claude-1|Provider Accounts/)
})

test("Row 2580: waitForAssistantLaunch waits for an in-flight launch warm before resolving the first prompt", async () => {
  const k1 = "k1" as KernelId
  const store = createStore<LaunchState>({ byKernel: {} })
  let warmed = 0
  const nav = {
    launch: store,
    warmLaunch: () => {
      warmed += 1
      store.update(state => ({ byKernel: { ...state.byKernel, [k1]: { target: null, defaults: null, catalog: null, projects: null, worktrees: null, refreshing: true } } }))
      setTimeout(() => {
        store.update(state => ({
          byKernel: {
            ...state.byKernel,
            [k1]: {
              target: null,
              defaults: { provider: null, model: null, effort: null },
              catalog: {
                catalog: { all: [{ id: "opencode", name: "OpenCode", models: { "deepseek-v4.1-flash-free": { id: "deepseek-v4.1-flash-free", name: "DeepSeek V4.1 Flash Free", status: "active", variants: {} } } }], default: { opencode: "deepseek-v4.1-flash-free" }, connected: ["opencode"] },
                accounts: [account("opencode", "opencode-1", "not_configured")],
                revisions: null,
              },
              projects: null,
              worktrees: null,
              refreshing: false,
            },
          },
        }))
      }, 20)
    },
  }
  const settled = await waitForAssistantLaunch(nav, k1, 1000)
  assert.equal(warmed, 1)
  assert.deepEqual(settled.catalog?.catalog.connected, ["opencode"])
})
