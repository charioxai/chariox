// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import test from "node:test"
import {
  CONTACT_INDEX_LETTERS,
  contactDisplayName,
  contactInitials,
  contactSectionLetter,
  contactsListPageLimit,
  contactsNeedUpdate,
  createKernelContactsClient,
  filterContacts,
  groupContactsForIos,
  type Contact,
} from "./kernel-contacts.js"
import { contactsFeedResource, contactsListResource, decodeWindowResources } from "../data/window-resources.js"
import type { OutlineKernel } from "../navigator/outline.js"
import type { KernelId, KernelRequest } from "../platform/kernel-link.js"

await decodeWindowResources()

/** The requests and answers the kernel pins for local 1052. */
const shapes = JSON.parse(readFileSync(
  new URL("../../../../apps/kernel/src/local/api/tests/protocol_shapes/person-contacts-1052.json", import.meta.url), "utf8",
)) as Record<string, Record<string, unknown>>

/** A client whose machine gives `answers` in their order. */
function clientOf(...answers: readonly unknown[]) {
  const sent: KernelRequest[] = []
  const left = [...answers]
  const client = createKernelContactsClient("k-1" as KernelId, {
    send: async <T,>(request: KernelRequest): Promise<T> => {
      sent.push(JSON.parse(JSON.stringify(request)) as KernelRequest)
      const answer = left.shift()
      if (answer instanceof Error) throw answer
      return answer as T
    },
  })
  return { client, sent }
}

const sampleContacts: readonly Contact[] = ([
  {
    id: "c-morgan",
    name: "Morgan Rivera",
    phones: [{ number: "+1 555 0101", label: "mobile" }],
    emails: [{ address: "morgan@example.org", label: "work" }],
    organization: "Chariox",
    favorite: false,
    is_me: true,
  },
  {
    id: "c-aaco",
    name: "Aaco",
    phones: [{ number: "+1 555 0102", label: "mobile" }],
    emails: [],
    favorite: true,
    is_me: false,
  },
  {
    id: "c-alvaro",
    name: "Álvaro Ruiz",
    phones: [{ number: "+1 555 0103", label: "work" }],
    emails: [{ address: "alvaro@harbour.example", label: "work" }],
    organization: "Harbour Ltd",
    favorite: false,
    is_me: false,
  },
  {
    id: "c-num",
    name: "",
    phones: [{ number: "+1 415 555 0199" }],
    emails: [],
    favorite: false,
    is_me: false,
  },
] as const).map(contact => ({ aliases: [], handles: [], ...contact }))

test("contactDisplayName, contactInitials, and contactSectionLetter match iOS Contacts", () => {
  assert.equal(contactDisplayName(sampleContacts[0]!), "Morgan Rivera")
  assert.equal(contactInitials(sampleContacts[0]!), "MR")
  assert.equal(contactSectionLetter(sampleContacts[0]!), "M")

  assert.equal(contactInitials(sampleContacts[1]!), "A")
  assert.equal(contactSectionLetter(sampleContacts[2]!), "A")
  assert.equal(contactInitials(sampleContacts[2]!), "ÁR")

  assert.equal(contactDisplayName(sampleContacts[3]!), "+1 415 555 0199")
  assert.equal(contactInitials(sampleContacts[3]!), "#")
  assert.equal(contactSectionLetter(sampleContacts[3]!), "#")
})

test("groupContactsForIos pins My Card, collects favourites, and groups A-Z + # in stable order", () => {
  const grouped = groupContactsForIos(sampleContacts)
  assert.equal(grouped.myCard?.id, "c-morgan")
  assert.deepEqual(grouped.favorites.map(c => c.id), ["c-aaco"])
  assert.deepEqual(grouped.sections.map(s => s.letter), ["A", "M", "#"])
  assert.deepEqual(grouped.sections[0]!.contacts.map(c => c.id), ["c-aaco", "c-alvaro"])
  assert.ok(grouped.availableLetters.has("A"))
  assert.ok(grouped.availableLetters.has("M"))
  assert.ok(grouped.availableLetters.has("#"))
  assert.equal(CONTACT_INDEX_LETTERS.length, 27)
})

