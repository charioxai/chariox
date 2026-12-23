// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createStore, type KernelId, type OutlineKernel, type ProviderAccountProfile } from "@chariox/terminal-domain"
import { setProviderRegistry, clearProviderRegistry } from "@chariox/terminal-domain/dist/launch/provider-catalog.js"
import { ProviderAccountsRegistry } from "@chariox/terminal-domain/dist/provider-accounts/registry.js"
import { ProviderAccountsModel } from "@chariox/terminal-domain/dist/provider-accounts/model.js"
import { Accounts } from "./settings-accounts.js"

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })

const kernelId = "kernel-1809" as KernelId
const kernel: OutlineKernel = {
  id: kernelId,
  name: "Test machine",
  connectivity: { state: "connected", protocol: 567 },
} as unknown as OutlineKernel

const defaultProfile: ProviderAccountProfile = {
  owner_user_id: "local",
  provider: "codex",
  profile_id: "default",
  label: "Default",
  origin: "default",
  is_default: true,
  auth_state: "authenticated",
} as ProviderAccountProfile

const secondProfile: ProviderAccountProfile = {
  owner_user_id: "local",
  provider: "codex",
  profile_id: "acct-work",
  label: "Work",
  origin: "linked",
  is_default: false,
  auth_state: "authenticated",
} as ProviderAccountProfile

async function mountAccounts(
  t: { after: (fn: () => Promise<void>) => void; mock: { method: (obj: object, name: string, impl: () => void) => void } },
  profiles: ProviderAccountProfile[],
  send: (request: Record<string, unknown>) => Promise<Record<string, unknown>>,
) {
  t.mock.method(console, "error", () => {})
  setProviderRegistry([{ id: "codex", display_name: "Codex", hosts_third_party_models: false, backends: [] }])
  const registry = new ProviderAccountsRegistry({
    kernels: createStore({ byId: { [kernelId]: { link: { state: "ready", protocol: 567 } } } }),
    requestKernel: (_id: KernelId, request: Record<string, unknown>) => send(request),
    relayPublicKey: async () => "",
    watchKernelResource: () => () => {},
  } as never)
  registry.forKernel(kernelId, ProviderAccountsModel).show(profiles)
  const notifications: string[] = []
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  await act(async () => {
    root.render(
      <Accounts
        services={{ registry, openVault: () => {}, notify: message => { notifications.push(message) } }}
        kernels={[kernel]}
        kernel={kernel}
      />,
    )
  })
  await settle()
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
    clearProviderRegistry()
  })
  return { host, notifications }
}

test("row 1809: AddDialog shows sign-in start error with Try again and leaves no half account behind", async t => {
  const profiles: ProviderAccountProfile[] = [defaultProfile]
  let failStart = true
  const { host } = await mountAccounts(t, profiles, async request => {
    if ("ListProviderAccountProfiles" in request) {
      return { ProviderAccountProfilesListed: { profiles: [...profiles] } }
    }
    if ("CreateProviderAccountProfile" in request) {
      const created = { ...secondProfile, profile_id: "acct-half", label: "Broken", origin: "chariox_created" as const, auth_state: "not_configured" as const }
      profiles.push(created)
      return { ProviderAccountProfile: { profile: created } }
    }
    if ("StartProviderLogin" in request) {
      if (failStart) throw Object.assign(new Error("missing cli"), { code: "provider_executable_not_found" })
      return { ProviderLoginStarted: { login: { login_id: "login-1", provider: "codex", account_profile: "acct-half", login_kind: "chatgptDeviceCode" } } }
    }
    if ("DeleteProviderAccountProfileData" in request) {
      const index = profiles.findIndex(entry => entry.profile_id === "acct-half")
      if (index >= 0) profiles.splice(index, 1)
      return { ProviderAccountProfileDataDeleted: { profile: { ...secondProfile, profile_id: "acct-half" } } }
    }
    throw new Error(`unexpected request ${Object.keys(request).join(",")}`)
  })

  await act(async () => { host.querySelector<HTMLButtonElement>('[data-account-provider="codex"] [data-action="add-account"]')!.click() })
  await settle()

  const input = document.querySelector<HTMLInputElement>('form[data-add-account] input[aria-label="Name"]')!
  await act(async () => {
    const proto = Object.getPrototypeOf(input)
    Object.getOwnPropertyDescriptor(proto, "value")!.set!.call(input, "Broken")
    input.dispatchEvent(new window.Event("input", { bubbles: true }))
  })
  await act(async () => {
    document.querySelector<HTMLFormElement>('form[data-add-account]')!.dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }))
  })
  await settle()

  const alert = document.querySelector('[data-add-account-error]')
  assert.ok(alert, "AddDialog must render the failure reason inside the dialog")
  assert.match(alert.textContent!, /Install the provider on this machine and try again/)
  const submit = document.querySelector<HTMLButtonElement>('form[data-add-account] button[type="submit"]')!
  assert.equal(submit.textContent, "Try again")
  assert.equal(profiles.length, 1, "half-created account must be removed so no orphan remains")

  failStart = false
  await act(async () => {
    document.querySelector<HTMLFormElement>('form[data-add-account]')!.dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }))
  })
  await settle()
  assert.ok(document.querySelector('[data-account-login]'), "Try again starts sign-in when the failure clears")
})

test("row 1809: RemoveDialog shows plain-word refusal naming the Room when an account is still in use", async t => {
  const refusal = "An agent in Room Design still uses this account. Choose another account for it or stop it, then remove."
  const { host } = await mountAccounts(t, [defaultProfile, secondProfile], async request => {
    if ("RemoveProviderAccountProfile" in request) {
      throw Object.assign(new Error(refusal), { code: "provider_account_in_use" })
    }
    if ("ListProviderAccountProfiles" in request) {
      return { ProviderAccountProfilesListed: { profiles: [defaultProfile, secondProfile] } }
    }
    throw new Error(`unexpected request ${Object.keys(request).join(",")}`)
  })

  const row = host.querySelector('[data-settings-account="acct-work"]')!
  await act(async () => { row.querySelector<HTMLButtonElement>('[data-action="account-options"]')!.click() })
  let removeOption: HTMLButtonElement | undefined
  for (let i = 0; i < 20 && !removeOption; i++) {
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 15)) })
    removeOption = Array.from(document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')).find(button => /Remove/i.test(button.textContent ?? ""))
  }
  assert.ok(removeOption, "Remove menu item should render")
  await act(async () => { removeOption!.click() })
  await settle()

  const confirm = document.querySelector<HTMLButtonElement>('[data-remove-account] .settings-account-remove')!
  await act(async () => { confirm.click() })
  await settle()

  const alert = document.querySelector('[data-remove-account-error]')
  assert.ok(alert, "RemoveDialog must render the refusal reason inside the dialog")
  assert.equal(alert.textContent, refusal)
})
