// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { clearProviderRegistry, createStore, setProviderRegistry, type OutlineKernel } from "@chariox/terminal-domain"
import { providerAccountsResource, ProviderAccountsRegistry } from "@chariox/terminal-domain/provider-accounts"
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
      { value: "terminal", label: "Claude (this machine)" },
      { value: "setup_token", label: "Claude (other machines)", only_when_preferred: true },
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
  const choice = form.querySelector<HTMLSelectElement>('select[aria-label="Sign-in"]')!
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
  assert.equal(form.querySelector('select[aria-label="Sign-in"]'), null)
  assert.match(form.textContent!, /Claude \(this machine\)/)
  assert.doesNotMatch(form.textContent!, /setup token/)
})

test("row 1596: on the person's own computer a signed-in Claude account offers the subscription first and can renew its setup token", async t => {
  const { host, sent } = await show(t, "terminal", "authenticated")
  await act(async () => { host.querySelector<HTMLElement>('[data-action="account-options"]')!.click() })
  await settle()
  await act(async () => { document.querySelector<HTMLElement>('[data-account-action="sign-in"]')!.click() })
  await settle()
  const dialog = document.querySelector<HTMLElement>("[data-account-login]")!
  const choice = dialog.querySelector<HTMLSelectElement>('select[aria-label="Sign-in"]')!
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
    "Chariox deletes the sign-in and account folder it manages here. Linked folders and copies on other machines stay.")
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

  // Default account hides the redundant "Use by default" menu item ("Default" is already shown on the row).
  await act(async () => { host.querySelector<HTMLElement>('[data-settings-account="codex-1"] [data-action="account-options"]')!.click() })
  await settle()
  assert.equal(document.querySelector<HTMLButtonElement>('[data-account-action="default"]'), null, "default account hides Use by default")
  assert.ok(document.querySelector<HTMLButtonElement>('[data-account-action="sign-in"]'), "Sign in remains in menu")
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

test("row 3288: optional AddDialog name, push-only Use on another machine menu, Change it everywhere switch ticked on, no bottom copy section, deduplicated email & pending peers", async t => {
  setProviderRegistry([{ id: "claude", display_name: "Claude", backends: [], hosts_third_party_models: false }])
  const secondKernel = { id: "k2", name: "Studio Mac", connectivity: { state: "connected", protocol: 1159 } } as unknown as OutlineKernel
  const profiles = [{
    owner_user_id: "owner",
    provider: "claude",
    profile_id: "claude-alice",
    label: "alice@one.example",
    origin: "default",
    is_default: true,
    auth_state: "authenticated",
    identity_summary: "alice@one.example",
    plan: "Max",
    pending_rename_peers: ["Studio Mac"],
  }]
  const sent: Record<string, unknown>[] = []
  const registry = new ProviderAccountsRegistry({
    kernels: createStore({ byId: { k1: { link: { state: "ready", protocol: 1159 } }, k2: { link: { state: "ready", protocol: 1159 } } } }) as never,
    relayPublicKey: async () => "key",
    watchKernelResource: ((_kernel: unknown, resource: { readonly name: string; readonly sanitize: (value: unknown) => unknown }, _params: unknown, _options: unknown, onValue: (value: unknown) => void) => {
      if (resource.name === providerAccountsResource.name) onValue(resource.sanitize({ profiles }))
      return () => {}
    }) as never,
    requestKernel: (async (_kernel: unknown, request: Record<string, unknown>) => {
      sent.push(request)
      if ("CreateProviderAccountProfile" in request) {
        return { ProviderAccountProfile: { profile: { ...profiles[0], profile_id: "claude-2", label: "claude2", origin: "chariox_created", is_default: false, pending_rename_peers: [] } } }
      }
      if ("StartProviderLogin" in request) {
        return { ProviderLoginStarted: { login: { provider: "claude", account_profile: "claude-2", login_id: "login-2", login_kind: "terminal" } } }
      }
      if ("RenameProviderAccountProfile" in request) {
        const req = request.RenameProviderAccountProfile as { label: string }
        return { ProviderAccountProfile: { profile: { ...profiles[0], label: req.label } } }
      }
      if ("ListProviderAccountProfiles" in request) return { ProviderAccountProfilesListed: { profiles } }
      return {}
    }) as never,
  })
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => { await act(async () => { root.unmount() }); registry.close(); host.remove() })
  await act(async () => { root.render(<Accounts services={{ registry, openVault: () => {}, notify: () => {} }} kernels={[kernel, secondKernel]} kernel={kernel} />) })
  await settle()

  // 1. No bottom "Copy login from another machine" section.
  assert.doesNotMatch(host.textContent!, /Copy login from another machine/)
  // 2. Identical email omitted from subtitle, pending rename peer shown quietly (no alert role) and clears automatically when resolved/removed.
  const rowEl = host.querySelector('[data-settings-account="claude-alice"]')!
  const rowText = rowEl.textContent ?? ""
  assert.equal((rowText.match(/alice@one\.example/g) ?? []).length, 1, "email identical to label must not repeat in subtitle")
  const pendingNote = rowEl.querySelector("[data-account-pending-renames]")!
  assert.ok(pendingNote, "pending rename peer must be visible on the row")
  assert.equal(pendingNote.getAttribute("role"), null, "pending rename note must stay quiet without alert role")
  assert.match(pendingNote.textContent ?? "", /Studio Mac/)

  // Simulate peer returning or being removed -> pending_rename_peers clears automatically with no user action.
  const accountsModel = registry.forKernel(kernel.id, (await import("@chariox/terminal-domain/dist/provider-accounts/model.js")).ProviderAccountsModel)
  await act(async () => { accountsModel.show([{ ...profiles[0], pending_rename_peers: [] } as never]) })
  await settle()
  assert.equal(host.querySelector('[data-settings-account="claude-alice"] [data-account-pending-renames]'), null, "pending note disappears by itself once machine returns or is removed")
  await act(async () => { accountsModel.show(profiles as never) })
  await settle()

  // 3. AddDialog allows blank Name with concise "Optional" placeholder.
  await act(async () => { host.querySelector<HTMLElement>('[data-account-provider="claude"] [data-action="add-account"]')!.click() })
  await settle()
  const form = document.querySelector<HTMLFormElement>("form[data-add-account]")!
  const nameInput = form.querySelector<HTMLInputElement>('input[aria-label="Name"]')!
  assert.equal(nameInput.required, false, "AddDialog Name must be optional")
  assert.equal(nameInput.placeholder, "Optional", "AddDialog Name placeholder stays short for 390px phone")
  const submitBtn = form.querySelector<HTMLButtonElement>('button[type="submit"]')!
  assert.equal(submitBtn.disabled, false, "Add & sign in must be enabled with blank Name")
  await act(async () => { form.dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true })) })
  await settle()
  assert.deepEqual(sent.find(r => "CreateProviderAccountProfile" in r), { CreateProviderAccountProfile: { provider: "claude", label: "" } })
  // Close login dialog
  await act(async () => { document.querySelector<HTMLButtonElement>("[data-account-login] button")?.click() })
  await settle()

  // 4. AccountMenu hides "Use by default" on the default account, keeps Sign in, uses "Use on another machine", and Rename has "Change it everywhere" ticked ON.
  await act(async () => { host.querySelector<HTMLElement>('[data-action="account-options"]')!.click() })
  await settle()
  const menuEl = document.querySelector("[data-account-menu]")!
  assert.equal(menuEl.querySelector('[data-account-action="default"]'), null, "default account omits Use by default")
  assert.ok(menuEl.querySelector('[data-account-action="sign-in"]'), "Sign in stays in menu")
  const copyBtn = menuEl.querySelector<HTMLButtonElement>('[data-account-action="copy"]')!
  assert.equal(copyBtn.textContent, "Use on another machine")
  await act(async () => { menuEl.querySelector<HTMLElement>('[data-account-action="rename"]')!.click() })
  await settle()
  const renameForm = document.querySelector<HTMLFormElement>("[data-account-menu] form")!
  assert.match(renameForm.textContent!, /Change it everywhere/)
  assert.doesNotMatch(renameForm.textContent!, /confirmation modal|connected machines/i)
  const sw = renameForm.querySelector<HTMLInputElement>('input[role="switch"][data-account-rename-everywhere]')!
  assert.equal(sw.checked, true, "Change it everywhere must be ticked ON from the start")
  const saveBtn = renameForm.querySelector<HTMLButtonElement>('button[data-action="save-account-rename"]')!
  assert.ok(saveBtn.classList.contains("ds-button") && saveBtn.type === "submit", "rename Save uses design-system Button with type=submit")
  const renameInput = renameForm.querySelector<HTMLInputElement>('input[name="label"]')!
  await act(async () => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(renameInput), "value")!.set!.call(renameInput, "Work Claude")
    renameInput.dispatchEvent(new window.Event("input", { bubbles: true }))
  })
  await act(async () => { renameForm.dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true })) })
  await settle()
  assert.deepEqual(
    sent.find(r => "RenameProviderAccountProfile" in r),
    { RenameProviderAccountProfile: { provider: "claude", account_profile: "claude-alice", label: "Work Claude", everywhere: true } },
  )

  // 5. Toggling "Change it everywhere" OFF sends everywhere: false.
  await act(async () => { host.querySelector<HTMLElement>('[data-action="account-options"]')!.click() })
  await settle()
  await act(async () => { document.querySelector<HTMLElement>('[data-account-action="rename"]')!.click() })
  await settle()
  const renameForm2 = document.querySelector<HTMLFormElement>("[data-account-menu] form")!
  const sw2 = renameForm2.querySelector<HTMLInputElement>('input[role="switch"][data-account-rename-everywhere]')!
  assert.equal(sw2.checked, true, "reopening Rename starts ticked ON again")
  await act(async () => { sw2.click() })
  assert.equal(sw2.checked, false)
  const renameInput2 = renameForm2.querySelector<HTMLInputElement>('input[name="label"]')!
  await act(async () => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(renameInput2), "value")!.set!.call(renameInput2, "Local Claude")
    renameInput2.dispatchEvent(new window.Event("input", { bubbles: true }))
  })
  await act(async () => { renameForm2.dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true })) })
  await settle()
  assert.deepEqual(
    sent.filter(r => "RenameProviderAccountProfile" in r).at(-1),
    { RenameProviderAccountProfile: { provider: "claude", account_profile: "claude-alice", label: "Local Claude", everywhere: false } },
  )
})

