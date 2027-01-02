// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { noteMime, noteOnlyPrompt, type PendingUserPrompt, type PromptAttachment } from "@chariox/terminal-domain"
import { OpenArea } from "../design-system/OpenArea.js"
import { formatSentAt } from "@chariox/terminal-domain/dist/transcript/turn-line.js"
import { PaneImage } from "./pane-images.js"
import { PromptWithCode, promptHasCode } from "./room-transcript.js"
import { memo, useEffect, useState } from "react"
import { TurnMeta } from "./pane-turn-info.js"
import { SentAttachmentStrip } from "./sent-attachment-strip.js"

/** What the pane knows of a turn in the Room's transcript. */
export interface ShownTurn { readonly id: string; readonly promptId?: string; readonly text: string }

/** What the pane knows of an entry in the Room's queue. */
export interface ShownQueued { readonly id: string; readonly text: string }

/** Where a pending prompt was first put, the turns the transcript held then, and whether the Room has shown it since. */
export interface PendingSeen { readonly place: "turn" | "queue"; readonly before: ReadonlySet<string>; readonly beforeQueued: ReadonlySet<string>; readonly at?: number; handedOff?: true; /** The Room's queue entry this prompt was matched to by its words; it stays this prompt's after the row is retired, until the entry leaves. */ owns?: string }

/** How long a pending prompt's row stays at least: a turn the kernel shows sooner waits, so "sending…" never flashes for a frame or two. */
export const pendingHoldMs = 250

const words = (text: string) => text.replace(/\s+/g, " ").trim()

const EMPTY_PLACED: { readonly turn: readonly PendingUserPrompt[]; readonly queue: readonly PendingUserPrompt[]; readonly shown: readonly string[]; readonly held: readonly string[]; readonly holdUntil: number | null } = Object.freeze({
  turn: Object.freeze([]),
  queue: Object.freeze([]),
  shown: Object.freeze([]),
  held: Object.freeze([]),
  holdUntil: null,
})

/**
 * Where each of an agent's pending prompts shows, decided from the first frame and kept:
 * a prompt sent while the agent works goes to the queue, as the kernel will queue it; any other is the turn it starts.
 * A prompt leaves once the Room shows it: its turn in the transcript (by id, or by its words while the kernel's answer is
 * still on its way, so the Room's turn and the pending prompt are never on screen together), or its entry in the queue.
 * `seen` is the pane's memory of earlier frames; it is updated here. `shown` names the rows the Room has shown, for the service to retire.
 */
export function placePendingPrompts(rows: readonly PendingUserPrompt[], turns: readonly ShownTurn[], queued: readonly ShownQueued[], busy: boolean, seen: Map<string, PendingSeen>, now?: number): { readonly turn: readonly PendingUserPrompt[]; readonly queue: readonly PendingUserPrompt[]; readonly shown: readonly string[]; readonly held: readonly string[]; readonly holdUntil: number | null } {
  if (rows.length === 0 && seen.size === 0) return EMPTY_PLACED
  const ids = new Set(turns.flatMap(turn => turn.promptId ? [turn.id, turn.promptId] : [turn.id]))
  const queuedIds = new Set(queued.map(entry => entry.id))
  const claimed = new Set<string>()
  // One owner per queue entry: the entries earlier frames matched and the ones the kernel's answer already names are not another prompt's.
  const owned = new Set([...seen.values()].flatMap(entry => entry.owns ? [entry.owns] : []).concat(rows.flatMap(row => row.promptId !== undefined && queuedIds.has(row.promptId) ? [row.promptId] : [])))
  const turn: PendingUserPrompt[] = [], queue: PendingUserPrompt[] = [], shown: string[] = [], held: string[] = []
  let holdUntil: number | null = null
  for (const row of rows) {
    let first = seen.get(row.id)
    if (!first) {
      // An uploading prompt carries a file tile, "sending…" and Cancel, so keep it as a turn bubble even if the agent is still busy; once the upload finishes and the kernel queues it, row.state === "queued" hands it off to the queue.
      first = { place: !row.cancel && (busy || turn.length + queue.length > 0) ? "queue" : "turn", before: new Set(turns.map(turn => turn.id)), beforeQueued: queuedIds, ...(now === undefined ? {} : { at: now }) }
      seen.set(row.id, first)
    }
    const known = row.promptId !== undefined && (ids.has(row.promptId) || queuedIds.has(row.promptId))
    const match = row.promptId === undefined ? turns.find(turn => !first.before.has(turn.id) && !claimed.has(turn.id) && words(turn.text) === words(row.text)) : undefined
    if (match) claimed.add(match.id)
    // The same for the queue: an entry the Room lists with the prompt's words is the prompt, whose own row has no controls to show beside it.
    const listed = first.owns !== undefined ? queued.find(entry => entry.id === first.owns) : row.promptId === undefined && !match ? queued.find(entry => !first.beforeQueued.has(entry.id) && !owned.has(entry.id) && words(entry.text) === words(row.text)) : undefined
    if (listed) { first.owns = listed.id; owned.add(listed.id) }
    else if (known && row.promptId !== undefined && queuedIds.has(row.promptId)) first.owns ??= row.promptId
    const place = row.state === "accepted" ? "turn" : row.state === "queued" ? "queue" : first.place
    // A turn row the Room shows within moments of its first frame stays a little longer, with the Room's turn held back,
    // so the hand-off is one change on screen rather than a row that flashes.
    const shownTurn = match ?? (row.promptId === undefined ? undefined : turns.find(turn => turn.id === row.promptId || turn.promptId === row.promptId))
    if (!first.handedOff && place === "turn" && shownTurn && now !== undefined && first.at !== undefined && now < first.at + pendingHoldMs) {
      held.push(shownTurn.id)
      holdUntil = Math.min(holdUntil ?? Infinity, first.at + pendingHoldMs)
      turn.push(row)
      continue
    }
    // Once the Room has shown it, the row is the Room's: its queue entry leaving (cancelled here or elsewhere) must not bring the pending copy back.
    if (known || match || listed) first.handedOff = true
    if (first.handedOff) { shown.push(row.id); continue }
    ;(place === "turn" ? turn : queue).push(row)
  }
  for (const [id, kept] of seen) if (!rows.some(row => row.id === id) && !(kept.owns !== undefined && queuedIds.has(kept.owns))) seen.delete(id)
  return { turn, queue, shown, held, holdUntil }
}

