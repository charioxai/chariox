// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createStore, type AgentRef, type PromptFailure, type PromptService } from "@chariox/terminal-domain"
import { registerRecordedKernelProviders } from "@chariox/terminal-domain/dist/kernel-wire/recorded-kernel-wire.fixture.js"
import { SendFailure } from "./prompt-failures.js"
import { OpenAccountsContext } from "./pane-turn-info.js"

registerRecordedKernelProviders()

const agent: AgentRef = { kernelId: "k1" as AgentRef["kernelId"], sessionId: "room-1", agentId: "agent-1" }

async function render(t: { after(fn: () => void): void }, failures: readonly PromptFailure[], opened: string[]) {
  const dom = new JSDOM('<!doctype html><div id="app"></div>', { pretendToBeVisual: true })
  Object.assign(globalThis, { window: dom.window, document: dom.window.document, IS_REACT_ACT_ENVIRONMENT: true })
  const root = createRoot(dom.window.document.getElementById("app")!)
  const prompts = { failures: createStore(failures) } as unknown as PromptService
  t.after(() => { void act(async () => { root.unmount() }).then(() => dom.window.close()) })
  await act(async () => { root.render(<OpenAccountsContext.Provider value={kernelId => opened.push(kernelId)}><SendFailure prompts={prompts} agent={agent} /></OpenAccountsContext.Provider>) })
  return dom.window.document
}

test("UIHC-FAILED-SEND a prompt the kernel refused says why in the pane and offers to sign the provider in", async t => {
  const opened: string[] = []
  const document = await render(t, [{ agent, action: "send", kernelName: "studio", cause: { kind: "refused", reason: "claude account `Work`: not authenticated; authenticate or reconnect it in Provider Accounts, then retry (code=provider_profile_unauthenticated retryable=false)" } }], opened)
  const alert = document.querySelector("[role=alert]")!
  // b06 C13: the reason read like a log line in small code type; it is now the plain first line, and the action names the provider.
  assert.equal(alert.querySelector("p")?.textContent, "Claude is signed out, so this prompt was not sent.")
  assert.ok(alert.querySelector("code") === null, "no account id or code words")
  assert.doesNotMatch(alert.textContent ?? "", /authenticate|Provider Accounts|code=/)
  const button = [...alert.querySelectorAll("button")].find(button => button.textContent === "Sign in to Claude")!
  await act(async () => { button.click() })
  assert.deepEqual(opened, ["k1"])
})

test("UIHC-FAILED-SEND another agent's refusal, a refused Stop and an unconfirmed send draw nothing here", async t => {
  const document = await render(t, [
    { agent: { ...agent, agentId: "agent-2" }, action: "send", kernelName: "studio", cause: { kind: "refused", reason: "The Room is closed (code=session_closed retryable=false)" } },
    { agent, action: "send", kernelName: "studio", cause: { kind: "refused", reason: "The kernel did not confirm this prompt. Your draft is kept; check the Room before retrying." } },
    { agent, action: "stop", kernelName: "studio", cause: { kind: "refused", reason: "No turn is running (code=no_active_prompt retryable=false)" } },
  ], [])
  assert.ok(document.querySelector("[role=alert]") === null)
})

test("dp-S1 a prompt refused because the kernel needs an update says so in the pane", async t => {
  const document = await render(t, [{ agent, action: "send", kernelName: "studio", cause: { kind: "needs-update" } }], [])
  const alert = document.querySelector("[role=alert]")
  assert.ok(alert, "drawn: the draft is back and the person must be told why")
  assert.match(alert.textContent ?? "", /studio needs an update, so this prompt was not sent\./)
  assert.match(alert.textContent ?? "", /Update this machine\./)
})

test("row 2135 a prompt refused because the machine can no longer save says so in the pane, once and without a retry", async t => {
  const document = await render(t, [{ agent, action: "send", kernelName: "studio", cause: { kind: "saving-stopped" } }], [])
  const alerts = document.querySelectorAll("[role=alert]")
  assert.equal(alerts.length, 1)
  assert.equal(alerts[0]!.textContent, "studio can no longer save, so this prompt was not sent.Your draft is still in the Prompt bar. Its notice in the Notification center says what to do now.")
  assert.equal(alerts[0]!.querySelector("button"), null, "sending again cannot help")
})

test("unauthenticated provider refusal wrapped in kernel/local transport shows one plain sentence + Sign in action without internal wording", async t => {
  for (const [reason, expectedLine, expectedButton] of [
    [
      "kernel transport `handle kernel response` failed: claude account `x`: not authenticated; choose Sign in for this account in Provider Accounts, then retry",
      "Claude is signed out, so this prompt was not sent.",
      "Sign in to Claude",
    ],
    [
      "local transport `submit prompt` failed: codex account `codex-1`: not authenticated; authenticate or reconnect it in Provider Accounts, then retry (code=provider_profile_unauthenticated retryable=false)",
      "Codex is signed out, so this prompt was not sent.",
      "Sign in to Codex",
    ],
    [
      "kernel transport `handle kernel response` failed: provider profile is not authenticated; choose Sign in for this account in Provider Accounts, then retry (code=provider_profile_unauthenticated retryable=false)",
      "This provider is signed out, so this prompt was not sent.",
      "Sign in",
    ],
  ] as const) {
    const opened: string[] = []
    const document = await render(t, [{ agent, action: "send", kernelName: "studio", cause: { kind: "refused", reason } }], opened)
    const alert = document.querySelector("[role=alert]")!
    assert.ok(alert, reason)
    assert.equal(alert.querySelector("p")?.textContent, expectedLine)
    assert.ok(alert.querySelector("code") === null, "no account id or code words")
    assert.doesNotMatch(alert.textContent ?? "", /kernel transport|handle kernel response|local transport|not authenticated|Provider Accounts|code=/i)
    const button = [...alert.querySelectorAll("button")].find(candidate => candidate.textContent === expectedButton)!
    assert.ok(button, expectedButton)
    await act(async () => { button.click() })
    assert.deepEqual(opened, ["k1"])
  }
})

