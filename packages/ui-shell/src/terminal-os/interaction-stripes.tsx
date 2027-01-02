// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The stripes of an agent pane for the access it holds or is asked for: a sudo window and its
// controls, and a passkey prompt that no request card answers. The kernel owns each one, so
// every client of the Room (and the TUI) sees the same stripe. Requests themselves are cards
// in the transcript (interaction-cards).
import { CardButton } from "../design-system/CardButton.js"
import { memo, useState } from "react"
import { reportUiError } from "./ui-error.js"
import type { RoomInteraction, RoomSudoWindow } from "@chariox/terminal-domain"

import { ActionControl } from "./action-control.js"
import type { PasskeyPopupEntry } from "@chariox/terminal-domain"
import { useHeadStyle } from "./head-style.js"
import type { InteractionBrowser } from "./interaction-browser-region.js"
import { formatLocaleTime } from "./locale-format.js"
import { PasskeyStripes } from "./passkey-stripes.js"
import { useQuarterMinuteNow } from "./minute-tick.js"

export const sudoStripeStyles = `
.terminal-os [data-sudo-extend] { min-width: 12ch; justify-content: center; }
.terminal-os [data-sudo-revoke] { min-width: 12ch; justify-content: center; }
`

export type InteractionActions = {
  readonly browser?: InteractionBrowser
  /** Resolves once the kernel confirmed the answer; rejects with the reason it was not accepted. */
  readonly answer: (interaction: RoomInteraction, choiceId: string, reply?: string, files?: readonly { readonly name: string; readonly contents_base64: string; readonly mime_type?: string }[], username?: string) => Promise<void>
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

export const InteractionStripes = memo(function InteractionStripes({ sudoWindows, passkeys, actions }: { readonly sudoWindows: readonly RoomSudoWindow[]; /** Passkey prompts of this Room that no request card answers (sudo, access). */ readonly passkeys: readonly PasskeyPopupEntry[]; readonly actions: InteractionActions }) {
  return (
    <>
      {sudoWindows.map(window => <SudoStripe key={window.entryId} window={window} actions={actions} />)}
      <PasskeyStripes passkeys={passkeys} onOpen={(sessionId, interactionId) => { actions.passkey(sessionId, interactionId) }} />
    </>
  )
})

/** The deadline reads in minutes and the kernel owns it, so this only counts down what the kernel last said. */
const SudoStripe = memo(function SudoStripe({ window, actions }: { readonly window: RoomSudoWindow; readonly actions: InteractionActions }) {
  useHeadStyle("sudo-stripe", sudoStripeStyles)
  const now = useQuarterMinuteNow(true)
  const [busy, setBusy] = useState<"extend" | "revoke" | null>(null)
  const minutes = Math.max(0, Math.ceil((window.expiresAtMs - now) / 60_000))
  if (window.expiresAtMs <= now) return null
  const left = minutes >= 60 ? `${Math.floor(minutes / 60)}h ${minutes % 60}m` : `${minutes}m`
  const control = async (action: "extend" | "revoke") => {
    setBusy(action)
    try { await actions.sudo(window.entryId, action) } catch (error) { reportUiError("sudo.control", error) } finally { setBusy(null) }
  }
  const text = `${left} left · until ${formatLocaleTime(window.expiresAtMs)}${window.warned ? " · expiring soon" : ""}`
  return (
    <article className="agent-work-item" data-work-choice="true" data-sudo-window={window.entryId}>
      <span className="work-kind">Sudo</span>
      <span className="work-copy" data-tooltip={text} data-tooltip-overflow="span"><span>{text}</span></span>
      <span className="work-actions">
        <ActionControl action="room.sudo"><CardButton data-sudo-extend disabled={busy !== null} onClick={() => { void control("extend") }}>{busy === "extend" ? "Extending…" : "Extend"}</CardButton></ActionControl>
        <ActionControl action="room.sudo"><CardButton className="work-delete" data-sudo-revoke disabled={busy !== null} onClick={() => { void control("revoke") }}>{busy === "revoke" ? "Revoking…" : "Revoke"}</CardButton></ActionControl>
      </span>
    </article>
  )
})
