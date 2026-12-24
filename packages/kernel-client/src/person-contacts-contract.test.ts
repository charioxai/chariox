// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import test from "node:test"
import type { ContactBookState, ContactDetails, PersonContactsCommand, PersonContactsRequest, PersonContactsResult } from "@chariox/kernel-client/person-contacts"

const kernel = new URL("../../../apps/kernel/base/src/local/api/tests/protocol_shapes/person-contacts-1052.json", import.meta.url)
const shapes = JSON.parse(readFileSync(kernel, "utf8")) as Record<string, { readonly PersonContacts?: { readonly command?: PersonContactsCommand; readonly contacts?: PersonContactsResult } }>

test("every contacts command and answer of the client is one the kernel pins", () => {
  const pinned = (of: "command" | "contacts", tag: string) =>
    [...new Set(Object.values(shapes).flatMap(shape => shape.PersonContacts?.[of] ?? []).map(value => (value as unknown as Record<string, unknown>)[tag]))].sort()
  const actions: Record<PersonContactsCommand["action"], true> = {
    list: true, get: true, by_number: true, create: true, update: true, delete: true, maybe_one: true, answer_maybe_one: true,
    preview_import: true, import_vcard: true, undo_import: true, export_vcard: true, book_status: true, take_book_over: true,
    put_book_back: true, answer_book_gone: true,
  }
  const kinds: Record<PersonContactsResult["kind"], true> = {
    list: true, contact: true, deleted: true, maybe_one: true, import_preview: true, imported: true, import_undone: true, exported: true, book: true,
  }
  assert.deepEqual(pinned("command", "action"), Object.keys(actions).sort())
  assert.deepEqual(pinned("contacts", "kind"), Object.keys(kinds).sort())
  const states: Record<ContactBookState["state"], true> = {
    no_address_book: true, not_taken_over: true, taking_over: true, take_over_failed: true, put_back: true, taken_over: true, many_gone: true,
  }
  const pinnedStates = Object.values(shapes).flatMap(shape => shape.PersonContacts?.contacts?.kind === "book" ? [shape.PersonContacts.contacts.book.state] : [])
  assert.deepEqual(pinnedStates.sort(), Object.keys(states).sort())
})

test("the client's fields of a contact are the kernel's", () => {
  const everything: Required<ContactDetails> = {
    name: "", phones: [], emails: [], aliases: [], handles: [], note: "", organization: "", photo: "", favorite: false, is_me: false,
  }
  const contact = shapes.contact?.PersonContacts?.contacts
  assert.ok(contact?.kind === "contact")
  assert.deepEqual(Object.keys(contact.contact.details).sort(), Object.keys(everything).sort())
  const update: PersonContactsRequest = { PersonContacts: { command: { action: "update", id: "contact-2", now: { name: "Ana", phones: [{ number: "+34 612 345 678" }], favorite: false, is_me: false } } } }
  assert.deepEqual(update, shapes.update_without_was_request)
})
