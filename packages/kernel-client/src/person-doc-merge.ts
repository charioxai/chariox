import { canonicalPersonDocEntry, type PersonDocEntry } from "./person-doc-entry.js"
import { compareCodePoints } from "./person-doc-json.js"
import { comparePersonDocStamps, personDocStampKey } from "./person-doc-stamp.js"

// The union of two copies, keyed by stamp and sorted by it: commutative and
// idempotent, so the order entries arrive in never matters. Two different
// entries never share a stamp from a working copy; if a broken one sends
// such a pair, every copy keeps the same one (the greater canonical form).
export function mergePersonDocEntries(
  left: readonly PersonDocEntry[],
  right: readonly PersonDocEntry[],
): PersonDocEntry[] {
  const kept = new Map<string, { readonly entry: PersonDocEntry; readonly canonical: string }>()
  for (const entry of [...left, ...right]) {
    const key = personDocStampKey(entry.stamp)
    const canonical = canonicalPersonDocEntry(entry)
    const current = kept.get(key)
    if (current === undefined || compareCodePoints(canonical, current.canonical) > 0) {
      kept.set(key, { entry, canonical })
    }
  }
  return [...kept.values()]
    .map(({ entry }) => entry)
    .sort((a, b) => comparePersonDocStamps(a.stamp, b.stamp))
}

// sha256 hex of the canonical JSON array of the merged entries; equal on
// every copy that holds the same entries, in either implementation.
export async function personDocHash(entries: readonly PersonDocEntry[]): Promise<string> {
  const merged = mergePersonDocEntries(entries, [])
  const json = `[${merged.map(canonicalPersonDocEntry).join(",")}]`
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(json))
  return Array.from(new Uint8Array(digest), byte => byte.toString(16).padStart(2, "0")).join("")
}
