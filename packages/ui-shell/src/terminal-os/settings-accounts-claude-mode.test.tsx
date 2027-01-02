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
import { designSystemStyles } from "../styles/design-system.js"
import { phoneServiceStyles } from "./phone-service-styles.js"

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })
const kernel = { id: "k1", name: "Machine", connectivity: { state: "connected", protocol: 1177 } } as unknown as OutlineKernel

test("Row 3419: Claude accounts show Standard/Interactive choice with exact info popovers and send SetProviderAccountClaudeMode; non-Claude accounts do not", async t => {
  setProviderRegistry([
    {
      id: "claude",
      display_name: "Claude",
      backends: [{ id: "claude-p", label: "Claude" }, { id: "claude-headless", label: "Claude" }],
      hosts_third_party_models: false,
      reports_usage_meters: true,
    },
    {
      id: "codex",
      display_name: "Codex",
      backends: [{ id: "codex", label: "Codex" }],
      hosts_third_party_models: false,
      reports_usage_meters: true,
    },
  ])

  let profiles = [
    { owner_user_id: "owner", provider: "claude", profile_id: "default", label: "Work Claude", origin: "default", is_default: true, auth_state: "authenticated" },
    { owner_user_id: "owner", provider: "codex", profile_id: "default", label: "Work Codex", origin: "default", is_default: true, auth_state: "authenticated" },
  ] as Record<string, unknown>[]
  const sent: Record<string, unknown>[] = []
  const registry = new ProviderAccountsRegistry({
    kernels: createStore({ byId: { k1: { link: { state: "ready", protocol: 1177 } } } }) as never,
    relayPublicKey: async () => "key",
    watchKernelResource: ((_kernel: unknown, resource: { readonly name: string; readonly sanitize: (value: unknown) => unknown }, _params: unknown, _options: unknown, onValue: (value: unknown) => void) => {
      if (resource.name === providerAccountsResource.name) onValue(resource.sanitize({ profiles }))
      return () => {}
    }) as never,
    requestKernel: (async (_kernel: unknown, request: Record<string, unknown>) => {
      sent.push(request)
      if ("SetProviderAccountClaudeMode" in request) {
        const req = request.SetProviderAccountClaudeMode as { provider: string; account_profile: string; claude_mode: string }
        profiles = profiles.map(p => p.provider === req.provider && p.profile_id === req.account_profile ? { ...p, claude_mode: req.claude_mode } : p)
        const updated = profiles.find(p => p.provider === req.provider && p.profile_id === req.account_profile)!
        return { ProviderAccountProfile: { profile: updated } }
      }
      if ("ListProviderAccountProfiles" in request) return { ProviderAccountProfilesListed: { profiles } }
      return new Promise(() => {})
    }) as never,
  })

  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    registry.close()
    host.remove()
    clearProviderRegistry()
  })

  await act(async () => { root.render(<Accounts services={{ registry, openVault: () => {}, notify: () => {} }} kernels={[kernel]} kernel={kernel} />) })
  await settle()

  const claudeGroup = host.querySelector<HTMLElement>('[data-account-provider="claude"]')!
  const codexGroup = host.querySelector<HTMLElement>('[data-account-provider="codex"]')!
  assert.ok(claudeGroup.querySelector('[data-account-claude-mode="standard"]'), "missing claude_mode defaults to standard")
  assert.equal(codexGroup.querySelector("[data-account-claude-mode]"), null, "Codex accounts do not show Claude mode")

  // Standard info popover wording and Anthropic's terms link.
  const stdInfoBtn = claudeGroup.querySelector<HTMLButtonElement>('button[aria-label="About Standard mode"]')!
  await act(async () => { stdInfoBtn.click() })
  await settle()
  const stdPopover = document.querySelector<HTMLElement>("[data-info-popover]")!
  assert.equal(
    stdPopover.textContent?.trim(),
    "Chariox talks to Claude directly (claude -p). The fastest way. It might require API credits: see Anthropic's terms.",
  )
  const termsLink = stdPopover.querySelector<HTMLAnchorElement>("a")!
  assert.equal(termsLink.textContent, "Anthropic's terms")
  assert.equal(termsLink.getAttribute("href"), "https://support.claude.com/en/articles/15036540")
  await act(async () => { stdInfoBtn.click() })
  await settle()

  // Interactive info popover wording.
  const intInfoBtn = claudeGroup.querySelector<HTMLButtonElement>('button[aria-label="About Interactive mode"]')!
  await act(async () => { intInfoBtn.click() })
  await settle()
  const intPopover = document.querySelector<HTMLElement>("[data-info-popover]")!
  assert.equal(
    intPopover.textContent?.trim(),
    "Chariox works through Claude's own screen, as you would yourself. A little slower. Uses your Claude plan.",
  )
  await act(async () => { intInfoBtn.click() })
  await settle()

  // Switching to Interactive sends SetProviderAccountClaudeMode and updates state.
  const interactiveRadio = claudeGroup.querySelector<HTMLInputElement>('input[data-claude-mode-choice="interactive"]')!
  await act(async () => { interactiveRadio.click() })
  await settle()
  assert.deepEqual(sent[0], {
    SetProviderAccountClaudeMode: {
      provider: "claude",
      account_profile: "default",
      claude_mode: "interactive",
      everywhere: true,
    },
  })
  assert.ok(claudeGroup.querySelector('[data-account-claude-mode="interactive"]'))
  assert.equal(interactiveRadio.checked, true)
})

test("Row 3419 phone: .ds-radio stays 16x16 circular and phone-service-styles excludes radio inputs from 44px min-height", () => {
  assert.match(
    designSystemStyles,
    /\.ds-radio\s*\{[^}]*width:\s*calc\(var\(--px\)\*16\);[^}]*height:\s*calc\(var\(--px\)\*16\);[^}]*min-width:\s*calc\(var\(--px\)\*16\);[^}]*min-height:\s*calc\(var\(--px\)\*16\);/,
  )
  assert.doesNotMatch(
    phoneServiceStyles,
    /input:not\(\[type=checkbox\]\)/,
    "phone touch-target rules must exclude [type=radio] alongside [type=checkbox] so radios do not stretch into 16x44 ovals",
  )
  assert.match(phoneServiceStyles, /input:not\(\[type=checkbox\],\[type=radio\]\)/)
})
