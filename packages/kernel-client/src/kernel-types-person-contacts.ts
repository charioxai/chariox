// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// Local 1052 (docs/PROTOCOL.md, "Contacts"): the person's contacts, the same on every machine the person owns. Owner only. The
// `person_contacts` kernel resource moves with every change of them.

export type ContactPhoneLabel = "mobile" | "home" | "work" | "other"
export type ContactEmailLabel = "home" | "work" | "other"
export interface ContactPhone { readonly number: string; readonly label?: ContactPhoneLabel }
export interface ContactEmail { readonly address: string; readonly label?: ContactEmailLabel }
/** An identifier of a service, such as a messenger's. */
export interface ContactHandle { readonly namespace: string; readonly value: string }

/** What a contact says. An empty list is left out on the wire. */
export interface ContactDetails {
  /** Empty for a contact saved with a number or an address only. */
  readonly name: string
  readonly phones?: readonly ContactPhone[]
  readonly emails?: readonly ContactEmail[]
  /** Other names the person goes by. */
  readonly aliases?: readonly string[]
  readonly handles?: readonly ContactHandle[]
  readonly note?: string
  readonly organization?: string
  /** The sha256 of the photo, a person asset (`ReadPersonAsset`). */
  readonly photo?: string
  readonly favorite: boolean
  readonly is_me: boolean
}

export interface PersonContact { readonly id: string; readonly details: ContactDetails }
/** Two contacts that may be one person. They stay apart until the person answers. */
export interface MaybeOneContact { readonly one: PersonContact; readonly other: PersonContact }

export type ContactImportSource =
  | { readonly vcard_text: string; readonly path?: never }
  | { readonly path: string; readonly vcard_text?: never }

export interface ContactImportPreviewItem {
  readonly action: "create" | "merge" | "unchanged"
  readonly name: string
  readonly existing_id?: string
  readonly existing_name?: string
  readonly phones: readonly ContactPhone[]
  readonly emails: readonly ContactEmail[]
  readonly has_photo: boolean
}

/** The phone's own address book beside the contacts here. While it is not taken over, names of callers still come from it. */
export type ContactBookState =
  | { readonly state: "no_address_book" | "not_taken_over" | "taking_over" | "take_over_failed" | "put_back" }
  | { readonly state: "taken_over"; readonly since_ms: number }
  | { readonly state: "many_gone"; readonly since_ms: number; readonly known: number; readonly gone: number }

export type PersonContactsCommand =
  | { readonly action: "list"; readonly query?: string; readonly limit?: number; readonly offset?: number }
  | { readonly action: "get" | "delete"; readonly id: string }
  | { readonly action: "by_number"; readonly number: string }
  | { readonly action: "create"; readonly contact: ContactDetails }
  /** Changes what differs between `was`, the contact as the editor opened it, and `now`; what another machine changed in between stays. */
  | { readonly action: "update"; readonly id: string; readonly was?: ContactDetails; readonly now: ContactDetails }
  | { readonly action: "maybe_one" | "book_status" | "take_book_over" | "put_book_back" }
  | { readonly action: "answer_maybe_one"; readonly one: string; readonly other: string; readonly same: boolean }
  | ({ readonly action: "preview_import" | "import_vcard" } & ContactImportSource)
  | { readonly action: "undo_import"; readonly batch_id: string }
  | { readonly action: "export_vcard"; readonly ids?: readonly string[]; readonly offset?: number }
  | { readonly action: "answer_book_gone"; readonly deleted: boolean }

export type PersonContactsResult =
  | { readonly kind: "list"; readonly contacts: readonly PersonContact[]; readonly total: number; readonly next_offset?: number }
  | { readonly kind: "contact"; readonly contact: PersonContact }
  | { readonly kind: "deleted"; readonly id: string }
  | { readonly kind: "maybe_one"; readonly pairs: readonly MaybeOneContact[] }
  | {
      readonly kind: "import_preview"
      readonly total_in_file: number
      readonly new_count: number
      readonly merge_count: number
      readonly unchanged_count: number
      readonly skipped_count: number
      readonly items: readonly ContactImportPreviewItem[]
    }
  | {
      readonly kind: "imported"
      readonly batch_id: string
      readonly total_in_file: number
      readonly created: number
      readonly merged: number
      readonly unchanged: number
      readonly skipped: number
    }
  | { readonly kind: "import_undone"; readonly batch_id: string; readonly removed: number; readonly restored: number; readonly kept: number }
  | { readonly kind: "exported"; readonly vcard_text: string; readonly count: number; readonly next_offset?: number }
  | { readonly kind: "book"; readonly book: ContactBookState }

/** A type alias, so it is a kernel request (`{ [method]: unknown }`) as it stands. */
export type PersonContactsRequest = { readonly PersonContacts: { readonly command: PersonContactsCommand } }
