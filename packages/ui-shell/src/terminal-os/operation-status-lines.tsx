// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ActionButton } from "../design-system/ActionButton.js"
import { TextField } from "../design-system/TextField.js"
import { memo, useState } from "react"
import type { RoomInteraction } from "@chariox/terminal-domain"
import { ActionControl } from "./action-control.js"
import type { InteractionActions } from "./interaction-stripes.js"

/** The operation keeps its existing answer path; only its presentation moves out of cards. */
export const OperationStatusLines = memo(function OperationStatusLines({ statuses, actions, disabled }: { readonly statuses: readonly RoomInteraction[]; readonly actions: InteractionActions; readonly disabled: boolean }) {
  return <>{statuses.map(status => <OperationStatusLine key={status.id} status={status} actions={actions} disabled={disabled} />)}</>
})

const OperationStatusLine = memo(function OperationStatusLine({ status, actions, disabled }: { readonly status: RoomInteraction; readonly actions: InteractionActions; readonly disabled: boolean }) {
  const [reply, setReply] = useState("")
  const [sending, setSending] = useState(false)
  const [failed, setFailed] = useState(false)
  const answer = async (choiceId: string, text?: string) => {
    setSending(true); setFailed(false)
    try { await actions.answer(status, choiceId, text) } catch { setFailed(true) } finally { setSending(false) }
  }
  const custom = status.customChoice
  return <div className="pane-operation-status" role={status.level === "critical" ? "alert" : "status"} data-operation-status={status.id}>
    <span>{status.message}</span>{" "}
    {status.choices.map(choice => <ActionControl key={choice.id} action="interaction.answer"><button type="button" className={choice.style === "danger" ? "button-danger button-compact" : choice.style === "primary" ? "button-inverted button-compact" : "button-secondary button-compact"} disabled={disabled || sending} onClick={() => void answer(choice.id)}>{choice.label}</button></ActionControl>)}
    {custom && !custom.secret ? <form onSubmit={event => { event.preventDefault(); void answer(custom.id, reply) }}>
      <TextField compact aria-label={custom.label} placeholder={custom.placeholder} value={reply} onChange={event => setReply(event.target.value)} disabled={disabled || sending} minLength={custom.minLength} maxLength={custom.maxLength ?? undefined} />
      <ActionControl action="interaction.answer"><ActionButton kind="inverted" compact type="submit" disabled={disabled || sending}>Send</ActionButton></ActionControl>
    </form> : null}
    {failed ? <span role="status">Could not send. Try again.</span> : null}
  </div>
})
