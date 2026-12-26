// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createStore, setProviderRegistry, type OutlineKernel } from "@chariox/terminal-domain"
import { providerAccountsResource, ProviderAccountsRegistry } from "@chariox/terminal-domain/provider-accounts"
import { Accounts } from "./settings-accounts.js"

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })
const kernel = { id: "k1", name: "Machine", connectivity: { state: "connected", protocol: 1080 } } as unknown as OutlineKernel

async function show(t: { after: (fn: () => Promise<void>) => void }, preferred: string | undefined, authState = "not_configured") {
  setProviderRegistry([{ id: "claude", display_name: "Claude", backends: [], hosts_third_party_models: false }])
  const profile = { owner_user_id: "owner", provider: "claude", profile_id: "default", label: "Studio login", origin: "default", is_default: true, auth_state: authState, ...(preferred ? { preferred_login_method: preferred } : {}) }
  const sent: Record<string, unknown>[] = []
  const registry = new ProviderAccountsRegistry({
    kernels: createStore({ byId: { k1: { link: { state: "ready", protocol: 1080 } } } }) as never,
    relayPublicKey: async () => "key",
    watchKernelResource: ((_kernel: unknown, resource: { readonly name: string; readonly sanitize: (value: unknown) => unknown }, _params: unknown, _options: unknown, onValue: (value: unknown) => void) => {
      // The list passes the same filter as in the real page, so a field it dropped would be missing here too.
      if (resource.name === providerAccountsResource.name) onValue(resource.sanitize({ profiles: [profile] }))
      return () => {}
    }) as never,
    requestKernel: (async (_kernel: unknown, request: Record<string, unknown>) => {
      sent.push(request)
      if ("CreateProviderAccountProfile" in request) return { ProviderAccountProfile: { profile: { ...profile, profile_id: "second", label: "Second", origin: "chariox_created", is_default: false } } }
      if ("ListProviderAccountProfiles" in request) return { ProviderAccountProfilesListed: { profiles: [profile] } }
      return new Promise(() => {})
    }) as never,
  })
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  await act(async () => { root.render(<Accounts services={{ registry, openVault: () => {}, notify: () => {} }} kernels={[kernel]} kernel={kernel} />) })
  await settle()
  assert.match(host.textContent!, /Studio login/, "the machine's account is listed, so its preference was read")
  t.after(async () => { await act(async () => { root.unmount() }); registry.close(); host.remove() })
  return { host, sent }
}

const addAccount = async (host: HTMLElement) => {
  await act(async () => { host.querySelector<HTMLElement>('[data-action="add-account"]')!.click() })
  await settle()
  return document.querySelector<HTMLFormElement>("form[data-add-account]")!
}

test("row 1596: a machine that prefers Claude's setup token offers it first for a new account, and starts that sign-in", async t => {
  const { host, sent } = await show(t, "setup_token")
  const form = await addAccount(host)
  const choice = form.querySelector<HTMLSelectElement>('select[aria-label="Sign in with"]')!
  assert.deepEqual([...choice.options].map(option => option.value), ["setup_token", "terminal"])
  assert.equal(choice.value, "setup_token")
  const name = form.querySelector<HTMLInputElement>('input[aria-label="Name"]')!
  await act(async () => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(name), "value")!.set!.call(name, "Second")
    name.dispatchEvent(new window.Event("input", { bubbles: true }))
  })
  await act(async () => { form.dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true })) })
  await settle()
  const start = sent.find(request => "StartProviderLogin" in request) as { readonly StartProviderLogin: { readonly method?: string } } | undefined
  assert.equal(start?.StartProviderLogin.method, "setup_token")
})

test("row 1596: on the person's own computer a new Claude account keeps the subscription sign-in and no other choice", async t => {
  const { host } = await show(t, undefined)
  const form = await addAccount(host)
  assert.equal(form.querySelector('select[aria-label="Sign in with"]'), null)
  assert.match(form.textContent!, /Claude subscription/)
  assert.doesNotMatch(form.textContent!, /setup token/)
})

