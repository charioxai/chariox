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
  contactsCreateRequest,
  contactsDeleteRequest,
  contactsExportVcardRequest,
  contactsGetRequest,
  contactsImportVcardRequest,
  contactsListAllRequest,
  contactsListPageLimit,
  contactsServiceMinimumProtocolVersion,
  contactsPreviewImportRequest,
  contactsUndoImportRequest,
  contactsUpdateRequest,
  createKernelContactsClient,
  filterContacts,
  groupContactsForIos,
  type ContactSummary,
} from "./kernel-contacts.js"
import { contactsListResource, contactsMarkResource, decodeWindowResources } from "../data/window-resources.js"
import type { KernelId, KernelRequest } from "../platform/kernel-link.js"

await decodeWindowResources()

const sampleContacts: readonly ContactSummary[] = [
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
]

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

test("Device.Contacts request builders and client parse full CRUD, import preview, import, undo, and export", async () => {
  assert.deepEqual(contactsListAllRequest("Ana", 100), {
    Device: { command: { op: "contacts", action: "list", query: "Ana", limit: 100 } },
  })
  assert.deepEqual(contactsGetRequest("c-1"), {
    Device: { command: { op: "contacts", action: "get", id: "c-1" } },
  })
  assert.deepEqual(contactsCreateRequest({
    name: "  Ana  ",
    phones: [{ number: " +1 555 0105 ", label: "mobile" }, { number: "   " }],
    emails: [{ address: " ana@x.test ", label: "work" }],
    organization: " Harbour ",
    note: " Note ",
    favorite: true,
    is_me: true,
  }), {
    Device: {
      command: {
        op: "contacts",
        action: "create",
        name: "Ana",
        phones: [{ number: "+1 555 0105", label: "mobile" }],
        emails: [{ address: "ana@x.test", label: "work" }],
        note: "Note",
        organization: "Harbour",
        favorite: true,
        is_me: true,
      },
    },
  })
  assert.deepEqual(contactsUpdateRequest("c-1", {
    name: "Ana",
    phones: [],
    emails: [{ address: "ana@x.test" }], favorite: false, is_me: false,
  }), {
    Device: {
      command: {
        op: "contacts",
        action: "update",
        id: "c-1",
        name: "Ana",
        phones: [],
        emails: [{ address: "ana@x.test" }], favorite: false, is_me: false,
      },
    },
  })
  assert.deepEqual(contactsDeleteRequest("c-1"), {
    Device: { command: { op: "contacts", action: "delete", id: "c-1" } },
  })
  assert.deepEqual(contactsPreviewImportRequest({ path: "/tmp/a.vcf" }), {
    Device: { command: { op: "contacts", action: "preview_import", path: "/tmp/a.vcf" } },
  })
  assert.deepEqual(contactsImportVcardRequest({ vcard_text: "BEGIN:VCARD\r\nEND:VCARD" }), {
    Device: { command: { op: "contacts", action: "import_vcard", vcard_text: "BEGIN:VCARD\r\nEND:VCARD" } },
  })
  assert.deepEqual(contactsUndoImportRequest("imp-1"), {
    Device: { command: { op: "contacts", action: "undo_import", batch_id: "imp-1" } },
  })
  assert.deepEqual(contactsExportVcardRequest(["c-1"]), {
    Device: { command: { op: "contacts", action: "export_vcard", ids: ["c-1"] } },
  })

  const sent: KernelRequest[] = []
  const client = createKernelContactsClient("k-1" as KernelId, {
    send: async <T,>(request: KernelRequest): Promise<T> => {
      sent.push(request)
      const cmd = (request as { Device: { command: { action: string } } }).Device.command
      if (cmd.action === "list") {
        return {
          Device: {
            result: {
              op: "contacts",
              contacts: {
                kind: "list",
                contacts: [
                  {
                    id: "c-1",
                    name: "Ana",
                    phones: [{ number: "+1 555 0106", label: "mobile" }],
                    emails: [{ address: "ana@x.test", label: "work" }],
                    favorite: true,
                    is_me: false,
                    photo_data_url: "data:image/jpeg;base64,/9j/4AAQ",
                  },
                ],
                total: 1,
              },
            },
          },
        } as T
      }
      if (cmd.action === "get" || cmd.action === "create" || cmd.action === "update") {
        return {
          Device: {
            result: {
              op: "contacts",
              contacts: {
                kind: "contact",
                contact: {
                  id: "c-1",
                  name: "Ana",
                  phones: [{ number: "+1 555 0106", label: "mobile" }],
                  emails: [],
                  note: "Harbour",
                  favorite: true,
                  is_me: false,
                },
              },
            },
          },
        } as T
      }
      if (cmd.action === "delete") {
        return { Device: { result: { op: "contacts", contacts: { kind: "deleted", id: "c-1" } } } } as T
      }
      if (cmd.action === "preview_import") {
        return {
          Device: {
            result: {
              op: "contacts",
              contacts: {
                kind: "import_preview",
                total_in_file: 2,
                new_count: 1,
                merge_count: 1,
                unchanged_count: 0,
                skipped_count: 0,
                items: [
                  { action: "create", name: "Bob", phones: [{ number: "+1 555 0107" }], emails: [], has_photo: true },
                  { action: "merge", name: "Ana", existing_id: "c-1", existing_name: "Ana", phones: [], emails: [], has_photo: false },
                ],
              },
            },
          },
        } as T
      }
      if (cmd.action === "import_vcard") {
        return {
          Device: {
            result: {
              op: "contacts",
              contacts: { kind: "imported", batch_id: "imp-42", total_in_file: 2, created: 1, merged: 1, unchanged: 0, skipped: 0 },
            },
          },
        } as T
      }
      if (cmd.action === "undo_import") {
        return {
          Device: {
            result: {
              op: "contacts",
              contacts: { kind: "import_undone", batch_id: "imp-42", removed: 1, restored: 1 },
            },
          },
        } as T
      }
      return {
        Device: {
          result: {
            op: "contacts",
            contacts: { kind: "exported", vcard_text: "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Ana\r\nEND:VCARD\r\n", count: 1 },
          },
        },
      } as T
    },
  })

  const listed = await client.list()
  assert.equal(listed.total, 1)
  assert.equal(listed.contacts[0]!.favorite, true)
  assert.equal(listed.contacts[0]!.photo_data_url, "data:image/jpeg;base64,/9j/4AAQ")

  const detail = await client.get("c-1")
  assert.equal(detail.note, "Harbour")

  const created = await client.create({ name: "Ana", phones: [{ number: "+1 555 0106" }], emails: [], favorite: false, is_me: false })
  assert.equal(created.id, "c-1")

  const updated = await client.update("c-1", { name: "Ana", phones: [{ number: "+1 555 0106" }], emails: [], favorite: false, is_me: false })
  assert.equal(updated.id, "c-1")

  const preview = await client.previewImport({ vcard_text: "BEGIN:VCARD\r\nEND:VCARD" })
  assert.equal(preview.new_count, 1)
  assert.equal(preview.merge_count, 1)

  const imported = await client.importVcard({ vcard_text: "BEGIN:VCARD\r\nEND:VCARD" })
  assert.equal(imported.batch_id, "imp-42")

  const undone = await client.undoImport("imp-42")
  assert.equal(undone.removed, 1)
  assert.equal(undone.restored, 1)

  const exported = await client.exportVcard()
  assert.equal(exported.count, 1)
  assert.ok(exported.vcard_text.includes("BEGIN:VCARD"))

  assert.equal(await client.delete("c-1"), "c-1")
  assert.equal(sent.length, 9)
})