test("row 3288: group headings show Antigravity, Claude, Codex, OpenCode on first render before provider registry loads", async (t) => {
  clearProviderRegistry()
  const profiles = [
    { owner_user_id: "owner", provider: "antigravity", profile_id: "ag1", label: "alice", origin: "chariox_created", is_default: true, auth_state: "authenticated" },
    { owner_user_id: "owner", provider: "claude", profile_id: "cl1", label: "alice", origin: "chariox_created", is_default: true, auth_state: "authenticated" },
    { owner_user_id: "owner", provider: "codex", profile_id: "cx1", label: "alice", origin: "chariox_created", is_default: true, auth_state: "authenticated" },
    { owner_user_id: "owner", provider: "opencode", profile_id: "oc1", label: "alice", origin: "chariox_created", is_default: true, auth_state: "authenticated" },
  ]
  const registry = new ProviderAccountsRegistry({
    kernels: createStore({ byId: { k1: { link: { state: "ready", protocol: 1159 } } } }) as never,
    relayPublicKey: async () => "key",
    watchKernelResource: ((_kernel: unknown, resource: { readonly name: string; readonly sanitize: (value: unknown) => unknown }, _params: unknown, _options: unknown, onValue: (value: unknown) => void) => {
      if (resource.name === providerAccountsResource.name) onValue(resource.sanitize({ profiles }))
      return () => {}
    }) as never,
    requestKernel: (async () => ({ ProviderAccountProfilesListed: { profiles } })) as never,
  })
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => { await act(async () => { root.unmount() }); host.remove() })
  await act(async () => {
    root.render(<Accounts services={{ registry, openVault: () => {}, notify: () => {} }} kernels={[kernel]} kernel={kernel} />)
  })
  await settle()
  const headings = [...host.querySelectorAll<HTMLElement>("[data-account-provider] h3.settings-window-section")].map(el => el.textContent?.trim())
  assert.deepEqual(headings, ["Antigravity", "Claude", "Codex", "OpenCode"])
})