test("row 1596: on the person's own computer a signed-in Claude account offers the subscription first and can renew its setup token", async t => {
  const { host, sent } = await show(t, "terminal", "authenticated")
  await act(async () => { host.querySelector<HTMLElement>('[data-action="account-options"]')!.click() })
  await settle()
  await act(async () => { document.querySelector<HTMLElement>('[data-account-action="sign-in"]')!.click() })
  await settle()
  const dialog = document.querySelector<HTMLElement>("[data-account-login]")!
  const choice = dialog.querySelector<HTMLSelectElement>('select[aria-label="Sign in with"]')!
  assert.deepEqual([...choice.options].map(option => option.value), ["terminal", "setup_token"])
  assert.equal(choice.value, "terminal")
  await act(async () => { choice.value = "setup_token"; choice.dispatchEvent(new window.Event("change", { bubbles: true })) })
  await act(async () => { [...dialog.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent === "Sign in")!.click() })
  await settle()
  const start = sent.find(request => "StartProviderLogin" in request) as { readonly StartProviderLogin: { readonly method?: string } } | undefined
  assert.equal(start?.StartProviderLogin.method, "setup_token")
})

test("row 2297: signed-out, expired, and failed account rows offer an inline Sign in button that starts login, while signed-in rows omit it", async t => {
  const { host, sent } = await show(t, undefined, "not_configured")
  const signInBtn = host.querySelector<HTMLButtonElement>('[data-settings-account="default"] [data-action="account-sign-in"]')
  assert.equal(signInBtn !== null, true, "not_configured row must render an inline Sign in button")
  assert.equal(signInBtn?.textContent, "Sign in")
  assert.match(host.textContent!, /Sign-in required/)

  await act(async () => { signInBtn!.click() })
  await settle()
  assert.equal(document.querySelector("[data-account-login]") !== null, true, "clicking inline Sign in opens the login dialog")
  assert.equal(sent.some(request => "StartProviderLogin" in request), true, "clicking inline Sign in starts provider login")
})

test("row 2297: authenticated account row omits inline Sign in button", async t => {
  const { host } = await show(t, undefined, "authenticated")
  assert.equal(
    host.querySelector('[data-settings-account="default"] [data-action="account-sign-in"]') === null,
    true,
    "authenticated row must not show inline Sign in button",
  )
})

test("row 2297: unconfigured OpenCode account notes free models are available instead of claiming Sign-in required, and offers inline Sign in", async t => {
  setProviderRegistry([{ id: "opencode", display_name: "OpenCode", backends: [], hosts_third_party_models: false }])
  const profile = { owner_user_id: "owner", provider: "opencode", profile_id: "default", label: "OpenCode default", origin: "default", is_default: true, auth_state: "not_configured" }
  const registry = new ProviderAccountsRegistry({
    kernels: createStore({ byId: { k1: { link: { state: "ready", protocol: 1080 } } } }) as never,
    relayPublicKey: async () => "key",
    watchKernelResource: ((_kernel: unknown, resource: { readonly name: string; readonly sanitize: (value: unknown) => unknown }, _params: unknown, _options: unknown, onValue: (value: unknown) => void) => {
      if (resource.name === providerAccountsResource.name) onValue(resource.sanitize({ profiles: [profile] }))
      return () => {}
    }) as never,
    requestKernel: (async (_kernel: unknown, request: Record<string, unknown>) => {
      if ("ListProviderAccountProfiles" in request) return { ProviderAccountProfilesListed: { profiles: [profile] } }
      return new Promise(() => {})
    }) as never,
  })
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => { await act(async () => { root.unmount() }); registry.close(); host.remove() })
  await act(async () => { root.render(<Accounts services={{ registry, openVault: () => {}, notify: () => {} }} kernels={[kernel]} kernel={kernel} />) })
  await settle()

  const row = host.querySelector('[data-settings-account="default"]')
  assert.equal(row !== null, true, "OpenCode row renders")
  assert.match(row!.textContent!, /Not signed in · Free models available/, "OpenCode unconfigured row notes free models are available")
  assert.doesNotMatch(row!.textContent!, /Sign-in required/, "OpenCode unconfigured row must not say Sign-in required")
  assert.equal(row!.querySelector('[data-action="account-sign-in"]') !== null, true, "OpenCode row still offers inline Sign in for Go/Zen")
})

