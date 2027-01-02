// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createStore, setProviderRegistry, type OutlineKernel } from "@chariox/terminal-domain"
import { providerAccountRemovalsResource, providerAccountsResource, ProviderAccountsRegistry } from "@chariox/terminal-domain/provider-accounts"
import { Accounts } from "./settings-accounts.js"

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })
const kernel = { id: "k1", name: "Machine", connectivity: { state: "connected", protocol: 1080 } } as unknown as OutlineKernel

async function show(t: { after: (fn: () => Promise<void>) => void }, preferred: string | undefined, authState = "not_configured") {
  setProviderRegistry([{
    id: "claude",
    display_name: "Claude",
    backends: [],
    hosts_third_party_models: false,
    login_methods: [
      { value: "terminal", label: "Claude subscription" },
      { value: "setup_token", label: "Claude setup token (1 year)", only_when_preferred: true },
    ],
    reports_usage_meters: true,
  }])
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
  assert.equal(document.querySelector("[data-remove-account] .settings-account-hint")?.textContent,
    "Chariox removes this account from this machine and deletes its local sign-in and managed folder after a short Undo window. Linked folders and copies on other machines stay.")
  await act(async () => { document.querySelector<HTMLButtonElement>('[data-remove-account] .settings-account-remove')!.click() })
  await settle()
  assert.equal(
    sent.some(req => "RemoveProviderAccountProfile" in req && (req.RemoveProviderAccountProfile as { account_profile: string }).account_profile === "unsigned-entry"),
    true,
    "person can remove the unsigned-in entry",
  )
})

test("row 2585: account rows with Sign-in not checked (unknown) offer an inline Sign in button that opens login and starts provider login", async t => {
  setProviderRegistry([
    { id: "antigravity", display_name: "Antigravity", backends: [], hosts_third_party_models: false },
    { id: "codex", display_name: "Codex", backends: [], hosts_third_party_models: false },
  ])
  const profiles = [
    { owner_user_id: "owner", provider: "antigravity", profile_id: "antigravity-1", label: "antigravity-1", origin: "default", is_default: true, auth_state: "unknown" },
    { owner_user_id: "owner", provider: "codex", profile_id: "codex-1", label: "codex-1", origin: "default", is_default: true, auth_state: "unknown" },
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
      return new Promise(() => {})
    }) as never,
  })
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => { await act(async () => { root.unmount() }); registry.close(); host.remove() })
  await act(async () => { root.render(<Accounts services={{ registry, openVault: () => {}, notify: () => {} }} kernels={[kernel]} kernel={kernel} />) })
  await settle()

  for (const profileId of ["antigravity-1", "codex-1"]) {
    const row = host.querySelector(`[data-settings-account="${profileId}"]`)
    assert.equal(row !== null, true, `${profileId} row renders`)
    assert.match(row!.textContent!, /Sign-in not checked/, `${profileId} shows Sign-in not checked`)
    const signInBtn = row!.querySelector<HTMLButtonElement>('[data-action="account-sign-in"]')
    assert.equal(signInBtn !== null, true, `${profileId} with unknown auth_state must render an inline Sign in button`)
    assert.equal(signInBtn?.textContent, "Sign in")
    assert.equal(signInBtn?.disabled, false)
  }

  // Clicking inline Sign in on an unknown Antigravity row opens the login dialog and starts provider login.
  const agySignIn = host.querySelector<HTMLButtonElement>('[data-settings-account="antigravity-1"] [data-action="account-sign-in"]')!
  await act(async () => { agySignIn.click() })
  await settle()
  assert.equal(document.querySelector("[data-account-login]") !== null, true, "clicking inline Sign in opens login dialog")
  assert.equal(
    sent.some(request => "StartProviderLogin" in request && (request.StartProviderLogin as { readonly provider?: string }).provider === "antigravity"),
    true,
    "clicking inline Sign in starts provider login for antigravity",
  )

  // Menu keeps unknown accounts usable for default/copy actions.
  await act(async () => { host.querySelector<HTMLElement>('[data-settings-account="codex-1"] [data-action="account-options"]')!.click() })
  await settle()
  const useDefaultItem = document.querySelector<HTMLButtonElement>('[data-account-action="default"]')
  assert.equal(useDefaultItem !== null, true)
  assert.equal(useDefaultItem?.getAttribute("data-tooltip"), null, "unknown account stays usable in options menu")
})

