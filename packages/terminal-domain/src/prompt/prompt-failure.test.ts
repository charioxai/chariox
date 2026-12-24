// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { runtimeCardCopy } from "@chariox/kernel-client/runtime-card-copy"
import { startKernelDeviceLock } from "../device/kernel-lock.js"
import { connectivityLabel } from "../navigator/kernels-store.js"
import { parseKernelAccessGrants, startKernelAccessGrants } from "../passkeys/kernel-access-grants.js"
import { promptFailureCause, promptFailureEndsWithConnection, type PromptFailure } from "./prompt-failure.js"
import { promptFailureText } from "./prompt-failure-text.js"
import type { KernelId } from "../platform/kernel-link.js"
import { registerRecordedKernelProviders } from "../kernel-wire/recorded-kernel-wire.fixture.js"

registerRecordedKernelProviders()

const agent = { kernelId: "k1" as KernelId, sessionId: "room-1", agentId: "agent-1" }
const failure = (action: PromptFailure["action"], cause: PromptFailure["cause"]): PromptFailure => ({ agent, action, cause, kernelName: "studio" })

test("the cause follows the connection the kernel has now: a connected kernel that failed a request refused it", () => {
  const error = new Error("local transport `submit prompt` failed: The Room is closed (code=session_closed retryable=false)")
  assert.deepEqual(promptFailureCause({ state: "connected", protocol: 572 }, error), { kind: "refused", reason: error.message })
  for (const state of ["offline", "connecting"] as const) assert.deepEqual(promptFailureCause({ state }, error), { kind: "offline" })
  assert.deepEqual(promptFailureCause({ state: "reconnecting", reason: "x" }, error), { kind: "offline" })
  assert.deepEqual(promptFailureCause({ state: "unreachable", reason: "x" }, error), { kind: "offline" })
  assert.deepEqual(promptFailureCause({ state: "access-expired", issuer: "cloud" }, error), { kind: "signed-out", issuer: "cloud" })
})

test("only a refusal outlives the connection coming back", () => {
  assert.equal(promptFailureEndsWithConnection(failure("send", { kind: "refused", reason: "no" })), false)
  assert.equal(promptFailureEndsWithConnection(failure("send", { kind: "offline" })), true)
  assert.equal(promptFailureEndsWithConnection(failure("stop", { kind: "signed-out", issuer: "kernel" })), true)
})

test("each failure says what happened and what the person can do, in plain words", () => {
  const refused = promptFailureText(failure("send", { kind: "refused", reason: "local transport `submit prompt` failed: The Room is closed (code=session_closed retryable=false)" }))
  assert.deepEqual(refused, { what: "studio did not take this prompt: The Room is closed.", todo: "Your draft is still in the Prompt bar. Change it or send it again." })
  assert.deepEqual(promptFailureText(failure("send", { kind: "offline" })), { what: "studio cannot be reached, so this prompt was not sent.", todo: "Your draft is still in the Prompt bar. It can be sent when the machine is back." })
  assert.deepEqual(promptFailureText(failure("send", { kind: "signed-out", issuer: "cloud" })), { what: "This prompt was not sent.", todo: "Your sign-in has ended. Reload the page to sign in again. Your draft is still in the Prompt bar." })
  assert.deepEqual(promptFailureText(failure("stop", { kind: "refused", reason: "the provider is not answering" })), { what: "studio did not stop this turn: the provider is not answering.", todo: "Press Stop to try again." })
  assert.deepEqual(promptFailureText(failure("settings", { kind: "signed-out", issuer: "pasted" })), { what: "This agent’s settings could not be read or changed.", todo: "The connection token has expired. Paste a new one." })
})

test("dp-S1 a kernel that needs an update is its own cause, with the way to fix it", () => {
  const error = new Error("Update this machine.")
  assert.deepEqual(promptFailureCause({ state: "needs-update", protocol: 400 }, error), { kind: "needs-update" })
  assert.deepEqual(promptFailureText(failure("send", { kind: "needs-update" })), { what: "studio needs an update, so this prompt was not sent.", todo: "Update this machine. Your draft is still in the Prompt bar." })
  assert.equal(promptFailureEndsWithConnection(failure("send", { kind: "needs-update" })), false, "it holds until the person updates the kernel")
})

