// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Shared data-layer hook for the kernel Contacts service (rows 1014, 1145): opens a view link on
// the selected kernel, watches the `device_area` (`area: "contacts"`) mark feed (zero polling),
// keeps contacts strictly in memory inside `contactsListResource` so Contacts, Phone, and Messages
// share one live store, and runs all CRUD / vCard import / undo / export operations outside views.
import { useCallback, useEffect, useMemo, useRef, useState } from "react"
import {
  createKernelContactsClient,
  type ContactDetail,
  type ContactDraft,
  type ContactExportResult,
  type ContactImportPreview,
  type ContactImportResult,
  type ContactImportSource,
  type ContactImportUndoResult,
  type ContactSummary,
  type KernelContactsClient,
} from "@chariox/terminal-domain/contacts"
import { contactsListResource, contactsMarkResource, type KernelId, type Navigator, type OutlineKernel } from "@chariox/terminal-domain"
import { reportBackgroundReadError } from "../ui-error.js"
import { useOptionalDataStore } from "./data-context.js"
import { useOptionalResource } from "./use-resource.js"

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
}

// Up to 20,000 contacts, read one page at a time.
const contactsListPages = 100

/** What the Contacts list says when the machine cannot list contacts. */
function listUnavailableText(error: unknown): string {
  const code = error instanceof Error ? (error as { readonly code?: unknown }).code : undefined
  // No address book, or no desktop session bus to reach one: either way this machine keeps no contacts.
  if (code === "contacts_absent" || code === "device_bus_unavailable") return "This machine has no address book."
  if (typeof code === "string" && code.endsWith("_invalid")) return "Could not load contacts."
  return errorMessage(error)
}

export function useContactsClient(
  navigator: Pick<Navigator, "openViewLink"> | undefined,
  initial: KernelId | null,
  kernels: readonly OutlineKernel[],
  injected?: KernelContactsClient,
): KernelContactsClient | null {
  const target = useMemo(() => {
    const preferred = initial ? kernels.find(k => k.id === initial) : undefined
    return preferred ?? kernels.find(k => k.connectivity.state === "connected") ?? kernels[0] ?? null
  }, [initial, kernels])

  const connectedId = target && target.connectivity.state === "connected" ? target.id : null
  const [managed, setManaged] = useState<KernelContactsClient | null>(null)

  useEffect(() => {
    if (injected || !navigator?.openViewLink || !connectedId) {
      setManaged(null)
      return
    }
    const link = navigator.openViewLink(connectedId)
    setManaged(createKernelContactsClient(connectedId, link))
    return () => {
      void link.close()
    }
  }, [injected, navigator, connectedId])

  return injected ?? (managed?.kernelId === connectedId ? managed : null)
}

export interface ContactsDataState {
  readonly client: KernelContactsClient | null
  readonly kernelId: KernelId | null
  readonly contacts: readonly ContactSummary[]
  readonly total: number
  readonly loading: boolean
  readonly unavailable: string | null
  readonly refresh: () => Promise<void>
  readonly getDetail: (id: string) => Promise<ContactDetail>
  readonly createContact: (draft: ContactDraft) => Promise<ContactDetail>
  readonly updateContact: (id: string, draft: ContactDraft) => Promise<ContactDetail>
  readonly deleteContact: (id: string) => Promise<void>
  readonly previewImport: (source: ContactImportSource) => Promise<ContactImportPreview>
  readonly importVcard: (source: ContactImportSource) => Promise<ContactImportResult>
  readonly undoImport: (batchId: string) => Promise<ContactImportUndoResult>
  readonly exportVcard: (ids?: readonly string[]) => Promise<ContactExportResult>
}

