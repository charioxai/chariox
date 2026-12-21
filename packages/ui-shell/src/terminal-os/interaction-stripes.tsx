// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The stripes of an agent pane for the access it holds or is asked for: a sudo window and its
// controls, and a passkey prompt that no request card answers. The kernel owns each one, so
// every client of the Room (and the TUI) sees the same stripe. Requests themselves are cards
// in the transcript (interaction-cards).
import { useEffect, useState } from "react"
import { runtimeCardCopy } from "@chariox/kernel-client/runtime-card-types"
import { reportUiError } from "./ui-error.js"
import type { RoomInteraction, RoomSudoWindow } from "@chariox/terminal-domain"

import type { PasskeyPopupEntry } from "@chariox/terminal-domain"
import type { InteractionBrowser } from "./interaction-browser-region.js"
import { formatLocaleTime } from "./locale-format.js"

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

export type InteractionActions = {
  readonly browser?: InteractionBrowser
  /** Resolves once the kernel confirmed the answer; rejects with the reason it was not accepted. */
  readonly answer: (interaction: RoomInteraction, choiceId: string, reply?: string) => Promise<void>
  /** Hands the files the person chose in the browser's chooser to the App that asked; rejects with the reason the kernel refused them. */
  readonly grantFiles?: (interaction: RoomInteraction, files: readonly { readonly name: string; readonly contentsBase64: string }[]) => Promise<void>
  /** Takes an App's clipboard or link offer and does it in this browser; rejects with the reason the kernel refused it. */
  readonly acceptHostAction?: (interaction: RoomInteraction) => Promise<void>
  /** Takes the copy of a file an App offered and downloads it; rejects with the reason the kernel refused it. */
  readonly saveFile?: (interaction: RoomInteraction) => Promise<void>
  /** Reads the full kernel-held confirmed input JSON when a confirmation preview is truncated. */
  readonly inspectConfirmationInput?: (interaction: RoomInteraction) => Promise<string>
  /** Asks the kernel to extend or end a sudo window; rejects with the reason it did not. */
  readonly sudo: (entryId: string, action: "extend" | "revoke") => Promise<void>
  /** Opens the Chariox passkey prompt that answers a critical choice; false when this client received none. */
  readonly passkey: (sessionId: string, interactionId: string) => boolean
  /** Opens the Room's Browser view on the Tab a card names; absent where the Room has no Browser. */
  /** Row 323: a card that shows a live page names itself, so its page opens ready for the person's input (as its Open full tab). */
  readonly showPage?: (tabId: string, card?: { readonly interactionId: string; readonly generation: number }) => void
}

export function InteractionStripes({ sudoWindows, passkeys, actions }: { readonly sudoWindows: readonly RoomSudoWindow[]; /** Passkey prompts of this Room that no request card answers (sudo, access). */ readonly passkeys: readonly PasskeyPopupEntry[]; readonly actions: InteractionActions }) {
  return (
    <>
      {sudoWindows.map(window => <SudoStripe key={window.entryId} window={window} actions={actions} />)}
      {passkeys.map(entry => {
        const label = passkeyKindLabel(entry.prompt)
        return (
          <article key={entry.key} className="agent-work-item" data-passkey-stripe={entry.prompt.interactionId}>
            <span className="work-kind">Passkey</span>
            <button type="button" className="work-copy" data-action="review-passkey" data-tooltip={label} data-tooltip-overflow="span" aria-label={`Passkey request: ${label}. Review it`} onClick={() => actions.passkey(entry.prompt.sessionId, entry.prompt.interactionId)}><span>{label}</span></button>
            <span className="work-actions"><button type="button" className="work-icon-action work-choice" onClick={() => actions.passkey(entry.prompt.sessionId, entry.prompt.interactionId)}>Review</button></span>
          </article>
        )
      })}
    </>
  )
}

/** The deadline reads in minutes and the kernel owns it, so this only counts down what the kernel last said. */
function SudoStripe({ window, actions }: { readonly window: RoomSudoWindow; readonly actions: InteractionActions }) {
  const [now, setNow] = useState(() => Date.now())
  const [busy, setBusy] = useState<"extend" | "revoke" | null>(null)
  useEffect(() => { const timer = setInterval(() => setNow(Date.now()), 15_000); return () => clearInterval(timer) }, [])
  const minutes = Math.max(0, Math.ceil((window.expiresAtMs - now) / 60_000))
  if (window.expiresAtMs <= now) return null
  const left = minutes >= 60 ? `${Math.floor(minutes / 60)}h ${minutes % 60}m` : `${minutes}m`
  const control = async (action: "extend" | "revoke") => {
    setBusy(action)
    try { await actions.sudo(window.entryId, action) } catch (error) { reportUiError("sudo.control", error) } finally { setBusy(null) }
  }
  const text = `${left} left · until ${formatLocaleTime(window.expiresAtMs)}${window.warned ? " · expiring soon" : ""}`
  return (
    <article className="agent-work-item" data-sudo-window={window.entryId}>
      <span className="work-kind">Sudo</span>
      <span className="work-copy" data-tooltip={text} data-tooltip-overflow="span"><span>{text}</span></span>
      <span className="work-actions">
        <button type="button" className="work-icon-action work-choice" data-sudo-extend disabled={busy !== null} onClick={() => { void control("extend") }}>{busy === "extend" ? "Extending…" : "Extend"}</button>
        <button type="button" className="work-icon-action work-choice work-delete" data-sudo-revoke disabled={busy !== null} onClick={() => { void control("revoke") }}>{busy === "revoke" ? "Revoking…" : "Revoke"}</button>
      </span>
    </article>
  )
}
