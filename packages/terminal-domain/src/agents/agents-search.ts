// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// TEMPORARY (Landing 18, with person-agents.ts): the agents panel's conversation search hit and its resource (the layer registers it
// at start). The requests are agents-search-request.ts, which only the panel's own chunk loads. Landing 19's kernel query carries
// the search and replaces both.
import { isRecord, text } from "../data/sanitize.js"
import { defineResource, type ParamsCodec } from "../data/resource.js"

/** One line of a conversation that holds the search text: who said it, and where in the Room's history it is. */
export interface AgentSearchHit {
  readonly room_id: string
  readonly agent_id: string
  readonly sequence: number
  readonly timestamp_ms: number
  /** The line that matched, cut around the match so a long message keeps it in view. */
  readonly line: string
}

/** Conversation text is searched from three letters on; one or two would put a line under nearly every agent. */
export const agentsSearchMinLength = 3
/** The longest line a hit keeps. */
export const lineChars = 240

export const agentsSearchParams: ParamsCodec<{ readonly query: string }> = { encode: params => JSON.stringify([params.query.trim().toLowerCase()]) }

function readHit(value: unknown): AgentSearchHit | null {
  if (!isRecord(value)) return null
  const room = text(value.room_id), agent = text(value.agent_id), line = text(value.line)
  if (!room || !agent || !line || typeof value.sequence !== "number" || typeof value.timestamp_ms !== "number") return null
  return { room_id: room, agent_id: agent, sequence: value.sequence, timestamp_ms: value.timestamp_ms, line: line.slice(0, lineChars) }
}

export const agentsSearchResource = defineResource<readonly AgentSearchHit[], { readonly query: string }>({
  name: "agents.search", scope: "kernel", params: agentsSearchParams, cache: "memory", maxBytes: 256 * 1024, schema: 1, revision: "kernel-request", feed: null,
  owners: ["agents-panel"],
  sanitize: value => Array.isArray(value) ? value.flatMap(hit => { const read = readHit(hit); return read ? [read] : [] }) : undefined,
  // One line per agent and sequence; a new answer keeps the lines already shown and adds the new ones in its order.
  merge: (previous, next) => {
    if (!previous) return next
    const known = new Map(previous.map(hit => [`${hit.room_id}/${hit.agent_id}/${hit.sequence}`, hit]))
    const merged = next.map(hit => known.get(`${hit.room_id}/${hit.agent_id}/${hit.sequence}`) ?? hit)
    return merged.length === previous.length && merged.every((hit, index) => hit === previous[index]) ? previous : merged
  },
})
