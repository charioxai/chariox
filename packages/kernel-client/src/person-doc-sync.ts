import { validatePersonDocEntry, type PersonDocEntry } from "./person-doc-entry.js"

// Local 1024 (docs/PROTOCOL.md, "The person document"): one exchange with a kernel's copy, both
// directions. Send the entries that kernel has not had from this client and the newest kernel
// sequence this client saw; keep the answer's `sequence` as the next `after` for that kernel.
export function syncPersonDocRequest(after: number, entries: readonly PersonDocEntry[]) {
  return { SyncPersonDoc: { after, entries } }
}

export interface PersonDocSynced {
  // The kernel's entries after `after`, less the ones the request brought, in the kernel's order.
  readonly entries: readonly PersonDocEntry[]
  readonly sequence: number
}

// The kernel resource whose revision is the kernel's sequence: sync when it moves.
export const PERSON_DOC_RESOURCE = "person_doc"
// A kernel that is not the person's answers this: stop syncing with it for the session.
export const PERSON_DOC_NOT_OWNER = "not_owner"
// One refused entry refuses the sync; the message names each by index, path and refusal code.
export const PERSON_DOC_ENTRY_REFUSED = "person_doc_entry_refused"

// The fields of a `PersonDocSynced` answer, each entry checked by the engine.
export function readPersonDocSynced(answer: unknown): PersonDocSynced {
  if (typeof answer !== "object" || answer === null) throw new Error("PersonDocSynced is an object")
  const { entries, sequence } = answer as { readonly entries?: unknown; readonly sequence?: unknown }
  if (!Number.isSafeInteger(sequence) || (sequence as number) < 0) {
    throw new Error("PersonDocSynced.sequence is a non-negative integer")
  }
  if (!Array.isArray(entries)) throw new Error("PersonDocSynced.entries is a list")
  return {
    sequence: sequence as number,
    entries: entries.map((input, index) => {
      const checked = validatePersonDocEntry(input)
      if (!checked.ok) throw new Error(`PersonDocSynced entry ${index} refused (${checked.refusal}): ${checked.reason}`)
      return checked.entry
    }),
  }
}
