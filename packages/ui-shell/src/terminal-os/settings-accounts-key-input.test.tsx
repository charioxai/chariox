// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1814: provider account API key / token sign-in uses SecretKeyInput (one-tap Paste, stripLineBreaks, Show/Hide, Clear)
// and wraps cleanly beside Send on narrow phone screens.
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
import { settingsAccountsStyles } from "./settings-accounts-styles.js"
import { settingsWindowStyles } from "./settings-window-styles.js"
import { buttonStyles } from "./button-styles.js"
import { vaultStyles } from "./programs/vault-styles.js"

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })

const kernelId = "kernel-1814" as KernelId
const kernel: OutlineKernel = {
  id: kernelId,
  name: "My Phone",
  connectivity: { state: "connected", protocol: 1090 },
} as unknown as OutlineKernel

const unauthenticatedProfile: ProviderAccountProfile = {
  owner_user_id: "local",
  provider: "codex",
  profile_id: "default",
  label: "Default",
  origin: "default",
  is_default: true,
  auth_state: "not_configured",
} as ProviderAccountProfile

test("row 1814: provider account login input uses SecretKeyInput with one-tap Paste and strips line breaks", async t => {
  t.mock.method(console, "error", () => {})
  setProviderRegistry([{ id: "codex", display_name: "Codex", hosts_third_party_models: false, backends: [] }])

  const longKey = `sk-proj-${"a".repeat(60)}${"b".repeat(52)}`
  const clipboardText = `  sk-proj-${"a".repeat(60)}\n${"b".repeat(52)}  `
  const origClipboard = Object.getOwnPropertyDescriptor(window.navigator, "clipboard")
  Object.defineProperty(window.navigator, "clipboard", {
    configurable: true,
    value: { readText: async () => clipboardText },
  })

  const sentInputs: string[] = []
  let pollCalls = 0
  const registry = new ProviderAccountsRegistry({
    kernels: createStore({ byId: { [kernelId]: { link: { state: "ready", protocol: 1090 } } } }),
    requestKernel: async (_id: KernelId, request: Record<string, unknown>) => {
      if ("ListProviderAccountProfiles" in request) {
        return { ProviderAccountProfilesListed: { profiles: [unauthenticatedProfile] } }
      }
      if ("StartProviderLogin" in request) {
        return {
          ProviderLoginStarted: {
            login: {
              login_id: "login-1814",
              provider: "codex",
              account_profile: "default",
              login_kind: "terminal",
            },
          },
        }
      }
      if ("GetProviderLoginStatus" in request) {
        pollCalls += 1
        return {
          ProviderLoginStatus: {
            login: {
              login_id: "login-1814",
              provider: "codex",
              account_profile: "default",
              state: "running",
              terminal_output_base64: Buffer.from("Paste your API key:\n").toString("base64"),
              interaction: { custom_choice: { id: "key", label: "API key", placeholder: "sk-..." } },
              message: "Paste your API key.",
            },
          },
        }
      }
      if ("SendProviderLoginInput" in request) {
        const body = request.SendProviderLoginInput as { data_base64: string }
        sentInputs.push(Buffer.from(body.data_base64, "base64").toString("utf8").replace(/[\r\n]+$/, ""))
        return { ProviderLoginInputSent: { login_id: "login-1814" } }
      }
      if ("CancelProviderLogin" in request) {
        return {
          ProviderLoginCancelled: {
            login: {
              login_id: "login-1814",
              provider: "codex",
              account_profile: "default",
              state: "cancelled",
              terminal_output_base64: "",
            },
          },
        }
      }
      return {}
    },
    relayPublicKey: async () => "",
    watchKernelResource: () => () => {},
  } as never)
  registry.forKernel(kernelId, ProviderAccountsModel).show([unauthenticatedProfile])

  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
    clearProviderRegistry()
    if (origClipboard) Object.defineProperty(window.navigator, "clipboard", origClipboard)
    else delete (window.navigator as { clipboard?: unknown }).clipboard
  })

  await act(async () => {
    root.render(
      <Accounts
        services={{ registry, openVault: () => {}, notify: () => {} }}
        kernels={[kernel]}
        kernel={kernel}
      />,
    )
  })
  await settle()

  const signInBtn = host.querySelector<HTMLButtonElement>("[data-action='account-sign-in']")
  assert.equal(signInBtn !== null, true, "Sign in button rendered")
  await act(async () => { signInBtn!.click() })
  await settle()

  // Confirm method if chooser step appears.
  const confirmSignIn = [...document.querySelectorAll<HTMLButtonElement>("[data-account-login] button")]
    .find(btn => btn.textContent?.trim() === "Sign in")
  if (confirmSignIn) {
    await act(async () => { confirmSignIn.click() })
    await settle()
  }
  await settle()
  assert.ok(pollCalls >= 1, "login session polled and received input prompt")

  const secretField = document.querySelector<HTMLElement>("[data-account-login] [data-secret-key-field]")
  assert.equal(secretField !== null, true, "provider login input must render SecretKeyInput with Paste/Show/Clear controls")

  const pasteBtn = document.querySelector<HTMLButtonElement>("[data-account-login] [data-action='paste-secret']")
  assert.equal(pasteBtn !== null, true, "provider login input must offer one-tap Paste button")
  await act(async () => { pasteBtn!.click() })
  await settle()

  const inputEl = document.querySelector<HTMLInputElement>("[data-account-login] [data-secret-key-input]")
  assert.equal(inputEl !== null, true, "SecretKeyInput input element exists")
  assert.equal(inputEl!.value, longKey, "Paste must strip whitespace and line breaks from 100+ char keys")

  const toggleBtn = document.querySelector<HTMLButtonElement>("[data-account-login] [data-action='toggle-secret-visibility']")
  assert.equal(inputEl!.type, "password", "masked by default")
  await act(async () => { toggleBtn!.click() })
  assert.equal(inputEl!.type, "text", "Show button reveals key")

  const footer = document.querySelector<HTMLElement>("[data-account-login] footer.dialog-actions")
  assert.ok(footer, "dialog actions footer rendered")
  const footerLabels = [...footer!.querySelectorAll<HTMLButtonElement>("button")].map(btn => btn.textContent?.trim())
  assert.deepEqual(footerLabels, ["Cancel", "Send"], "Cancel and Send must sit together in footer.dialog-actions in Cancel, Send order")
  assert.equal(document.querySelector("[data-account-login] form.settings-account-input .settings-account-send"), null, "Send must not hang alone inside the input form")

  const sendBtn = footer!.querySelector<HTMLButtonElement>(".settings-account-send")!
  await act(async () => { sendBtn.click() })
  await settle()

  assert.deepEqual(sentInputs, [longKey], "clicking Send in footer sends the exact pasted key")
  assert.equal(inputEl!.value, "", "field clears after sending")

  assert.match(settingsAccountsStyles, /\.settings-account-input\s*\{[^}]*flex-wrap:\s*wrap;/, "settings-account-input wraps cleanly on phone")
  assert.match(settingsAccountsStyles, /\.settings-account-input\s+:is\([^)]*\.secret-key-field[^)]*\)\s*\{[^}]*flex:\s*1 1 auto;[^}]*min-width:\s*0;/, "secret-key-field stretches inside settings-account-input")
  assert.match(settingsWindowStyles, /\.settings-account-input\s+:is\([^)]*\.secret-key-field[^)]*\)\s*\{[^}]*flex:\s*1 1 auto;[^}]*min-width:\s*0;/, "settings-window-styles also stretches secret-key-field")
})

