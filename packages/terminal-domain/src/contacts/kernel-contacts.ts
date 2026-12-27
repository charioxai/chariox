// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The kernel's `PersonContacts` client and the pure iOS-style list helpers (rows 1014, 1145, 1482): the person's contacts, the same on
// every machine. The `person_contacts` kernel resource says when they changed. No contact is ever written to browser storage.
import { contactBookStateOf, contactEmailOf, contactOf, contactPhoneOf, type Contact } from "./contact-resources.js"
import type {
  ContactBookState, ContactDetails, ContactImportPreviewItem, ContactImportSource, PersonContactsCommand, PersonContactsResult,
} from "@chariox/kernel-client/person-contacts"
import { readPersonAssetFrom } from "../person-doc/person-asset-moves.js"
import { formatDialNumber } from "../phone/phone-client.js"
import { flag, given, isRecord, listOf, oneOf, optional, whole, words, type Read } from "../data/sanitize.js"
import { plainFailureText } from "../failure/plain-kernel-failure.js"
import type { OutlineKernel } from "../navigator/outline.js"
import type { KernelId, KernelLink, KernelRequest } from "../platform/kernel-link.js"

export type {
  ContactBookState, ContactPhone, ContactEmail, ContactPhoneLabel, ContactEmailLabel, ContactImportSource, ContactImportPreviewItem,
} from "@chariox/kernel-client/person-contacts"
export type { Contact, ContactsFeed } from "./contact-resources.js"

/** Minimum protocol version where `PersonContacts` exists. */
export const contactsMinimumProtocolVersion = 1052

/** Contacts asked for in one list page. */
export const contactsListPageLimit = 1000

export type ContactDraft = Omit<Contact, "id">
export type ContactImportAction = ContactImportPreviewItem["action"]
type ContactPayload<K extends PersonContactsResult["kind"]> = Omit<Extract<PersonContactsResult, { kind: K }>, "kind">
export type ContactImportPreview = ContactPayload<"import_preview">
export type ContactImportResult = ContactPayload<"imported">
export type ContactImportUndoResult = ContactPayload<"import_undone">
export type ContactExportResult = ContactPayload<"exported">
/** Two contacts that may be one person; the person says which. */
export interface ContactPair { readonly one: Contact; readonly other: Contact }
export interface ContactsPage { readonly contacts: readonly Contact[]; readonly total: number; readonly next_offset?: number }

export interface ContactSection {
  readonly letter: string
  readonly contacts: readonly Contact[]
}

export interface GroupedContacts {
  readonly myCard: Contact | null
  readonly favorites: readonly Contact[]
  readonly sections: readonly ContactSection[]
  readonly availableLetters: ReadonlySet<string>
}

export const CONTACT_INDEX_LETTERS = [
  "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M",
  "N", "O", "P", "Q", "R", "S", "T", "U", "V", "W", "X", "Y", "Z", "#",
] as const

export class ContactsServiceError extends Error {
  readonly code: string | null
  constructor(message: string, code: string | null = null) {
    super(message)
    this.name = "ContactsServiceError"
    this.code = code
  }
}

const importAction = oneOf<ContactImportAction>("create", "merge", "unchanged")

const importPreviewItemOf: Read<ContactImportPreviewItem> = value => {
  if (!isRecord(value) || !importAction(value.action) || !words(value.name)) return undefined
  if (!optional(value.existing_id, words) || !optional(value.existing_name, words)) return undefined
  const phones = listOf(value.phones ?? [], contactPhoneOf)
  const emails = listOf(value.emails ?? [], contactEmailOf)
  const hasPhoto = value.has_photo === undefined ? false : flag(value.has_photo) ? value.has_photo : undefined
  if (!phones || !emails || hasPhoto === undefined) return undefined
  return {
    action: value.action,
    name: value.name,
    ...given("existing_id", value.existing_id),
    ...given("existing_name", value.existing_name),
    phones,
    emails,
    has_photo: hasPhoto,
  }
}

export const contactImportPreviewOf: Read<ContactImportPreview> = value => {
  if (
    !isRecord(value) ||
    !whole(value.total_in_file) ||
    !whole(value.new_count) ||
    !whole(value.merge_count) ||
    !whole(value.unchanged_count) ||
    !whole(value.skipped_count)
  ) return undefined
  const items = listOf(value.items ?? [], importPreviewItemOf)
  if (!items) return undefined
  return {
    total_in_file: value.total_in_file,
    new_count: value.new_count,
    merge_count: value.merge_count,
    unchanged_count: value.unchanged_count,
    skipped_count: value.skipped_count,
    items,
  }
}

