// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The readers of a kernel's contacts, and the decoders of the memory-only `contacts.list` and `device.contacts.mark` feeds
// (data/window-resources.ts), which load with the Contacts, Phone and Messages windows.
import { mergeValue } from "../data/merge.js"
import type { ResourceDecoder } from "../data/resource.js"
import { flag, given, isRecord, listOf, oneOf, optional, words, type Read } from "../data/sanitize.js"
import type { ContactEmail, ContactEmailLabel, ContactPhone, ContactPhoneLabel, ContactSummary } from "@chariox/kernel-client/device"
export type { ContactSummary } from "@chariox/kernel-client/device"

const phoneLabel = oneOf<ContactPhoneLabel>("mobile", "home", "work", "other")
const emailLabel = oneOf<ContactEmailLabel>("home", "work", "other")

/** Strict data URL guard for contact avatar photos decoded from vCard PHOTO fields. */
const photoDataUrlPattern = /^data:image\/(?:jpeg|png|webp|gif);base64,[A-Za-z0-9+/]+={0,2}$/

const safePhotoDataUrl = (value: unknown): string | undefined =>
  typeof value === "string" && photoDataUrlPattern.test(value) ? value : undefined

export const contactPhoneOf: Read<ContactPhone> = value =>
  isRecord(value) && words(value.number) && optional(value.label, phoneLabel)
    ? { number: value.number, ...given("label", value.label) }
    : undefined

export const contactEmailOf: Read<ContactEmail> = value =>
  isRecord(value) && words(value.address) && optional(value.label, emailLabel)
    ? { address: value.address, ...given("label", value.label) }
    : undefined

export const contactSummaryOf: Read<ContactSummary> = value => {
  if (!isRecord(value) || !words(value.id) || !words(value.name)) return undefined
  const phones = listOf(value.phones ?? [], contactPhoneOf)
  const emails = listOf(value.emails ?? [], contactEmailOf)
  if (!phones || !emails) return undefined
  if (!optional(value.organization, words)) return undefined
  const favorite = value.favorite === undefined ? false : flag(value.favorite) ? value.favorite : undefined
  const isMe = value.is_me === undefined ? false : flag(value.is_me) ? value.is_me : undefined
  if (favorite === undefined || isMe === undefined) return undefined
  const photo = value.photo_data_url === undefined ? undefined : safePhotoDataUrl(value.photo_data_url)
  return {
    id: value.id,
    name: value.name,
    phones,
    emails,
    ...given("organization", value.organization),
    favorite,
    is_me: isMe,
    ...given("photo_data_url", photo),
  }
}

export const contactsListDecoder: ResourceDecoder<readonly ContactSummary[]> = {
  sanitize: value => listOf(value, contactSummaryOf),
  merge: mergeValue,
}

export const contactsMarkDecoder: ResourceDecoder<{ readonly mark: string }> = {
  sanitize: value => isRecord(value) && words(value.mark) ? { mark: value.mark } : undefined,
  merge: mergeValue,
}