test("row 2135 a machine that can no longer save is its own cause, known by the code, and nobody is told to send again", () => {
  const error = Object.assign(new Error("Any words at all (code=saving_stopped retryable=false)"), { code: "saving_stopped" })
  assert.deepEqual(promptFailureCause({ state: "connected", protocol: 1051 }, error), { kind: "saving-stopped" })
  assert.deepEqual(promptFailureCause({ state: "connected", protocol: 1051 }, new Error("This machine can no longer save.")), { kind: "refused", reason: "This machine can no longer save." }, "words alone decide nothing")
  assert.deepEqual(promptFailureText(failure("send", { kind: "saving-stopped" })), { what: "studio can no longer save, so this prompt was not sent.", todo: "Your draft is still in the Prompt bar. Its notice in the Notification center says what to do now." })
  assert.deepEqual(promptFailureText(failure("stop", { kind: "saving-stopped" })), { what: "studio can no longer save, so the Stop did not arrive.", todo: "Its notice in the Notification center says what to do now." })
  const guest = promptFailureCause({ state: "connected", protocol: 1051 }, new Error("Any words at all (code=saving_stopped_guest retryable=false)"))
  assert.deepEqual(guest, { kind: "saving-stopped", guest: true })
  assert.deepEqual(promptFailureText(failure("send", guest)), { what: "studio can no longer save, so this prompt was not sent.", todo: "Your draft is still in the Prompt bar. Its owner has a notice about it." }, "a guest is not pointed to a notice they do not have")
})

