// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Lazily cached Intl formatters shared across UI surfaces so hot lists and timers never rebuild ICU formatters per row.

let dateTimeFormatter: Intl.DateTimeFormat | null = null
let timeFormatter: Intl.DateTimeFormat | null = null
let shortTimeFormatter: Intl.DateTimeFormat | null = null
let enUsIntegerFormatter: Intl.NumberFormat | null = null
const currencyFormatters = new Map<string, Intl.NumberFormat>()
const MAX_CURRENCY_FORMATTERS = 32

export function formatLocaleDateTime(ms: number): string {
  return (dateTimeFormatter ??= new Intl.DateTimeFormat(undefined, {
    year: "numeric",
    month: "numeric",
    day: "numeric",
    hour: "numeric",
    minute: "2-digit",
    second: "2-digit",
  })).format(ms)
}

export function formatLocaleTime(ms: number): string {
  return (timeFormatter ??= new Intl.DateTimeFormat(undefined, {
    hour: "numeric",
    minute: "2-digit",
    second: "2-digit",
  })).format(ms)
}

export function formatLocaleShortTime(ms: number): string {
  return (shortTimeFormatter ??= new Intl.DateTimeFormat(undefined, {
    hour: "2-digit",
    minute: "2-digit",
  })).format(ms)
}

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
