// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What a refused or lost request says to the person, a signed-out provider account in plain words. Only the surfaces that show a
// failure use it, and they load with the first failure, so none of it is in the first paint: it is imported by path, not through the
// package index (index.ts), which the first paint loads whole.
import { savingStoppedAdvice } from "../failure/saving-stopped.js"
import type { RelayTokenIssuer } from "../platform/kernel-link.js"
import { plainFailureText, PROMPT_TOO_LARGE_MESSAGE } from "../failure/plain-kernel-failure.js"
import { providerName } from "../provider-accounts/copy-wording.js"
import type { PromptFailure, PromptFailureText } from "./prompt-failure.js"

// The relay or IPC client wraps kernel refusals as "local/kernel transport `op` failed: <kernel's sentence>"; the person needs the sentence.
const sentence = (reason: string) => reason
  .replace(/\s*\(code=[^)]*\)\s*$/i, "")
  .replace(/(?:kernel|local) transport `[^`]*` failed:\s*/gi, "")
  .trim()
  .replace(/[.!]+$/, "")

// The account is named at the start, or after the kernel's "<requester> needs " ("agent `x` needs codex account `y`: …"; a substitute, the new agent or the Room's default agent likewise).
const accountNamed = /^(?:.*?\bneeds\s+)?(?:selected\s+)?(\w+) account\b/i
const accountRefusalMaxLength = 400
const accountNotAuthenticated = /^(?:.*?\bneeds\s+)?(?:selected\s+)?(\w+) account\b(?:`[^`]*`|[^:`])*:\s*(?:is\s+)?not authenticated\b/i

/** Recognizes an unauthenticated provider refusal (even inside a transport wrapper) and names the provider when present. */
export function unauthenticatedProviderRefusal(reason: string): { readonly provider: string | null } | null {
  const body = sentence(reason)
  const accountMatch = accountNotAuthenticated.exec(body) ?? /^selected\s+(\w+) account\b.*\bnot authenticated\b/i.exec(body)
  if (accountMatch) return { provider: providerName(accountMatch[1]!.toLowerCase()) }
  if (/\bcode=provider_profile_unauthenticated\b/i.test(reason) || /^provider profile is not authenticated\b/i.test(body)) {
    const named = accountNamed.exec(body)?.[1]
    return { provider: named ? providerName(named.toLowerCase()) : null }
  }
  return null
}

const signedOut: Readonly<Record<RelayTokenIssuer, (kernel: string) => string>> = {
  cloud: () => "Your sign-in has ended. Reload the page to sign in again.",
  kernel: kernel => `Access to ${kernel} has ended. Pair with the machine again.`,
  local: () => "Chariox was restarted. Open it again to go on.",
  pasted: () => "The connection token has expired. Paste a new one.",
}

const draft = "Your draft is still in the Prompt bar."

/** What went wrong in each case, and what the person can do about it. */
const outcome = {
  send: { missed: "this prompt was not sent", cannot: "This prompt was not sent", refused: "did not take this prompt", again: `${draft} Change it or send it again.`, later: `${draft} It can be sent when the machine is back.` },
  stop: { missed: "the Stop did not arrive", cannot: "The Stop did not arrive", refused: "did not stop this turn", again: "Press Stop to try again.", later: "Press Stop again when the machine is back." },
  settings: { missed: "this agent’s settings could not be read or changed", cannot: "This agent’s settings could not be read or changed", refused: "did not read or change this agent’s settings", again: "Try again.", later: "Try again when the machine is back." },
  audit: { missed: "this agent’s extension audit could not be read", cannot: "This agent’s extension audit could not be read", refused: "did not give this agent’s extension audit", again: "It is read again when the agent’s state changes.", later: "It is read again when the machine is back." },
} as const

export function promptFailureText(failure: PromptFailure): PromptFailureText {
  const { kernelName, action, cause } = failure
  const words = outcome[action]
  switch (cause.kind) {
    case "offline": return { what: `${kernelName} cannot be reached, so ${words.missed}.`, todo: words.later }
    case "signed-out": {
      const advice = signedOut[cause.issuer](kernelName)
      return { what: `${words.cannot}.`, todo: action === "send" ? `${advice} ${draft}` : advice }
    }
    case "needs-update": return { what: `${kernelName} needs an update, so ${words.missed}.`, todo: action === "send" ? `Update this machine. ${draft}` : "Update this machine." }
    // Sending it again cannot help until the machine saves again.
    case "saving-stopped": {
      const advice = savingStoppedAdvice(cause.guest === true)
      return { what: `${kernelName} can no longer save, so ${words.missed}.`, todo: action === "send" ? `${draft} ${advice}` : advice }
    }
    case "unsaved": return { what: `${words.cannot}.`, todo: action === "send" ? draft : words.again }
    case "too-large": return { what: PROMPT_TOO_LARGE_MESSAGE, todo: draft }
    case "refused": {
      const signedOutProvider = unauthenticatedProviderRefusal(cause.reason)
      if (signedOutProvider) {
        const subject = signedOutProvider.provider ?? "This provider"
        const what = action === "send"
          ? `${subject} is signed out, so this prompt was not sent.`
          : `${subject} is signed out, so ${words.missed}.`
        return { what, todo: words.again }
      }
      // The kernel's own sentence stays when it reads as one; machine text is left to the log. A provider account's refusal names
      // the account and what it waits for (an exhausted meter and when it resets), so it may run longer than other sentences.
      const why = plainFailureText(cause.reason, "", accountNamed.test(sentence(cause.reason)) ? accountRefusalMaxLength : undefined)
      return { what: why ? `${kernelName} ${words.refused}: ${sentence(why)}.` : `${kernelName} ${words.refused}.`, todo: words.again }
    }
  }
}
