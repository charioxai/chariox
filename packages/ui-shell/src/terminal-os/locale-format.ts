// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Lazily cached Intl formatters shared across UI surfaces so hot lists and timers never rebuild ICU formatters per row.
export { clockTime as formatLocaleShortTime, clockTimeWithSeconds as formatLocaleTime, exactDateTime as formatLocaleDateTime } from "@chariox/terminal-domain"

let enUsIntegerFormatter: Intl.NumberFormat | null = null
const currencyFormatters = new Map<string, Intl.NumberFormat>()
const MAX_CURRENCY_FORMATTERS = 32

export function formatEnUsInteger(value: number): string {
  return (enUsIntegerFormatter ??= new Intl.NumberFormat("en-US")).format(value)
}

export function formatLocaleCurrency(currency: string, value: number): string | null {
  let formatter = currencyFormatters.get(currency)
  if (!formatter) {
    try {
      formatter = new Intl.NumberFormat(undefined, { style: "currency", currency })
    } catch {
      return null
    }
    if (currencyFormatters.size >= MAX_CURRENCY_FORMATTERS) currencyFormatters.delete(currencyFormatters.keys().next().value!)
    currencyFormatters.set(currency, formatter)
  }
  return formatter.format(value)
}
