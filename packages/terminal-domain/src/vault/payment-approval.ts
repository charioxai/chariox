// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08 / MP-09 / MP-10 / MP-11: what the owner is asked to approve for one card payment, read from the kernel's own decision.
// `origin`, the entry and the card come from the kernel; merchant and amount are the asking agent's claim (`agent_claim`) and may be absent.

export interface PaymentApproval {
  readonly origin: string
  readonly entry: string
  readonly cardLast4: string | null
  readonly cardBrand: string | null
  readonly merchant: string | null
  readonly amount: string | null
  readonly currency: string | null
}

const record = (value: unknown): Record<string, unknown> | null => value !== null && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : null
const optional = (value: unknown): string | null => typeof value === "string" && value.trim() ? value : null

function originOf(value: unknown): string | null {
  if (typeof value !== "string") return null
  try { return new URL(value).origin === value ? value : null } catch { return null }
}

/** A card payment decision: approved only with the typed passkey, never a remembered one (the kernel's rule too). */
export const isPaymentCardInteraction = (interactionId: string): boolean => interactionId.startsWith("vault-card-")

/** The payment a card decision's `payment` field describes, or undefined when it is not a well-formed one. */
export function readPaymentApproval(value: unknown): PaymentApproval | undefined {
  const payment = record(value)
  const origin = originOf(payment?.origin), entry = optional(payment?.entry)
  if (!payment || !origin || !entry) return undefined
  const claim = record(payment.agent_claim)
  const amount = optional(claim?.amount), currency = optional(claim?.currency)
  if ((amount !== null && !/^\d{1,12}(\.\d{1,4})?$/.test(amount)) || (currency !== null && !/^[A-Z]{3}$/.test(currency))) return undefined
  const last4 = optional(payment.card_last4)
  return { origin, entry, cardLast4: last4 !== null && /^\d{4}$/.test(last4) ? last4 : null, cardBrand: optional(payment.card_brand), merchant: optional(claim?.merchant), amount, currency }
}
