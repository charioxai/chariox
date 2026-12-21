// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import test from "node:test"
import {
  contactUpdateRequest, deviceAreas, type Contact, type ContactsCommand, type ContactsResult,
  type DeviceArea, type DeviceRequest, type PowerState,
} from "@chariox/kernel-client/device"

const kernel = new URL("../../../apps/kernel/src/local/api/", import.meta.url)
const shapes = JSON.parse(readFileSync(new URL("tests/protocol_shapes/device-contacts-1041.json", kernel), "utf8"))

test("the public device areas follow DeviceArea::ALL in order, including lock", () => {
  const source = readFileSync(new URL("types/device.rs", kernel), "utf8")
  const all = source.match(/pub const ALL: \[DeviceArea; (\d+)\] = \[([^\]]+)\]/)!
  const names = [...all[2]!.matchAll(/DeviceArea::(\w+)/g)].map(match => match[1]!.toLowerCase())
  const lock: DeviceArea = "lock"
  assert.equal(names.length, Number(all[1]))
  assert.equal(names.length, 11)
  assert.ok(deviceAreas.includes(lock))
  assert.deepEqual(deviceAreas, names)
  const status: DeviceRequest = { Device: { command: { op: "lock", action: "status" } } }
  assert.equal(status.Device.command.op, lock)
})

test("renaming the kernel's extended contact preserves Favorite and My Card and omits the read-only photo", () => {
  const contact: Contact = shapes.contacts_contact_extended.Device.result.contacts.contact
  const { id, photo_data_url, ...fields } = contact
  assert.ok(photo_data_url)
  const update: DeviceRequest = contactUpdateRequest(id, { ...contact, name: "Renamed" })
  const command = JSON.parse(JSON.stringify(update)).Device.command
  assert.deepEqual(command, { op: "contacts", action: "update", id, ...fields, name: "Renamed" })
  assert.equal(command.favorite, true)
  assert.equal(command.is_me, true)
  assert.equal(contact.favorite && contact.is_me, true)
  // @ts-expect-error Full replacements must actively preserve or clear both flags.
  const incomplete: ContactsCommand = { action: "update", id, name: "Renamed", phones: [], emails: [] }
  assert.equal(incomplete.action, "update")
})

test("paged reads, vCard actions and charging status use the device wire names", () => {
  const page: ContactsResult = shapes.contacts_list_paginated.Device.result.contacts
  assert.equal(page.kind, "list")
  assert.equal(typeof page.next_offset, "number")
  const list: ContactsCommand = { action: "list", offset: page.next_offset! }
  assert.equal(list.offset, page.next_offset)
  const actions: ContactsCommand[] = [
    { action: "preview_import", path: "contacts.vcf" },
    { action: "import_vcard", vcard_text: "BEGIN:VCARD" },
    { action: "undo_import", batch_id: "batch" },
    { action: "export_vcard", ids: [] },
  ]
  const requests = Object.values<{ Device: { command?: ContactsCommand } }>(shapes).map(value => value.Device.command?.action)
  for (const command of actions) assert.ok(requests.includes(command.action))
  const power: PowerState = { battery_percent: 80, state: "not_charging", on_external_power: true, warning: "none", not_charging_reason: "charge_limit" }
  assert.equal(power.not_charging_reason, "charge_limit")
})
