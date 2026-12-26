// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { clearProviderRegistry, createStore, registeredProviders, setProviderRegistry, type AssistantsController, type AssistantCreateOptions, type KernelId, type KernelLaunch, type Navigator, type OutlineKernel, type PersonAssistantRow, type ProviderAccountProfile } from "@chariox/terminal-domain"
import type { EnsureDefaultAssistantInput } from "../prompt-bar.js"
import { resolveAndEnsureDefaultAssistant, runCreateAssistant } from "./assistant-actions.js"

const previousRegistry = registeredProviders()
test.before(() => {
  clearProviderRegistry()
  setProviderRegistry([{ id: "claude", display_name: "Claude", backends: [{ id: "claude-p", label: "Claude" }], hosts_third_party_models: false }, { id: "antigravity", display_name: "Antigravity", backends: [{ id: "antigravity", label: "Antigravity" }], hosts_third_party_models: false }])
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
  assert.deepEqual(refused, ["claude-1 needs sign-in. Sign in through Provider Accounts."])
})

test("tracker#387 a person who picked the signed-out provider still gets their Assistant", async () => {
  const { done, ensured, refused } = ensureWith({ provider: "claude-p" })
  assert.ok(await done)
  assert.deepEqual(ensured.map(draft => [draft.provider, draft.accountProfile]), [["claude-p", "claude-1"]])
  assert.deepEqual(refused, [])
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
