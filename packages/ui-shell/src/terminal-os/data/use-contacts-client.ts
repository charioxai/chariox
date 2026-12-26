// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Shared data-layer hook for the person's contacts (rows 1014, 1145, 1482): opens a view link on the selected kernel, watches the
// `person_contacts` kernel resource (zero polling), keeps the contacts strictly in memory inside `contactsListResource` so Contacts,
// Phone and Messages share one list, and runs every change, import and export outside views.
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react"
import {
  contactsNeedUpdate,
  createKernelContactsClient,
  type Contact,
  type ContactBookState,
  type ContactDraft,
  type ContactExportResult,
  type ContactImportPreview,
  type ContactImportResult,
  type ContactImportSource,
  type ContactImportUndoResult,
  type ContactPair,
  type KernelContactsClient,
} from "@chariox/terminal-domain/contacts"
import { contactsFeedResource, contactsListResource, type KernelId, type Navigator, type OutlineKernel } from "@chariox/terminal-domain"
import { reportBackgroundReadError } from "../ui-error.js"
import { useOptionalDataStore } from "./data-context.js"
import { contactPhotos, type ContactPhotos } from "./use-contact-photo.js"
import { useReadsAfterUnlock } from "./use-reads-after-unlock.js"
import { useOptionalResource } from "./use-resource.js"

/** What the Contacts list says when the machine cannot list contacts. */
function listUnavailableText(error: unknown): string {
  const code = error instanceof Error ? (error as { readonly code?: unknown }).code : undefined
  if (typeof code === "string" && code.endsWith("_invalid")) return "Could not load contacts."
  return error instanceof Error ? error.message : String(error)
}

export function pickConnectedContactsKernelId(
  initial: KernelId | null,
  kernels: readonly OutlineKernel[],
): KernelId | null {
  const preferred = initial ? kernels.find(k => k.id === initial) : undefined
  const target = preferred ?? kernels.find(k => k.connectivity.state === "connected") ?? kernels[0] ?? null
  return target && target.connectivity.state === "connected" ? target.id : null
}

