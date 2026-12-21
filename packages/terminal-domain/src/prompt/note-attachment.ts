// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/** A note the user attaches to a prompt: selected text, their comment, and where it came from.
 * It travels as an inline prompt attachment; the kernel turns it into hidden agent context. */
export const noteMime = "application/vnd.chariox.note+json"
/** The request the kernel gives a prompt that carries notes and no text; the agent reads it, the person did not write it. */
export const noteOnlyPrompt = "Please read the attached notes."
/** `kernel_browser`, `room`, `agent` and `panel` mirror the kernel's note sources; everything but `kind` is a reference
 * the agent can follow with an existing tool (the kernel never receives the surrounding text). */
export type NoteSource = {
  kind: "kernel_browser" | "room" | "agent" | "panel"
  title?: string; url?: string; document_id?: string; prefix?: string; suffix?: string
  room?: string; item?: string; agent_id?: string; session_id?: string; turn_id?: string
}
export type PromptNote = { quote: string; comment: string; source: NoteSource }

export function noteLabel(note: Pick<PromptNote, "comment" | "quote">): string {
  const text = (note.comment.trim() || note.quote.trim()).replace(/\s+/g, " ")
  return text.length > 48 ? text.slice(0, 47) + "…" : text
}
export function noteFile(note: PromptNote): File {
  return new File([JSON.stringify(note)], `Note: ${noteLabel(note)}`, { type: noteMime })
}
export function readNote(contentsBase64: string | null | undefined): PromptNote | null {
  if (!contentsBase64) return null
  try {
    const value = JSON.parse(new TextDecoder().decode(Uint8Array.from(atob(contentsBase64), c => c.charCodeAt(0))))
    return typeof value?.quote === "string" && typeof value.comment === "string" && value.source ? value as PromptNote : null
  } catch { return null }
}