export function useContactsData(
  navigator: (Pick<Navigator, "openViewLink"> & Partial<Pick<Navigator, "watchKernelResource">>) | undefined,
  initial: KernelId | null,
  kernels: readonly OutlineKernel[],
  injected?: KernelContactsClient,
): ContactsDataState {
  const client = useContactsClient(navigator, initial, kernels, injected)
  const store = useOptionalDataStore()
  const kernelId = client?.kernelId ?? initial
  const remembered = useOptionalResource(contactsListResource, kernelId, undefined)

  const [localContacts, setLocalContacts] = useState<readonly ContactSummary[]>([])
  const [total, setTotal] = useState(0)
  const [loading, setLoading] = useState(false)
  const [unavailable, setUnavailable] = useState<string | null>(null)
  const contacts = remembered.state === "data" ? remembered.data : localContacts
  const contactsRef = useRef<readonly ContactSummary[]>(contacts)
  contactsRef.current = contacts

  const publish = useCallback((next: readonly ContactSummary[], nextTotal?: number) => {
    setLocalContacts(next)
    setTotal(nextTotal ?? next.length)
    if (store && kernelId) store.put(contactsListResource, kernelId, undefined, next)
  }, [store, kernelId])

  const refresh = useCallback(async () => {
    if (!client) return
    setLoading(true)
    try {
      const collected: ContactSummary[] = []
      let offset = 0
      let totalCount = 0
      for (let page = 0; page < contactsListPages; page++) {
        const listed = await client.list(undefined, undefined, offset)
        collected.push(...listed.contacts)
        totalCount = listed.total
        if (listed.next_offset === undefined || listed.next_offset <= offset || listed.contacts.length === 0) break
        offset = listed.next_offset
      }
      publish(collected, totalCount)
      setUnavailable(null)
    } catch (err) {
      // Keep last-known in-memory contacts on transient failures (UI rule 6).
      if (contactsRef.current.length === 0) setUnavailable(listUnavailableText(err))
      else reportBackgroundReadError("contacts.list", err)
    } finally {
      setLoading(false)
    }
  }, [client, publish])

  useEffect(() => {
    if (!client) return
    void refresh()
  }, [client, refresh])

  // Watch the kernel's `device_area` (`area: "contacts"`) mark feed so external changes
  // (agents, GNOME Contacts, Phone/Messages edits) refresh the shared list with zero polling.
  useEffect(() => {
    if (!client || typeof navigator?.watchKernelResource !== "function") return
    let lastMark: string | null = null
    return navigator.watchKernelResource(client.kernelId, contactsMarkResource, undefined, { area: "contacts" }, next => {
      if (store) store.put(contactsMarkResource, client.kernelId, undefined, next)
      if (lastMark !== null && next.mark !== lastMark) {
        void refresh()
      }
      lastMark = next.mark
    })
  }, [client, navigator, store, refresh])

  const getDetail = useCallback(async (id: string): Promise<ContactDetail> => {
    if (!client) throw new Error("Connect a machine to read contact details.")
    return client.get(id)
  }, [client])

  const createContact = useCallback(async (draft: ContactDraft): Promise<ContactDetail> => {
    if (!client) throw new Error("Connect a machine to save contacts.")
    const created = await client.create(draft)
    const base = contactsRef.current.map(item => (created.is_me && item.is_me ? { ...item, is_me: false } : item))
    publish([...base.filter(item => item.id !== created.id), created])
    setUnavailable(null)
    return created
  }, [client, publish])

  const updateContact = useCallback(async (id: string, draft: ContactDraft): Promise<ContactDetail> => {
    if (!client) throw new Error("Connect a machine to update contacts.")
    const updated = await client.update(id, draft)
    const next = contactsRef.current.map(item => {
      if (item.id === updated.id) return updated
      return updated.is_me && item.is_me ? { ...item, is_me: false } : item
    })
    const exists = next.some(item => item.id === updated.id)
    publish(exists ? next : [...next, updated])
    setUnavailable(null)
    return updated
  }, [client, publish])

  const deleteContact = useCallback(async (id: string): Promise<void> => {
    if (!client) throw new Error("Connect a machine to delete contacts.")
    const deletedId = await client.delete(id)
    publish(contactsRef.current.filter(item => item.id !== deletedId))
  }, [client, publish])

  const previewImport = useCallback(async (source: ContactImportSource): Promise<ContactImportPreview> => {
    if (!client) throw new Error("Connect a machine to import contacts.")
    return client.previewImport(source)
  }, [client])

  const importVcard = useCallback(async (source: ContactImportSource): Promise<ContactImportResult> => {
    if (!client) throw new Error("Connect a machine to import contacts.")
    const result = await client.importVcard(source)
    await refresh()
    return result
  }, [client, refresh])

  const undoImport = useCallback(async (batchId: string): Promise<ContactImportUndoResult> => {
    if (!client) throw new Error("Connect a machine to undo the import.")
    const result = await client.undoImport(batchId)
    await refresh()
    return result
  }, [client, refresh])

  const exportVcard = useCallback(async (ids?: readonly string[]): Promise<ContactExportResult> => {
    if (!client) throw new Error("Connect a machine to export contacts.")
    return client.exportVcard(ids)
  }, [client])

  return {
    client,
    kernelId: kernelId ?? null,
    contacts,
    total: Math.max(total, contacts.length),
    loading,
    unavailable,
    refresh,
    getDetail,
    createContact,
    updateContact,
    deleteContact,
    previewImport,
    importVcard,
    undoImport,
    exportVcard,
  }
}
