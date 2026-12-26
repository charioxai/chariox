import { LocalIpcClient } from "../ipc.js"
import { getSessionStateRequest, respondToInteractionRequest } from "../ipc-requests.js"
import { resolveActiveNativePermissionInteraction } from "./native-permission-interaction.js"

export async function resolveActiveOpenCodePermissionInteraction(
  client: LocalIpcClient,
  sessionId: string,
  agentId: string,
  choiceId: string,
  requestId?: string,
): Promise<boolean> {
  return resolveActiveNativePermissionInteraction(client, sessionId, agentId, choiceId,
    requestId === undefined ? undefined : `opencode-permission-${requestId}`)
}

export function openCodeNativePermissionChoice(body: Record<string, unknown>): string | null {
  if (!body || typeof body !== "object" || Array.isArray(body)) return null
  const value = typeof body.decision === "string" ? body.decision.trim().toLowerCase() : ""
  if (value === "always") return "allow_session"
  if (value === "reject") return "deny"
  if (value === "once") return "allow_once"
  return null
}

type ActiveFormInteraction = {
  readonly id: string
  readonly agent_id?: string | null
  readonly choices?: readonly { readonly id: string; readonly label: string; readonly reply: string }[]
  readonly custom_choice?: { readonly id: string } | null
}

function normalizeFormAnswerValues(raw: unknown): string[] {
  if (Array.isArray(raw)) {
    return raw.map((item) => String(item ?? "").trim()).filter((v) => v.length > 0)
  }
  if (raw === null || raw === undefined) return []
  const text = String(raw).trim()
  return text.length > 0 ? [text] : []
}

async function waitForOpenCodeFormCard(
  client: LocalIpcClient,
  sessionId: string,
  agentId: string,
  prefix: string,
  seenIds: ReadonlySet<string>,
  timeoutMs: number,
): Promise<ActiveFormInteraction | null> {
  const deadline = Date.now() + timeoutMs
  while (true) {
    const state = await client.send<{
      SessionState?: { session?: { active_interactions?: readonly ActiveFormInteraction[] } }
    }>(getSessionStateRequest(sessionId))
    const cards = state.SessionState?.session?.active_interactions ?? []
    const card = cards.find((item) =>
      item.id.startsWith(prefix) && (!item.agent_id || item.agent_id === agentId) && !seenIds.has(item.id),
    )
    if (card) return card
    if (Date.now() >= deadline) return null
    await new Promise((resolve) => setTimeout(resolve, 40))
  }
}

function pickCardAnswer(
  card: ActiveFormInteraction,
  value: string,
): { choiceId: string; customReply: string | null } | null {
  const choices = card.choices ?? []
  const match = choices.find((choice) => choice.reply === value || choice.label === value)
    ?? choices.find((choice) => choice.reply.toLowerCase() === value.toLowerCase() || choice.label.toLowerCase() === value.toLowerCase())
  if (match) return { choiceId: match.id, customReply: null }
  if (card.custom_choice?.id) return { choiceId: card.custom_choice.id, customReply: value }
  return null
}

/**
 * Routes OpenCode's native TUI `POST /api/session/:id/form/:formId/reply` through the open kernel
 * interaction card(s) `opencode-question-<formId>-*` so the kernel remains the single authority and
 * closes the card cleanly.
 */
export async function resolveActiveOpenCodeFormInteraction(
  client: LocalIpcClient,
  sessionId: string,
  agentId: string,
  formId: string,
  body: Record<string, unknown>,
): Promise<boolean> {
  if (!body || typeof body !== "object" || Array.isArray(body)) return false
  const rawAnswer = body.answer
  if (!rawAnswer || typeof rawAnswer !== "object" || Array.isArray(rawAnswer)) return false
  const entries = Object.values(rawAnswer as Record<string, unknown>)
  const prefix = `opencode-question-${formId}-`
  const seen = new Set<string>()
  const first = await waitForOpenCodeFormCard(client, sessionId, agentId, prefix, seen, 0)
  if (!first) return false

  let current: ActiveFormInteraction | null = first
  for (let fieldIdx = 0; fieldIdx < entries.length && current; fieldIdx++) {
    const fieldPrefix = `${prefix}${fieldIdx}-`
    const values = normalizeFormAnswerValues(entries[fieldIdx])
    if (values.length === 0) {
      await client.send(respondToInteractionRequest(sessionId, current.id, "cancel", null))
      return true
    }
    for (const value of values) {
      if (!current) current = await waitForOpenCodeFormCard(client, sessionId, agentId, fieldPrefix, seen, 2000)
      if (!current) break
      const picked = pickCardAnswer(current, value)
      if (!picked) return false
      seen.add(current.id)
      await client.send(respondToInteractionRequest(sessionId, current.id, picked.choiceId, picked.customReply))
      current = null
    }
    // Multi-select fields offer a final "Done" round when fewer than all options were chosen.
    const nextCard = await waitForOpenCodeFormCard(client, sessionId, agentId, prefix, seen, 400)
    if (nextCard && nextCard.id.startsWith(fieldPrefix)) {
      const done = (nextCard.choices ?? []).find((choice) => choice.id === "done")
      if (done) {
        seen.add(nextCard.id)
        await client.send(respondToInteractionRequest(sessionId, nextCard.id, done.id, null))
        current = fieldIdx + 1 < entries.length
          ? await waitForOpenCodeFormCard(client, sessionId, agentId, `${prefix}${fieldIdx + 1}-`, seen, 2000)
          : null
      } else {
        current = nextCard
      }
    } else {
      current = nextCard
    }
  }
  return true
}
