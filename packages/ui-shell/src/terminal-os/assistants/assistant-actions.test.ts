// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { clearProviderRegistry, createStore, registeredProviders, setProviderRegistry, type AssistantsController, type AssistantCreateOptions, type KernelId, type KernelLaunch, type KernelsState, type LaunchState, type Navigator, type OutlineKernel, type PersonAssistantRow, type ProviderAccountProfile } from "@chariox/terminal-domain"
import type { EnsureDefaultAssistantInput } from "../prompt-bar.js"
import { resolveAndEnsureDefaultAssistant, runCreateAssistant, waitForLaunchReady } from "./assistant-actions.js"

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
  assert.deepEqual(refused, ["claude-1 needs sign-in. Sign in through Accounts."])
})

test("tracker#387 a person who picked the signed-out provider still gets their Assistant", async () => {
  const { done, ensured, refused } = ensureWith({ provider: "claude-p" })
  assert.ok(await done)
  assert.deepEqual(ensured.map(draft => [draft.provider, draft.accountProfile]), [["claude-p", "claude-1"]])
  assert.deepEqual(refused, [])
})

test("row 2580 empty provider rows never fall back to claude-1 when no provider is connected", async () => {
  const noConnectedLaunch = {
    defaults: { provider: null, model: null, effort: null },
    catalog: {
      catalog: { all: [], default: {}, connected: [] },
      accounts: [account("claude", "claude-1", "not_configured"), account("opencode", "opencode-1", "not_configured")],
      revisions: null,
    },
  } as unknown as KernelLaunch
  const ensured: EnsureDefaultAssistantInput[] = [], refused: string[] = []
  const row = await resolveAndEnsureDefaultAssistant({
    machineId: "k1" as KernelId,
    launch: noConnectedLaunch,
    formRows: [{ key: "provider", value: "" }, { key: "account", value: "" }, { key: "model", value: "" }],
    picks: {},
    ensure: async draft => { ensured.push(draft); return { kernel_id: "k1" } as PersonAssistantRow },
    refuse: reason => { refused.push(reason) },
  })
  assert.equal(row, null)
  assert.deepEqual(ensured, [])
  assert.deepEqual(refused, ["No provider is signed in on this machine. Sign in through Accounts."])
})

test("row 2580 first prompt goes straight to the free OpenCode model shown in the bar with no Claude sign-in", async () => {
  const openCodeLaunch = {
    defaults: { provider: "claude", model: null, effort: null },
    catalog: {
      catalog: {
        all: [
          {
            id: "opencode",
            name: "OpenCode",
            models: {
              "deepseek-v4.1-flash-free": { id: "deepseek-v4.1-flash-free", name: "DeepSeek V4.1 Flash Free", status: "active", variants: {} },
            },
          },
        ],
        default: { opencode: "deepseek-v4.1-flash-free" },
        connected: ["opencode"],
      },
      accounts: [account("claude", "claude-1", "not_configured"), account("opencode", "opencode-1", "not_configured")],
      revisions: null,
    },
  } as unknown as KernelLaunch

  // Case 1: with formRows from the prompt bar
  const ensured1: EnsureDefaultAssistantInput[] = [], refused1: string[] = []
  const row1 = await resolveAndEnsureDefaultAssistant({
    machineId: "k1" as KernelId,
    launch: openCodeLaunch,
    formRows: [
      { key: "provider", value: "opencode" },
      { key: "account", value: "opencode-1" },
      { key: "model", value: "opencode/deepseek-v4.1-flash-free" },
    ],
    picks: {},
    ensure: async draft => { ensured1.push(draft); return { kernel_id: "k1" } as PersonAssistantRow },
    refuse: reason => { refused1.push(reason) },
  })
  assert.ok(row1)
  assert.deepEqual(refused1, [])
  assert.deepEqual(ensured1, [{
    kernelId: "k1",
    provider: "opencode",
    model: "opencode/deepseek-v4.1-flash-free",
    accountProfile: "opencode-1",
  }])

  // Case 2: without formRows (unfocused desk send), stored default "claude" is disconnected so opencode + free model wins
  const ensured2: EnsureDefaultAssistantInput[] = [], refused2: string[] = []
  const row2 = await resolveAndEnsureDefaultAssistant({
    machineId: "k1" as KernelId,
    launch: openCodeLaunch,
    formRows: undefined,
    picks: {},
    ensure: async draft => { ensured2.push(draft); return { kernel_id: "k1" } as PersonAssistantRow },
    refuse: reason => { refused2.push(reason) },
  })
  assert.ok(row2)
  assert.deepEqual(refused2, [])
  assert.deepEqual(ensured2, [{
    kernelId: "k1",
    provider: "opencode",
    model: "opencode/deepseek-v4.1-flash-free",
    accountProfile: "opencode-1",
  }])
})

