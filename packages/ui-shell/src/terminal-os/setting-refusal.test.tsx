// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2882: provider and account setting refusals always render one plain sentence with human labels.
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { act } from "react"
import { clearProviderRegistry, createStore, registeredProviders, setProviderRegistry, type AgentRef, type KernelId, type Navigator } from "@chariox/terminal-domain"
import { SettingRefusalNotice } from "./setting-refusal.js"

function setupDom(t: test.TestContext) {
  const dom = new JSDOM("<!doctype html><body></body>", { pretendToBeVisual: true, url: "https://chariox.test/" })
  const values: Record<string, unknown> = {
    window: dom.window,
    document: dom.window.document,
    HTMLElement: dom.window.HTMLElement,
    Node: dom.window.Node,
    IS_REACT_ACT_ENVIRONMENT: true,
  }
  const before = new Map(Object.keys(values).map(key => [key, Object.getOwnPropertyDescriptor(globalThis, key)]))
  for (const [key, value] of Object.entries(values)) Object.defineProperty(globalThis, key, { configurable: true, writable: true, value })
  const cleanups: Array<() => Promise<void> | void> = []
  t.after(async () => {
    for (const fn of cleanups.reverse()) await fn()
    for (const [key, old] of before) {
      if (old) Object.defineProperty(globalThis, key, old)
      else delete (globalThis as Record<string, unknown>)[key]
    }
    dom.window.close()
  })
  return { dom, onCleanup: (fn: () => Promise<void> | void) => { cleanups.push(fn) } }
}

function fakeNavigator(accounts: readonly { profile_id: string; provider: string; label: string; is_default?: boolean }[]): Navigator {
  const launch = createStore({
    byKernel: {
      k1: {
        catalog: {
          accounts: accounts.map(account => ({
            profile_id: account.profile_id,
            provider: account.provider,
            label: account.label,
            is_default: account.is_default ?? false,
            auth_mode: "oauth",
            configured: true,
            ready: true,
          })),
        },
      },
    },
  })
  const kernels = createStore({ byId: {} })
  return {
    launch,
    kernels,
    prompts: {
      configurationSnapshot: () => ({ provider: "claude", accountProfile: "default", model: "claude-sonnet-4-6", effort: "", serviceTier: "", mode: "build", permission: "yolo" }),
    },
  } as unknown as Navigator
}

test("row 2882: refused provider switch renders a plain provider label instead of a raw id", async t => {
  const previousRegistry = registeredProviders()
  setProviderRegistry([{
    id: "claude",
    display_name: "Claude",
    hosts_third_party_models: false,
    backends: [{ id: "claude-p", label: "Claude -p" }],
  }])
  t.after(() => {
    if (previousRegistry.length > 0) setProviderRegistry(previousRegistry)
    else clearProviderRegistry()
  })

  const { dom, onCleanup } = setupDom(t)
  const { createRoot } = await import("react-dom/client")
  const container = dom.window.document.body.appendChild(dom.window.document.createElement("div"))
  const root = createRoot(container)
  onCleanup(() => act(async () => { root.unmount() }))

  const nav = fakeNavigator([])
  const agent: AgentRef = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "a1" }
  await act(async () => {
    root.render(<SettingRefusalNotice navigator={nav} agent={agent} refusal={{ agent, field: "provider", stays: "claude-p" }} />)
  })

  const notice = dom.window.document.querySelector('[data-setting-refusal="provider"]')
  assert.equal(notice?.textContent, "Couldn’t switch the provider; it stays on Claude.")
})

test("row 2882: refused account switch formats default and labelled accounts plainly", async t => {
  const { dom, onCleanup } = setupDom(t)
  const { createRoot } = await import("react-dom/client")
  const container = dom.window.document.body.appendChild(dom.window.document.createElement("div"))
  const root = createRoot(container)
  onCleanup(() => act(async () => { root.unmount() }))

  const agent: AgentRef = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "a1" }

  // Default account selector resolves to the default profile's label when present.
  const navWithDefault = fakeNavigator([
    { profile_id: "acct-work", provider: "claude", label: "Work", is_default: true },
  ])
  await act(async () => {
    root.render(<SettingRefusalNotice navigator={navWithDefault} agent={agent} refusal={{ agent, field: "accountProfile", stays: "default" }} />)
  })
  assert.equal(
    dom.window.document.querySelector('[data-setting-refusal="accountProfile"]')?.textContent,
    "Couldn’t switch the account; it stays on Work.",
  )

  // Empty or unlabelled default falls back to "Default", never raw "default" or empty string.
  const navNoDefault = fakeNavigator([])
  await act(async () => {
    root.render(<SettingRefusalNotice navigator={navNoDefault} agent={agent} refusal={{ agent, field: "accountProfile", stays: "default" }} />)
  })
  assert.equal(
    dom.window.document.querySelector('[data-setting-refusal="accountProfile"]')?.textContent,
    "Couldn’t switch the account; it stays on Default.",
  )
  await act(async () => {
    root.render(<SettingRefusalNotice navigator={navNoDefault} agent={agent} refusal={{ agent, field: "accountProfile", stays: "" }} />)
  })
  assert.equal(
    dom.window.document.querySelector('[data-setting-refusal="accountProfile"]')?.textContent,
    "Couldn’t switch the account; it stays on Default.",
  )
})
