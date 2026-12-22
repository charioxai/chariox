// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Person-only passkey stripes shown in an agent pane when no request card answers the prompt.
// Kept separate from passkey-popup.tsx so the full passkey popup stays lazy-loaded.
import { runtimeCardCopy } from "@chariox/kernel-client/runtime-card-types"
import type { PasskeyPopupEntry } from "@chariox/terminal-domain"

/** What a passkey prompt asks, as its stripe names it. A sudo approval keeps the kernel's registered title, which says what it covers. */
const passkeyKindLabel = (prompt: PasskeyPopupEntry["prompt"]): string => {
  const who = prompt.requester?.provider_harness === "claude" ? "Claude Code" : prompt.requester?.provider_harness === "codex" ? "Codex" : prompt.requester?.provider_harness === "opencode" ? "OpenCode" : prompt.requester?.provider_harness === "antigravity" ? "Antigravity" : "External process"
  const whoWithPid = prompt.requester?.pid ? `${who} (PID ${prompt.requester.pid})` : who
  const cleanTitle = (prompt.title || "").replace(/[\x00-\x1f\x7f]/g, " ").trim().slice(0, 120)
  const copy = runtimeCardCopy.kernel_access_grant
  if (prompt.kind === "access_grant") return /^(?:Agent )?Access to /i.test(cleanTitle) ? copy.stripe_access_title.replace("{who}", whoWithPid).replace("{title}", cleanTitle) : copy.stripe_access_fallback.replace("{who}", whoWithPid)
  if (prompt.kind === "access_extension") return /^Extend (?:agent )?access to /i.test(cleanTitle) ? copy.stripe_access_title.replace("{who}", whoWithPid).replace("{title}", cleanTitle) : copy.stripe_extend_fallback.replace("{who}", whoWithPid)
  return cleanTitle || "Critical approval"
}

export function PasskeyStripes({ passkeys, onOpen }: { readonly passkeys: readonly PasskeyPopupEntry[]; readonly onOpen: (sessionId: string, interactionId: string) => void }) {
  return <>
    {passkeys.map(entry => {
      const label = passkeyKindLabel(entry.prompt)
      return (
        <article key={entry.key} className="agent-work-item" data-work-choice="true" data-passkey-stripe={entry.prompt.interactionId}>
          <span className="work-kind">Passkey</span>
          <button type="button" className="work-copy" data-action="review-passkey" data-tooltip={label} data-tooltip-overflow="span" aria-label={`Passkey request: ${label}. Review it`} onClick={() => onOpen(entry.prompt.sessionId, entry.prompt.interactionId)}><span>{label}</span></button>
          <span className="work-actions"><button type="button" className="work-icon-action work-choice" onClick={() => onOpen(entry.prompt.sessionId, entry.prompt.interactionId)}>Review</button></span>
        </article>
      )
    })}
  </>
}
