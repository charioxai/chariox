// Dock order is a position key per app: a base-62 fraction (digits in ASCII
// order, no trailing "0"), so a key strictly between any two keys exists and
// moving one app never rewrites another app's key.
const DIGITS = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz"
const POSITION = /^[0-9A-Za-z]*[1-9A-Za-z]$/

export function isPersonDocPosition(value: unknown): value is string {
  return typeof value === "string" && POSITION.test(value)
}

export function personDocPositionBetween(before?: string, after?: string): string {
  for (const key of [before, after]) {
    if (key !== undefined && !isPersonDocPosition(key)) {
      throw new RangeError(`"${key}" is not a dock position: use letters and digits, not ending in "0"`)
    }
  }
  if (before !== undefined && after !== undefined && before >= after) {
    throw new RangeError(`dock position "${before}" must sort before "${after}"`)
  }
  return midpoint(before ?? "", after ?? null)
}

// `low` < `high`; an empty `low` is the start, a null `high` the end.
function midpoint(low: string, high: string | null): string {
  if (high !== null) {
    let shared = 0
    while (shared < high.length && (low[shared] ?? "0") === high[shared]) shared += 1
    if (shared > 0) return high.slice(0, shared) + midpoint(low.slice(shared), high.slice(shared))
  }
  const lowDigit = low.length > 0 ? DIGITS.indexOf(low[0] as string) : 0
  const highDigit = high !== null ? DIGITS.indexOf(high[0] as string) : DIGITS.length
  if (highDigit - lowDigit > 1) return DIGITS[Math.floor((lowDigit + highDigit) / 2)] as string
  if (high !== null && high.length > 1) return high.slice(0, 1)
  return (DIGITS[lowDigit] as string) + midpoint(low.slice(1), null)
}
