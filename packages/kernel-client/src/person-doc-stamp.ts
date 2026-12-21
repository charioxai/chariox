import { isJsonObject } from "./person-doc-json.js"

// A hybrid logical clock value: wall milliseconds, a counter for writes in
// the same millisecond or after a clock that ran ahead, and the replica id of
// the copy that wrote it. The replica only breaks ties; it names no device.
export interface PersonDocStamp {
  readonly ms: number
  readonly n: number
  readonly r: string
}

const REPLICA = /^[0-9a-f]{16}$/

export function isPersonDocStamp(value: unknown): value is PersonDocStamp {
  if (!isJsonObject(value)) return false
  return Object.keys(value).length === 3
    && isCount(value.ms)
    && isCount(value.n)
    && typeof value.r === "string"
    && REPLICA.test(value.r)
}

function isCount(value: unknown): value is number {
  return Number.isSafeInteger(value) && (value as number) >= 0
}

export function comparePersonDocStamps(left: PersonDocStamp, right: PersonDocStamp): number {
  if (left.ms !== right.ms) return left.ms - right.ms
  if (left.n !== right.n) return left.n - right.n
  return left.r < right.r ? -1 : left.r > right.r ? 1 : 0
}

export function personDocStampKey(stamp: PersonDocStamp): string {
  return `${stamp.ms}.${stamp.n}.${stamp.r}`
}

function normalizeWallMs(nowMs: number): number {
  return Number.isFinite(nowMs) && nowMs >= 0
    ? Math.min(Number.MAX_SAFE_INTEGER, Math.floor(nowMs))
    : 0
}

// The stamp for this copy's next write; it is later than every stamp the
// clock has issued or observed, even when the wall clock went back.
export function nextPersonDocStamp(clock: PersonDocStamp, nowMs: number): PersonDocStamp {
  const safeNowMs = normalizeWallMs(nowMs)
  return safeNowMs > clock.ms
    ? { ms: safeNowMs, n: 0, r: clock.r }
    : { ms: clock.ms, n: clock.n + 1, r: clock.r }
}

// The clock after this copy received a stamp from another copy: later than
// both, so a write made after seeing a change wins over that change.
export function observePersonDocStamp(
  clock: PersonDocStamp,
  remote: PersonDocStamp,
  nowMs: number,
): PersonDocStamp {
  const safeNowMs = normalizeWallMs(nowMs)
  const ms = Math.max(clock.ms, remote.ms, safeNowMs)
  const n = ms === clock.ms && ms === remote.ms
    ? Math.max(clock.n, remote.n) + 1
    : ms === clock.ms
      ? clock.n + 1
      : ms === remote.ms
        ? remote.n + 1
        : 0
  return { ms, n, r: clock.r }
}