export function useContactsClient(
  navigator: Pick<Navigator, "openViewLink"> | undefined,
  initial: KernelId | null,
  kernels: readonly OutlineKernel[],
  injected?: KernelContactsClient,
): KernelContactsClient | null {
  const connectedId = useMemo(() => pickConnectedContactsKernelId(initial, kernels), [initial, kernels])
  const [managed, setManaged] = useState<KernelContactsClient | null>(null)

  useLayoutEffect(() => {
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
  readonly contacts: readonly Contact[]
  /** Counts the reads of the list, so what is read beside it is read again too. */
  readonly reads: number
  readonly loading: boolean
  readonly unavailable: string | null
  /** How it stands with this machine's own address book; null until the machine said so. */
  readonly book: ContactBookState | null
  readonly photos: ContactPhotos | null
  readonly refresh: () => Promise<void>
  readonly createContact: (draft: ContactDraft) => Promise<Contact>
  /** Changes what differs between the contact as the person saw it and `now`. */
  readonly updateContact: (was: Contact, now: ContactDraft) => Promise<Contact>
  readonly deleteContact: (id: string) => Promise<void>
  readonly answerPair: (pair: ContactPair, same: boolean) => Promise<void>
  readonly previewImport: (source: ContactImportSource) => Promise<ContactImportPreview>
  readonly importVcard: (source: ContactImportSource) => Promise<ContactImportResult>
  readonly undoImport: (batchId: string) => Promise<ContactImportUndoResult>
  readonly exportVcard: (ids?: readonly string[]) => Promise<ContactExportResult>
  readonly takeBookOver: () => Promise<void>
  readonly putBookBack: () => Promise<void>
  readonly answerBookGone: (deleted: boolean) => Promise<void>
}

export function useContactsData(
  navigator: (Pick<Navigator, "openViewLink"> & Partial<Pick<Navigator, "watchKernelResource">>) | undefined,
  initial: KernelId | null,
  kernels: readonly OutlineKernel[],
  injected?: KernelContactsClient,
): ContactsDataState {
  const connectedId = useMemo(() => pickConnectedContactsKernelId(initial, kernels), [initial, kernels])
  const connected = useContactsClient(navigator, initial, kernels, injected)
  const store = useOptionalDataStore()
  const kernelId = connected?.kernelId ?? connectedId ?? initial
  const outdated = kernels.some(kernel => kernel.id === kernelId && contactsNeedUpdate(kernel))
  const client = outdated ? null : connected
  const watchKernelId = outdated ? null : (client?.kernelId ?? connectedId)
  const remembered = useOptionalResource(contactsListResource, kernelId, undefined)
  const rememberedFeed = useOptionalResource(contactsFeedResource, kernelId, undefined)
  const hasRemembered = remembered.state === "data"
  const rememberedFeedData = rememberedFeed.state === "data" ? rememberedFeed.data : null
  const rememberedFeedRef = useRef(rememberedFeedData)
  rememberedFeedRef.current = rememberedFeedData

  const [localContacts, setLocalContacts] = useState<{ readonly kernelId: KernelId | null; readonly contacts: readonly Contact[] } | null>(null)
  const [readsState, setReadsState] = useState<{ readonly kernelId: KernelId | null; readonly count: number }>({ kernelId: null, count: 0 })
  const [fetching, setFetching] = useState(false)
  const [failureState, setFailureState] = useState<{ readonly kernelId: KernelId | null; readonly message: string } | null>(null)
  const [localBook, setLocalBook] = useState<{ readonly kernelId: KernelId; readonly book: ContactBookState } | null>(null)
  const contacts = hasRemembered
    ? remembered.data
    : (localContacts?.kernelId === kernelId ? localContacts.contacts : [])
  const contactsRef = useRef<readonly Contact[]>(contacts)
  contactsRef.current = contacts
  const reads = readsState.kernelId === kernelId ? readsState.count : 0
  const failure = failureState?.kernelId === kernelId ? failureState.message : null
  const book = (localBook && localBook.kernelId === kernelId ? localBook.book : null) ?? rememberedFeedData?.book ?? null

  const photos = useMemo(() => client && contactPhotos(sha256 => client.photo(sha256)), [client])
  useEffect(() => () => photos?.release(), [photos])

  const publish = useCallback((next: readonly Contact[]) => {
    contactsRef.current = next
    setLocalContacts({ kernelId: kernelId ?? null, contacts: next })
    if (store && kernelId) store.put(contactsListResource, kernelId, undefined, next)
  }, [store, kernelId])

  const publishBook = useCallback((targetKernelId: KernelId, next: ContactBookState) => {
    setLocalBook({ kernelId: targetKernelId, book: next })
    if (store) {
      const prev = rememberedFeedRef.current
      store.put(contactsFeedResource, targetKernelId, undefined, {
        sequence: prev?.sequence ?? 0,
        photos: prev?.photos ?? 0,
        book: next,
      })
    }
  }, [store])

  const startRead = useReadsAfterUnlock(client)

  // One read at a time: a change told while one runs is read right after it, however many were told.
  const reading = useRef<{ readonly client: KernelContactsClient; readonly done: Promise<void>; again: boolean } | null>(null)
  const refresh = useCallback(async () => {
    if (!client) return
    if (reading.current?.client === client) {
      reading.current.again = true
      return reading.current.done
    }
    // The unlock asks again only once this read is over, or it would count as a part of it.
    const keptForUnlock = startRead("contacts", () => { void done.then(refresh) })
    const read = async () => {
      setFetching(true)
      try {
        do {
          if (reading.current?.client === client) reading.current.again = false
          // By id, so a contact that moved to the next page meanwhile is there once.
          const collected = new Map<string, Contact>()
          let offset: number | undefined = 0
          while (offset !== undefined) {
            const page: Awaited<ReturnType<KernelContactsClient["list"]>> = await client.list(offset)
            for (const contact of page.contacts) collected.set(contact.id, contact)
            offset = page.next_offset !== undefined && page.next_offset > offset ? page.next_offset : undefined
          }
          if (reading.current?.client !== client) return
          publish([...collected.values()])
          setReadsState(prev => ({ kernelId: client.kernelId, count: prev.kernelId === client.kernelId ? prev.count + 1 : 1 }))
          setFailureState(prev => prev?.kernelId === client.kernelId ? null : prev)
        } while (reading.current?.client === client && reading.current.again)
      } catch (err) {
        if (reading.current?.client !== client || keptForUnlock(err)) return
        // Keep last-known in-memory contacts on transient failures (UI rule 6).
        if (contactsRef.current.length === 0) setFailureState({ kernelId: client.kernelId, message: listUnavailableText(err) })
        else reportBackgroundReadError("contacts.list", err)
      } finally {
        if (reading.current?.client === client) {
          reading.current = null
          setFetching(false)
        }
      }
    }
    let finished = () => {}
    const done = new Promise<void>(resolve => { finished = resolve })
    reading.current = { client, done, again: false }
    void read().finally(finished)
    return done
  }, [client, publish, startRead])

  useEffect(() => {
    void refresh()
    return () => {
      reading.current = null
      setFetching(false)
    }
  }, [refresh])

  const refreshRef = useRef(refresh)
  refreshRef.current = refresh
  const photosRef = useRef(photos)
  photosRef.current = photos

  // Every change, whoever made it (an agent, another machine, the phone's own apps), moves the kernel's `person_contacts` resource.
  useEffect(() => {
    if (!watchKernelId || typeof navigator?.watchKernelResource !== "function") return
    let seen: number | null = null, photosSeen: number | null = null
    return navigator.watchKernelResource(watchKernelId, contactsFeedResource, undefined, {}, next => {
      if (store) store.put(contactsFeedResource, watchKernelId, undefined, next)
      setLocalBook({ kernelId: watchKernelId, book: next.book })
      if (seen !== null && next.sequence !== seen) void refreshRef.current()
      seen = next.sequence
      if (next.photos !== photosSeen) photosRef.current?.readAgain()
      photosSeen = next.photos
    })
  }, [watchKernelId, navigator, store])

  const actions = useMemo(() => {
    const machine = (purpose: string): KernelContactsClient => {
      if (!client) throw new Error(`Connect a machine to ${purpose}.`)
      return client
    }
    const show = (contact: Contact) => {
      const others = contactsRef.current
        .filter(item => item.id !== contact.id)
        .map(item => contact.is_me && item.is_me ? { ...item, is_me: false } : item)
      publish([...others, contact])
      setFailureState(null)
      return contact
    }
    return {
      createContact: async (draft: ContactDraft) => show(await machine("save contacts").create(draft)),
      updateContact: async (was: Contact, now: ContactDraft) => show(await machine("update contacts").update(was, now)),
      deleteContact: async (id: string) => {
        await machine("delete contacts").delete(id)
        publish(contactsRef.current.filter(item => item.id !== id))
      },
      answerPair: async (pair: ContactPair, same: boolean) => {
        await machine("save your answer").answerPair(pair, same)
        await refresh()
      },
      previewImport: async (source: ContactImportSource) => machine("import contacts").previewImport(source),
      importVcard: async (source: ContactImportSource) => {
        const result = await machine("import contacts").importVcard(source)
        await refresh()
        return result
      },
      undoImport: async (batchId: string) => {
        const result = await machine("undo the import").undoImport(batchId)
        await refresh()
        return result
      },
      exportVcard: async (ids?: readonly string[]) => machine("export contacts").exportVcard(ids),
      takeBookOver: async () => {
        const active = machine("take in its address book")
        publishBook(active.kernelId, await active.takeBookOver())
        await refresh()
      },
      putBookBack: async () => {
        const active = machine("put its address book back")
        publishBook(active.kernelId, await active.putBookBack())
      },
      answerBookGone: async (deleted: boolean) => {
        const active = machine("save your answer")
        publishBook(active.kernelId, await active.answerBookGone(deleted))
        await refresh()
      },
    }
  }, [client, publish, publishBook, refresh])

  const awaitingFirstRead = !outdated && !hasRemembered && reads === 0 && !failure && Boolean(client || (connectedId && navigator?.openViewLink))
  const loading = !hasRemembered && (fetching || awaitingFirstRead)

  return {
    client,
    kernelId: kernelId ?? null,
    contacts,
    reads,
    loading,
    unavailable: outdated ? "Update Chariox on this machine to see your contacts here." : failure,
    book,
    photos,
    refresh,
    ...actions,
  }
}

/** The contacts that may be one person each, read again with every read of the list. */
export function useContactPairs({ client, contacts, reads }: Pick<ContactsDataState, "client" | "contacts" | "reads">): readonly ContactPair[] {
  const [found, setFound] = useState<{ readonly client: KernelContactsClient; readonly pairs: readonly ContactPair[] } | null>(null)
  const several = contacts.length > 1
  useEffect(() => {
    if (!client || !several) {
      setFound(null)
      return
    }
    let live = true
    client.pairs().then(
      pairs => { if (live) setFound({ client, pairs }) },
      err => { if (live) reportBackgroundReadError("contacts.pairs", err) },
    )
    return () => { live = false }
  }, [client, several, reads])
  return found && found.client === client ? found.pairs : []
}