test("row 2585: Sign-in not checked inline Sign in button is disabled while disconnected", async t => {
  setProviderRegistry([{ id: "codex", display_name: "Codex", backends: [], hosts_third_party_models: false }])
  const profile = { owner_user_id: "owner", provider: "codex", profile_id: "codex-1", label: "codex-1", origin: "default", is_default: true, auth_state: "unknown" }
  const offlineKernel = { id: "k1", name: "Machine", connectivity: { state: "offline" } } as unknown as OutlineKernel
  const registry = new ProviderAccountsRegistry({
    kernels: createStore({ byId: { k1: { link: { state: "closed" } } } }) as never,
    relayPublicKey: async () => "key",
    watchKernelResource: ((_kernel: unknown, resource: { readonly name: string; readonly sanitize: (value: unknown) => unknown }, _params: unknown, _options: unknown, onValue: (value: unknown) => void) => {
      if (resource.name === providerAccountsResource.name) onValue(resource.sanitize({ profiles: [profile] }))
      return () => {}
    }) as never,
    requestKernel: (async () => new Promise(() => {})) as never,
  })
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => { await act(async () => { root.unmount() }); registry.close(); host.remove() })
  await act(async () => { root.render(<Accounts services={{ registry, openVault: () => {}, notify: () => {} }} kernels={[offlineKernel]} kernel={offlineKernel} />) })
  await settle()

  const signInBtn = host.querySelector<HTMLButtonElement>('[data-settings-account="codex-1"] [data-action="account-sign-in"]')
  assert.equal(signInBtn !== null, true, "disconnected unknown row still renders inline Sign in button")
  assert.equal(signInBtn?.disabled, true, "disconnected inline Sign in button must be disabled")
})

test("row 2585: expired and error rows keep inline Sign in while authenticated omits it", async t => {
  for (const authState of ["expired", "error"] as const) {
    const { host } = await show(t, undefined, authState)
    assert.equal(
      host.querySelector('[data-settings-account="default"] [data-action="account-sign-in"]') !== null,
      true,
      `${authState} row must render an inline Sign in button`,
    )
  }
})

