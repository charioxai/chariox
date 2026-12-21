// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08 / MP-09 / MP-10 / MP-11: a payment card is typed in the owner's form and sent once as the kernel's one structured Vault value.
// The kernel validates it again and answers in these fixed sentences, so nothing typed ever reaches a message.
/** The name on the card is optional; the number, expiry and security code are required. */
export interface PaymentCardInput { readonly number: string; readonly expiry: string; readonly securityCode: string; readonly nameOnCard: string }
export type PaymentCardValue = { readonly ok: true; readonly value: string } | { readonly ok: false; readonly message: string }

export const paymentCardSentences = {
  incomplete: "Enter the card number, expiry, security code and name.",
  number: "Enter a valid card number.",
  expiry: "Enter an expiry date that has not passed.",
  securityCode: "Enter the 3 or 4 digit security code.",
  name: "Enter the name on the card.",
} as const

const luhn = (number: string) => [...number].reverse().reduce((sum, character, index) => {
  const digit = Number(character) * (index % 2 === 1 ? 2 : 1)
  return sum + (digit > 9 ? digit - 9 : digit)
}, 0) % 10 === 0

/** `MM / YY`, `MM/YY`, `MMYY` or `MM/YYYY`. */
function expiryOf(text: string): { readonly month: number; readonly year: number } | null {
  const parts = /^(\d{1,2})\s*\/?\s*(\d{2}|\d{4})$/.exec(text.trim())
  if (!parts) return null
  return { month: Number(parts[1]), year: parts[2]!.length === 2 ? 2000 + Number(parts[2]) : Number(parts[2]) }
}

export function paymentCardValue(input: PaymentCardInput, nowMs: number): PaymentCardValue {
  const number = input.number.replace(/[\s-]/g, "")
  if (!/^\d{12,19}$/.test(number) || !luhn(number)) return { ok: false, message: paymentCardSentences.number }
  const expiry = expiryOf(input.expiry), now = new Date(nowMs)
  if (!expiry || expiry.month < 1 || expiry.month > 12 || expiry.year < 2000 || expiry.year > 2099 || expiry.year * 12 + expiry.month < now.getUTCFullYear() * 12 + now.getUTCMonth() + 1) return { ok: false, message: paymentCardSentences.expiry }
  if (!/^\d{3,4}$/.test(input.securityCode)) return { ok: false, message: paymentCardSentences.securityCode }
  const name = input.nameOnCard.trim()
  if ([...name].length > 100 || /\p{Cc}/u.test(name)) return { ok: false, message: paymentCardSentences.name }
  return { ok: true, value: JSON.stringify({ number, expiry_month: expiry.month, expiry_year: expiry.year, security_code: input.securityCode, ...(name ? { name } : {}) }) }
}

/** The kernel's own refusal of a card, as the sentence the form shows; null for any other failure. */
export function paymentCardRefusal(error: unknown): string | null {
  const message = error instanceof Error ? error.message : ""
  return Object.values(paymentCardSentences).find(sentence => message.includes(sentence)) ?? null
}

/** What the owner's list may show about a saved card: never the number or the security code. */
export interface PaymentCardSummary { readonly last4: string; readonly expiryMonth: number; readonly expiryYear: number; readonly name: string | null; readonly brand: string | null }

const optionalText = (value: unknown): string | null => typeof value === "string" && value.trim() ? value : null

export function paymentCardSummary(value: unknown): PaymentCardSummary | null {
  if (value === null || typeof value !== "object") return null
  const card = value as Record<string, unknown>
  if (typeof card.last4 !== "string" || !/^\d{4}$/.test(card.last4) || !Number.isInteger(card.expiry_month) || !Number.isInteger(card.expiry_year) || (card.name !== undefined && card.name !== null && typeof card.name !== "string")) return null
  return { last4: card.last4, expiryMonth: card.expiry_month as number, expiryYear: card.expiry_year as number, name: optionalText(card.name), brand: typeof card.brand === "string" && card.brand ? card.brand : null }
}