test("unauthenticated provider refusals strip transport wrappers and say one plain sentence", () => {
  const cases = [
    [
      "kernel transport `handle kernel response` failed: claude account `x`: not authenticated; choose Sign in for this account in Provider Accounts, then retry",
      "Claude is signed out, so this prompt was not sent.",
    ],
    [
      "claude account `work:prod`: not authenticated; choose Sign in for this account in Provider Accounts, then retry",
      "Claude is signed out, so this prompt was not sent.",
    ],
    [
      "kernel transport `handle kernel response` failed: claude account `work:prod`: not authenticated",
      "Claude is signed out, so this prompt was not sent.",
    ],
    [
      "local transport `submit prompt` failed: codex account `codex-1`: not authenticated; authenticate or reconnect it in Provider Accounts, then retry (code=provider_profile_unauthenticated retryable=false)",
      "Codex is signed out, so this prompt was not sent.",
    ],
    [
      "kernel transport `handle kernel response` failed: opencode account `work`: not authenticated; choose Sign in for this account in Provider Accounts, then retry (code=provider_profile_unauthenticated retryable=false)",
      "OpenCode is signed out, so this prompt was not sent.",
    ],
    [
      "kernel transport `handle kernel response` failed: provider profile is not authenticated; choose Sign in for this account in Provider Accounts, then retry (code=provider_profile_unauthenticated retryable=false)",
      "This provider is signed out, so this prompt was not sent.",
    ],
  ] as const
  for (const [reason, expected] of cases) {
    const text = promptFailureText(failure("send", { kind: "refused", reason }))
    assert.equal(text.what, expected)
    assert.doesNotMatch(text.what, /kernel transport|handle kernel response|local transport|not authenticated|account `|code=/i)
  }
})

test("a kernel refusal that names who needs the account (the kernel's own wording) still names the provider", () => {
  const cases = [
    ["agent `agent-1` needs codex account `codex-1`: not authenticated; choose Sign in for this account in Provider Accounts, then retry (code=provider_profile_unauthenticated retryable=false)", "Codex is signed out, so this prompt was not sent."],
    ["kernel transport `handle kernel response` failed: agent `agent-1` (using the default claude account) needs claude account `default`: not authenticated; choose Sign in for this account in Provider Accounts, then retry (code=provider_profile_unauthenticated retryable=false)", "Claude is signed out, so this prompt was not sent."],
    ["substitute for agent `x` needs opencode account `zen`: not authenticated; choose Sign in for this account in Provider Accounts, then retry", "OpenCode is signed out, so this prompt was not sent."],
    ["the room's default agent needs codex account `work: prod`: not authenticated; choose Sign in for this account in Provider Accounts, then retry", "Codex is signed out, so this prompt was not sent."],
  ] as const
  for (const [reason, expected] of cases) assert.equal(promptFailureText(failure("send", { kind: "refused", reason })).what, expected, reason)
})

test("L22 plain-words (o#2550 partner): runtimeCardCopy and disconnect/access/lock errors contain zero kernel/relay jargon", async () => {
  const jargon = /\b(?:kernels?|relays?|relay tokens?)\b/i

  // Exact 1:1 parity with OSS o#2550 (f37cab6930) docs/runtime-card-types.json.
  assert.equal(
    runtimeCardCopy.kernel_access_grant.durable_body,
    "{who} wants durable access to this machine and your other machines, {scope}. Allow?",
  )
  assert.equal(
    runtimeCardCopy.notify_person_notice_origin_agent.kernel_offline_body,
    "{name} lost its connection, so nothing can reach it. This notice goes when it is back.",
  )
  assert.equal(
    runtimeCardCopy.notify_person_notice_origin_agent.kernel_relay_link_lost_title,
    "This machine lost its connection",
  )
  assert.equal(
    runtimeCardCopy.notify_person_notice_origin_agent.kernel_relay_link_lost_body,
    "Your other machines and devices cannot reach this machine. This notice goes when the connection is back.",
  )
  assert.equal(
    runtimeCardCopy.notify_person_notice_origin_agent.kernel_degraded_title,
    "This machine is degraded",
  )
  assert.equal(
    runtimeCardCopy.notify_person_notice_origin_agent.kernel_degraded_body,
    "One operation has held it too long to keep its connection alive, and nothing would start it again. Restart it to recover.",
  )

  // Every user-facing string in runtimeCardCopy must be free of kernel/relay jargon.
  for (const [cardType, fields] of Object.entries(runtimeCardCopy)) {
    for (const [field, value] of Object.entries(fields)) {
      assert.doesNotMatch(value, jargon, `runtimeCardCopy.${cardType}.${field} leaked jargon: ${value}`)
    }
  }

  // Connectivity and prompt signed-out wording never mention kernel/relay/relay token.
  for (const issuer of ["cloud", "kernel", "pasted"] as const) {
    const label = connectivityLabel({ state: "access-expired", issuer })
    assert.doesNotMatch(label, jargon, `connectivityLabel(access-expired:${issuer}) leaked jargon: ${label}`)
    const text = promptFailureText(failure("send", { kind: "signed-out", issuer }))
    assert.doesNotMatch(text.what, jargon)
    assert.doesNotMatch(text.todo, jargon)
  }

  // Access-grant and device-lock fallback errors say machine, never kernel.
  assert.throws(() => parseKernelAccessGrants({}), err => err instanceof Error && !jargon.test(err.message) && /machine/i.test(err.message))
  const grants = startKernelAccessGrants(async () => ({}))
  await assert.rejects(() => grants.revoke("k1" as KernelId, "g1"), err => err instanceof Error && !jargon.test(err.message) && /machine/i.test(err.message))
  const lock = startKernelDeviceLock(async () => ({}))
  await assert.rejects(() => lock.status(), err => err instanceof Error && !jargon.test(err.message) && /machine/i.test(err.message))
})

test("a provider account's usage refusal keeps the kernel's whole sentence, with its meter and reset time, however long", () => {
  const reason = "kernel transport `handle kernel response` failed: agent `agent-1` (using the default antigravity account) needs antigravity account `antigravity-1`: usage allowance is exhausted (Gemini weekly) and resets Dec 20, 9:07pm (UTC); select another account in Provider Accounts (code=provider_profile_usage_exhausted retryable=false)"
  const text = promptFailureText(failure("send", { kind: "refused", reason }))
  assert.equal(text.what, "studio did not take this prompt: Agent `agent-1` (using the default antigravity account) needs antigravity account `antigravity-1`: usage allowance is exhausted (Gemini weekly) and resets Dec 20, 9:07pm (UTC); select another account in Provider Accounts.")
  assert.equal(text.todo, "Your draft is still in the Prompt bar. Change it or send it again.")
  assert.doesNotMatch(text.what, /credits/i)
  // A long refusal that does not name an account is still left to the log.
  const long = `kernel transport \`handle kernel response\` failed: ${"the provider stopped answering and ".repeat(6)}gave up (code=provider_failed retryable=false)`
  assert.equal(promptFailureText(failure("send", { kind: "refused", reason: long })).what, "studio did not take this prompt.")
})

test("a usage refusal naming an agent or account with underscores keeps its meter and reset time; raw machine codes still fall back", () => {
  const reason = "kernel transport `handle kernel response` failed: agent `row_1229_exhausted_meter` needs antigravity account `work_account`: usage allowance is exhausted (Gemini weekly) and resets Dec 20, 9:07pm (UTC); select another account in Provider Accounts (code=provider_profile_usage_exhausted retryable=false)"
  assert.equal(promptFailureText(failure("send", { kind: "refused", reason })).what, "studio did not take this prompt: Agent `row_1229_exhausted_meter` needs antigravity account `work_account`: usage allowance is exhausted (Gemini weekly) and resets Dec 20, 9:07pm (UTC); select another account in Provider Accounts.")
  for (const machine of [
    "kernel transport `handle kernel response` failed: codex account `work`: kernel_browser_failed while reading usage (code=provider_failed retryable=false)",
    "kernel transport `handle kernel response` failed: the app_wasm_runtime stopped with stderr_bytes 512 (code=app_failed retryable=false)",
  ]) assert.equal(promptFailureText(failure("send", { kind: "refused", reason: machine })).what, "studio did not take this prompt.", machine)
})