test("filterContacts matches name, normalized phone digits, email, and organization", () => {
  assert.deepEqual(filterContacts(sampleContacts, "harbour").map(c => c.id), ["c-alvaro"])
  assert.deepEqual(filterContacts(sampleContacts, "5550102").map(c => c.id), ["c-aaco"])
  assert.deepEqual(filterContacts(sampleContacts, "morgan@example.org").map(c => c.id), ["c-morgan"])
  assert.deepEqual(filterContacts(sampleContacts, "415-555-0199").map(c => c.id), ["c-num"])
})

test("filterContacts also finds a contact by another name it goes by", () => {
  const known = [{ ...sampleContacts[0]!, aliases: ["Mo"] }, sampleContacts[1]!]
  assert.deepEqual(filterContacts(known, "mo").map(contact => contact.id), ["c-morgan"])
})

test("filterContacts folds accents and client.search sends PersonContacts list with query", async () => {
  assert.deepEqual(filterContacts(sampleContacts, "alvaro").map(c => c.id), ["c-alvaro"])
  const searched = clientOf(shapes.list)
  const page = await searched.client.search!("Hoakin")
  assert.deepEqual(searched.sent, [{ PersonContacts: { command: { action: "list", query: "Hoakin", limit: contactsListPageLimit } } }])
  assert.equal(page.total, 3)
})

test("every request of the client is the one the kernel pins, and every pinned answer is read", async () => {
  const listed = clientOf(shapes.list)
  const page = await listed.client.list(100)
  assert.deepEqual(listed.sent, [{ PersonContacts: { command: { action: "list", limit: contactsListPageLimit, offset: 100 } } }])
  assert.equal(page.total, 3)
  assert.equal(page.next_offset, 2)
  const [ana, short] = page.contacts as [Contact, Contact]
  assert.deepEqual(ana.aliases, ["Anita"])
  assert.deepEqual(ana.handles, [{ namespace: "example.chat", value: "ana1" }])
  assert.equal(ana.photo, "a".repeat(64))
  assert.deepEqual(short.emails, [])

  const { id: _, ...anaDraft } = ana
  const { client, sent } = clientOf(
    shapes.contact, shapes.contact, shapes.deleted, shapes.maybe_one, shapes.contact, shapes.maybe_one, shapes.import_preview,
    shapes.imported, shapes.import_undone, shapes.book_taken_over, shapes.book_put_back, shapes.book_taken_over,
  )
  assert.equal((await client.create(anaDraft)).id, "contact-1")
  assert.equal((await client.update(short, { ...short, name: "Ana García" })).name, "Ana García")
  await client.delete("contact-1")
  const [pair] = await client.pairs()
  assert.deepEqual([pair!.one.id, pair!.other.id], ["contact-1", "contact-2"])
  await client.answerPair(pair!, true)
  await client.answerPair(pair!, false)
  assert.equal((await client.previewImport({ path: "/home/person/contacts.vcf" })).items[0]!.existing_id, "contact-2")
  assert.equal((await client.importVcard({ vcard_text: "BEGIN:VCARD\r\nFN:Ana\r\nEND:VCARD" })).batch_id, "imp-1")
  assert.deepEqual(await client.undoImport("imp-1"), { batch_id: "imp-1", removed: 0, restored: 1, kept: 0 })
  assert.equal((await client.takeBookOver()).state, "taken_over")
  assert.equal((await client.putBookBack()).state, "put_back")
  assert.equal((await client.answerBookGone(false)).state, "taken_over")
  const keepApart = structuredClone(shapes.answer_maybe_one_request) as { PersonContacts: { command: { same: boolean } } }
  keepApart.PersonContacts.command.same = false
  assert.deepEqual(sent, [
    shapes.create_request, shapes.update_request, shapes.delete_request, shapes.maybe_one_request, shapes.answer_maybe_one_request, keepApart,
    shapes.preview_import_request, shapes.import_request, shapes.undo_import_request, shapes.take_book_over_request, shapes.put_book_back_request,
    shapes.answer_book_gone_request,
  ])
})

