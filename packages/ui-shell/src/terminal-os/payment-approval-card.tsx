// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What an agent's card payment asks of the person, as the kernel's own decision states it: the site the kernel saw, the agent's claim,
// the card and who asked. It is the payment section of the agent's decision card; the card's own choices answer it.
import { memo } from "react"
import type { PaymentApproval } from "@chariox/terminal-domain"
import { formatLocaleCurrency } from "./locale-format.js"

const site = (origin: string) => origin.startsWith("https://") ? origin.slice("https://".length) : origin

function amountText(payment: PaymentApproval): string {
  if (payment.amount === null) return "Not stated"
  if (payment.currency === null) return payment.amount
  return formatLocaleCurrency(payment.currency, Number(payment.amount)) ?? `${payment.amount} ${payment.currency}`
}

export const PaymentDetail = memo(function PaymentDetail({ payment, asker, room }: { readonly payment: PaymentApproval; readonly asker: string; readonly room: string | null }) {
  return <>
    <p className="ap-ask-text"><strong>{asker} wants to pay</strong></p>
    <dl className="pay-rows ap-ask-copy">
      <div><dt>Site</dt><dd>{site(payment.origin)}</dd></div>
      <div><dt>Claimed merchant</dt><dd>{payment.merchant ?? "Not stated"}</dd></div>
      <div><dt>Claimed amount</dt><dd>{amountText(payment)}</dd></div>
      <div><dt>Card</dt><dd>{payment.cardLast4 ? `${payment.entry}, ending ${payment.cardLast4}` : payment.entry}</dd></div>
      <div><dt>Asked by</dt><dd>{room ? `${asker} · ${room}` : asker}</dd></div>
    </dl>
  </>
})
