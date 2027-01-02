// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// the Collaborators panel's Invite dialog: the access level and expiry the person picks, then the link to copy.
import { MenuChoice } from "../design-system/MenuChoice.js"
import { TextField } from "../design-system/TextField.js"
import { ActionButton } from "../design-system/ActionButton.js"
import { memo, useContext, useState } from "react"
import type { CollaborationLevel, KernelId, Navigator } from "@chariox/terminal-domain"
import { ActionControl } from "./action-control.js"
import { useHeadStyle } from "./head-style.js"
import { Icon } from "./icon.js"
import { KernelStatus } from "./kernel-status.js"
import { Overlay } from "./overlay.js"
import { PaneClipboardContext } from "./pane-clipboard.js"
import { reportUiError } from "./ui-error.js"
import { useCompact } from "./use-compact.js"
import "./press-styles.js"

export const roomInviteActionStyles = `
.terminal-os [data-room-invite] [data-action="copy-invite-link"] { min-width: 12ch; justify-content: center; }
.terminal-os [data-room-invite] .dialog-actions button[type="submit"] { min-width: 14ch; justify-content: center; }
`

const hour = 3_600_000
const levels: readonly { readonly level: CollaborationLevel; readonly name: string; readonly line: string }[] = [
  { level: "private", name: "Private", line: "They get their own agents here and cannot see yours." },
  { level: "transparent", name: "Transparent", line: "They can watch your agents work; only you send prompts." },
  { level: "full", name: "Full", line: "They can watch and prompt your agents using your accounts, like you." },
]
const expiries = [{ ms: hour, label: "1 hour" }, { ms: 24 * hour, label: "1 day" }, { ms: 7 * 24 * hour, label: "7 days" }] as const

export const RoomInvite = memo(function RoomInvite({ navigator, kernelId, roomId, title, close }: { readonly navigator: Navigator; readonly kernelId: KernelId; readonly roomId: string; readonly title: string; readonly close: () => void }) {
  useHeadStyle("room-invite-actions", roomInviteActionStyles)
  const compact = useCompact()
  const clipboard = useContext(PaneClipboardContext)
  const [level, setLevel] = useState<CollaborationLevel>("private"), [expiresInMs, setExpiresInMs] = useState<number>(24 * hour)
  const [link, setLink] = useState<string | null>(null), [busy, setBusy] = useState(false), [copied, setCopied] = useState(false)
  // A link is for the level and expiry it was made with; another choice asks for a new one.
  const choose = <T,>(set: (value: T) => void) => (value: T) => { set(value); setLink(null); setCopied(false) }
  const create = async () => {
    setBusy(true)
    try { setLink(await navigator.prompts.inviteLink(kernelId, { roomId, displayName: title, level, expiresInMs }, new URL(document.URL).origin)) }
    catch (error) { reportUiError("room-invite.create", error) }
    finally { setBusy(false) }
  }
  return <Overlay label="Invite to this Room" className="app-popup work-editor-popup" layer="app-popup-layer" deferFocus={compact ? "after-transition" : false} onClose={() => { if (!busy) close() }}>
    <div className="app-popup-body">
      <form data-room-invite onSubmit={event => { event.preventDefault(); if (busy) return; if (link) close(); else void create() }}>
        <fieldset disabled={busy} style={{ margin: 0, padding: 0, border: 0, minWidth: 0 }}>
          <div className="room-setup-list">
            <div className="room-setup-row room-invite-access"><Icon name="people" /><span className="room-setup-label">Access</span>
              <div className="agent-option-choices" role="radiogroup" aria-label="Access">{levels.map(item => <ActionControl key={item.level} action="room.invite"><MenuChoice role="radio" aria-checked={item.level === level} className={`${item.level === level ? " selected" : ""}`} onClick={() => choose(setLevel)(item.level)}><span>{item.name}</span><span>{item.line}</span></MenuChoice></ActionControl>)}</div>
            </div>
            <label className="room-setup-row settings-accounts-kernel" data-select-disabled={busy ? "true" : undefined}><Icon name="history" /><span className="room-setup-label">Expires in</span>
              <select aria-label="Expires in" value={expiresInMs} onChange={event => choose(setExpiresInMs)(Number(event.target.value))}>{expiries.map(item => <option key={item.ms} value={item.ms}>{item.label}</option>)}</select><Icon name="chevron" /></label>
          </div>
        </fieldset>
        {link !== null && <div className="room-setup-row"><Icon name="paperclip" /><span className="room-setup-label">Link</span>
          <TextField readOnly aria-label="Invite link" data-invite-link value={link} onFocus={event => event.currentTarget.select()} /></div>}
        <div className="dialog-actions">{link !== null && clipboard ? <ActionControl action="room.invite"><ActionButton kind="secondary" data-action="copy-invite-link" onClick={() => { void clipboard.writeText(link).then(() => setCopied(true), error => reportUiError("room-invite.copy", error)) }}><Icon name="copy" />{copied ? "Copied" : "Copy"}</ActionButton></ActionControl> : null}<ActionControl action="room.invite"><ActionButton kind="inverted" type="submit" disabled={busy} aria-busy={busy}>{busy && <KernelStatus connectivity={{ state: "connecting" }} busy />}{link === null ? "Create link" : "Done"}</ActionButton></ActionControl></div>
      </form>
    </div>
  </Overlay>
})
