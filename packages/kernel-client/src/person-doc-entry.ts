import { canonicalJson, isJsonObject, isPersonDocJson, type PersonDocJson } from "./person-doc-json.js"
import { personDocTarget, personDocValueFits, type PersonDocOp } from "./person-doc-paths.js"
import {
  comparePersonDocStamps,
  isPersonDocStamp,
  personDocStampKey,
  type PersonDocStamp,
} from "./person-doc-stamp.js"

interface PersonDocWrite {
  readonly path: string
  readonly stamp: PersonDocStamp
  // "you" or the name of the agent that wrote it.
  readonly by: string
}

export interface PersonDocSet extends PersonDocWrite {
  readonly op: "set"
  // null clears the value.
  readonly value: PersonDocJson
}

export interface PersonDocAdd extends PersonDocWrite {
  readonly op: "add"
}

export interface PersonDocRemove extends PersonDocWrite {
  readonly op: "remove"
  // The add stamps this delete saw: its tombstone.
  readonly seen: readonly PersonDocStamp[]
}

export type PersonDocEntry = PersonDocSet | PersonDocAdd | PersonDocRemove

export type PersonDocRefusal = "shape" | "stamp" | "by" | "path" | "seen" | "value"

export type PersonDocEntryCheck =
  | { readonly ok: true; readonly entry: PersonDocEntry }
  | { readonly ok: false; readonly refusal: PersonDocRefusal; readonly reason: string }

const FIELDS: Readonly<Record<PersonDocOp, readonly string[]>> = {
  set: ["by", "op", "path", "stamp", "value"],
  add: ["by", "op", "path", "stamp"],
  remove: ["by", "op", "path", "seen", "stamp"],
}

export function validatePersonDocEntry(input: unknown): PersonDocEntryCheck {
  if (!isJsonObject(input)) return refuse("shape", "an entry is a JSON object")
  const op = input.op
  if (op !== "set" && op !== "add" && op !== "remove") {
    return refuse("shape", "op must be \"set\", \"add\" or \"remove\"")
  }
  const fields = Object.keys(input).sort()
  if (fields.join(",") !== FIELDS[op].join(",")) {
    return refuse("shape", `a ${op} entry has exactly the fields ${FIELDS[op].join(", ")}`)
  }
  const { path, stamp, by } = input
  if (!isPersonDocStamp(stamp)) {
    return refuse("stamp", "stamp is {ms, n} as non-negative integers and r as 16 lowercase hex digits")
  }
  if (typeof by !== "string" || by.length === 0) return refuse("by", "by is \"you\" or an agent name")
  if (typeof path !== "string") return refuse("path", "path is a dot-separated string")
  const target = personDocTarget(path, op)
  if (target === null) return refuse("path", `no person document rule accepts ${op} of "${path}"`)
  const write = { path, stamp: { ms: stamp.ms, n: stamp.n, r: stamp.r }, by }
  if (op === "add") return { ok: true, entry: { ...write, op } }
  if (op === "remove") {
    const seen = input.seen
    if (!Array.isArray(seen) || !seen.every(isPersonDocStamp)) {
      return refuse("seen", "seen lists the add stamps the delete saw")
    }
    return { ok: true, entry: { ...write, op, seen: seen.map(({ ms, n, r }) => ({ ms, n, r })) } }
  }
  const value = input.value
  if (!isPersonDocJson(value) || !personDocValueFits(target, value)) {
    return refuse("value", `"${path}" does not take this value`)
  }
  return { ok: true, entry: { ...write, op, value } }
}

function refuse(refusal: PersonDocRefusal, reason: string): PersonDocEntryCheck {
  return { ok: false, refusal, reason }
}

// The bytes an entry hashes as; a tombstone is a set, so `seen` is sorted
// and deduplicated.
export function canonicalPersonDocEntry(entry: PersonDocEntry): string {
  const fields: Record<string, PersonDocJson> = {
    by: entry.by,
    op: entry.op,
    path: entry.path,
    stamp: stampJson(entry.stamp),
  }
  if (entry.op === "set") fields.value = entry.value
  if (entry.op === "remove") {
    const seen = new Map(entry.seen.map(stamp => [personDocStampKey(stamp), stamp]))
    fields.seen = [...seen.values()].sort(comparePersonDocStamps).map(stampJson)
  }
  return canonicalJson(fields)
}

function stampJson(stamp: PersonDocStamp): PersonDocJson {
  return { ms: stamp.ms, n: stamp.n, r: stamp.r }
}