export const contactImportResultOf: Read<ContactImportResult> = value => {
  if (
    !isRecord(value) ||
    !words(value.batch_id) ||
    !whole(value.total_in_file) ||
    !whole(value.created) ||
    !whole(value.merged) ||
    !whole(value.unchanged) ||
    !whole(value.skipped)
  ) return undefined
  return {
    batch_id: value.batch_id,
    total_in_file: value.total_in_file,
    created: value.created,
    merged: value.merged,
    unchanged: value.unchanged,
    skipped: value.skipped,
  }
}

export const contactImportUndoResultOf: Read<ContactImportUndoResult> = value => {
  if (!isRecord(value) || !words(value.batch_id) || !whole(value.removed) || !whole(value.restored) || !whole(value.kept)) return undefined
  return { batch_id: value.batch_id, removed: value.removed, restored: value.restored, kept: value.kept }
}

export const contactExportResultOf: Read<ContactExportResult> = value => {
  if (!isRecord(value) || !words(value.vcard_text) || !whole(value.count) || !optional(value.next_offset, whole)) return undefined
  return { vcard_text: value.vcard_text, count: value.count, ...given("next_offset", value.next_offset) }
}

/** Whether a connected machine runs a version of Chariox from before its contacts were the person's own store. */
export function contactsNeedUpdate(kernel: OutlineKernel): boolean {
  return kernel.connectivity.state === "connected" && (kernel.connectivity.protocol ?? 0) < contactsMinimumProtocolVersion
}

// --- Pure iOS Contacts display, grouping, sorting, and search helpers ---

export function contactDisplayName(contact: Pick<Contact, "name" | "phones" | "emails">): string {
  const trimmed = contact.name.trim()
  if (trimmed) return trimmed
  if (contact.phones[0]?.number.trim()) return formatDialNumber(contact.phones[0].number)
  if (contact.emails[0]?.address.trim()) return contact.emails[0].address.trim()
  return "Unnamed Contact"
}

/** Monogram initials matching iOS Contacts avatars (`Morgan Rivera` -> `MR`, `Aaco` -> `A`, phone-only -> `#`). */
export function contactInitials(contact: Pick<Contact, "name" | "phones" | "emails">): string {
  const trimmed = contact.name.trim()
  if (!trimmed) return "#"
  const parts = trimmed.split(/\s+/).filter(Boolean)
  const firstLetter = (word: string) => {
    const match = /\p{L}|\p{N}/u.exec(word)
    return match ? match[0].toUpperCase() : ""
  }
  if (parts.length >= 2) {
    const a = firstLetter(parts[0]!)
    const b = firstLetter(parts[parts.length - 1]!)
    if (a && b) return `${a}${b}`
  }
  const single = firstLetter(parts[0] ?? trimmed)
  return single || "#"
}

/** Alphabetical section letter (`A`..`Z` with Latin diacritics folded, or `#` for digits/symbols/unnamed). */
export function contactSectionLetter(contact: Pick<Contact, "name" | "phones" | "emails">): string {
  const label = contactDisplayName(contact)
  const folded = label.normalize("NFD").replace(/[\u0300-\u036f]/g, "")
  const first = folded.trim()[0]?.toUpperCase() ?? ""
  return first >= "A" && first <= "Z" ? first : "#"
}

export function sortContacts(contacts: readonly Contact[]): readonly Contact[] {
  return [...contacts].sort((a, b) => {
    const aUnnamed = a.name.trim().length === 0
    const bUnnamed = b.name.trim().length === 0
    if (aUnnamed !== bUnnamed) return aUnnamed ? 1 : -1
    const byName = contactDisplayName(a).localeCompare(contactDisplayName(b), undefined, { sensitivity: "base" })
    if (byName !== 0) return byName
    return a.id.localeCompare(b.id)
  })
}

export function groupContactsForIos(contacts: readonly Contact[]): GroupedContacts {
  const sorted = sortContacts(contacts)
  const myCard = sorted.find(contact => contact.is_me) ?? null
  const favorites = sorted.filter(contact => contact.favorite)
  const buckets = new Map<string, Contact[]>()
  for (const contact of sorted) {
    const letter = contactSectionLetter(contact)
    let group = buckets.get(letter)
    if (!group) {
      group = []
      buckets.set(letter, group)
    }
    group.push(contact)
  }
  const sections: ContactSection[] = []
  const availableLetters = new Set<string>()
  for (const letter of CONTACT_INDEX_LETTERS) {
    const group = buckets.get(letter)
    if (group && group.length > 0) {
      sections.push({ letter, contacts: group })
      availableLetters.add(letter)
    }
  }
  return { myCard, favorites, sections, availableLetters }
}

