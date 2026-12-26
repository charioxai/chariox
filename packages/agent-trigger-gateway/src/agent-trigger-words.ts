// What a caller of an address reads; a browser uses these too, so nothing here needs Node.

/** The answer, or what is left of it, belongs to somebody else's conversation. */
export function answeredElsewhere(text: string): string {
  return [text.trimEnd(), "Answered in another conversation."].filter(Boolean).join("\n\n")
}

/** Why a request was not taken: its HTTP status and the words for it. */
export const refusals = { offline: [503, "agent offline"], disabled: [403, "trigger disabled"], busy: [429, "agent busy; retry shortly"], payload_too_large: [413, "payload too large"],
  visitors_refused: [403, "this page takes no messages"], limit_reached: [429, "this page takes no more messages today"] } as const
