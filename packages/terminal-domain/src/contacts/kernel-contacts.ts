// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Kernel Contacts service client and pure iOS-style list helpers (rows 1014, 1145).
// Powered by `Device.Contacts` (evolution-data-server on the kernel) and its `device_area`
// (`area: "contacts"`) mark feed. Zero contact data is ever persisted in browser storage.
import { contactSummaryOf, contactPhoneOf, contactEmailOf } from "./contact-resources.js"
import {
  contactUpdateRequest, type Contact, type ContactFields, type ContactImportSource, type ContactImportPreviewItem,
  type ContactSummary, type ContactsCommand, type ContactsResult,
} from "@chariox/kernel-client/device"
import { formatDialNumber } from "../phone/phone-client.js"
import { flag, given, isRecord, listOf, oneOf, optional, words, type Read } from "../data/sanitize.js"
import { plainFailureText } from "../failure/plain-kernel-failure.js"
import type { OutlineKernel } from "../navigator/outline.js"
import type { KernelId, KernelLink, KernelRequest } from "../platform/kernel-link.js"

export { contactSummaryOf } from "./contact-resources.js"
export type {
  ContactPhone, ContactEmail, ContactSummary, ContactPhoneLabel, ContactEmailLabel,
  ContactImportSource, ContactImportPreviewItem,
} from "@chariox/kernel-client/device"

/** Minimum protocol version where `Device.Contacts` exists. */
export const contactsServiceMinimumProtocolVersion = 1040

/** Contacts asked for in one list page: kernels from `contactsServiceMinimumProtocolVersion` (1040) take at most 200. */
export const contactsListPageLimit = 200

export type ContactDetail = Contact
export type ContactDraft = ContactFields
export type ContactImportAction = ContactImportPreviewItem["action"]
type ContactPayload<K extends ContactsResult["kind"]> = Omit<Extract<ContactsResult, { kind: K }>, "kind">
export type ContactImportPreview = ContactPayload<"import_preview">
export type ContactImportResult = ContactPayload<"imported">
export type ContactImportUndoResult = ContactPayload<"import_undone">
export type ContactExportResult = ContactPayload<"exported">

export interface ContactSection {
  readonly letter: string
  readonly contacts: readonly ContactSummary[]
}

export interface GroupedContacts {
  readonly myCard: ContactSummary | null
  readonly favorites: readonly ContactSummary[]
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

const whole = (value: unknown): value is number => typeof value === "number" && Number.isInteger(value) && value >= 0
const importAction = oneOf<ContactImportAction>("create", "merge", "unchanged")

export const contactDetailOf: Read<ContactDetail> = value => {
  const base = contactSummaryOf(value)
  if (!base || !isRecord(value) || !optional(value.note, words)) return undefined
  return { ...base, ...given("note", value.note) }
}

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
  if (!isRecord(value) || !words(value.batch_id) || !whole(value.removed) || !whole(value.restored)) return undefined
  return { batch_id: value.batch_id, removed: value.removed, restored: value.restored }
}

export const contactExportResultOf: Read<ContactExportResult> = value => {
  if (!isRecord(value) || !words(value.vcard_text) || !whole(value.count)) return undefined
  return { vcard_text: value.vcard_text, count: value.count }
}

export function kernelSupportsContactsService(kernel: OutlineKernel): boolean {
  return kernel.connectivity.state === "connected" && (kernel.connectivity.protocol ?? 0) >= contactsServiceMinimumProtocolVersion
}

// --- Pure iOS Contacts display, grouping, sorting, and search helpers ---

export function contactDisplayName(contact: Pick<ContactSummary, "name" | "phones" | "emails">): string {
  const trimmed = contact.name.trim()
  if (trimmed) return trimmed
  if (contact.phones[0]?.number.trim()) return formatDialNumber(contact.phones[0].number)
  if (contact.emails[0]?.address.trim()) return contact.emails[0].address.trim()
  return "Unnamed Contact"
}