function foldSearchText(text: string): string {
  return text.normalize("NFD").replace(/\p{Diacritic}/gu, "").toLowerCase()
}

/** Live client-side filter over the loaded contacts list (name, other names, phone digits, email, organization). */
export function filterContacts(contacts: readonly Contact[], query: string): readonly Contact[] {
  const trimmed = foldSearchText(query.trim())
  if (!trimmed) return contacts
  const queryDigits = trimmed.replace(/\D+/g, "")
  return contacts.filter(contact => {
    if (foldSearchText(contact.name).includes(trimmed)) return true
    if (contact.aliases.some(alias => foldSearchText(alias).includes(trimmed))) return true
    if (contact.organization && foldSearchText(contact.organization).includes(trimmed)) return true
    if (contact.emails.some(email => foldSearchText(email.address).includes(trimmed))) return true
    if (contact.phones.some(phone => {
      if (phone.number.toLowerCase().includes(trimmed)) return true
      if (queryDigits.length > 0 && phone.number.replace(/\D+/g, "").includes(queryDigits)) return true
      return false
    })) return true
    return false
  })
}

// --- Typed `PersonContacts` requests ---

export const contactsRequest = (command: PersonContactsCommand): KernelRequest => ({ PersonContacts: { command } })

/** What a contact says, as a request sends it: without its id and its empty lists. */
function detailsOf({ name, phones, emails, aliases, handles, note, organization, photo, favorite, is_me }: ContactDraft): ContactDetails {
  return {
    name,
    ...(phones.length > 0 ? { phones } : {}),
    ...(emails.length > 0 ? { emails } : {}),
    ...(aliases.length > 0 ? { aliases } : {}),
    ...(handles.length > 0 ? { handles } : {}),
    ...given("note", note),
    ...given("organization", organization),
    ...given("photo", photo),
    favorite,
    is_me,
  }
}

/** A contact as the person wrote it in the editor, without the spaces around and the rows left empty. */
function written(draft: ContactDraft): ContactDetails {
  const phones = draft.phones.map(phone => ({ ...phone, number: phone.number.trim() })).filter(phone => phone.number.length > 0)
  const emails = draft.emails.map(email => ({ ...email, address: email.address.trim() })).filter(email => email.address.length > 0)
  return detailsOf({
    ...draft,
    name: draft.name.trim(),
    phones,
    emails,
    note: draft.note?.trim() || undefined,
    organization: draft.organization?.trim() || undefined,
  })
}

export const contactsCreateRequest = (draft: ContactDraft): KernelRequest => contactsRequest({ action: "create", contact: written(draft) })

/** `was` is the contact as the person saw it, so what another machine changed meanwhile stays. */
export const contactsUpdateRequest = (was: Contact, now: ContactDraft): KernelRequest =>
  contactsRequest({ action: "update", id: was.id, was: detailsOf(was), now: written(now) })

/** The answer of one `kind`, read strictly. */
function answer<T>(response: unknown, kind: PersonContactsResult["kind"], read: Read<T>): T {
  const contacts = isRecord(response) && isRecord(response.PersonContacts) ? response.PersonContacts.contacts : undefined
  const value = isRecord(contacts) && contacts.kind === kind ? read(contacts) : undefined
  if (value === undefined) throw new ContactsServiceError("The machine answered a contacts request in a way this client could not read.")
  return value
}

const pageOf: Read<ContactsPage> = value => {
  if (!isRecord(value) || !whole(value.total) || !optional(value.next_offset, whole)) return undefined
  const contacts = listOf(value.contacts, contactOf)
  return contacts && { contacts, total: value.total, ...given("next_offset", value.next_offset) }
}
const answeredContact: Read<Contact> = value => isRecord(value) ? contactOf(value.contact) : undefined
const answeredBook: Read<ContactBookState> = value => isRecord(value) ? contactBookStateOf(value.book) : undefined
const pairsOf: Read<readonly ContactPair[]> = value => isRecord(value)
  ? listOf(value.pairs, pair => {
    const one = isRecord(pair) ? contactOf(pair.one) : undefined
    const other = isRecord(pair) ? contactOf(pair.other) : undefined
    return one && other && { one, other }
  })
  : undefined