test("row 2512: entry without a sign-in (unknown auth_state) shows inline Sign in button and can be removed", async t => {
  setProviderRegistry([{ id: "antigravity", display_name: "Antigravity", backends: [], hosts_third_party_models: false }])
  const profiles: Record<string, unknown>[] = [
    { owner_user_id: "owner", provider: "antigravity", profile_id: "signed", label: "Alice (Work Mac)", origin: "chariox_created", is_default: true, auth_state: "authenticated", identity_summary: "alice@invented.test" },
    { owner_user_id: "owner", provider: "antigravity", profile_id: "unsigned-entry", label: "Empty entry", origin: "chariox_created", is_default: false, auth_state: "unknown" },
  ]
  const sent: Record<string, unknown>[] = []
  const registry = new ProviderAccountsRegistry({
    kernels: createStore({ byId: { k1: { link: { state: "ready", protocol: 1080 } } } }) as never,
    relayPublicKey: async () => "key",
    watchKernelResource: ((_kernel: unknown, resource: { readonly name: string; readonly sanitize: (value: unknown) => unknown }, _params: unknown, _options: unknown, onValue: (value: unknown) => void) => {
      if (resource.name === providerAccountsResource.name) onValue(resource.sanitize({ profiles }))
      return () => {}
    }) as never,
    requestKernel: (async (_kernel: unknown, request: Record<string, unknown>) => {
      sent.push(request)
      if ("ListProviderAccountProfiles" in request) return { ProviderAccountProfilesListed: { profiles } }
      if ("RemoveProviderAccountProfile" in request) {
        const req = request.RemoveProviderAccountProfile as { provider: string; account_profile: string }
        const idx = profiles.findIndex(p => p.provider === req.provider && p.profile_id === req.account_profile)
        const [removed] = profiles.splice(idx, 1)
        return { ProviderAccountProfileRemoved: { profile: removed } }
      }
      return {}
    }) as never,
  })
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => { await act(async () => { root.unmount() }); registry.close(); host.remove() })
  await act(async () => { root.render(<Accounts services={{ registry, openVault: () => {}, notify: () => {} }} kernels={[kernel]} kernel={kernel} />) })
  await settle()

  const unsignedRow = host.querySelector('[data-settings-account="unsigned-entry"]')!
  const signInBtn = unsignedRow.querySelector<HTMLButtonElement>('[data-action="account-sign-in"]')
  assert.equal(signInBtn !== null, true, "unknown/unsigned-in entry must show inline Sign in button")
  assert.equal(signInBtn?.textContent, "Sign in")

  await act(async () => { unsignedRow.querySelector<HTMLButtonElement>('[data-action="account-options"]')!.click() })
  await settle()
  const defaultOption = document.querySelector<HTMLButtonElement>('[data-account-action="default"]')
  assert.equal(defaultOption?.disabled, true, "unsigned-in entry cannot be chosen as default")
  const removeOption = document.querySelector<HTMLButtonElement>('[data-account-action="remove"]')!
  await act(async () => { removeOption.click() })
  await settle()
  await act(async () => { document.querySelector<HTMLButtonElement>('[data-remove-account] .settings-account-remove')!.click() })
  await settle()
  assert.equal(
    sent.some(req => "RemoveProviderAccountProfile" in req && (req.RemoveProviderAccountProfile as { account_profile: string }).account_profile === "unsigned-entry"),
    true,
    "person can remove the unsigned-in entry",
  )
})