test("removing an account shows an inline Undo row in its provider section and Undo restores it on both open pages", async t => {
  setProviderRegistry([{ id: "codex", display_name: "Codex", backends: [], hosts_third_party_models: false }])
  let profiles: Record<string, unknown>[] = [
    { owner_user_id: "owner", provider: "codex", profile_id: "primary", label: "Primary", origin: "chariox_created", is_default: true, auth_state: "authenticated" },
    { owner_user_id: "owner", provider: "codex", profile_id: "spare", label: "Spare", origin: "chariox_created", is_default: false, auth_state: "authenticated" },
  ]
  let pendingRemovals: Record<string, unknown>[] = []
  let removedProfile: Record<string, unknown> | null = null
  const listeners: Array<{ readonly name: string; readonly push: (v: unknown) => void }> = []
  const sent: Record<string, unknown>[] = []
  const pushAll = () => {
    for (const listener of listeners) {
      if (listener.name === providerAccountsResource.name) listener.push(providerAccountsResource.sanitize({ profiles }))
      if (listener.name === providerAccountRemovalsResource.name) listener.push(providerAccountRemovalsResource.sanitize({ pending_removals: pendingRemovals }))
    }
  }
  const makeRegistry = () => new ProviderAccountsRegistry({
    kernels: createStore({ byId: { k1: { link: { state: "ready", protocol: 1145 } } } }) as never,
    relayPublicKey: async () => "key",
    watchKernelResource: ((_kernel: unknown, resource: { readonly name: string; readonly sanitize: (value: unknown) => unknown }, _params: unknown, _options: unknown, onValue: (value: unknown) => void) => {
      const entry = { name: resource.name, push: onValue }
      listeners.push(entry)
      if (resource.name === providerAccountsResource.name) onValue(resource.sanitize({ profiles }))
      if (resource.name === providerAccountRemovalsResource.name) onValue(resource.sanitize({ pending_removals: pendingRemovals }))
      return () => { const i = listeners.indexOf(entry); if (i >= 0) listeners.splice(i, 1) }
    }) as never,
    requestKernel: (async (_kernel: unknown, request: Record<string, unknown>) => {
      sent.push(request)
      if ("ListProviderAccountProfiles" in request) return { ProviderAccountProfilesListed: { profiles, pending_removals: pendingRemovals } }
      if ("RemoveProviderAccountProfile" in request) {
        const req = request.RemoveProviderAccountProfile as { provider: string; account_profile: string }
        const idx = profiles.findIndex(p => p.provider === req.provider && p.profile_id === req.account_profile)
        removedProfile = profiles.splice(idx, 1)[0]!
        const now = Date.now()
        const pending = {
          removal_id: "acct-rm-ui-1",
          provider: req.provider,
          profile_id: req.account_profile,
          label: String(removedProfile.label),
          removed_at_ms: now,
          undo_display_ms: 5_000,
          undo_display_until_ms: now + 5_000,
          finalize_at_ms: now + 7_000,
        }
        pendingRemovals = [pending]
        queueMicrotask(pushAll)
        return { ProviderAccountProfileRemoved: { profile: removedProfile, pending_removal: pending } }
      }
      if ("UndoRemoveProviderAccountProfile" in request) {
        const req = request.UndoRemoveProviderAccountProfile as { removal_id: string }
        assert.equal(req.removal_id, "acct-rm-ui-1")
        const alreadyUndone = pendingRemovals.length === 0
        pendingRemovals = []
        if (removedProfile && !profiles.some(p => p.profile_id === removedProfile!.profile_id)) {
          profiles = [...profiles, removedProfile]
        }
        queueMicrotask(pushAll)
        return { ProviderAccountProfileRemovalUndone: { profile: removedProfile, already_undone: alreadyUndone } }
      }
      return {}
    }) as never,
  })

  const reg1 = makeRegistry()
  const reg2 = makeRegistry()
  const host1 = document.body.appendChild(document.createElement("div"))
  const host2 = document.body.appendChild(document.createElement("div"))
  const root1 = createRoot(host1)
  const root2 = createRoot(host2)
  t.after(async () => {
    await act(async () => { root1.unmount(); root2.unmount() })
    reg1.close(); reg2.close()
    host1.remove(); host2.remove()
  })
  await act(async () => {
    root1.render(<Accounts services={{ registry: reg1, openVault: () => {}, notify: () => {} }} kernels={[kernel]} kernel={kernel} />)
    root2.render(<Accounts services={{ registry: reg2, openVault: () => {}, notify: () => {} }} kernels={[kernel]} kernel={kernel} />)
  })
  await settle()

  // Remove Spare from page 1.
  await act(async () => { host1.querySelector<HTMLButtonElement>('[data-settings-account="spare"] [data-action="account-options"]')!.click() })
  await settle()
  await act(async () => { document.querySelector<HTMLButtonElement>('[data-account-action="remove"]')!.click() })
  await settle()
  await act(async () => { document.querySelector<HTMLButtonElement>('[data-remove-account] .settings-account-remove')!.click() })
  await settle()

  // Both open pages show the inline Undo row inside the Codex section (no new box).
  for (const [label, host] of [["page 1", host1], ["page 2", host2]] as const) {
    const codexGroup = host.querySelector('[data-account-provider="codex"]')!
    const pendingRow = codexGroup.querySelector('[data-pending-account-removal="acct-rm-ui-1"]')
    assert.ok(pendingRow, `${label} must show inline Undo row inside its provider section`)
    assert.match(pendingRow.textContent ?? "", /Removed Spare/)
    assert.equal(codexGroup.querySelector('[data-settings-account="spare"]'), null)
  }

  // Undo from page 2 restores the account on both open pages.
  await act(async () => { host2.querySelector<HTMLButtonElement>('[data-pending-account-removal="acct-rm-ui-1"] [data-action="undo-remove-account"]')!.click() })
  await settle()
  assert.equal(sent.some(req => "UndoRemoveProviderAccountProfile" in req), true)
  for (const [label, host] of [["page 1", host1], ["page 2", host2]] as const) {
    assert.equal(host.querySelector('[data-pending-account-removal="acct-rm-ui-1"]'), null, `${label} Undo row vanishes after Undo`)
    assert.ok(host.querySelector('[data-settings-account="spare"]'), `${label} restores Spare row`)
  }
})