export interface KernelContactsClient {
  readonly kernelId: KernelId
  list(offset?: number): Promise<ContactsPage>
  /** Search contacts through the kernel's matcher (`PersonContacts` `list` with `query`). */
  search?(query: string): Promise<ContactsPage>
  create(draft: ContactDraft): Promise<Contact>
  update(was: Contact, now: ContactDraft): Promise<Contact>
  delete(id: string): Promise<void>
  /** The pairs that may be one person each. */
  pairs(): Promise<readonly ContactPair[]>
  /** The person's answer to a pair. */
  answerPair(pair: ContactPair, same: boolean): Promise<void>
  previewImport(source: ContactImportSource): Promise<ContactImportPreview>
  importVcard(source: ContactImportSource): Promise<ContactImportResult>
  undoImport(batchId: string): Promise<ContactImportUndoResult>
  /** The whole file, however many parts the machine sends it in. */
  exportVcard(ids?: readonly string[]): Promise<ContactExportResult>
  takeBookOver(): Promise<ContactBookState>
  putBookBack(): Promise<ContactBookState>
  answerBookGone(deleted: boolean): Promise<ContactBookState>
  /** The bytes of a contact's photo. */
  photo(sha256: string): Promise<Uint8Array<ArrayBuffer>>
}

function normalizeFailure(error: unknown, fallback: string): ContactsServiceError {
  if (error instanceof ContactsServiceError) return error
  const own = error instanceof Error ? (error as { readonly code?: unknown }).code : undefined
  const message = error instanceof Error ? error.message : typeof error === "string" ? error : ""
  const code = typeof own === "string" ? own : /\(code=([a-z_]+)\b/.exec(message)?.[1] ?? null
  return new ContactsServiceError(plainFailureText(error, fallback), code)
}

export function createKernelContactsClient(
  kernelId: KernelId,
  link: Pick<KernelLink, "send">,
): KernelContactsClient {
  const ask = async <T>(request: KernelRequest, kind: PersonContactsResult["kind"], read: Read<T>, fallback: string): Promise<T> => {
    try {
      return answer(await link.send<unknown>(request), kind, read)
    } catch (error) {
      throw normalizeFailure(error, fallback)
    }
  }
  const book = (command: PersonContactsCommand, fallback: string) => ask(contactsRequest(command), "book", answeredBook, fallback)
  return {
    kernelId,
    list: (offset = 0) =>
      ask(contactsRequest({ action: "list", limit: contactsListPageLimit, ...(offset > 0 ? { offset } : {}) }), "list", pageOf, "Could not load contacts."),
    search: query =>
      ask(contactsRequest({ action: "list", query, limit: contactsListPageLimit }), "list", pageOf, "Could not search contacts."),
    create: draft =>
      ask(contactsCreateRequest(draft), "contact", answeredContact, "Could not save the contact."),
    update: (was, now) =>
      ask(contactsUpdateRequest(was, now), "contact", answeredContact, "Could not update the contact."),
    delete: async id => {
      await ask(contactsRequest({ action: "delete", id }), "deleted", value => value, "Could not delete the contact.")
    },
    pairs: () =>
      ask(contactsRequest({ action: "maybe_one" }), "maybe_one", pairsOf, "Could not look for duplicates."),
    answerPair: async ({ one, other }, same) => {
      const request = contactsRequest({ action: "answer_maybe_one", one: one.id, other: other.id, same })
      await ask<unknown>(request, same ? "contact" : "maybe_one", value => value, "Could not save your answer.")
    },
    previewImport: source =>
      ask(contactsRequest({ action: "preview_import", ...source }), "import_preview", contactImportPreviewOf, "Could not read this vCard file."),
    importVcard: source =>
      ask(contactsRequest({ action: "import_vcard", ...source }), "imported", contactImportResultOf, "Could not import contacts."),
    undoImport: batchId =>
      ask(contactsRequest({ action: "undo_import", batch_id: batchId }), "import_undone", contactImportUndoResultOf, "Could not undo the import."),
    exportVcard: async ids => {
      const parts: string[] = []
      let count = 0
      let offset: number | undefined
      do {
        const command = { action: "export_vcard", ...(ids && ids.length > 0 ? { ids } : {}), ...given("offset", offset) } as const
        const part: ContactExportResult = await ask(contactsRequest(command), "exported", contactExportResultOf, "Could not export contacts.")
        parts.push(part.vcard_text)
        count += part.count
        if (part.next_offset !== undefined && part.next_offset <= (offset ?? 0)) throw new ContactsServiceError("Could not export contacts.")
        offset = part.next_offset
      } while (offset !== undefined)
      return { vcard_text: parts.join(""), count }
    },
    takeBookOver: () => book({ action: "take_book_over" }, "Could not take in this phone's address book."),
    putBookBack: () => book({ action: "put_book_back" }, "Could not put this phone's address book back."),
    answerBookGone: deleted => book({ action: "answer_book_gone", deleted }, "Could not save your answer."),
    photo: sha256 => readPersonAssetFrom((_, request) => link.send<unknown>(request), kernelId, sha256),
  }
}
