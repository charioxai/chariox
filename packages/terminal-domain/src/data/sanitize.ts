// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What a record may keep. Every resource states an allowlist; on top of it, any field whose name looks like a secret is dropped wherever it
// appears, so a value that gains such a field later is still not written to disk.

export const isRecord = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value)
export const text = (value: unknown): string | null => typeof value === "string" && value !== "" ? value : null

const secretShaped = /token|secret|passw|passphrase|credential|private_?key|api_?key|authorization|cookie|bearer|card_?number|otp|mnemonic/i

/** A copy of `value` without the fields whose names look like secrets. */
export function withoutSecretShapedFields<T>(value: T): T {
  if (Array.isArray(value)) {
    const out = new Array<unknown>(value.length)
    for (let i = 0; i < value.length; i += 1) {
      out[i] = withoutSecretShapedFields(value[i])
    }
    return out as T
  }
  if (!isRecord(value)) return value
  const out: Record<string, unknown> = {}
  for (const key in value) {
    if (!Object.hasOwn(value, key) || secretShaped.test(key)) continue
    out[key] = withoutSecretShapedFields(value[key])
  }
  return out as T
}

export const serializedSize = (value: unknown): number => JSON.stringify(value)?.length ?? 0

// Readers of a kernel or Cloud answer: each gives the value when it has the shape, and `undefined` (or false) otherwise.
export type Read<T> = (value: unknown) => T | undefined

export const whole = (value: unknown): value is number => typeof value === "number" && Number.isInteger(value) && value >= 0
export const percent = (value: unknown): value is number => whole(value) && value <= 100
export const flag = (value: unknown): value is boolean => typeof value === "boolean"
export const words = (value: unknown): value is string => typeof value === "string"
export const oneOf = <T extends string>(...values: readonly T[]) => (value: unknown): value is T => values.includes(value as T)
export const optional = <T>(value: unknown, is: (value: unknown) => value is T): value is T | undefined => value === undefined || is(value)
/** Like `optional`, for a field the kernel sends as `null` when it has no value. */
export const nullable = <T>(value: unknown, is: (value: unknown) => value is T): value is T | null | undefined => value === undefined || value === null || is(value)
export const given = <K extends string, T>(key: K, value: T | undefined): { readonly [P in K]?: T } =>
  (value === undefined ? {} : { [key]: value }) as { readonly [P in K]?: T }
export const listOf = <T>(value: unknown, item: Read<T>): readonly T[] | undefined => {
  if (!Array.isArray(value)) return undefined
  const items = value.map(item)
  return items.every(entry => entry !== undefined) ? items as readonly T[] : undefined
}

/**
 * Unpacks either a live `kernel_resource_changed` snapshot (`{ result: { op, <field> } }`)
 * or an already-sanitized client record (from memory/IndexedDB store).
 */
export function fromFeedOrStored<T>(op: string, field: string, read: Read<T>): Read<T> {
  return value => {
    if (isRecord(value) && isRecord(value.result) && value.result.op === op) return read(value.result[field])
    return read(value)
  }
}
