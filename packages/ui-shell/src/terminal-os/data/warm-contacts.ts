// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { contactsListResource, type DataStore, type KernelId, type Navigator } from "@chariox/terminal-domain"
import { createKernelContactsClient, type Contact } from "@chariox/terminal-domain/contacts"

export async function warmContacts(navigator: Navigator, data: DataStore, kernel: KernelId): Promise<void> {
  if (typeof navigator.openViewLink !== "function") return
  const link = navigator.openViewLink(kernel)
  try {
    const client = createKernelContactsClient(kernel, link)
    const collected = new Map<string, Contact>()
    let offset: number | undefined = 0
    while (offset !== undefined) {
      const page = await client.list(offset)
      for (const contact of page.contacts) collected.set(contact.id, contact)
      offset = page.next_offset !== undefined && page.next_offset > offset ? page.next_offset : undefined
    }
    data.put(contactsListResource, kernel, undefined, [...collected.values()])
  } finally {
    void link.close()
  }
}