test("an edit sends the contact as the person saw it beside what they wrote, so nothing they did not touch is lost", async () => {
  const { client, sent } = clientOf(shapes.contact)
  const seen: Contact = {
    id: "contact-1", name: "Ana ", phones: [{ number: "+1 555 0105" }], emails: [], aliases: ["Anita"], handles: [{ namespace: "example.chat", value: "ana1" }],
    photo: "a".repeat(64), favorite: true, is_me: false,
  }
  await client.update(seen, { ...seen, phones: [{ number: " +1 555 0105 ", label: "work" }, { number: "  " }], organization: "  ", note: " met at the harbour " })
  const same = { aliases: ["Anita"], handles: [{ namespace: "example.chat", value: "ana1" }], photo: "a".repeat(64), favorite: true, is_me: false }
  assert.deepEqual(sent, [{ PersonContacts: { command: {
    action: "update",
    id: "contact-1",
    was: { name: "Ana ", phones: [{ number: "+1 555 0105" }], ...same },
    now: { name: "Ana", phones: [{ number: "+1 555 0105", label: "work" }], note: "met at the harbour", ...same },
  } } }])
})

test("an export joins every part the machine sends, and one that does not go on is an error", async () => {
  const part = (vcard_text: string, next_offset?: number) => ({ PersonContacts: { contacts: { kind: "exported", vcard_text, count: 2, next_offset } } })
  const { client, sent } = clientOf(part("A", 2), part("B", 4), part("C"))
  assert.deepEqual(await client.exportVcard(["one"]), { vcard_text: "ABC", count: 6 })
  assert.deepEqual(sent.map(request => (request.PersonContacts as { command: { offset?: number } }).command.offset), [undefined, 2, 4])
  await assert.rejects(clientOf(part("A", 2), part("B", 2)).client.exportVcard(), /Could not export contacts/)
})

test("an answer of another kind or with a missing field is an error, and a refusal keeps its code", async () => {
  await assert.rejects(clientOf(shapes.deleted).client.list(), /could not read/)
  await assert.rejects(clientOf({ PersonContacts: { contacts: { kind: "list", contacts: [{ id: "one", details: { name: "Ana" } }], total: 1 } } }).client.list(), /could not read/)
  const refused = Object.assign(new Error("There is no contact with that id."), { code: "contacts_not_found" })
  await assert.rejects(clientOf(refused).client.delete("gone"), { name: "ContactsServiceError", code: "contacts_not_found" })
})

test("the contacts stay in memory only, and a photo is the name of a file and never an address", () => {
  assert.equal(contactsListResource.cache, "memory")
  assert.equal(contactsFeedResource.cache, "memory")
  const contact = sampleContacts[0]!
  assert.deepEqual(contactsListResource.sanitize([contact]), [contact])
  assert.equal(contactsListResource.sanitize([{ ...contact, photo: "javascript:alert(1)" }]), undefined)
  const { snapshot } = shapes.person_contacts_changed_event!.body as { snapshot: { data: unknown } }
  assert.deepEqual(contactsFeedResource.sanitize(snapshot.data), { sequence: 7, photos: 0, book: { state: "no_address_book" } })
  const manyGone = { sequence: 8, photos: 2, book: { state: "many_gone", since_ms: 1, known: 40, gone: 31 } }
  assert.deepEqual(contactsFeedResource.sanitize(manyGone), manyGone)
  assert.equal(contactsFeedResource.sanitize({ sequence: 8, photos: 2, book: { state: "many_gone", since_ms: 1 } }), undefined)
})

test("a machine from before the person's own contacts says it needs an update", () => {
  const machine = (protocol: number, state = "connected") => ({ connectivity: { state, protocol } }) as unknown as OutlineKernel
  assert.equal(contactsNeedUpdate(machine(1051)), true)
  assert.equal(contactsNeedUpdate(machine(1052)), false)
  assert.equal(contactsNeedUpdate(machine(1051, "offline")), false)
})