test("row 1814: Vault passphrase sign-in challenge preserves leading and trailing spaces verbatim on Paste", async t => {
  t.mock.method(console, "error", () => {})
  setProviderRegistry([{ id: "claude", display_name: "Claude", hosts_third_party_models: false, backends: [] }])

  const passphraseWithSpaces = " secret passphrase "
  const origClipboard = Object.getOwnPropertyDescriptor(window.navigator, "clipboard")
  Object.defineProperty(window.navigator, "clipboard", {
    configurable: true,
    value: { readText: async () => passphraseWithSpaces },
  })

  const claudeProfile: ProviderAccountProfile = {
    ...unauthenticatedProfile,
    provider: "claude",
  }
  const sentInputs: string[] = []
  const registry = new ProviderAccountsRegistry({
    kernels: createStore({ byId: { [kernelId]: { link: { state: "ready", protocol: 1090 } } } }),
    requestKernel: async (_id: KernelId, request: Record<string, unknown>) => {
      if ("ListProviderAccountProfiles" in request) {
        return { ProviderAccountProfilesListed: { profiles: [claudeProfile] } }
      }
      if ("StartProviderLogin" in request) {
        return {
          ProviderLoginStarted: {
            login: {
              login_id: "login-vault-passphrase",
              provider: "claude",
              account_profile: "default",
              login_kind: "terminal",
            },
          },
        }
      }
      if ("GetProviderLoginStatus" in request) {
        return {
          ProviderLoginStatus: {
            login: {
              login_id: "login-vault-passphrase",
              provider: "claude",
              account_profile: "default",
              state: "running",
              terminal_output_base64: "",
              interaction: { custom_choice: { id: "passphrase", label: "Vault passphrase", placeholder: "Passphrase" } },
              message: "Enter the Chariox Vault passphrase to store the Claude setup token.",
            },
          },
        }
      }
      if ("SendProviderLoginInput" in request) {
        const body = request.SendProviderLoginInput as { data_base64: string }
        sentInputs.push(Buffer.from(body.data_base64, "base64").toString("utf8").replace(/[\r\n]+$/, ""))
        return { ProviderLoginInputSent: { login_id: "login-vault-passphrase" } }
      }
      if ("CancelProviderLogin" in request) {
        return {
          ProviderLoginCancelled: {
            login: {
              login_id: "login-vault-passphrase",
              provider: "claude",
              account_profile: "default",
              state: "cancelled",
            },
          },
        }
      }
      return {}
    },
    relayPublicKey: async () => "",
    watchKernelResource: () => () => {},
  } as never)
  registry.forKernel(kernelId, ProviderAccountsModel).show([claudeProfile])

  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
    clearProviderRegistry()
    if (origClipboard) Object.defineProperty(window.navigator, "clipboard", origClipboard)
    else delete (window.navigator as { clipboard?: unknown }).clipboard
  })

  await act(async () => {
    root.render(
      <Accounts
        services={{ registry, openVault: () => {}, notify: () => {} }}
        kernels={[kernel]}
        kernel={kernel}
      />,
    )
  })
  await settle()

  const signInBtn = host.querySelector<HTMLButtonElement>("[data-action='account-sign-in']")
  assert.ok(signInBtn, "Sign in button rendered")
  await act(async () => { signInBtn!.click() })
  await settle()
  const confirmSignIn = [...document.querySelectorAll<HTMLButtonElement>("[data-account-login] button")]
    .find(btn => btn.textContent?.trim() === "Sign in")
  if (confirmSignIn) {
    await act(async () => { confirmSignIn.click() })
    await settle()
  }
  await settle()

  const pasteBtn = document.querySelector<HTMLButtonElement>("[data-account-login] [data-action='paste-secret']")
  assert.ok(pasteBtn, "Paste button rendered for Vault passphrase challenge")
  await act(async () => { pasteBtn!.click() })
  await settle()

  const inputEl = document.querySelector<HTMLInputElement>("[data-account-login] [data-secret-key-input]")
  assert.equal(inputEl?.value, passphraseWithSpaces, "Paste on Vault passphrase must preserve leading/trailing spaces verbatim")

  const form = document.querySelector<HTMLFormElement>("[data-account-login] form.settings-account-input")!
  await act(async () => { form.dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true })) })
  await settle()

  assert.deepEqual(sentInputs, [passphraseWithSpaces], "submitting sends the exact passphrase including spaces")
})

