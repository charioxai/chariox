// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A refused or lost request of one agent, said in its pane and logged. Loaded with this agent's first failure (lazy-surfaces.tsx),
// so the failure wording and the signed-out provider parsing are not in the first paint.
import { PaneButton } from "../design-system/PaneButton.js"
import type { AgentRef, PromptFailure, PromptService } from "@chariox/terminal-domain"
// Not in the package index: the index is on the first paint, and every file it reaches loads with it.
import { promptFailureText, unauthenticatedProviderRefusal } from "@chariox/terminal-domain/dist/prompt/prompt-failure-text.js"
import { memo, useCallback, useContext, useEffect, useRef, useSyncExternalStore } from "react"
import { OpenAccountsContext } from "./pane-turn-info.js"
import { reportUiError } from "./ui-error.js"

const EMPTY_FAILURES: readonly PromptFailure[] = []

const sameAgent = (left: AgentRef, right: AgentRef) =>
  left.kernelId === right.kernelId && left.sessionId === right.sessionId && left.agentId === right.agentId

/** Both of an agent's failure surfaces: the send notice and the log of every failed request. */
export const PromptFailures = memo(function PromptFailures(props: { readonly prompts: PromptService; readonly agent: AgentRef }) {
  return <><LoggedPromptFailures {...props} /><SendFailure {...props} /></>
})

/**
 * A prompt the kernel did not take, said where the person is looking, with the way to fix it when there is one.
 * Its draft is back in the Prompt bar; the notice goes once that draft is sent or cleared.
 */
export const SendFailure = memo(function SendFailure({ prompts, agent }: { readonly prompts: PromptService; readonly agent: AgentRef }) {
  const openAccounts = useContext(OpenAccountsContext)
  const getFailure = useCallback(
    () => prompts.failures.get().find(failure => failure.action === "send" && sameAgent(failure.agent, agent)),
    [prompts, agent.kernelId, agent.sessionId, agent.agentId],
  )
  const failure = useSyncExternalStore(prompts.failures.subscribe, getFailure)
  // A refusal the kernel stated (it carries the kernel's code), a send the browser could not keep a copy of, or a send to a kernel that is out of reach whose sign-in ended, or that needs an update (waiting for its link did not end well); a brief connection gap never gets here, its prompt waits.
  const reason = failure?.cause.kind === "refused" ? failure.cause.reason : null
  const unauthenticated = reason !== null ? unauthenticatedProviderRefusal(reason) : null
  if (!failure || (failure.cause.kind !== "unsaved" && failure.cause.kind !== "offline" && failure.cause.kind !== "signed-out" && failure.cause.kind !== "needs-update" && failure.cause.kind !== "saving-stopped" && (reason === null || (!/\(code=[^)]*\)\s*$/.test(reason) && !unauthenticated)))) return null
  const text = promptFailureText(failure)
  // A refusal that points at Provider Accounts gets its way there; only a signed-out account is called signed out.
  const toAccounts = unauthenticated !== null || (reason !== null && /authenticat|sign in|provider accounts/i.test(reason))
  // The kernel's own name says nothing here (the pane is its agent's); its reason keeps code words as code.
  const what = failure.cause.kind === "refused" && text.what.startsWith(`${failure.kernelName} `) ? `This prompt was not sent${text.what.slice(failure.kernelName.length).replace(/^ did not take this prompt/, "")}` : text.what
  const action = unauthenticated ? (unauthenticated.provider ? `Sign in to ${unauthenticated.provider}` : "Sign in") : reason !== null && /\bsign in\b/i.test(reason) ? "Sign in" : "Open Accounts"
  return <div className="ap-error-final" role="alert" data-submit-failure>
    <p>{unauthenticated ? text.what : what.split(/`([^`]+)`/).map((part, index) => index % 2 ? <code key={index} className="inline">{part}</code> : part)}</p><p className="ap-why">{text.todo}</p>
    {toAccounts && openAccounts ? <div className="ap-actions"><PaneButton className="primary" onClick={() => openAccounts(agent.kernelId)}>{action}</PaneButton></div> : null}
    {failure.cause.kind === "unsaved" && failure.retry ? <div className="ap-actions"><PaneButton className="primary" data-send-retry onClick={failure.retry}>Try again</PaneButton></div> : null}
  </div>
})

/** A request of this agent's that did not go through is logged; the pane itself says nothing of it. */
export const LoggedPromptFailures = memo(function LoggedPromptFailures({ prompts, agent }: { readonly prompts: PromptService; readonly agent: AgentRef }) {
  const cache = useRef<readonly PromptFailure[]>(EMPTY_FAILURES)
  const getAgentFailures = useCallback(() => {
    const all = prompts.failures.get()
    let matched: PromptFailure[] | null = null
    for (const failure of all) {
      if (sameAgent(failure.agent, agent)) (matched ??= []).push(failure)
    }
    const next = matched ?? EMPTY_FAILURES
    const prev = cache.current
    if (prev.length === next.length && prev.every((item, index) => item === next[index])) return prev
    cache.current = next
    return next
  }, [prompts, agent.kernelId, agent.sessionId, agent.agentId])
  const failures = useSyncExternalStore(prompts.failures.subscribe, getAgentFailures)
  useEffect(() => {
    for (const failure of failures) {
      const text = promptFailureText(failure)
      const detail = failure.cause.kind === "refused" ? ` (${failure.cause.reason})` : ""
      reportUiError(`prompt.${failure.action}`, `${text.what} ${text.todo}${detail}`)
    }
  }, [failures])
  return null
})
