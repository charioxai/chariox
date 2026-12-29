/** What a Room's machine approval became after its card left: the kernel keeps one receipt per approval. */
import { clockTimeWithSeconds } from "./local-clock.js"

export type MachineApprovalReceipt = {
  id: string
  shown_in_agent_id: string | null
  message: string
  state: "approving" | "sent" | "expired"
  expires_at_ms: number | null
}

const EXPIRED_VISIBLE_MS = 10 * 60 * 1000
const MAX_DATE_TIMESTAMP_MS = 8_640_000_000_000_000

function validDateTimestamp(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value) && Math.abs(value) <= MAX_DATE_TIMESTAMP_MS
}

export function machineApprovalReceipts(value: unknown): MachineApprovalReceipt[] {
  if (!Array.isArray(value)) return []
  return value.filter((receipt): receipt is MachineApprovalReceipt => {
    if (typeof receipt !== "object" || receipt === null || Array.isArray(receipt)) return false
    const record = receipt as Record<string, unknown>
    const id = Object.hasOwn(record, "id") ? record.id : undefined
    const message = Object.hasOwn(record, "message") ? record.message : undefined
    const state = Object.hasOwn(record, "state") ? record.state : undefined
    const shownInAgent = Object.hasOwn(record, "shown_in_agent_id") ? record.shown_in_agent_id : null
    const expiresAt = Object.hasOwn(record, "expires_at_ms") ? record.expires_at_ms : null
    return typeof id === "string"
      && typeof message === "string"
      && (state === "approving" || state === "sent" || state === "expired")
      && (shownInAgent === null || typeof shownInAgent === "string")
      && (expiresAt === null || validDateTimestamp(expiresAt))
  })
}

/** One line per receipt that still needs the person's eye. Approving stays until the service answers; Sent is the
 * stripe closing; Expired stays for ten minutes so a missed approval is not silent. */
export function machineApprovalLinesForAgent(
  receipts: readonly MachineApprovalReceipt[] | undefined,
  agentId: string | null | undefined,
  now = Date.now(),
): string[] {
  if (!agentId) return []
  return (receipts ?? []).flatMap(receipt => {
    if (receipt.shown_in_agent_id !== agentId) return []
    if (receipt.state === "approving") return [`${receipt.message} — Approving…`]
    if (
      receipt.state === "expired"
      && Number.isFinite(now)
      && validDateTimestamp(receipt.expires_at_ms)
      && now - receipt.expires_at_ms < EXPIRED_VISIBLE_MS
    ) {
      return [`${receipt.message} — Expired at ${clockTimeWithSeconds(receipt.expires_at_ms)}`]
    }
    return []
  })
}

/** The session after the kernel's interactions event: cards and receipts replace each other's earlier values together. */
export function withRuntimeInteractions<TSession extends { active_interactions?: unknown[]; machine_approval_receipts?: MachineApprovalReceipt[] }>(
  session: TSession,
  activeInteractions: unknown[],
  receipts: unknown,
): TSession {
  return { ...session, active_interactions: activeInteractions, machine_approval_receipts: machineApprovalReceipts(receipts) }
}