test("row 1814: phone provider sign-in shows <=60-char computer hint and gives 44px touch targets + field spacing across Accounts and Vault", async t => {
  t.mock.method(console, "error", () => {})
  setProviderRegistry([{ id: "codex", display_name: "Codex", hosts_third_party_models: false, backends: [] }])

  const view = document.defaultView ?? window
  const origMatchMedia = view.matchMedia
  view.matchMedia = ((query: string) => ({
    matches: query.includes("max-width"),
    media: query,
    onchange: null,
    addListener() {},
    removeListener() {},
    addEventListener() {},
    removeEventListener() {},
    dispatchEvent() { return false },
  })) as unknown as typeof window.matchMedia

  const registry = new ProviderAccountsRegistry({
    kernels: createStore({ byId: { [kernelId]: { link: { state: "ready", protocol: 1090 } } } }),
    requestKernel: async (_id: KernelId, request: Record<string, unknown>) => {
      if ("ListProviderAccountProfiles" in request) return { ProviderAccountProfilesListed: { profiles: [unauthenticatedProfile] } }
      if ("StartProviderLogin" in request) {
        return { ProviderLoginStarted: { login: { login_id: "login-phone-hint", provider: "codex", account_profile: "default", login_kind: "terminal" } } }
      }
      if ("GetProviderLoginStatus" in request) {
        return {
          ProviderLoginStatus: {
            login: {
              login_id: "login-phone-hint",
              provider: "codex",
              account_profile: "default",
              state: "running",
              terminal_output_base64: Buffer.from("Paste your API key:\n").toString("base64"),
              auth_url: "https://platform.openai.com/api-keys",
              interaction: { custom_choice: { id: "key", label: "API key", placeholder: "Paste key" } },
              message: "Paste your API key.",
            },
          },
        }
      }
      if ("CancelProviderLogin" in request) {
        return { ProviderLoginCancelled: { login: { login_id: "login-phone-hint", provider: "codex", account_profile: "default", state: "cancelled" } } }
      }
      return {}
    },
    relayPublicKey: async () => "",
    watchKernelResource: () => () => {},
  } as never)
  registry.forKernel(kernelId, ProviderAccountsModel).show([unauthenticatedProfile])

  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
    clearProviderRegistry()
    view.matchMedia = origMatchMedia
  })

  await act(async () => {
    root.render(<Accounts services={{ registry, openVault: () => {}, notify: () => {} }} kernels={[kernel]} kernel={kernel} />)
  })
  await settle()

  await act(async () => { host.querySelector<HTMLButtonElement>("[data-action='account-sign-in']")!.click() })
  await settle()
  const confirmSignIn = [...document.querySelectorAll<HTMLButtonElement>("[data-account-login] button")]
    .find(btn => btn.textContent?.trim() === "Sign in")
  if (confirmSignIn) {
    await act(async () => { confirmSignIn.click() })
    await settle()
  }
  await settle()

  const hint = document.querySelector<HTMLElement>("[data-account-login] [data-secret-key-remote-hint]")
  assert.ok(hint, "phone provider sign-in must show computer-entry hint under the key field")
  const text = hint!.textContent?.trim() ?? ""
  assert.match(text, /computer.*Accounts\.$/, "hint explains doing provider sign-in from computer in Accounts")
  assert.ok(text.length <= 60, `hint must be <= 60 chars, got ${text.length}: ${text}`)

  // Phone touch-target rules must beat .button-inverted.button-inverted / .button-secondary.button-secondary (0,3,0)
  // for Provider sign-in ("Open provider sign-in", "Copy link", "Send", "Use") and Vault ("Generate", "Save", "Cancel").
  assert.match(
    settingsAccountsStyles,
    /@media \(max-width: 700px\)[\s\S]*\[data-account-login\][\s\S]*button-inverted\.button-inverted[\s\S]*min-height:\s*var\(--touch-target\);\s*height:\s*auto;/,
    "phone provider sign-in buttons must override 28px button height to 44px touch target",
  )
  assert.match(
    vaultStyles,
    /@media \(max-width: 700px\)[\s\S]*\.vault-new-actions\s*>\s*:is\(\.button-inverted\.button-inverted,\s*\.button-secondary\.button-secondary\)[\s\S]*min-height:\s*var\(--touch-target\);\s*height:\s*auto;/,
    "phone Vault Generate/Save/Cancel buttons must override 28px button height to 44px touch target",
  )
  assert.match(
    buttonStyles,
    /@media \(max-width: 700px\)\s*\{[^}]*\.secret-key-field\s*\{\s*flex-wrap:\s*wrap;\s*gap:\s*var\(--density-gap\)\s+var\(--density-pad-block\);/,
    "phone SecretKeyInput must give vertical gap (--density-gap) between the field and its buttons below",
  )
})