test("a provider-account refusal that is not a sign-out keeps the kernel's reason and is not called signed out", async t => {
  for (const [reason, expectedLine, expectedButton] of [
    [
      "kernel transport `handle kernel response` failed: codex account `work`: usage allowance and credits are exhausted; select another account in Provider Accounts (code=provider_profile_usage_exhausted retryable=false)",
      "This prompt was not sent: Codex account work: usage allowance and credits are exhausted; select another account in Provider Accounts.",
      "Open Accounts",
    ],
    [
      "local transport `submit prompt` failed: claude account `team`: not registered for this owner on this kernel; select or reconnect an account in Provider Accounts (code=provider_profile_unavailable retryable=false)",
      "This prompt was not sent: Claude account team: not registered for this owner on this kernel; select or reconnect an account in Provider Accounts.",
      "Open Accounts",
    ],
    [
      "codex account `work`: has not been verified; retry, or choose Sign in for this account in Provider Accounts (code=provider_profile_unverified retryable=true)",
      "This prompt was not sent: Codex account work: has not been verified; retry, or choose Sign in for this account in Provider Accounts.",
      "Sign in",
    ],
  ] as const) {
    const opened: string[] = []
    const document = await render(t, [{ agent, action: "send", kernelName: "studio", cause: { kind: "refused", reason } }], opened)
    const alert = document.querySelector("[role=alert]")!
    assert.ok(alert, reason)
    assert.equal(alert.querySelector("p")?.textContent, expectedLine)
    assert.doesNotMatch(alert.textContent ?? "", /signed out|kernel transport|local transport|code=/i)
    assert.deepEqual([...alert.querySelectorAll("button")].map(button => button.textContent), [expectedButton])
    await act(async () => { alert.querySelector("button")!.click() })
    assert.deepEqual(opened, ["k1"])
  }
})

test("an exhausted provider account's refusal shows its meter and reset time as the kernel wrote them, with Open Accounts", async t => {
  const opened: string[] = []
  const reason = "kernel transport `handle kernel response` failed: agent `agent-1` (using the default antigravity account) needs antigravity account `antigravity-1`: usage allowance is exhausted (Gemini weekly) and resets Dec 20, 9:07pm (UTC); select another account in Provider Accounts (code=provider_profile_usage_exhausted retryable=false)"
  const document = await render(t, [{ agent, action: "send", kernelName: "studio", cause: { kind: "refused", reason } }], opened)
  const alert = document.querySelector("[role=alert]")!
  assert.ok(alert, "the pane says the prompt was not sent")
  assert.equal(alert.querySelector("p")?.textContent, "This prompt was not sent: Agent agent-1 (using the default antigravity account) needs antigravity account antigravity-1: usage allowance is exhausted (Gemini weekly) and resets Dec 20, 9:07pm (UTC); select another account in Provider Accounts.")
  assert.equal(alert.querySelector(".ap-why")?.textContent, "Your draft is still in the Prompt bar. Change it or send it again.")
  assert.doesNotMatch(alert.textContent ?? "", /credits|signed out|kernel transport|code=/i)
  assert.deepEqual([...alert.querySelectorAll("button")].map(button => button.textContent), ["Open Accounts"])
  await act(async () => { alert.querySelector("button")!.click() })
  assert.deepEqual(opened, ["k1"])
})

test("an unauthenticated OpenCode refusal names OpenCode as the product writes it", async t => {
  const document = await render(t, [{ agent, action: "send", kernelName: "studio", cause: { kind: "refused", reason: "kernel transport `handle kernel response` failed: opencode account `zen`: not authenticated; choose Sign in for this account in Provider Accounts, then retry (code=provider_profile_unauthenticated retryable=false)" } }], [])
  const alert = document.querySelector("[role=alert]")!
  assert.equal(alert.querySelector("p")?.textContent, "OpenCode is signed out, so this prompt was not sent.")
  assert.deepEqual([...alert.querySelectorAll("button")].map(button => button.textContent), ["Sign in to OpenCode"])
})

test("the kernel's own unauthenticated refusal (agent `x` needs <provider> account) names the provider on its Sign in action", async t => {
  const opened: string[] = []
  const document = await render(t, [{ agent, action: "send", kernelName: "studio", cause: { kind: "refused", reason: "agent `agent-1` needs codex account `codex-1`: not authenticated; choose Sign in for this account in Provider Accounts, then retry (code=provider_profile_unauthenticated retryable=false)" } }], opened)
  const alert = document.querySelector("[role=alert]")!
  assert.equal(alert.querySelector("p")?.textContent, "Codex is signed out, so this prompt was not sent.")
  assert.deepEqual([...alert.querySelectorAll("button")].map(button => button.textContent), ["Sign in to Codex"])
})
