export type PersonDocJson =
  | null
  | boolean
  | number
  | string
  | readonly PersonDocJson[]
  | { readonly [key: string]: PersonDocJson }

export function isJsonObject(value: unknown): value is { readonly [key: string]: unknown } {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    && Object.getPrototypeOf(value) === Object.prototype
}

export function isPersonDocJson(value: unknown): value is PersonDocJson {
  if (value === null || typeof value === "boolean" || typeof value === "string") return true
  if (typeof value === "number") return Number.isFinite(value)
  if (Array.isArray(value)) return value.every(isPersonDocJson)
  return isJsonObject(value) && Object.values(value).every(isPersonDocJson)
}

// Keys sort by code point (the UTF-8 byte order the kernel uses), not by
// UTF-16 unit, so both implementations write the same bytes.
export function canonicalJson(value: PersonDocJson): string {
  if (value === null || typeof value !== "object") return JSON.stringify(value)
  if (Array.isArray(value)) return `[${value.map(canonicalJson).join(",")}]`
  const object = value as { readonly [key: string]: PersonDocJson }
  const fields = Object.keys(object)
    .sort(compareCodePoints)
    .map(key => `${JSON.stringify(key)}:${canonicalJson(object[key] as PersonDocJson)}`)
  return `{${fields.join(",")}}`
}

export function compareCodePoints(left: string, right: string): number {
  const length = Math.min(left.length, right.length)
  for (let index = 0; index < length; index += 1) {
    const leftUnit = left.charCodeAt(index)
    const rightUnit = right.charCodeAt(index)
    if (leftUnit !== rightUnit) return codePointRank(leftUnit) - codePointRank(rightUnit)
  }
  return left.length - right.length
}

// UTF-16 order differs from code point order only there: a surrogate (part
// of a code point above U+FFFF) sorts after U+E000..U+FFFF.
function codePointRank(unit: number): number {
  if (unit >= 0xd800 && unit <= 0xdfff) return unit + 0x2000
  return unit >= 0xe000 ? unit - 0x800 : unit
}
