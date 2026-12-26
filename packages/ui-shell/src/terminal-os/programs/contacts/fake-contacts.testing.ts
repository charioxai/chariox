// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A machine's contacts for tests: one list every change goes to, as the kernel keeps it. Made-up contacts only.
import type { KernelId } from "@chariox/terminal-domain"
import { filterContacts, type Contact, type ContactPair, type KernelContactsClient } from "@chariox/terminal-domain/contacts"

export const madeUpContact = (id: string, name: string, more: Partial<Contact> = {}): Contact => ({
  id, name, phones: [], emails: [], aliases: [], handles: [], favorite: false, is_me: false, ...more,
})

/** The kernel's answer to `PersonContacts` `list` with everyone on one page. */
export const contactsReply = (contacts: readonly Contact[]) => ({
  PersonContacts: { contacts: { kind: "list", contacts: contacts.map(({ id, ...details }) => ({ id, details })), total: contacts.length } },
})

export class FakeContacts implements KernelContactsClient {
  readonly log: string[] = []
  readonly edits: { readonly was: Contact; readonly now: Omit<Contact, "id"> }[] = []
  open: ContactPair[] = []
  pageSize = 1000
  constructor(public contacts: Contact[], readonly kernelId = "phone-1" as KernelId) {}

  searchHandler?: (query: string) => readonly Contact[]
  async list(offset = 0) {
    this.log.push(`list:${offset}`)
    const next = offset + this.pageSize
    return { contacts: this.contacts.slice(offset, next), total: this.contacts.length, ...next < this.contacts.length ? { next_offset: next } : {} }
  }
  async search(query: string) {
    this.log.push(`search:${query}`)
    const found = this.searchHandler ? this.searchHandler(query) : filterContacts(this.contacts, query)
    return { contacts: [...found], total: found.length }
  }
  async create(draft: Omit<Contact, "id">) {
    const created = { ...draft, id: `new-${this.contacts.length}` }
    this.contacts = [...this.contacts, created]
    return created
  }
  async update(was: Contact, now: Omit<Contact, "id">) {
    this.edits.push({ was, now })
    const updated = { ...now, id: was.id }
    this.contacts = this.contacts.map(contact => contact.id === was.id ? updated : contact)
    return updated
  }
  async delete(id: string) {
    this.log.push(`delete:${id}`)
    this.contacts = this.contacts.filter(contact => contact.id !== id)
  }
  async pairs() { return this.open }
  async answerPair(pair: ContactPair, same: boolean) {
    this.log.push(`pair:${pair.one.id}:${pair.other.id}:${same}`)
    this.open = this.open.filter(open => open.one.id !== pair.one.id || open.other.id !== pair.other.id)
    if (same) this.contacts = this.contacts.filter(contact => contact.id !== pair.other.id)
  }
  async previewImport() { return { total_in_file: 0, new_count: 0, merge_count: 0, unchanged_count: 0, skipped_count: 0, items: [] } }
  async importVcard() { return { batch_id: "imp-1", total_in_file: 0, created: 0, merged: 0, unchanged: 0, skipped: 0 } }
  async undoImport() { return { batch_id: "imp-1", removed: 0, restored: 0, kept: 0 } }
  async exportVcard() { return { vcard_text: "", count: 0 } }
  async takeBookOver() {
    this.log.push("take_book_over")
    return { state: "taken_over", since_ms: 1 } as const
  }
  async putBookBack() {
    this.log.push("put_book_back")
    return { state: "put_back" } as const
  }
  async answerBookGone(deleted: boolean) {
    this.log.push(`answer_book_gone:${deleted}`)
    return { state: "taken_over", since_ms: 1 } as const
  }
  async photo(sha256: string) {
    this.log.push(`photo:${sha256.slice(0, 1)}`)
    return new Uint8Array([1, 2, 3])
  }
}