test("row 2580 waitForLaunchReady warms and waits until catalog and defaults arrive", async () => {
  const k1 = "k1" as KernelId
  let launchState: LaunchState = { byKernel: {} }
  const kernelsState: KernelsState = {
    order: [k1],
    byId: { [k1]: { id: k1, name: "m1", connectivity: { state: "connected" }, link: { state: "ready" } } } as unknown as KernelsState["byId"],
  }
  const listeners = new Set<() => void>()
  let warmed = 0
  const nav: Pick<Navigator, "launch" | "kernels" | "warmLaunch"> = {
    launch: {
      get: () => launchState,
      subscribe: (listener: () => void) => { listeners.add(listener); return () => { listeners.delete(listener) } },
    } as unknown as Navigator["launch"],
    kernels: {
      get: () => kernelsState,
      subscribe: () => () => {},
    } as unknown as Navigator["kernels"],
    warmLaunch: () => {
      warmed += 1
      queueMicrotask(() => {
        launchState = {
          byKernel: {
            [k1]: {
              defaults: { provider: null, model: null, effort: null },
              catalog: { catalog: { all: [], default: {}, connected: ["opencode"] }, accounts: [], revisions: null },
              projects: null,
              target: null,
              worktrees: null,
            },
          },
        }
        for (const listener of listeners) listener()
      })
    },
  }
  const arrived = await waitForLaunchReady(nav, k1, 1000)
  assert.equal(warmed, 1)
  assert.deepEqual(arrived.catalog?.catalog.connected, ["opencode"])
})

test("row 2580 signed-out provider listed ahead of OpenCode does not take the first prompt", async () => {
  const mixedLaunch = {
    defaults: { provider: null, model: null, effort: null },
    catalog: {
      catalog: {
        all: [
          { id: "claude-p", name: "Claude", models: { "claude-sonnet-4-5": { id: "claude-sonnet-4-5", name: "Claude Sonnet 4.5" } } },
          {
            id: "opencode",
            name: "OpenCode",
            models: {
              "gpt-5.4": { id: "gpt-5.4", name: "GPT-5.4" },
              "deepseek-v4.1-flash-free": { id: "deepseek-v4.1-flash-free", name: "DeepSeek V4.1 Flash Free" },
            },
          },
        ],
        default: { "claude-p": "claude-sonnet-4-5", opencode: "gpt-5.4" },
        connected: ["claude-p", "opencode"],
      },
      accounts: [
        account("claude", "claude-1", "not_configured"),
        account("opencode", "opencode-1", "not_configured"),
      ],
      revisions: null,
    },
  } as unknown as KernelLaunch
  const ensured: EnsureDefaultAssistantInput[] = []
  const refusals: string[] = []
  const row = await resolveAndEnsureDefaultAssistant({
    machineId: "k1" as KernelId,
    launch: mixedLaunch,
    formRows: undefined,
    picks: {},
    ensure: async input => { ensured.push(input); return { kernel_id: "k1" } as PersonAssistantRow },
    refuse: reason => { refusals.push(reason) },
  })
  assert.ok(row)
  assert.deepEqual(refusals, [])
  assert.deepEqual(ensured, [{
    kernelId: "k1",
    provider: "opencode",
    model: "opencode/deepseek-v4.1-flash-free",
    accountProfile: "opencode-1",
  }])
})