test("contactsListResource and contactsMarkResource stay strictly memory-only and reject unsafe photo URLs", () => {
  assert.equal(contactsListResource.cache, "memory")
  assert.equal(contactsMarkResource.cache, "memory")
  const sanitized = contactsListResource.sanitize([
    { id: "c-1", name: "Ana", phones: [], emails: [], photo_data_url: "javascript:alert(1)" },
  ])
  assert.ok(sanitized)
  assert.equal(sanitized[0]!.photo_data_url, undefined)
  assert.deepEqual(contactsMarkResource.sanitize({ mark: "7" }), { mark: "7" })
})

test("a name-only edit keeps both flags and clearing either flag is explicit", async () => {
  const fixture = new URL("../../../../apps/kernel/src/local/api/tests/protocol_shapes/device-contacts-1041.json", import.meta.url)
  const { contacts_contact_extended: reply } = JSON.parse(readFileSync(fixture, "utf8"))
  const requests: KernelRequest[] = []
  const client = createKernelContactsClient("local" as KernelId, {
    async send<T>(request: KernelRequest) { requests.push(request); return reply as T },
  })
  const contact = await client.get(reply.Device.result.contacts.contact.id)
  const { photo_data_url, ...fields } = contact
  assert.ok(photo_data_url)
  for (const favorite of [true, false]) {
    const draft = { ...contact, name: "New name", favorite }
    await client.update(contact.id, draft)
    assert.deepEqual(requests.at(-1), {
      Device: { command: { op: "contacts", action: "update", ...fields, name: "New name", favorite, is_me: true } },
    })
  }
})

test("Row 1145: a contacts list page fits every kernel Contacts supports, so the oldest one never refuses the request", async () => {
  // Protocol 1040 kernels hold 1 to 200 contacts per list call; 1041 raised the maximum to 2000.
  assert.equal(contactsServiceMinimumProtocolVersion, 1040)
  assert.ok(contactsListPageLimit >= 1 && contactsListPageLimit <= 200, `page ${contactsListPageLimit} must fit a 1040 kernel`)
  const sent: KernelRequest[] = []
  const client = createKernelContactsClient("k-1" as KernelId, {
    send: async <T,>(request: KernelRequest): Promise<T> => {
      sent.push(request)
      return { Device: { result: { op: "contacts", contacts: { kind: "list", contacts: [], total: 0 } } } } as T
    },
  })
  await client.list()
  await client.list(undefined, undefined, 400)
  assert.deepEqual(sent.map(r => (r as { Device: { command: { limit: number } } }).Device.command.limit), [contactsListPageLimit, contactsListPageLimit])
  assert.deepEqual(contactsListAllRequest(), { Device: { command: { op: "contacts", action: "list", limit: contactsListPageLimit } } })
})
