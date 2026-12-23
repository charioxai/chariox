// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The readers of a kernel's contacts, and the decoders of the memory-only `contacts.list` and `person_contacts` resources
// (data/window-resources.ts), which load with the Contacts, Phone and Messages windows.
import { mergeValue } from "../data/merge.js"
import type { ResourceDecoder } from "../data/resource.js"
import { flag, given, isRecord, listOf, oneOf, optional, whole, words, type Read } from "../data/sanitize.js"
import type {
  ContactBookState, ContactDetails, ContactEmail, ContactEmailLabel, ContactHandle, ContactPhone, ContactPhoneLabel,
} from "@chariox/kernel-client/person-contacts"

/** A contact as the windows show it: what it says, with every list there. */
export type Contact = Omit<ContactDetails, "phones" | "emails" | "aliases" | "handles">
  & Required<Pick<ContactDetails, "phones" | "emails" | "aliases" | "handles">>
  & { readonly id: string }

/** The kernel's `person_contacts` resource: it moves with every change of the contacts. */
/** `sequence` moves with every change of a contact, `photos` when photos came after their contacts. */
export interface ContactsFeed { readonly sequence: number; readonly photos: number; readonly book: ContactBookState }

const phoneLabel = oneOf<ContactPhoneLabel>("mobile", "home", "work", "other")
const emailLabel = oneOf<ContactEmailLabel>("home", "work", "other")
const plainBookState = oneOf<Exclude<ContactBookState["state"], "taken_over" | "many_gone">>(
  "no_address_book", "not_taken_over", "taking_over", "take_over_failed", "put_back",
)
const sha256 = (value: unknown): value is string => typeof value === "string" && /^[0-9a-f]{64}$/.test(value)
const word: Read<string> = value => words(value) ? value : undefined

export const contactPhoneOf: Read<ContactPhone> = value =>
  isRecord(value) && words(value.number) && optional(value.label, phoneLabel)
    ? { number: value.number, ...given("label", value.label) }
    : undefined

export const contactEmailOf: Read<ContactEmail> = value =>
  isRecord(value) && words(value.address) && optional(value.label, emailLabel)
    ? { address: value.address, ...given("label", value.label) }
    : undefined

const contactHandleOf: Read<ContactHandle> = value =>
  isRecord(value) && words(value.namespace) && words(value.value) ? { namespace: value.namespace, value: value.value } : undefined

const contactWith = (id: unknown, details: unknown): Contact | undefined => {
  if (!words(id) || !isRecord(details) || !words(details.name) || !flag(details.favorite) || !flag(details.is_me)) return undefined
  if (!optional(details.note, words) || !optional(details.organization, words) || !optional(details.photo, sha256)) return undefined
  const phones = listOf(details.phones ?? [], contactPhoneOf)
  const emails = listOf(details.emails ?? [], contactEmailOf)
  const aliases = listOf(details.aliases ?? [], word)
  const handles = listOf(details.handles ?? [], contactHandleOf)
  if (!phones || !emails || !aliases || !handles) return undefined
  return {
    id,
    name: details.name,
    phones,
    emails,
    aliases,
    handles,
    ...given("note", details.note),
    ...given("organization", details.organization),
    ...given("photo", details.photo),
    favorite: details.favorite,
    is_me: details.is_me,
  }
}

/** A contact of a reply: its id beside what it says. */
export const contactOf: Read<Contact> = value => isRecord(value) ? contactWith(value.id, value.details) : undefined

export const contactBookStateOf: Read<ContactBookState> = value => {
  if (!isRecord(value)) return undefined
  if (plainBookState(value.state)) return { state: value.state }
  if (!whole(value.since_ms)) return undefined
  if (value.state === "taken_over") return { state: "taken_over", since_ms: value.since_ms }
  return value.state === "many_gone" && whole(value.known) && whole(value.gone)
    ? { state: "many_gone", since_ms: value.since_ms, known: value.known, gone: value.gone }
    : undefined
}

export const contactsListDecoder: ResourceDecoder<readonly Contact[]> = {
  sanitize: value => listOf(value, contact => isRecord(contact) ? contactWith(contact.id, contact) : undefined),
  merge: mergeValue,
}

export const contactsFeedDecoder: ResourceDecoder<ContactsFeed> = {
  sanitize: value => {
    if (!isRecord(value) || !whole(value.sequence) || !whole(value.photos)) return undefined
    const book = contactBookStateOf(value.book)
    return book ? { sequence: value.sequence, photos: value.photos, book } : undefined
  },
  merge: mergeValue,
}