test("row 2392: runCreateAssistant passes makeDefault=false even when no assistants exist yet", async () => {
  const calls: AssistantCreateOptions[] = []
  const opened: PersonAssistantRow[] = []
  const announced: string[] = []
  const kernelId = "k-second" as KernelId
  const outline: readonly OutlineKernel[] = [{ id: kernelId, name: "Second Machine" } as OutlineKernel]
  const navigator = { launch: createStore({ byKernel: { [kernelId]: launch } }) } as unknown as Navigator
  const controller = {
    rows: createStore<readonly PersonAssistantRow[]>([]),
    create: async (opts: AssistantCreateOptions) => {
      calls.push(opts)
      return {
        id: "assistant-1",
        kernel_id: opts.kernelId,
        machine: opts.machineName,
        unreachable: false,
        name: "Assistant",
        is_default: false,
        default_since_ms: null,
        status: "idle",
        provider: opts.provider ?? "claude",
        model: opts.model ?? "default",
        account_profile: opts.accountProfile ?? null,
        effort: null,
        last_active_ms: 1,
      }
    },
  } as unknown as AssistantsController

  await runCreateAssistant({
    machineId: kernelId,
    outline,
    selectedKernel: outline[0],
    navigator,
    controller,
    openAssistant: row => { opened.push(row) },
    announce: msg => { announced.push(msg) },
  })

  assert.equal(calls.length, 1)
  assert.equal(calls[0]?.makeDefault, false, "creating a new Assistant must never pass makeDefault=true")
  assert.equal(opened.length, 1)
  assert.deepEqual(announced, [])
})

test("row 2996: resolveAndEnsureDefaultAssistant passes the resolved effort and omits default/unsupported values", async () => {
  const claudeOpusLaunch = {
    defaults: { provider: "claude-p", model: "claude-opus-5-5", effort: "max" },
    catalog: {
      catalog: {
        all: [
          {
            id: "claude-p",
            name: "Claude",
            models: {
              "claude-opus-5-5": { id: "claude-opus-5-5", name: "Opus 5.5", variants: { low: {}, medium: {}, high: {}, xhigh: {}, max: {} } },
              "claude-haiku-5-5": { id: "claude-haiku-5-5", name: "Haiku 5.5", variants: {} },
            },
          },
        ],
        default: { "claude-p": "claude-opus-5-5" },
        connected: ["claude-p"],
      },
      accounts: [account("claude", "claude-1", "authenticated")],
      revisions: null,
    },
  } as unknown as KernelLaunch

  // 1) Explicit variant row from the prompt bar passes effort through.
  const ensuredFromRows: EnsureDefaultAssistantInput[] = []
  await resolveAndEnsureDefaultAssistant({
    machineId: "k1" as KernelId,
    launch: claudeOpusLaunch,
    formRows: [
      { key: "provider", value: "claude-p" },
      { key: "account", value: "claude-1" },
      { key: "model", value: "claude-opus-5-5" },
      { key: "variant", value: "max" },
    ],
    picks: {},
    ensure: async draft => { ensuredFromRows.push(draft); return { kernel_id: "k1" } as PersonAssistantRow },
    refuse: reason => { assert.fail(`unexpected refusal: ${reason}`) },
  })
  assert.equal(ensuredFromRows[0]?.effort, "max")

  // 2) Without formRows (unfocused Desk send), launch.defaults.effort is forwarded.
  const ensuredFromDefaults: EnsureDefaultAssistantInput[] = []
  await resolveAndEnsureDefaultAssistant({
    machineId: "k1" as KernelId,
    launch: claudeOpusLaunch,
    formRows: undefined,
    picks: {},
    ensure: async draft => { ensuredFromDefaults.push(draft); return { kernel_id: "k1" } as PersonAssistantRow },
    refuse: reason => { assert.fail(`unexpected refusal: ${reason}`) },
  })
  assert.equal(ensuredFromDefaults[0]?.effort, "max")

  // 3) Variant row "default" or empty (model without variants) omits effort rather than sending "default" or a stale pick.
  const ensuredDefault: EnsureDefaultAssistantInput[] = []
  await resolveAndEnsureDefaultAssistant({
    machineId: "k1" as KernelId,
    launch: claudeOpusLaunch,
    formRows: [
      { key: "provider", value: "claude-p" },
      { key: "account", value: "claude-1" },
      { key: "model", value: "claude-opus-5-5" },
      { key: "variant", value: "default" },
    ],
    picks: { variant: "max" },
    ensure: async draft => { ensuredDefault.push(draft); return { kernel_id: "k1" } as PersonAssistantRow },
    refuse: reason => { assert.fail(`unexpected refusal: ${reason}`) },
  })
  assert.equal(ensuredDefault[0]?.effort, undefined)

  // 4) Explicit picks.variant without formRows overrides launch.defaults.effort when supported, and is dropped for a model without variants.
  const ensuredPicked: EnsureDefaultAssistantInput[] = []
  await resolveAndEnsureDefaultAssistant({
    machineId: "k1" as KernelId,
    launch: claudeOpusLaunch,
    formRows: undefined,
    picks: { variant: "low" },
    ensure: async draft => { ensuredPicked.push(draft); return { kernel_id: "k1" } as PersonAssistantRow },
    refuse: reason => { assert.fail(`unexpected refusal: ${reason}`) },
  })
  assert.equal(ensuredPicked[0]?.effort, "low")

  const ensuredUnsupported: EnsureDefaultAssistantInput[] = []
  await resolveAndEnsureDefaultAssistant({
    machineId: "k1" as KernelId,
    launch: claudeOpusLaunch,
    formRows: undefined,
    picks: { model: "claude-haiku-5-5", variant: "max" },
    ensure: async draft => { ensuredUnsupported.push(draft); return { kernel_id: "k1" } as PersonAssistantRow },
    refuse: reason => { assert.fail(`unexpected refusal: ${reason}`) },
  })
  assert.equal(ensuredUnsupported[0]?.effort, undefined)
})

