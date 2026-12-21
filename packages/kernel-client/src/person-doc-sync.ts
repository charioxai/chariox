import { isPersonAssetSha256 } from "./person-doc-assets.js"
import { validatePersonDocEntry, type PersonDocEntry } from "./person-doc-entry.js"

// Local 1026 (docs/PROTOCOL.md, "The person document"): one exchange with a kernel's copy, both
// directions. Send the entries that kernel has not had from this client and the newest kernel
// sequence this client saw; keep the answer's `sequence` as the next `after` for that kernel.
export function syncPersonDocRequest(after: number, entries: readonly PersonDocEntry[]) {
  return { SyncPersonDoc: { after, entries } }
}

export interface PersonDocSynced {
  // The kernel's entries after `after`, less the ones the request brought, in the kernel's order.
  readonly entries: readonly PersonDocEntry[]
  readonly sequence: number
  // Local 1031: the sha256 of each file the kernel's document refers to that it does not hold, sorted. Upload the
  // ones this client has (`writePersonAssetRequest`), or read them first from another kernel that has them.
  readonly missing: readonly string[]
}

// The kernel resource of the person document: sync when its sequence moves past the one this client synced.
export const PERSON_DOC_RESOURCE = "person_doc"

// An appearance an agent shows on this kernel's open clients for a while (`chariox.appearance_preview`); it is
// never in the document.
export interface PersonDocPreview {
  // Token values by the name an override gives them (`accent`, `pane-keyword`), painted over the active theme.
  readonly tokens: Readonly<Record<string, string>>
  readonly seconds: number
  // On the kernel's clock; the kernel sends the resource again without the preview then.
  readonly ends_at_ms: number
  // The agent's name.
  readonly by: string
}

export interface PersonDocResourceData {
  readonly sequence: number
  readonly preview: PersonDocPreview | null
}

const isCount = (value: unknown): value is number => Number.isSafeInteger(value) && (value as number) >= 0

// The `person_doc` resource's data, checked.
export function readPersonDocResource(data: unknown): PersonDocResourceData {
  if (typeof data !== "object" || data === null || Array.isArray(data)) {
    throw new Error("the person_doc resource is an object")
  }
  const { sequence, preview } = data as { readonly sequence?: unknown; readonly preview?: unknown }
  if (!isCount(sequence)) throw new Error("person_doc.sequence is a non-negative integer")
  if (preview === null) return { sequence, preview: null }
  if (typeof preview !== "object" || preview === undefined || Array.isArray(preview)) {
    throw new Error("person_doc.preview is an object or null")
  }
  const { tokens, seconds, ends_at_ms: endsAtMs, by } = preview as Partial<Record<keyof PersonDocPreview, unknown>>
  if (typeof tokens !== "object" || tokens === null || Array.isArray(tokens) || !Object.values(tokens).every(value => typeof value === "string")) {
    throw new Error("person_doc.preview.tokens maps token names to values")
  }
  if (!isCount(seconds) || !isCount(endsAtMs) || typeof by !== "string") {
    throw new Error("person_doc.preview has seconds, ends_at_ms and by")
  }
  return {
    sequence,
    preview: {
      tokens: Object.fromEntries(Object.entries(tokens as Record<string, string>)),
      seconds,
      ends_at_ms: endsAtMs,
      by,
    },
  }
}
// A kernel that is not the person's answers this: stop syncing with it for the session.
export const PERSON_DOC_NOT_OWNER = "not_owner"
// One refused entry refuses the sync; the message names each by index, path and refusal code.
export const PERSON_DOC_ENTRY_REFUSED = "person_doc_entry_refused"

// The fields of a `PersonDocSynced` answer, each entry checked by the engine.
export function readPersonDocSynced(answer: unknown): PersonDocSynced {
  if (typeof answer !== "object" || answer === null || Array.isArray(answer)) {
    throw new Error("PersonDocSynced is an object")
  }
  const { entries, sequence, missing } = answer as {
    readonly entries?: unknown
    readonly sequence?: unknown
    readonly missing?: unknown
  }
  if (!Number.isSafeInteger(sequence) || (sequence as number) < 0) {
    throw new Error("PersonDocSynced.sequence is a non-negative integer")
  }
  if (!Array.isArray(entries)) throw new Error("PersonDocSynced.entries is a list")
  if (!Array.isArray(missing) || !missing.every(isPersonAssetSha256)) {
    throw new Error("PersonDocSynced.missing lists sha256 hashes")
  }
  return {
    sequence: sequence as number,
    missing: [...missing],
    entries: entries.map((input, index) => {
      const checked = validatePersonDocEntry(input)
      if (!checked.ok) throw new Error(`PersonDocSynced entry ${index} refused (${checked.refusal}): ${checked.reason}`)
      return checked.entry
    }),
  }
}