/**
 * The person's own prompt, from Enter until the Room's transcript has its turn, drawn as that turn's prompt
 * so the hand-off changes nothing on screen.
 * `starting`: the kernel has it and starts the agent's program. `stopping`: the person asked to stop it.
 */
export const PendingPrompts = memo(function PendingPrompts({ rows, starting = false, stopping = false }: { readonly rows: readonly PendingUserPrompt[]; readonly starting?: boolean; readonly stopping?: boolean }) {
  return <>{rows.map(row => <PendingTurn key={row.id} row={row} starting={starting} stopping={stopping} />)}</>
})

const picture = (file: PromptAttachment) => file.mime.startsWith("image/") && Boolean(file.contents_base64)

/** A prompt still on its way after this long says "sending…"; before that its line stays empty. */
const sendingSayMs = 2_000

// Nothing says "sent" before the kernel took the prompt; a prompt waiting on a reconnecting link says "sending…" at once.
const pendingMeta = (row: PendingUserPrompt, slow: boolean, starting: boolean, stopping: boolean) => row.state === "waiting" || row.state === "sending"
  ? (stopping ? "stopping…" : row.state === "waiting" ? "sending…" : slow ? (starting ? "agent is starting…" : "sending…") : "")
  : `sent at ${formatSentAt(row.sentAtMs)}${stopping ? ", stopping…" : ""}`

/** Whether the prompt has been on its way for more than two seconds; it redraws when that time passes. */
function useSlow(row: PendingUserPrompt): boolean {
  const unsent = row.state === "waiting" || row.state === "sending"
  const [, tick] = useState(0)
  const slow = unsent && Date.now() - row.sentAtMs >= sendingSayMs
  useEffect(() => {
    if (!unsent || slow) return
    const timer = setTimeout(() => tick(value => value + 1), sendingSayMs - (Date.now() - row.sentAtMs))
    return () => clearTimeout(timer)
  }, [unsent, slow, row.sentAtMs])
  return slow
}

const PendingTurn = memo(function PendingTurn({ row, starting, stopping }: { readonly row: PendingUserPrompt; readonly starting: boolean; readonly stopping: boolean }) {
  const slow = useSlow(row)
  const noteOnly = row.text.trim() === noteOnlyPrompt && row.attachments.some(file => file.mime === noteMime)
  const body = noteOnly ? "" : row.text.trim()
  // The transcript's own markup for a person's prompt (including sent file tiles above text), so the turn that takes its place draws the same bubble.
  return <article className="terminal-os-turn ap-turn live" data-pending-prompt={row.id} data-prompt-state={row.state} aria-busy="true">
    <div className="pane-transcript-prompt"><div data-entry-key={`pending:${row.id}`}><section className="freeform-message freeform-user-prompt"><SentAttachmentStrip attachments={row.attachments} sizes={row.attachmentSizes} />{body ? (!row.attachments.length && promptHasCode(row.text) ? <PromptWithCode text={body} /> : <p>{body}</p>) : null}</section></div></div>
    {/* A sent picture is drawn where and as the Room's turn draws it, so the hand-off moves nothing. */}
    {row.attachments.some(picture) ? <div className="ap-prompt-images">{row.attachments.filter(picture).map(file => <PaneImage key={file.url} src={file.contents_base64 ? `data:${file.mime};base64,${file.contents_base64}` : undefined} caption={file.filename ?? "Image"} showCaption={false} />)}</div> : null}
    <TurnMeta>
      <span className="ap-meta-text">{pendingMeta(row, slow, starting, stopping)}</span>
      {row.cancel ? (
        <OpenArea
          className="ap-meta-cancel"
          data-action="cancel-pending-upload"
          onClick={event => { event.stopPropagation(); row.cancel?.() }}
        >
          Cancel
        </OpenArea>
      ) : null}
    </TurnMeta>
  </article>
})