test("row 2996: runCreateAssistant passes the machine's resolved default effort", async () => {
  const calls: AssistantCreateOptions[] = []
  const kernelId = "k-effort" as KernelId
  const claudeOpusLaunch = {
    defaults: { provider: "claude-p", model: "claude-opus-5-5", effort: "max" },
    catalog: {
      catalog: {
        all: [
          {
            id: "claude-p",
            name: "Claude",
            models: {
              "claude-opus-5-5": { id: "claude-opus-5-5", name: "Opus 5.5", variants: { low: {}, high: {}, max: {} } },
            },
          },
        ],
        default: { "claude-p": "claude-opus-5-5" },
        connected: ["claude-p"],
      },
      accounts: [account("claude", "claude-1", "authenticated")],
      revisions: null,
    },
  } as unknown as KernelLaunch
  const outline: readonly OutlineKernel[] = [{ id: kernelId, name: "Effort Machine" } as OutlineKernel]
  const navigator = { launch: createStore({ byKernel: { [kernelId]: claudeOpusLaunch } }) } as unknown as Navigator
  const controller = {
    rows: createStore<readonly PersonAssistantRow[]>([]),
    create: async (opts: AssistantCreateOptions) => {
      calls.push(opts)
      return {
        id: "assistant-2",
        kernel_id: opts.kernelId,
        machine: opts.machineName,
        unreachable: false,
        name: "Assistant",
        is_default: false,
        default_since_ms: null,
        status: "idle",
        provider: opts.provider ?? "claude-p",
        model: opts.model ?? "claude-opus-5-5",
        account_profile: opts.accountProfile ?? null,
        effort: opts.effort ?? null,
        last_active_ms: 1,
      }
    },
  } as unknown as AssistantsController

  await runCreateAssistant({
    machineId: kernelId,
    outline,
    selectedKernel: outline[0],
    navigator,
    controller,
    openAssistant: () => {},
    announce: msg => { assert.fail(`unexpected announce: ${msg}`) },
  })

  assert.equal(calls.length, 1)
  assert.equal(calls[0]?.effort, "max")
})