/** Monogram initials matching iOS Contacts avatars (`Morgan Rivera` -> `MR`, `Aaco` -> `A`, phone-only -> `#`). */
export function contactInitials(contact: Pick<ContactSummary, "name" | "phones" | "emails">): string {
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
export function contactSectionLetter(contact: Pick<ContactSummary, "name" | "phones" | "emails">): string {
  const label = contactDisplayName(contact)
  const folded = label.normalize("NFD").replace(/[\u0300-\u036f]/g, "")
  const first = folded.trim()[0]?.toUpperCase() ?? ""
  return first >= "A" && first <= "Z" ? first : "#"
}

export function sortContacts(contacts: readonly ContactSummary[]): readonly ContactSummary[] {
  return [...contacts].sort((a, b) => {
    const aUnnamed = a.name.trim().length === 0
    const bUnnamed = b.name.trim().length === 0
    if (aUnnamed !== bUnnamed) return aUnnamed ? 1 : -1
    const byName = contactDisplayName(a).localeCompare(contactDisplayName(b), undefined, { sensitivity: "base" })
    if (byName !== 0) return byName
    return a.id.localeCompare(b.id)
  })
}

export function groupContactsForIos(contacts: readonly ContactSummary[]): GroupedContacts {
  const sorted = sortContacts(contacts)
  const myCard = sorted.find(contact => contact.is_me) ?? null
  const favorites = sorted.filter(contact => contact.favorite)
  const buckets = new Map<string, ContactSummary[]>()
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

/** Live client-side filter over the loaded contacts list (name, phone digits, email, organization). */
export function filterContacts(contacts: readonly ContactSummary[], query: string): readonly ContactSummary[] {
  const trimmed = query.trim().toLowerCase()
  if (!trimmed) return contacts
  const queryDigits = trimmed.replace(/\D+/g, "")
  return contacts.filter(contact => {
    if (contact.name.toLowerCase().includes(trimmed)) return true
    if (contact.organization?.toLowerCase().includes(trimmed)) return true
    if (contact.emails.some(email => email.address.toLowerCase().includes(trimmed))) return true
    if (contact.phones.some(phone => {
      if (phone.number.toLowerCase().includes(trimmed)) return true
      if (queryDigits.length > 0 && phone.number.replace(/\D+/g, "").includes(queryDigits)) return true
      return false
    })) return true
    return false
  })
}

// --- Typed kernel Device.Contacts requests ---

const contactsReq = (command: ContactsCommand): KernelRequest => ({
  Device: { command: { op: "contacts", ...command } },
})

export const contactsListAllRequest = (query?: string, limit = contactsListPageLimit, offset?: number): KernelRequest =>
  contactsReq({
    action: "list",
    ...(query && query.trim() ? { query: query.trim() } : {}),
    limit,
    ...(offset !== undefined && offset > 0 ? { offset } : {}),
  })

export const contactsGetRequest = (id: string): KernelRequest =>
  contactsReq({ action: "get", id })

function cleanDraftFields(draft: ContactDraft): ContactFields {
  const phones = draft.phones
    .map(phone => ({ number: phone.number.trim(), ...(phone.label ? { label: phone.label } : {}) }))
    .filter(phone => phone.number.length > 0)
  const emails = draft.emails
    .map(email => ({ address: email.address.trim(), ...(email.label ? { label: email.label } : {}) }))
    .filter(email => email.address.length > 0)
  const note = draft.note?.trim()
  const organization = draft.organization?.trim()
  return {
    name: draft.name.trim(),
    phones,
    emails,
    ...(note ? { note } : {}),
    ...(organization ? { organization } : {}),
    favorite: draft.favorite,
    is_me: draft.is_me,
  }
}

export const contactsCreateRequest = (draft: ContactDraft): KernelRequest =>
  contactsReq({ action: "create", ...cleanDraftFields(draft) })

export const contactsUpdateRequest = (id: string, draft: ContactDraft): KernelRequest =>
  contactUpdateRequest(id, cleanDraftFields(draft))

export const contactsDeleteRequest = (id: string): KernelRequest =>
  contactsReq({ action: "delete", id })

export const contactsPreviewImportRequest = (source: ContactImportSource): KernelRequest =>
  contactsReq({ action: "preview_import", ...source })

export const contactsImportVcardRequest = (source: ContactImportSource): KernelRequest =>
  contactsReq({ action: "import_vcard", ...source })

export const contactsUndoImportRequest = (batchId: string): KernelRequest =>
  contactsReq({ action: "undo_import", batch_id: batchId })

export const contactsExportVcardRequest = (ids?: readonly string[]): KernelRequest =>
  contactsReq({
    action: "export_vcard",
    ...(ids && ids.length > 0 ? { ids: [...ids] } : {}),
  })

function readContactsEnvelope(response: unknown): Record<string, unknown> {
  if (!isRecord(response) || !isRecord(response.Device) || !isRecord(response.Device.result)) {
    throw new ContactsServiceError("The machine returned an unexpected reply to a contacts request.")
  }
  const result = response.Device.result
  if (result.op !== "contacts" || !isRecord(result.contacts)) {
    throw new ContactsServiceError("The machine did not return a contacts reply.")
  }
  return result.contacts
}

export function readContactsListResponse(response: unknown): {
  readonly contacts: readonly ContactSummary[]
  readonly total: number
  readonly next_offset?: number
} {
  const body = readContactsEnvelope(response)
  if (body.kind !== "list") throw new ContactsServiceError("The machine did not return a contacts list.")
  const contacts = listOf(body.contacts, contactSummaryOf)
  if (!contacts || !whole(body.total) || !optional(body.next_offset, whole)) {
    throw new ContactsServiceError("The machine returned a contacts list this client could not read.")
  }
  return { contacts, total: body.total, ...given("next_offset", body.next_offset) }
}

export function readContactDetailResponse(response: unknown): ContactDetail {
  const body = readContactsEnvelope(response)
  if (body.kind !== "contact") throw new ContactsServiceError("The machine did not return the contact.")
  const contact = contactDetailOf(body.contact)
  if (!contact) throw new ContactsServiceError("The machine returned a contact this client could not read.")
  return contact
}

export function readContactDeletedResponse(response: unknown): string {
  const body = readContactsEnvelope(response)
  if (body.kind !== "deleted" || !words(body.id)) throw new ContactsServiceError("The machine did not confirm deleting the contact.")
  return body.id
}

export function readContactImportPreviewResponse(response: unknown): ContactImportPreview {
  const body = readContactsEnvelope(response)
  if (body.kind !== "import_preview") throw new ContactsServiceError("The machine did not return an import preview.")
  const preview = contactImportPreviewOf(body)
  if (!preview) throw new ContactsServiceError("The machine returned an import preview this client could not read.")
  return preview
}

export function readContactImportResponse(response: unknown): ContactImportResult {
  const body = readContactsEnvelope(response)
  if (body.kind !== "imported") throw new ContactsServiceError("The machine did not confirm the contacts import.")
  const result = contactImportResultOf(body)
  if (!result) throw new ContactsServiceError("The machine returned an import result this client could not read.")
  return result
}

export function readContactUndoImportResponse(response: unknown): ContactImportUndoResult {
  const body = readContactsEnvelope(response)
  if (body.kind !== "import_undone") throw new ContactsServiceError("The machine did not confirm undoing the import.")
  const result = contactImportUndoResultOf(body)
  if (!result) throw new ContactsServiceError("The machine returned an undo result this client could not read.")
  return result
}

export function readContactExportResponse(response: unknown): ContactExportResult {
  const body = readContactsEnvelope(response)
  if (body.kind !== "exported") throw new ContactsServiceError("The machine did not return exported contacts.")
  const result = contactExportResultOf(body)
  if (!result) throw new ContactsServiceError("The machine returned exported contacts this client could not read.")
  return result
}

export interface KernelContactsClient {
  readonly kernelId: KernelId
  list(query?: string, limit?: number, offset?: number): Promise<{ readonly contacts: readonly ContactSummary[]; readonly total: number; readonly next_offset?: number }>
  get(id: string): Promise<ContactDetail>
  create(draft: ContactDraft): Promise<ContactDetail>
  update(id: string, draft: ContactDraft): Promise<ContactDetail>
  delete(id: string): Promise<string>
  previewImport(source: ContactImportSource): Promise<ContactImportPreview>
  importVcard(source: ContactImportSource): Promise<ContactImportResult>
  undoImport(batchId: string): Promise<ContactImportUndoResult>
  exportVcard(ids?: readonly string[]): Promise<ContactExportResult>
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
  const send = async <T>(request: KernelRequest, parse: (reply: unknown) => T, fallback: string): Promise<T> => {
    try {
      const reply = await link.send<unknown>(request)
      return parse(reply)
    } catch (error) {
      throw normalizeFailure(error, fallback)
    }
  }
  return {
    kernelId,
    list: (query, limit = contactsListPageLimit, offset?: number) =>
      send(contactsListAllRequest(query, limit, offset), readContactsListResponse, "Could not load contacts."),
    get: id =>
      send(contactsGetRequest(id), readContactDetailResponse, "Could not load this contact."),
    create: draft =>
      send(contactsCreateRequest(draft), readContactDetailResponse, "Could not save the contact."),
    update: (id, draft) =>
      send(contactsUpdateRequest(id, draft), readContactDetailResponse, "Could not update the contact."),
    delete: id =>
      send(contactsDeleteRequest(id), readContactDeletedResponse, "Could not delete the contact."),
    previewImport: source =>
      send(contactsPreviewImportRequest(source), readContactImportPreviewResponse, "Could not read this vCard file."),
    importVcard: source =>
      send(contactsImportVcardRequest(source), readContactImportResponse, "Could not import contacts."),
    undoImport: batchId =>
      send(contactsUndoImportRequest(batchId), readContactUndoImportResponse, "Could not undo the import."),
    exportVcard: ids =>
      send(contactsExportVcardRequest(ids), readContactExportResponse, "Could not export contacts."),
  }
}
